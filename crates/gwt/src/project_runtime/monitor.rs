//! Monitor delivery coordination on the existing project daemon.
use std::path::{Path, PathBuf};
use super::owner::CloseExactRequest;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorPresentationRequest {
    pub delivery_id: String,
    pub target: CloseExactRequest,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorPreparationFailure {
    pub project_root: PathBuf,
    pub issue_number: u64,
    pub delivery_id: String,
    pub pane_id: String,
    pub message: String,
    pub session_mode: gwt_agent::SessionMode,
}

/// In-memory progress for a delivery already owned by the existing Monitor
/// worker. The worker's persisted delivery remains the source of authority.
#[derive(Clone)]
pub(super) struct MonitorDelivery {
    pub project_root: PathBuf,
    pub issue_number: u64,
    pub session_mode: gwt_agent::SessionMode,
    pub delivery_id: String,
    pub target: Option<CloseExactRequest>,
    pub activated: bool,
    pub presentation_durable: bool,
    pub completed: bool,
    pub handoff: Option<crate::AutonomousHandoffDeliveryAttempt>,
    pub submit_started: bool,
}

fn verify_persisted_presentation(project_root: &Path, target: &CloseExactRequest) -> Result<(), String> {
    let (_, raw_id) = target.pane_id.split_once("::")
        .ok_or("Monitor pane has no GUI window address")?;
    let session_id = target.session_id.as_deref().ok_or("Monitor pane has no Session")?;
    let workspace = crate::load_workspace_state(&crate::workspace_state_path(project_root))
        .map_err(|error| error.to_string())?;
    if !workspace.windows.iter().any(|window| window.id == raw_id && window.session_id.as_deref() == Some(session_id)) {
        return Err("the exact Monitor pane/Session is not durably saved in the GUI workspace".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presentation_ack_requires_the_exact_saved_pane_session() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let path = crate::workspace_state_path(&root);
        let mut canvas = crate::WindowCanvasState::from_persisted(crate::load_workspace_state(&path).unwrap());
        let window = canvas.add_window(crate::WindowPreset::Agent, crate::WindowGeometry {
            x: 0.0, y: 0.0, width: 1000.0, height: 800.0,
        });
        let target = CloseExactRequest {
            pane_id: format!("tab::{}", window.id), incarnation: 7,
            session_id: Some("owned-session".into()), identity: None,
        };
        assert!(verify_persisted_presentation(&root, &target).is_err());
        canvas.set_session_id(&window.id, Some("replaced-session".into()));
        crate::save_workspace_state_durable(&path, canvas.persisted()).unwrap();
        assert!(verify_persisted_presentation(&root, &target).is_err());
        canvas.set_session_id(&window.id, target.session_id.clone());
        crate::save_workspace_state_durable(&path, canvas.persisted()).unwrap();
        verify_persisted_presentation(&root, &target).unwrap();
    }
    #[test]
    fn owner_prepares_answer_once_and_requires_provider_receipt() {
        use super::super::owner::{ProjectRuntime, ProjectRuntimeConfig, LaunchRequest, LaunchSettings, LaunchIntent};
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo"); std::fs::create_dir_all(&root).unwrap();
        for args in [vec!["init", "-q"], vec!["remote", "add", "origin", "https://github.com/example/monitor-owner.git"]] {
            assert!(gwt_core::process::hidden_command("git").args(args).current_dir(&root).output().unwrap().status.success());
        }
        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
            "http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws");
        let (output, _events) = tokio::sync::mpsc::unbounded_channel();
        let (mut owner, _commands) = ProjectRuntime::initialize(ProjectRuntimeConfig {
            project_root: root.clone(), sessions_dir: home.path().join("sessions"), profile_config_path: home.path().join("config.toml"),
        }, issuer, output).unwrap();
        let mut source = gwt_agent::Session::new(&root, "work/issue-4735", gwt_agent::AgentId::Codex);
        source.project_state_root = Some(root.clone()); source.linked_issue_number = Some(4735);
        source.agent_session_id = Some("native-exact".into()); source.save(&owner.sessions_dir).unwrap();
        let mut handoff = crate::autonomous_handoff::AutonomousQuestionHandoff::new("answer-owner".into(),
            &crate::autonomous_handoff::AutonomousExecutionContext { issue_number:4735, session_id:source.id.clone() },
            &source.agent_id.to_string(), "ask_user_question", crate::autonomous_handoff::ExtractedQuestion {question:"Continue?".into(), options:vec![]},
            "2026-09-28T00:00:00Z");
        handoff.state = crate::autonomous_handoff::AutonomousHandoffState::Resumed;
        handoff.answer = Some("Proceed".into()); handoff.answered_at = Some("2026-09-28T00:01:00Z".into());
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let mut prefs = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        prefs.autonomous_handoffs.push(handoff); crate::save_issue_monitor_prefs(&prefs_path, &prefs).unwrap();
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex).build();
        config.session_mode = gwt_agent::SessionMode::Resume;
        config.resume_session_id = source.agent_session_id.clone(); config.linked_issue_number = Some(4735);
        let mut request = LaunchRequest { pane_id:"tab::agent-1".into(), project_root:root.clone(), operation_id:"monitor-answer".into(),
            cols:80,rows:24,settings:LaunchSettings::try_from(config).unwrap(),intent:LaunchIntent::Automatic,
            monitor_delivery_id:Some("delivery".into()),workspace_resume_context:None,restore:None,pm:false };
        assert_eq!(owner.monitor_answer_source(&request).unwrap().unwrap().id, source.id);
        request.settings.resume_session_id = Some("another-conversation".into());
        assert!(owner.monitor_answer_source(&request).is_err());
        request.settings.resume_session_id = source.agent_session_id.clone();
        owner.monitor_deliveries.insert(request.pane_id.clone(), MonitorDelivery {project_root:root,issue_number:4735,session_mode:gwt_agent::SessionMode::Resume,
            delivery_id:"delivery".into(),target:None,activated:false,presentation_durable:false,completed:false,handoff:None,submit_started:false});
        assert!(owner.prepare_monitor_answer(&mut request).unwrap());
        assert!(request.settings.args.iter().any(|arg| arg.contains("Proceed") && arg.contains("[gwt-autonomous-answer:v1:")));
        assert!(!owner.prepare_monitor_answer(&mut request).unwrap(), "replay cannot prepare a second physical submit");
        let stored = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        assert!(stored.autonomous_handoffs[0].delivered_at.is_none(), "only a provider receipt may consume the answer");
        assert!(matches!(stored.autonomous_handoffs[0].delivery,
            crate::autonomous_handoff::AutonomousHandoffDeliveryState::Attempting {attempt:1,..}));
        // A restore has no fresh delivery ID. Its existing binding, not the
        // Session's Issue hint alone, must authorize a pre-PTY failure.
        owner.restore_sources.insert("tab::restored".into(), (source.clone(), super::super::owner::RestoreLaunchMode::Automatic));
        assert!(owner.monitor_restore_failure_target("tab::restored").unwrap().is_none());
        let mut stored = stored;
        stored.launched_issues.push(crate::IssueMonitorLaunchedIssue {issue_number:4735,window_id:"tab::restored".into()});
        crate::save_issue_monitor_prefs(&prefs_path, &stored).unwrap();
        assert_eq!(owner.monitor_restore_failure_target("tab::restored").unwrap().map(|(_, issue, _)| issue), Some(4735));
        assert!(owner.monitor_restore_failure_target("another-tab::restored").unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn real_monitor_worker_commits_only_after_activation_and_exact_presentation() {
        exercise_monitor_delivery(MonitorDeliveryScenario::Fresh);
    }

    #[cfg(unix)]
    #[test]
    fn real_monitor_worker_frees_error_slot_and_retains_diagnostic_pane() {
        exercise_monitor_delivery(MonitorDeliveryScenario::FailedProcess);
    }

    #[cfg(unix)]
    #[test]
    fn live_answer_submit_waits_for_exact_presentation_and_provider_receipt() {
        exercise_monitor_delivery(MonitorDeliveryScenario::AnswerAwaitingReceipt);
    }

    #[cfg(unix)]
    #[test]
    fn failed_live_answer_submit_preserves_the_answer_and_prevents_retry() {
        exercise_monitor_delivery(MonitorDeliveryScenario::FailedAnswer);
    }

    #[cfg(unix)]
    #[test]
    fn provider_receipt_before_physical_callback_is_not_rewound() {
        exercise_monitor_delivery(MonitorDeliveryScenario::AnswerReceiptedBeforeCallback);
    }

    #[cfg(unix)]
    enum MonitorDeliveryScenario { Fresh, FailedProcess, RestoredPreparationFailure, AnswerAwaitingReceipt, AnswerReceiptedBeforeCallback, FailedAnswer }

    #[cfg(unix)]
    #[test]
    fn restored_monitor_preparation_failure_commits_before_projection_closes() {
        exercise_monitor_delivery(MonitorDeliveryScenario::RestoredPreparationFailure);
    }

    #[cfg(unix)]
    fn exercise_monitor_delivery(scenario: MonitorDeliveryScenario) {
        let answered = !matches!(scenario, MonitorDeliveryScenario::Fresh | MonitorDeliveryScenario::FailedProcess | MonitorDeliveryScenario::RestoredPreparationFailure);
        let fail_submit = matches!(scenario, MonitorDeliveryScenario::FailedAnswer);
        let early_receipt = matches!(scenario, MonitorDeliveryScenario::AnswerReceiptedBeforeCallback);
        use super::super::owner::{ProjectRuntime, ProjectRuntimeConfig, ProjectRuntimeCommand, ProjectRuntimeOutput, LaunchRequest, LaunchSettings, LaunchIntent};
        use gwt_core::{daemon::{DaemonEndpoint, RuntimeScope, RuntimeTarget}, test_support::{env_lock, ScopedEnvVar}};
        use std::{collections::HashMap, time::{Duration, Instant}};
        let _env = env_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _profile = ScopedEnvVar::set("USERPROFILE", home.path());
        let root = home.path().join("repo"); std::fs::create_dir_all(&root).unwrap();
        for args in [vec!["init", "-q"], vec!["remote", "add", "origin", "https://github.com/example/monitor-worker.git"]] {
            assert!(gwt_core::process::hidden_command("git").args(args).current_dir(&root).output().unwrap().status.success());
        }
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let mut prefs = crate::IssueMonitorPrefs::default();
        prefs.pending_launch_deliveries.push(crate::issue_monitor::PendingIssueMonitorLaunchDelivery {
            delivery_id:"owner-delivery".into(), issue_number:4735, branch_name:"work/issue-4735".into(),
            linked_issue_kind:crate::LinkedIssueKind::Issue, claim_id:"claim".into(), claim_owner:"test".into(),
            materializer_id:None, materializer_pid:None, materializer_window_id:None,
            materialized_window_id:None, workspace_durable_window_id:None,
            launch_session_strategy:Default::default(), created_at:chrono::Utc::now().to_rfc3339(), requeue_reason:None,
        });
        let mut session = gwt_agent::Session::new(&root, "work/issue-4735", gwt_agent::AgentId::Codex);
        session.project_state_root = Some(root.clone());
        session.linked_issue_number = Some(4735);
        session.agent_session_id = Some("native-holder".into());
        session.save(&home.path().join("sessions")).unwrap();
        if answered {
            let mut handoff = crate::autonomous_handoff::AutonomousQuestionHandoff::new("live-answer".into(),
                &crate::autonomous_handoff::AutonomousExecutionContext {issue_number:4735,session_id:session.id.clone()},
                &session.agent_id.to_string(), "ask_user_question", crate::autonomous_handoff::ExtractedQuestion {question:"Continue?".into(),options:vec![]},
                "2026-09-28T00:00:00Z");
            handoff.state = crate::autonomous_handoff::AutonomousHandoffState::Resumed;
            handoff.answer = Some("Proceed with exact holder".into());
            handoff.answered_at = Some("2026-09-28T00:01:00Z".into());
            prefs.autonomous_handoffs.push(handoff);
        }
        crate::save_issue_monitor_prefs(&prefs_path, &prefs).unwrap();
        let scope = RuntimeScope::from_project_root(&root, RuntimeTarget::Host).unwrap();
        let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        let socket = gwt_core::daemon::resolve_daemon_socket_path(&endpoint_path).unwrap().path;
        let endpoint = DaemonEndpoint::new(scope, std::process::id(), socket.to_string_lossy().into(), "test-secret".into(), "test".into());
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server_socket = socket.clone();
        let server = std::thread::spawn(move || tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
            .block_on(crate::cli::daemon::server::run_server_until(endpoint, server_socket, endpoint_path, stopped)).map_err(|error| error.to_string()));
        struct ServerGuard(Option<tokio::sync::oneshot::Sender<()>>, Option<std::thread::JoinHandle<Result<i32, String>>>);
        impl Drop for ServerGuard { fn drop(&mut self) { if let Some(stop) = self.0.take() { let _ = stop.send(()); } if let Some(server) = self.1.take() { let _ = server.join(); } } }
        let _server = ServerGuard(Some(stop), Some(server));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !socket.exists() && Instant::now() < deadline { std::thread::sleep(Duration::from_millis(100)); }
        assert!(socket.exists(), "real Monitor worker must bind before the owner sends control");
        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1/hook", "ws://127.0.0.1/ws", "ws://127.0.0.1/agent");
        let (output, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (mut owner, commands) = ProjectRuntime::initialize(ProjectRuntimeConfig {
            project_root:root.clone(), sessions_dir:home.path().join("sessions"), profile_config_path:home.path().join("config.toml"),
        }, issuer, output).unwrap();
        let path = crate::workspace_state_path(&root);
        let mut canvas = crate::WindowCanvasState::from_persisted(crate::load_workspace_state(&path).unwrap());
        let window = canvas.add_window(crate::WindowPreset::Agent, crate::WindowGeometry {x:0.0,y:0.0,width:1000.0,height:800.0});
        let pane_id = format!("tab::{}", window.id);
        let pane = gwt_terminal::Pane::new(pane_id.clone(), "/bin/sh".into(), vec!["-c".into(),if answered { "exec cat" } else { "read input" }.into()],80,24,HashMap::new(),Some(root.clone())).unwrap();
        struct PaneGuard(std::sync::Arc<gwt_terminal::PtyHandle>);
        impl Drop for PaneGuard { fn drop(&mut self) { let _ = self.0.kill(); self.0.release_descriptors(); } }
        let _pane = PaneGuard(pane.shared_pty());
        owner.install_owned_pane(&pane_id, 9, pane, Some(session.clone()), None);
        if !answered {
            let child = owner.panes[&pane_id].child_identity.expect("real child identity");
            let mut proof = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
            proof.runtime_incarnation = Some(9);
            proof.host_started_at = crate::process::host_process_start_time(std::process::id());
            proof.child_pid = Some(child.0);
            proof.child_started_at = Some(child.1);
            proof.save(&gwt_agent::runtime_state_path(&owner.sessions_dir, &session.id)).unwrap();
            owner.active_agent_sessions.insert(pane_id.clone(), super::super::workspace::ActiveAgentSession {
                window_id:pane_id.clone(),session_id:session.id.clone(),agent_id:"codex".into(),
                branch_name:session.branch.clone(),display_name:session.display_name.clone(),
                worktree_path:root.clone(),agent_project_root:root.display().to_string(),
                runtime_target:session.runtime_target.clone(),tab_id:"tab".into(),
            });
        }
        if answered {
            let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex).build();
            config.session_mode = gwt_agent::SessionMode::Resume;
            config.resume_session_id = session.agent_session_id.clone();
            config.linked_issue_number = Some(4735);
            let request = LaunchRequest {pane_id:"tab::unused-new-reservation".into(),project_root:root.clone(),operation_id:"live-answer".into(),
                cols:80,rows:24,settings:LaunchSettings::try_from(config).unwrap(),intent:LaunchIntent::Automatic,
                monitor_delivery_id:Some("owner-delivery".into()),workspace_resume_context:None,restore:None,pm:false};
            if fail_submit { _pane.0.revoke_input_generation(); }
            let (reply, received) = tokio::sync::oneshot::channel();
            owner.start_monitor_launch(request.clone(), reply);
            assert!(received.blocking_recv().unwrap().unwrap().is_none(), "existing holder requires no new GUI pane");
            let (reply, received) = tokio::sync::oneshot::channel();
            owner.start_monitor_launch(request.clone(), reply);
            assert!(received.blocking_recv().unwrap().unwrap().is_none(), "delivery replay cannot submit twice");
            assert_eq!(owner.panes.len(), 1);
            assert!(owner.panes.contains_key(&pane_id));
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let command = commands.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("physical submit completion");
                match command {
                    ProjectRuntimeCommand::InputCompleted {target,resolves_approval,result,reply} => owner.complete_input(target,resolves_approval,result,reply),
                    ProjectRuntimeCommand::MonitorAnswerSubmitted {target,delivery_id,attempt,result} => {
                        assert_eq!(result.is_err(), fail_submit, "actual PTY submit outcome: {result:?}");
                        if early_receipt {
                            let pending = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
                            let handoff = &pending.autonomous_handoffs[0];
                            let crate::autonomous_handoff::AutonomousHandoffDeliveryState::Attempting {target:Some(target),..} = &handoff.delivery else { panic!("answer must bind before physical submit"); };
                            let receipt = crate::autonomous_handoff::AutonomousHandoffReceiptIdentity {
                                gwt_session_id:target.gwt_session_id.clone(),native_session_id:target.native_session_id.clone(),provider:target.provider.clone(),
                                issue_number:target.issue_number,repo_hash:target.repo_hash.clone(),project_state_root:target.project_state_root.clone(),
                            };
                            let body = crate::issue_monitor::autonomous_handoff_answer_prompt(handoff);
                            let prompt = crate::autonomous_handoff::protected_autonomous_handoff_answer_prompt(&body,&handoff.handoff_id,&handoff.session_id,attempt).unwrap();
                            assert!(crate::acknowledge_autonomous_handoff_user_prompt_submit_from_prefs(&prefs_path,&handoff.session_id,&receipt,&prompt,"2026-09-28T00:03:00Z").unwrap());
                            let receipted = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
                            assert!(receipted.autonomous_handoffs[0].delivered_at.is_some());
                            assert_eq!(receipted.pending_launch_deliveries.len(),1);
                            assert!(receipted.launched_issues.is_empty(), "semantic receipt cannot publish an undurable pane");
                        }
                        owner.monitor_answer_submitted(target,delivery_id,attempt,result);
                        break;
                    }
                    ProjectRuntimeCommand::Pane(event) => owner.handle_pane_event(event),
                    _ => panic!("unexpected owner command during answer submit"),
                }
            }
            if fail_submit {
                let current = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
                assert_eq!(current.autonomous_handoffs[0].answer.as_deref(), Some("Proceed with exact holder"));
                assert!(current.autonomous_handoffs[0].delivered_at.is_none());
                assert!(matches!(current.autonomous_handoffs[0].delivery,
                    crate::autonomous_handoff::AutonomousHandoffDeliveryState::Ambiguous {attempt:1,..}));
                assert_eq!(current.autonomous_handoffs[0].state, crate::autonomous_handoff::AutonomousHandoffState::AwaitingHuman);
                assert!(current.pending_launch_deliveries.is_empty());
                assert!(!owner.monitor_deliveries.contains_key(&pane_id));
                let workers_before_retry = owner.input_workers.len();
                let (reply, received) = tokio::sync::oneshot::channel();
                owner.start_monitor_launch(request, reply);
                assert!(received.blocking_recv().unwrap().unwrap().is_none());
                assert_eq!(owner.input_workers.len(), workers_before_retry, "ambiguous submit cannot enqueue a second physical write");
                assert!(std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(event,
                    ProjectRuntimeOutput::Frontend(event) if matches!(&event.event,crate::BackendEvent::IssueMonitorToast {level,..} if level == "error"))),
                    "the owner preserves the failed-answer toast");
                owner.teardown_owned_pane(&pane_id).unwrap();
                return;
            }
            let published = std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>();
            assert!(published.iter().any(|event| matches!(event,
                ProjectRuntimeOutput::MonitorPresentationRequired {target,delivery_id} if target.pane_id == pane_id && delivery_id == "owner-delivery")));
            assert!(published.iter().any(|event| matches!(event,
                ProjectRuntimeOutput::Frontend(event) if matches!(&event.event,crate::BackendEvent::IssueMonitorToast {message,..}
                    if message == "Issue Monitor submitted the human answer; waiting for the provider receipt"))), "the owner preserves physical-submit feedback");
        } else {
        let mode = gwt_agent::SessionMode::Normal;
        assert!(owner.claim_monitor_delivery(&root, &pane_id, 4735, mode, "owner-delivery").unwrap());
        assert!(!owner.claim_monitor_delivery(&root, &pane_id, 4735, mode, "owner-delivery").unwrap(), "replayed delivery cannot launch twice");
        assert!(!owner.claim_monitor_delivery(&root, "other-tab::agent-1", 4735, mode, "owner-delivery").unwrap(), "a second GUI subscriber cannot create a second owner pane for the delivery");
        assert!(owner.claim_monitor_delivery(&root, &pane_id, 9999, mode, "owner-delivery").is_err(), "a different Issue cannot reuse the delivery");
            owner.monitor_materialized(&pane_id).unwrap();
            owner.monitor_activated(&pane_id).unwrap();
        }
        let current = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        assert!(current.launched_issues.is_empty(), "activation is insufficient before durable GUI presentation");
        assert_eq!(current.pending_launch_deliveries.len(), 1);
        let request = MonitorPresentationRequest {delivery_id:"owner-delivery".into(), target:CloseExactRequest {pane_id:pane_id.clone(),incarnation:9,session_id:Some(session.id.clone()),identity:None}};
        assert!(owner.ack_monitor_presentation(request.clone()).is_err(), "unsaved presentation cannot acknowledge a launch");
        canvas.set_session_id(&window.id, Some(session.id.clone()));
        crate::save_workspace_state_durable(&path, canvas.persisted()).unwrap();
        owner.ack_monitor_presentation(request.clone()).unwrap();
        owner.ack_monitor_presentation(request).unwrap();
        let current = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
        assert!(current.pending_launch_deliveries.is_empty());
        assert_eq!(current.launched_issues.iter().filter(|launch| launch.issue_number == 4735 && launch.window_id == pane_id).count(), 1);
        if answered {
            assert_eq!(current.autonomous_handoffs[0].delivered_at.is_some(), early_receipt, "PTY/GUI ACK cannot fabricate or rewind a provider receipt");
            if !early_receipt { assert!(matches!(current.autonomous_handoffs[0].delivery,
                crate::autonomous_handoff::AutonomousHandoffDeliveryState::Attempting {attempt:1,..})); }
        }
        if matches!(scenario, MonitorDeliveryScenario::RestoredPreparationFailure) {
            // The persisted binding survives GUI restart; no live pane or
            // in-memory launch delivery grants the restore failure authority.
            owner.teardown_owned_pane(&pane_id).unwrap();
            owner.monitor_deliveries.remove(&pane_id);
            owner.restore_sources.insert(pane_id.clone(), (session, super::super::owner::RestoreLaunchMode::Automatic));
            let reason = "Prepared continuation no longer matches its owner generation attempt";
            owner.monitor_launch_failed(&pane_id, reason).unwrap();
            let committed = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
            assert!(committed.failed_issues.iter().any(|failure| failure.issue_number == 4735 && failure.message == reason));
            assert!(committed.launched_issues.is_empty(), "durable failure releases the restored Monitor slot");
            owner.monitor_launch_failed("tab::manual-agent", reason).unwrap();
            assert_eq!(committed, crate::load_issue_monitor_prefs(&prefs_path).unwrap(), "manual preparation failure cannot mutate Monitor");
            return;
        }
        if !answered {
            _pane.0.write_input(b"done\r").unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let command = commands.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("real clean exit");
                if let ProjectRuntimeCommand::Pane(mut event) = command {
                    // The reader can sample Running immediately before the
                    // child exits, then independently confirm that exit.
                    if let crate::pane_runtime::PaneRuntimeEvent::Status { status, detail, exit_confirmed: true, .. } = &mut event {
                        if matches!(scenario, MonitorDeliveryScenario::FailedProcess) {
                            *status = crate::WindowProcessStatus::Error;
                            *detail = Some("provider process failed".into());
                        } else {
                            *status = crate::WindowProcessStatus::Running;
                        }
                    }
                    owner.handle_pane_event(event);
                }
                if std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(event,
                    ProjectRuntimeOutput::PaneFinalized {target,..} if target.pane_id == pane_id)) { break; }
            }
            let current = crate::load_issue_monitor_prefs(&prefs_path).unwrap();
            assert!(current.launched_issues.is_empty(), "clean exit frees the Monitor slot");
            assert!(current.failed_issues.iter().any(|failed| failed.issue_number == 4735),
                "natural clean exit retains AgentFailed recovery rather than window-close requeue");
        }
        if matches!(scenario, MonitorDeliveryScenario::FailedProcess) {
            assert!(owner.panes.contains_key(&pane_id), "failed process retains its diagnostic pane after freeing the slot");
            assert_eq!(owner.window_status(&pane_id), Some(crate::WindowProcessStatus::Error));
            owner.close_work(super::super::owner::WorkCloseRequest {
                project_root: root.clone(), work_id: format!("work-session-{}", session.id), close_kind: "done".into(),
            }).expect("a proven-dead child cannot keep its Work classified as a live agent");
        }
        if owner.panes.contains_key(&pane_id) { owner.teardown_owned_pane(&pane_id).unwrap(); }
    }

}

fn publish_control(root: &Path, payload: serde_json::Value) -> Result<(), String> {
    // Reuse the existing daemon worker's durable control/ACK contract. A
    // refused publication never grants a local Monitor writer fallback.
    crate::daemon_publisher::publish_issue_monitor_control(root,
        crate::runtime_daemon_events::issue_monitor_payload("control", payload, std::process::id()))
        .map_err(|error| error.to_string())
}

impl super::owner::ProjectRuntime {
    pub(super) fn start_monitor_launch(&mut self, mut request: super::owner::LaunchRequest,
        reply: tokio::sync::oneshot::Sender<Result<Option<super::owner::LaunchReceipt>, String>>,
    ) {
        let source = match self.monitor_answer_source(&request) {
            Ok(source) => source,
            Err(error) => {
                if let (Some(issue_number), Some(delivery_id)) = (request.settings.linked_issue_number, request.monitor_delivery_id.clone()) {
                    if let Err(record_error) = self.monitor_preparation_failed(MonitorPreparationFailure {
                        project_root:request.project_root.clone(),issue_number,delivery_id,pane_id:request.pane_id.clone(),
                        message:error.clone(),session_mode:request.settings.session_mode,
                    }) { tracing::warn!(%record_error, "Monitor preparation failure acknowledgement remains pending"); }
                }
                let _ = reply.send(Err(error)); return;
            }
        };
        let live_holder = source.as_ref().and_then(|source| self.panes.iter().find_map(|(id, pane)| {
            pane.session.as_ref().filter(|session| session.id == source.id)
                .map(|_| id.clone())
        }));
        if let Some(id) = &live_holder { request.pane_id = id.clone(); }
        match self.claim_monitor_launch(&request) {
            Ok(true) => {},
            Ok(false) => { let _ = reply.send(Ok(None)); return; },
            Err(error) => { let _ = reply.send(Err(error)); return; },
        }
        if source.is_some() {
            match self.prepare_monitor_answer(&mut request) {
                Ok(true) => {},
                Ok(false) => { let _ = reply.send(Ok(None)); return; },
                Err(error) => {
                    let _ = self.monitor_launch_failed(&request.pane_id, &error);
                    let _ = reply.send(Err(error)); return;
                }
            }
        }
        if let (Some(id), Some(source)) = (live_holder, source) {
            let result = self.submit_monitor_answer_to_live_pane(&id, &source);
            if let Err(error) = &result {
                if let Err(record_error) = self.monitor_launch_failed(&id, error) {
                    tracing::warn!(%record_error, "Monitor answer failure evidence remains pending");
                }
            }
            let _ = reply.send(result.map(|()| None));
        } else {
            self.start_launch_with_reply(request, super::owner::LaunchReply::Continue(reply));
        }
    }

    fn monitor_answer_source(&self, request: &super::owner::LaunchRequest) -> Result<Option<gwt_agent::Session>, String> {
        if gwt_core::repo_hash::detect_repo_hash(&request.project_root).as_ref() != Some(&self.project_key) {
            return Err("Monitor answer belongs to another project".into());
        }
        let issue = request.settings.linked_issue_number.ok_or("Monitor request has no Issue")?;
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&request.project_root);
        let Some(handoff) = crate::pending_autonomous_handoff_resumption_from_prefs(&prefs_path, issue)
            .map_err(|error| error.to_string())? else { return Ok(None); };
        let source = gwt_agent::Session::load(&self.sessions_dir.join(format!("{}.toml", handoff.session_id)))
            .map_err(|error| error.to_string())?;
        let root = crate::validated_project_state_root_for_session_recovery(&source).map_err(|error| error.to_string())?;
        if gwt_core::repo_hash::detect_repo_hash(&root).as_ref() != Some(&self.project_key)
            || source.linked_issue_number != Some(issue)
            || source.id != handoff.session_id
            || source.agent_id != request.settings.agent_id
            || source.runtime_target != request.settings.runtime_target
            || request.settings.branch.as_ref().is_some_and(|branch|
                super::paths::normalize_branch_name(branch) != super::paths::normalize_branch_name(&source.branch))
            || request.settings.session_mode != gwt_agent::SessionMode::Resume
            || source.exact_resume_session_id() != request.settings.resume_session_id.as_deref()
        {
            return Err("Monitor answer does not match its exact stored Resume Session".into());
        }
        Ok(Some(source))
    }

    fn prepare_monitor_answer(&mut self, request: &mut super::owner::LaunchRequest) -> Result<bool, String> {
        let issue = request.settings.linked_issue_number.ok_or("Monitor request has no Issue")?;
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let preparation = crate::prepare_autonomous_handoff_delivery_from_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&request.project_root), issue, &now,
        ).map_err(|error| error.to_string())?;
        let prepared = match preparation {
            Some(crate::AutonomousHandoffDeliveryPreparation::Ready(prepared)) => prepared,
            Some(crate::AutonomousHandoffDeliveryPreparation::Backoff { retry_not_before, .. }) =>
                return Err(format!("answered autonomous handoff delivery is in backoff until {retry_not_before}")),
            Some(crate::AutonomousHandoffDeliveryPreparation::Ambiguous { reason, .. }) => return Err(reason),
            Some(crate::AutonomousHandoffDeliveryPreparation::InFlight { .. }) | None => return Ok(false),
        };
        request.settings.args.push(prepared.prompt.clone());
        self.monitor_deliveries.get_mut(&request.pane_id).ok_or("Monitor claim disappeared")?.handoff = Some(prepared);
        Ok(true)
    }

    pub(super) fn bind_monitor_answer_target(&self, pane_id: &str, session: &gwt_agent::Session) -> Result<(), String> {
        let Some(delivery) = self.monitor_deliveries.get(pane_id) else { return Ok(()); };
        let Some(handoff) = &delivery.handoff else { return Ok(()); };
        let target = autonomous_handoff_delivery_target_for_session(session, delivery.issue_number, pane_id,
            Some(&delivery.delivery_id), &self.monitor_materializer_id)?;
        if crate::bind_autonomous_handoff_delivery_target_from_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&delivery.project_root),
            &handoff.handoff_id, &handoff.session_id, handoff.attempt, &target,
        ).map_err(|error| error.to_string())? { Ok(()) }
        else { Err("answered handoff target no longer matches its durable attempt".into()) }
    }

    pub(super) fn monitor_answer_submit_started(&mut self, pane_id: &str) {
        if let Some(delivery) = self.monitor_deliveries.get_mut(pane_id) { delivery.submit_started = true; }
    }

    fn submit_monitor_answer_to_live_pane(&mut self, pane_id: &str, source: &gwt_agent::Session) -> Result<(), String> {
        self.bind_monitor_answer_target(pane_id, source)?;
        let receipt = self.receipt_for_pane(pane_id).ok_or("answered handoff holder is no longer owned")?;
        let target = CloseExactRequest { pane_id: receipt.pane_id, incarnation: receipt.incarnation,
            session_id: receipt.session_id, identity: receipt.identity };
        let delivery = self.monitor_deliveries.get_mut(pane_id).ok_or("Monitor claim disappeared")?;
        let handoff = delivery.handoff.as_ref().ok_or("Monitor answer disappeared")?;
        let data = format!("{}\r", handoff.prompt);
        let attempt = handoff.attempt;
        let delivery_id = delivery.delivery_id.clone();
        delivery.target = Some(target.clone());
        delivery.submit_started = true;
        let (reply, received) = tokio::sync::oneshot::channel();
        self.input_exact(super::owner::InputRequest { target: target.clone(), data, submit: true }, reply);
        let sender = self.sender.clone();
        let worker = std::thread::Builder::new().name("project-monitor-answer".into()).spawn(move || {
            let result = received.blocking_recv().map_err(|error| error.to_string()).and_then(|result| result);
            let _ = sender.send(super::owner::ProjectRuntimeCommand::MonitorAnswerSubmitted { target, delivery_id, attempt, result });
        }).map_err(|error| error.to_string())?;
        self.input_workers.push(worker);
        Ok(())
    }

    pub(super) fn monitor_answer_submitted(&mut self, target: CloseExactRequest, delivery_id: String,
        attempt: u32, result: Result<(), String>) {
        let pane_id = target.pane_id.as_str();
        if !self.monitor_deliveries.get(pane_id).is_some_and(|delivery|
            delivery.delivery_id == delivery_id && delivery.target.as_ref() == Some(&target)
            && delivery.handoff.as_ref().is_some_and(|handoff| handoff.attempt == attempt)) {
            return;
        }
        let current = self.receipt_for_pane(pane_id);
        if !current.is_some_and(|receipt| receipt.incarnation == target.incarnation
            && receipt.session_id == target.session_id && receipt.identity == target.identity) { return; }
        let issue_number = self.monitor_deliveries.get(pane_id).map(|delivery| delivery.issue_number);
        if let Err(error) = result {
            let suffix = match self.monitor_launch_failed(pane_id, &error) {
                Ok(()) => " The outcome is ambiguous, so the Issue was parked for human review.".to_string(),
                Err(record_error) => {
                    tracing::warn!(%record_error, "Monitor answer failure evidence remains pending");
                    format!(" The ambiguous durable state could not be recorded: {record_error}")
                }
            };
            self.publish(vec![crate::project_transport::OutboundEvent::project(self.project_key.clone(),
                crate::BackendEvent::IssueMonitorToast { notification_transition: None, level: "error".into(),
                    message: format!("Issue Monitor could not deliver the human answer to live window {pane_id}: {error}.{suffix}"), issue_number })]);
            return;
        }
        self.publish(vec![crate::project_transport::OutboundEvent::project(self.project_key.clone(),
            crate::BackendEvent::IssueMonitorToast { notification_transition: None, level: "info".into(),
                message: "Issue Monitor submitted the human answer; waiting for the provider receipt".into(), issue_number })]);
        // A confirmed physical submit must not become an ambiguous submit
        // merely because the separate Monitor/display acknowledgement failed.
        let acknowledgement = (|| -> Result<(), String> {
            let delivery = self.monitor_deliveries.get(pane_id).ok_or("Monitor answer is no longer owned")?;
            let target = delivery.target.clone().ok_or("Monitor answer target disappeared")?;
            let delivery_id = delivery.delivery_id.clone();
            self.monitor_materialized(pane_id)?;
            self.monitor_activated(pane_id)?;
            self.outbound.send(super::owner::ProjectRuntimeOutput::MonitorPresentationRequired { target, delivery_id })
                .map_err(|error| error.to_string())
        })();
        if let Err(error) = acknowledgement {
            tracing::warn!(%error, pane_id, "submitted Monitor answer is waiting for its presentation acknowledgement");
        }
    }


    pub(super) fn claim_monitor_launch(&mut self, request: &super::owner::LaunchRequest) -> Result<bool, String> {
        if request.settings.suppress_execution_control { return Err("subordinate review cannot own a Monitor delivery".into()); }
        self.claim_monitor_delivery(&request.project_root, &request.pane_id,
            request.settings.linked_issue_number.ok_or("Monitor launch requires an Issue")?, request.settings.session_mode,
            request.monitor_delivery_id.as_deref().ok_or("Monitor launch requires a delivery identifier")?)
    }

    fn claim_monitor_delivery(&mut self, project_root: &Path, pane_id: &str, issue_number: u64, session_mode: gwt_agent::SessionMode, delivery_id: &str) -> Result<bool, String> {
        if pane_id.is_empty() { return Err("Monitor delivery requires a pane reservation".into()); }
        if self.monitor_deliveries.values().any(|delivery| delivery.delivery_id == delivery_id && delivery.issue_number != issue_number) {
            return Err("Monitor replay belongs to another Issue".into());
        }
        if gwt_core::repo_hash::detect_repo_hash(&project_root).as_ref() != Some(&self.project_key) {
            return Err("Monitor delivery belongs to another project".into());
        }
        if let Some(pane_id) = self.monitor_deliveries.iter().find_map(|(id, delivery)|
            (delivery.delivery_id == delivery_id).then(|| id.clone())) {
            self.try_ack_monitor_delivery(&pane_id)?;
            return Ok(false);
        }
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&project_root);
        let prefs = crate::load_issue_monitor_prefs(&prefs_path).map_err(|error| error.to_string())?;
        let Some(delivery) = prefs.pending_launch_deliveries.iter().find(|delivery| delivery.delivery_id == delivery_id) else {
            return Ok(false);
        };
        if issue_number != delivery.issue_number {
            return Err("Monitor delivery does not match the requested producing Issue".into());
        }
        let issue_number = delivery.issue_number;
        publish_control(&project_root, serde_json::json!({"claim_launch_delivery": {
            "issue_number": issue_number, "delivery_id": delivery_id,
            "materializer_id": self.monitor_materializer_id, "materializer_pid": std::process::id(),
            "materializer_window_id": pane_id,
        }}))?;
        let current = crate::load_issue_monitor_prefs(&prefs_path).map_err(|error| error.to_string())?;
        let owned = current.pending_launch_deliveries.iter().any(|delivery|
            delivery.delivery_id == delivery_id && delivery.issue_number == issue_number &&
            delivery.materializer_id.as_deref() == Some(self.monitor_materializer_id.as_str()) &&
            delivery.materializer_pid == Some(std::process::id()) &&
            delivery.materializer_window_id.as_deref() == Some(pane_id));
        if owned {
            self.monitor_deliveries.insert(pane_id.to_string(), MonitorDelivery {
                project_root: project_root.to_path_buf(), issue_number, session_mode, delivery_id: delivery_id.into(),
                target: None, activated: false, presentation_durable: false, completed: false, handoff: None, submit_started: false,
            });
        }
        Ok(owned)
    }

    pub(super) fn monitor_preparation_failed(&mut self, request: MonitorPreparationFailure) -> Result<(), String> {
        if !self.claim_monitor_delivery(&request.project_root, &request.pane_id, request.issue_number, request.session_mode, &request.delivery_id)? {
            return Ok(());
        }
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&request.project_root);
        if crate::pending_autonomous_handoff_resumption_from_prefs(&prefs_path, request.issue_number)
            .map_err(|error| error.to_string())?.is_some() {
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            if let Some(crate::AutonomousHandoffDeliveryPreparation::Ready(prepared)) =
                crate::prepare_autonomous_handoff_delivery_from_prefs(&prefs_path, request.issue_number, &now)
                    .map_err(|error| error.to_string())? {
                crate::record_autonomous_handoff_delivery_failure_from_prefs(&prefs_path,
                    &prepared.handoff_id, &prepared.session_id, prepared.attempt, &request.message, &now)
                    .map_err(|error| error.to_string())?;
            }
            self.monitor_deliveries.remove(&request.pane_id);
            Ok(())
        } else {
            self.monitor_launch_failed(&request.pane_id, &request.message)
        }
    }

    pub(super) fn monitor_materialized(&mut self, pane_id: &str) -> Result<(), String> {
        let Some(delivery) = self.monitor_deliveries.get(pane_id).cloned() else { return Ok(()); };
        let runtime = self.panes.get(pane_id).ok_or("Monitor pane was not installed")?;
        let target = CloseExactRequest { pane_id: pane_id.into(), incarnation: runtime.incarnation,
            session_id: runtime.session.as_ref().map(|session| session.id.clone()), identity: runtime.identity.clone() };
        publish_control(&delivery.project_root, serde_json::json!({"launch_delivery_materialized": {
            "issue_number": delivery.issue_number, "delivery_id": delivery.delivery_id,
            "materializer_id": self.monitor_materializer_id, "materializer_window_id": pane_id,
        }}))?;
        if let Some(delivery) = self.monitor_deliveries.get_mut(pane_id) { delivery.target = Some(target); }
        Ok(())
    }

    pub(super) fn monitor_activated(&mut self, pane_id: &str) -> Result<(), String> {
        if let Some(delivery) = self.monitor_deliveries.get_mut(pane_id) { delivery.activated = true; }
        self.try_ack_monitor_delivery(pane_id)
    }

    pub(super) fn ack_monitor_presentation(&mut self, request: MonitorPresentationRequest) -> Result<(), String> {
        let pane_id = &request.target.pane_id;
        let delivery = self.monitor_deliveries.get(pane_id).ok_or("Monitor delivery is no longer owned")?;
        if delivery.delivery_id != request.delivery_id || delivery.target.as_ref() != Some(&request.target) {
            return Err("Monitor presentation does not match the captured delivery/pane/Session".into());
        }
        if delivery.completed { return Ok(()); }
        let runtime = self.panes.get(pane_id).ok_or("Monitor runtime is no longer owned")?;
        if runtime.incarnation != request.target.incarnation || runtime.identity != request.target.identity ||
            runtime.session.as_ref().map(|session| session.id.as_str()) != request.target.session_id.as_deref() {
            return Err("Monitor runtime changed before presentation acknowledgement".into());
        }
        verify_persisted_presentation(&delivery.project_root, &request.target)?;
        self.monitor_deliveries.get_mut(pane_id).expect("checked delivery").presentation_durable = true;
        self.try_ack_monitor_delivery(pane_id)
    }

    fn try_ack_monitor_delivery(&mut self, pane_id: &str) -> Result<(), String> {
        let Some(delivery) = self.monitor_deliveries.get(pane_id).cloned() else { return Ok(()); };
        if delivery.completed || !delivery.activated || !delivery.presentation_durable { return Ok(()); }
        publish_control(&delivery.project_root, serde_json::json!({"launch_delivery_workspace_durable": {
            "issue_number": delivery.issue_number, "delivery_id": delivery.delivery_id,
            "materializer_id": self.monitor_materializer_id, "materializer_window_id": pane_id,
        }}))?;
        publish_control(&delivery.project_root, serde_json::json!({"launched": {
            "issue_number": delivery.issue_number, "delivery_id": delivery.delivery_id, "window_id": pane_id,
        }}))?;
        let prefs = crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&delivery.project_root))
            .map_err(|error| error.to_string())?;
        if prefs.launched_issues.iter().any(|launch| launch.issue_number == delivery.issue_number && launch.window_id == pane_id) &&
            !prefs.pending_launch_deliveries.iter().any(|pending| pending.delivery_id == delivery.delivery_id) {
            if let Some(delivery) = self.monitor_deliveries.get_mut(pane_id) { delivery.completed = true; }
            Ok(())
        } else {
            Err("Monitor launch ACK did not commit the exact delivery".into())
        }
    }

    pub(super) fn monitor_runtime_failure(&mut self, pane_id: &str, message: &str,
        failure: Option<crate::IssueMonitorFailure>) -> Result<(), String> {
        let pane = self.panes.get(pane_id).ok_or("failed runtime is no longer owned")?;
        let delivery = self.monitor_deliveries.get(pane_id);
        if delivery.is_none() && pane.session.as_ref().and_then(|session| session.linked_issue_number).is_none() {
            return Ok(());
        }
        let root = delivery.map(|delivery| delivery.project_root.as_path())
            .or_else(|| pane.session.as_ref().and_then(|session| session.project_state_root.as_deref()))
            .unwrap_or(&self.project_root);
        if gwt_core::repo_hash::detect_repo_hash(root).as_ref() != Some(&self.project_key) {
            return Err("failed runtime belongs to another project".into());
        }
        let issue_number = match delivery {
            Some(delivery) => Some(delivery.issue_number),
            None => crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(root))
                .map_err(|error| error.to_string())?.launched_issues.iter()
                .find(|launch| launch.window_id == pane_id).map(|launch| launch.issue_number),
        };
        if issue_number.is_none() { return Ok(()); }
        let message = if message.trim().is_empty() { "Agent entered error state" } else { message.trim() };
        publish_control(root, serde_json::json!({"agent_failed": {
            "issue_number": issue_number, "window_id": pane_id, "message": message, "failure": failure,
        }}))
    }

    fn monitor_restore_failure_target(&self, pane_id: &str) -> Result<Option<(PathBuf, u64, gwt_agent::SessionMode)>, String> {
        let Some((source, _)) = self.restore_sources.get(pane_id) else { return Ok(None); };
        let Some(issue) = source.linked_issue_number else { return Ok(None); };
        let root = crate::validated_project_state_root_for_session_recovery(source).map_err(|error| error.to_string())?;
        if !self.owns_project_root(&root) { return Err("restore failure belongs to another project".into()); }
        let current = gwt_agent::Session::load(&self.sessions_dir.join(format!("{}.toml", source.id)))
            .map_err(|error| error.to_string())?;
        if serde_json::to_value(&current).map_err(|error| error.to_string())?
            != serde_json::to_value(source).map_err(|error| error.to_string())? { return Ok(None); }
        let prefs = crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
            .map_err(|error| error.to_string())?;
        Ok(prefs.launched_issues.iter().any(|launch| launch.issue_number == issue && launch.window_id == pane_id)
            .then_some((root, issue, gwt_agent::SessionMode::Resume)))
    }

    pub(super) fn monitor_launch_failed(&mut self, pane_id: &str, message: &str) -> Result<(), String> {
        let Some(delivery) = self.monitor_deliveries.get(pane_id).cloned() else {
            if let Some((root, issue, mode)) = self.monitor_restore_failure_target(pane_id)? {
                publish_control(&root, serde_json::json!({"agent_failed": {
                    "issue_number":issue, "window_id":pane_id, "message":message,
                    "failure":super::runtime_events::classify_issue_monitor_failure(message, mode),
                }}))?;
            }
            return Ok(());
        };
        if delivery.completed { return Ok(()); }
        if let Some(handoff) = &delivery.handoff {
            let prefs = crate::issue_monitor_prefs_path_for_repo_path(&delivery.project_root);
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            if delivery.submit_started {
                crate::mark_autonomous_handoff_delivery_ambiguous_from_prefs(&prefs,
                    &handoff.handoff_id, &handoff.session_id, handoff.attempt, message, &now)
                    .map_err(|error| error.to_string())?;
            } else {
                crate::record_autonomous_handoff_delivery_failure_from_prefs(&prefs,
                    &handoff.handoff_id, &handoff.session_id, handoff.attempt, message, &now)
                    .map_err(|error| error.to_string())?;
            }
        }
        publish_control(&delivery.project_root, serde_json::json!({"launch_failed": {
            "issue_number": delivery.issue_number, "delivery_id": delivery.delivery_id,
            "materializer_id": self.monitor_materializer_id, "message": message,
            "failure": super::runtime_events::classify_issue_monitor_failure(message, delivery.session_mode),
        }}))?;
        self.monitor_deliveries.remove(pane_id);
        Ok(())
    }
}

pub(super) struct MonitorPaneClose {
    project_root: PathBuf,
    target: crate::IssueMonitorStopTarget,
}

impl super::owner::ProjectRuntime {
    /// Capture the Monitor generation before releasing the process. The
    /// worker rechecks this same target after teardown; no later lookup may
    /// substitute a newly bound holder at the same pane address.
    pub(super) fn capture_monitor_pane_close(&self, target: &CloseExactRequest) -> Result<Option<MonitorPaneClose>, String> {
        let runtime = self.panes.get(&target.pane_id).ok_or("Monitor close pane is no longer owned")?;
        if runtime.incarnation != target.incarnation || runtime.identity != target.identity ||
            runtime.session.as_ref().map(|session| session.id.as_str()) != target.session_id.as_deref() {
            return Err("Monitor close target changed before capture".into());
        }
        let project_root = self.monitor_deliveries.get(&target.pane_id).map(|delivery| delivery.project_root.clone())
            .or_else(|| runtime.session.as_ref().and_then(|session| session.project_state_root.clone()))
            .unwrap_or_else(|| self.project_root.clone());
        if gwt_core::repo_hash::detect_repo_hash(&project_root).as_ref() != Some(&self.project_key) {
            return Err("Monitor close root belongs to another project".into());
        }
        let prefs = crate::load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&project_root))
            .map_err(|error| error.to_string())?;
        let monitor = crate::IssueMonitorState::with_prefs(crate::IssueMonitorConfig::default(), prefs);
        let Some(issue_number) = monitor.launched_window_issue(&target.pane_id) else { return Ok(None); };
        Ok(Some(MonitorPaneClose { project_root, target: crate::IssueMonitorStopTarget {
            issue_number, claim_id: monitor.live_claim_id(issue_number),
            delivery_id: monitor.pending_launch_delivery_id(issue_number), window_id: Some(target.pane_id.clone()),
        }}))
    }
}

pub(super) fn finalize_monitor_pane_close(captured: MonitorPaneClose) -> Result<(), String> {
    publish_control(&captured.project_root, serde_json::json!({"window_closed": {
        "window_id": captured.target.window_id, "issue_number": captured.target.issue_number,
        "claim_id": captured.target.claim_id, "delivery_id": captured.target.delivery_id,
    }}))
}

pub fn autonomous_handoff_delivery_target_for_session(
    session: &gwt_agent::Session,
    issue_number: u64,
    window_id: &str,
    delivery_id: Option<&str>,
    materializer_id: &str,
) -> Result<crate::autonomous_handoff::AutonomousHandoffDeliveryTarget, String> {
    if session.linked_issue_number != Some(issue_number) {
        return Err(format!(
            "answered handoff target Session {} is not linked to Issue #{issue_number}",
            session.id
        ));
    }
    let native_session_id = session
        .exact_resume_session_id()
        .filter(|identity| !identity.trim().is_empty())
        .ok_or_else(|| {
            format!(
                "answered handoff target Session {} has no exact native identity",
                session.id
            )
        })?;
    let repo_hash = session
        .repo_hash
        .clone()
        .filter(|hash| !hash.is_empty())
        .ok_or_else(|| {
            format!(
                "answered handoff target Session {} has no repository identity",
                session.id
            )
        })?;
    let project_state_root = crate::validated_project_state_root_for_session_recovery(session)
        .map_err(|error| {
            format!(
                "answered handoff target Session {} has invalid Project State identity: {error}",
                session.id
            )
        })?;
    let materializer_pid = std::process::id();
    let materializer_started_at = crate::process::host_process_start_time(materializer_pid)
        .ok_or_else(|| {
            "answered handoff materializer process identity is unavailable".to_string()
        })?;
    Ok(crate::autonomous_handoff::AutonomousHandoffDeliveryTarget {
        gwt_session_id: session.id.clone(),
        native_session_id: native_session_id.to_string(),
        provider: session.agent_id.to_string(),
        issue_number,
        repo_hash,
        project_state_root: project_state_root.to_string_lossy().into_owned(),
        window_id: window_id.to_string(),
        materializer_id: materializer_id.to_string(),
        materializer_pid,
        materializer_started_at,
        delivery_id: delivery_id.map(str::to_string),
    })
}
