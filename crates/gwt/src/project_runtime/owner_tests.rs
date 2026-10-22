//! Authority regressions moved from the GUI to the single project owner.
use super::{
    continuation::*,
    owner::{PendingFreshExecutionLaunch, ProjectRuntime, ProjectRuntimeConfig},
    workspace::{ActiveAgentSession, WorkspaceResumeContext, save_workspace_launch_projection, WorkspaceLaunchProjectionKind},
};
use crate as gwt;
use chrono::Utc;
use gwt_core::{
    repo_hash::detect_repo_hash,
    test_support::{env_lock as env_test_lock, ScopedGwtHome},
};
use std::{
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
};
use tempfile::tempdir;

fn init_repo(repo: &Path) {
    for args in [
        vec!["init", "-q"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.com/example/owner-authority.git",
        ],
    ] {
        assert!(gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap()
            .status
            .success());
    }
}
struct PendingFreshExecutionFixture {
    runtime: ProjectRuntime,
    repo: PathBuf,
    owner: gwt::cli::execution_state::ExecutionOwnerKey,
    window_id: String,
    operation_id: String,
    candidate_session_id: String,
    predecessor_binding: gwt_agent::ExecutionBindingIdentity,
    binding: gwt_agent::SessionExecutionBinding,
    issuer: crate::agent_capability::AgentCapabilityIssuer,
    token: String,
}

fn pending_fresh_execution_fixture(
    temp_root: &Path,
    operation_id: &str,
) -> PendingFreshExecutionFixture {
    pending_fresh_execution_fixture_with_owner_kind(
        temp_root,
        operation_id,
        gwt::cli::execution_state::ExecutionOwnerKind::Issue,
    )
}

fn pending_fresh_execution_fixture_with_owner_kind(
    temp_root: &Path,
    operation_id: &str,
    owner_kind: gwt::cli::execution_state::ExecutionOwnerKind,
) -> PendingFreshExecutionFixture {
    let repo = temp_root.join(format!("repo-{operation_id}"));
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: owner_kind,
        number: 2359,
    };
    let predecessor_session_id = format!("blocked-{operation_id}");
    let candidate_session_id = format!("candidate-{operation_id}");
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        &predecessor_session_id,
        "$gwt-execute #2359",
        false,
    )
    .expect("materialize predecessor");
    assert!(matches!(
        gwt::cli::execution_state::settle(
            &repo,
            &predecessor_session_id,
            gwt::cli::execution_state::ExecutionSettlement::Blocked {
                reason: "legacy terminal blocker".to_string(),
                missing_verification: Some("legacy evidence gap".to_string()),
            },
        )
        .expect("settle Blocked predecessor"),
        gwt::cli::execution_state::SettleResult::Settled(_)
    ));
    gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Unknown,
    )
    .expect("import Blocked predecessor");
    let predecessor_binding = gwt::cli::execution_state::current_execution_binding(&repo, owner)
        .expect("read predecessor binding")
        .expect("predecessor binding");
    let request = gwt::cli::execution_state::SuccessorRequest {
        operation_id: operation_id.to_string(),
        principal_id: "gwt-host-launch".to_string(),
        work_id: None,
        source: gwt::cli::execution_state::FRESH_LINKED_OWNER_LAUNCH_SOURCE.to_string(),
        session_binding_id: format!("binding-{operation_id}"),
        initial_session_id: candidate_session_id.clone(),
        entrypoint: "$gwt-execute #2359".to_string(),
        requested_at: Utc::now(),
    };
    gwt::cli::execution_state::prepare_fresh_linked_owner_launch_successor(&repo, owner, &request)
        .expect("prepare fresh successor");
    let planned =
        gwt::cli::execution_state::prepared_successor_execution_binding(&repo, owner, &request)
            .expect("derive prepared binding");
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: candidate_session_id.clone(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity: planned,
        capability_generation: 1,
    };
    let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
        "http://127.0.0.1:45132/internal/hook-live",
        "ws://127.0.0.1:46242/ws",
        "ws://127.0.0.1:45132/internal/pane-ws",
    );
    let (outbound, _events) = tokio::sync::mpsc::unbounded_channel();
    let (mut runtime, _commands) = ProjectRuntime::initialize(
        ProjectRuntimeConfig {
            project_root: repo.clone(),
            sessions_dir: temp_root.join(".gwt/sessions"),
            profile_config_path: temp_root.join("profiles.toml"),
        },
        issuer.clone(),
        outbound,
    )
    .expect("project owner");
    let window_id = "tab-1::agent-1".to_string();
    let mut candidate =
        gwt_agent::Session::new(&repo, "work/issue-2359", gwt_agent::AgentId::Codex);
    candidate.id = candidate_session_id.clone();
    candidate.project_state_root = Some(repo.clone());
    candidate.linked_issue_number = Some(owner.number);
    candidate
        .set_execution_binding(Some(binding.clone()))
        .expect("bind candidate Session");
    candidate
        .save(&runtime.sessions_dir)
        .expect("save candidate Session");
    let session_identity = gwt_agent::SessionExecutionIdentity::from_session(&candidate)
        .unwrap()
        .unwrap();
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::FreshSuccessor {
            operation_id: operation_id.to_string(),
        },
        &candidate_session_id,
        &repo,
        &repo,
        owner,
        Some(&binding),
        Some(&gwt_agent::AgentId::Codex),
    )
    .expect("persist fresh-launch recovery receipt");
    runtime.active_agent_sessions.insert(
        window_id.clone(),
        ActiveAgentSession {
            window_id: window_id.clone(),
            session_id: candidate_session_id.clone(),
            agent_id: "codex".into(),
            branch_name: "work/issue-2359".into(),
            display_name: "Codex".into(),
            worktree_path: repo.clone(),
            agent_project_root: repo.display().to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            tab_id: String::new(),
        },
    );
    let capability = issuer
        .issue_prepared(&repo, &candidate_session_id, binding.clone())
        .expect("issue Prepared capability");
    let token = capability.token.clone();
    runtime.agent_capability_issuer = Some(issuer.clone());
    runtime
        .agent_capability_tokens
        .insert(window_id.clone(), capability.token);
    runtime.pending_fresh_execution_launches.insert(
        window_id.clone(),
        PendingFreshExecutionLaunch {
            operation_id: operation_id.to_string(),
            project_root: repo.clone(),
            worktree_path: repo.clone(),
            owner,
            request,
            binding: binding.clone(),
            session_identity,
            readiness_nonce: format!("readiness-{operation_id}"),
            predecessor_binding: predecessor_binding.clone(),
            base_branch: Some("origin/develop".to_string()),
            linked_issue_number: Some(owner.number),
            resume_context: None,
            launch_feedback_context: None,
        },
    );
    PendingFreshExecutionFixture {
        runtime,
        repo,
        owner,
        window_id,
        operation_id: operation_id.to_string(),
        candidate_session_id,
        predecessor_binding,
        binding,
        issuer,
        token,
    }
}

fn replace_fresh_candidate_session_incarnation(sessions_dir: &Path, session_id: &str) {
    gwt_agent::update_session(sessions_dir, session_id, |session| {
        let mut replacement = session
            .execution_binding
            .clone()
            .expect("replacement Session binding");
        replacement.capability_generation += 1;
        session
            .set_execution_binding(Some(replacement))
            .map_err(std::io::Error::other)
    })
    .expect("replace candidate Session incarnation before Work commit");
}

fn assert_pending_fresh_execution_was_rolled_back(fixture: &PendingFreshExecutionFixture) {
    assert!(
        !durable_launch_recovery_exists(
            &fixture.runtime.sessions_dir,
            &fixture.candidate_session_id,
        ),
        "an exactly rolled-back launch must remove its durable recovery receipt",
    );
    assert!(!fixture
        .runtime
        .pending_fresh_execution_launches
        .contains_key(&fixture.window_id));
    assert!(!fixture
        .runtime
        .active_agent_sessions
        .contains_key(&fixture.window_id));
    assert!(!fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id))
        .exists());
    assert!(!fixture
        .issuer
        .prepared_token_is_current(&fixture.token, &fixture.binding));
    assert_eq!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, fixture.owner)
            .expect("read current binding"),
        Some(fixture.predecessor_binding.clone()),
    );
    let ledger = gwt::cli::execution_state::load_generation_ledger(&fixture.repo, fixture.owner)
        .expect("read rollback ledger")
        .expect("rollback ledger");
    assert_eq!(ledger.generations.len(), 1);
    assert_eq!(
        gwt::cli::execution_state::continuation_attempt_for_operation(
            &fixture.repo,
            fixture.owner,
            &fixture.operation_id,
        )
        .expect("read rollback attempt")
        .expect("rollback attempt")
        .status,
        gwt::cli::execution_state::ContinuationAttemptStatus::Aborted,
    );
}

#[test]
fn fresh_execution_session_start_preserves_spec_owner_kind_in_work_projection() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture_with_owner_kind(
        temp.path(),
        "fresh-spec-owner",
        gwt::cli::execution_state::ExecutionOwnerKind::Spec,
    );
    let readiness_nonce = fixture
        .runtime
        .pending_fresh_execution_launches
        .get(&fixture.window_id)
        .expect("pending fresh launch")
        .readiness_nonce
        .clone();

    let events = fixture
        .runtime
        .finalize_fresh_execution_launch_session_start(&fixture.window_id, Some(&readiness_nonce));

    assert!(!events.is_empty(), "SPEC launch must complete");
    let work_items = gwt_core::workspace_projection::load_workspace_work_items(&fixture.repo)
        .expect("load SPEC WorkItems")
        .expect("SPEC WorkItems");
    assert!(work_items.work_items.iter().any(|item| {
        item.owner.as_deref() == Some("SPEC-2359")
            && item
                .agents
                .iter()
                .any(|agent| agent.session_id == fixture.candidate_session_id)
    }));
}

#[test]
fn fresh_execution_session_start_overrides_mis_kinded_resume_context_owner() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture_with_owner_kind(
        temp.path(),
        "fresh-mis-kinded-context",
        gwt::cli::execution_state::ExecutionOwnerKind::Spec,
    );
    let pending = fixture
        .runtime
        .pending_fresh_execution_launches
        .get_mut(&fixture.window_id)
        .expect("pending fresh launch");
    pending.resume_context = Some(WorkspaceResumeContext {
        title: Some("Stale launch title".to_string()),
        owner: Some("Issue #2359".to_string()),
        summary: Some("Stale summary".to_string()),
        next_action: None,
    });
    let readiness_nonce = pending.readiness_nonce.clone();

    let events = fixture
        .runtime
        .finalize_fresh_execution_launch_session_start(&fixture.window_id, Some(&readiness_nonce));

    assert!(!events.is_empty(), "SPEC successor must complete");
    let work_items = gwt_core::workspace_projection::load_workspace_work_items(&fixture.repo)
        .expect("load WorkItems")
        .expect("WorkItems");
    let work = work_items
        .work_items
        .iter()
        .find(|item| {
            item.agents
                .iter()
                .any(|agent| agent.session_id == fixture.candidate_session_id)
        })
        .expect("successor Work");
    assert_eq!(
        work.owner.as_deref(),
        Some("SPEC-2359"),
        "canonical execution owner must override the mis-kinded resume context"
    );
    assert_eq!(
        work.title, "Stale launch title",
        "non-owner resume context fields stay presentation-owned"
    );
}

#[test]
fn fresh_execution_session_replacement_before_work_commit_preserves_predecessor_authority() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture =
        pending_fresh_execution_fixture(temp.path(), "fresh-session-replacement-before-commit");
    let sessions_dir = fixture.runtime.sessions_dir.clone();
    let session_id = fixture.candidate_session_id.clone();
    set_fresh_execution_pre_work_commit_hook_for_test(Box::new(move || {
        replace_fresh_candidate_session_incarnation(&sessions_dir, &session_id);
    }));

    let readiness_nonce = fixture
        .runtime
        .pending_fresh_execution_launches
        .get(&fixture.window_id)
        .expect("pending fresh launch")
        .readiness_nonce
        .clone();
    let events = fixture
        .runtime
        .finalize_fresh_execution_launch_session_start(&fixture.window_id, Some(&readiness_nonce));

    assert!(
        events.is_empty(),
        "a replaced Session must not complete the fresh launch"
    );
    assert_eq!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, fixture.owner)
            .expect("read authority after Session replacement"),
        Some(fixture.predecessor_binding.clone()),
        "Session replacement must fence generation and Work publication"
    );
    assert_eq!(
        gwt::cli::execution_state::continuation_attempt_for_operation(
            &fixture.repo,
            fixture.owner,
            &fixture.operation_id,
        )
        .expect("read continuation attempt")
        .expect("continuation attempt")
        .status,
        gwt::cli::execution_state::ContinuationAttemptStatus::Prepared,
    );
}

#[test]
fn fresh_execution_prevalidation_conflict_leaves_work_writable_and_retains_candidate() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-callback-failure");
    fixture
        .runtime
        .pending_fresh_execution_launches
        .get_mut(&fixture.window_id)
        .expect("pending fresh launch")
        .request
        .principal_id = "mismatched-process-local-principal".to_string();
    let readiness_nonce = fixture
        .runtime
        .pending_fresh_execution_launches
        .get(&fixture.window_id)
        .expect("pending fresh launch")
        .readiness_nonce
        .clone();

    let _events = fixture
        .runtime
        .finalize_fresh_execution_launch_session_start(&fixture.window_id, Some(&readiness_nonce));

    let attempt = gwt::cli::execution_state::continuation_attempt_for_operation(
        &fixture.repo,
        fixture.owner,
        &fixture.operation_id,
    )
    .expect("read durable attempt")
    .expect("durable attempt");
    assert_eq!(
        attempt.status,
        gwt::cli::execution_state::ContinuationAttemptStatus::Prepared,
        "the callback refusal must not be misclassified as a durable abort"
    );
    assert!(
        fixture
            .runtime
            .sessions_dir
            .join(format!("{}.toml", fixture.candidate_session_id))
            .exists(),
        "cleanup must retain the candidate Session until Aborted is durably proven"
    );
    assert!(durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));

    let mut unrelated = gwt_core::workspace_projection::WorkEvent::new(
        gwt_core::workspace_projection::WorkEventKind::Start,
        "work-unrelated-after-fresh-callback-failure",
        Utc::now(),
    );
    unrelated.title = Some("Unrelated writer after rejected callback".to_string());
    gwt_core::workspace_projection::record_workspace_work_event(&fixture.repo, unrelated)
        .expect("prevalidation refusal must not create a partial Work transaction");
}

#[test]
fn fresh_execution_spawn_failure_aborts_candidate_and_preserves_blocked_predecessor() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-spawn-operation");

    let result = fixture.runtime.install_prepared_launch(
        &fixture.window_id,
        80,
        24,
        Err("candidate spawn failed".to_string()),
    );

    assert!(result.is_err());
    assert_pending_fresh_execution_was_rolled_back(&fixture);
}

use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tokio::runtime::Runtime as TokioRuntime;

fn run_git(repo: &Path, args: &[&str]) {
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn fresh_execution_continue_resends_ready_and_commits_work() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    // HTTP workers must resolve the same isolated Session and trusted stores.
    let _home_env = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
    let _profile = gwt_core::test_support::ScopedEnvVar::set("USERPROFILE", temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-continue-ready");
    run_git(
        &fixture.repo,
        &["symbolic-ref", "HEAD", "refs/heads/work/issue-2359"],
    );
    let nonce = fixture.runtime.pending_fresh_execution_launches[&fixture.window_id]
        .readiness_nonce
        .clone();
    let tokio = TokioRuntime::new().unwrap();
    let listener = tokio
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let address = listener.local_addr().unwrap();
    let registry = crate::agent_capability::AgentCapabilityRegistry::default();
    fixture.issuer = crate::agent_capability::AgentCapabilityIssuer::new(
        format!("http://{address}/internal/hook-live"),
        format!("ws://{address}/ws"),
        format!("ws://{address}/internal/pane-ws"),
        registry.clone(),
    );
    let recorded_events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink_events = Arc::clone(&recorded_events);
    let state = crate::project_transport::TransportState::new(
        crate::project_transport::ClientHub::default(),
        registry,
        "ready-test".into(),
        Arc::new(move |event| sink_events.lock().unwrap().push(event)),
    );
    let router = crate::project_transport::agent_router(
        state,
        crate::project_transport::AccessLogSink::default(),
    );
    let server = tokio.spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let target = fixture
        .issuer
        .issue_prepared(
            &fixture.repo,
            &fixture.candidate_session_id,
            fixture.binding.clone(),
        )
        .unwrap();
    fixture.token = target.token.clone();
    fixture.runtime.agent_capability_issuer = Some(fixture.issuer.clone());
    fixture
        .runtime
        .agent_capability_tokens
        .insert(fixture.window_id.clone(), target.token.clone());
    let url = reqwest::Url::parse(&target.url)
        .unwrap()
        .join("/internal/execution-continuation")
        .unwrap();
    let request = gwt::AgentExecutionContinuationRequest {
        schema_version: 1,
        operation_id: "continue-ready-request".to_string(),
        readiness_nonce: Some(nonce),
    };
    assert!(!format!("{request:?}").contains(request.readiness_nonce.as_deref().unwrap()));
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    let continue_via_host = |fixture: &mut PendingFreshExecutionFixture| {
        let send = client
            .post(url.clone())
            .bearer_auth(&target.token)
            .json(&request)
            .build()
            .unwrap();
        let request_client = client.clone();
        let response = thread::spawn(move || request_client.execute(send).unwrap());
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let event = {
                let mut events = recorded_events.lock().unwrap();
                events
                    .iter()
                    .position(|event| matches!(event, crate::project_transport::TransportEvent::FreshExecutionReadyResend { .. }))
                    .map(|index| events.remove(index))
            };
            if let Some(crate::project_transport::TransportEvent::FreshExecutionReadyResend {
                grant,
                request,
                reply,
            }) = event
            {
                let (result, _) = fixture
                    .runtime
                    .resend_fresh_execution_ready(&grant, &request);
                reply.send(result).unwrap();
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Host did not dispatch readiness resend"
            );
            thread::sleep(Duration::from_millis(100));
        }
        response.join().unwrap()
    };
    let response = continue_via_host(&mut fixture);
    let status = response.status();
    let body = response.text().unwrap();
    assert!(status.is_success(), "{status}: {body}");
    let receipt: gwt::AgentExecutionContinuationReceipt = serde_json::from_str(&body).unwrap();
    assert_eq!(receipt.operation_id, "continue-ready-request");
    assert_eq!(receipt.execution_binding, fixture.binding.identity);
    assert!(receipt.validated);
    assert!(fixture
        .issuer
        .active_token_is_current(&fixture.token, &fixture.binding));
    assert_eq!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, fixture.owner).unwrap(),
        Some(fixture.binding.identity.clone())
    );
    let ledger = gwt::cli::execution_state::load_generation_ledger(&fixture.repo, fixture.owner)
        .unwrap()
        .unwrap();
    assert_eq!(ledger.generations.len(), 2);
    assert_eq!(
        ledger.generations[0].status,
        gwt::cli::execution_state::ExecutionControlStatus::Blocked
    );
    assert!(!fixture
        .runtime
        .pending_fresh_execution_launches
        .contains_key(&fixture.window_id));
    let update = client
        .post(url.join("/internal/workspace-update").unwrap())
        .bearer_auth(&target.token)
        .json(&gwt::AgentWorkspaceUpdateRequest {
            schema_version: gwt::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
            claimed_session_id: fixture.candidate_session_id.clone(),
            observation: gwt::AgentRuntimeObservation {
                cwd: fixture.repo.display().to_string(),
                git_toplevel: fixture.repo.display().to_string(),
                repo_hash: fixture.binding.repo_hash.clone(),
                branch: "work/issue-2359".to_string(),
            },
            intent: gwt::AgentWorkspaceUpdateIntent {
                current_focus: Some("verify fresh authority".to_string()),
                ..Default::default()
            },
        })
        .send()
        .unwrap();
    let status = update.status();
    let body = update.text().unwrap();
    assert!(
        status.is_success(),
        "workspace.update with the promoted capability: {status}: {body}"
    );
    let replay = continue_via_host(&mut fixture);
    let status = replay.status();
    let body = replay.text().unwrap();
    assert!(
        status.is_success(),
        "ready response-loss replay: {status}: {body}"
    );
    let replay: gwt::AgentExecutionContinuationReceipt = serde_json::from_str(&body).unwrap();
    assert_eq!(replay.generation_id, receipt.generation_id);
    assert_eq!(
        gwt::cli::execution_state::load_generation_ledger(&fixture.repo, fixture.owner)
            .unwrap()
            .unwrap()
            .generations
            .len(),
        2
    );
    server.abort();
}

use super::owner::{PendingContinueWork, PendingContinueWorkExecution};
use crate::project_transport::DispatchTarget;
use crate::{BackendEvent, WindowProcessStatus};
use std::collections::{HashMap, HashSet};

pub(super) fn owner_for_test(
    root: &Path,
    repo: &Path,
    issuer: crate::agent_capability::AgentCapabilityIssuer,
) -> ProjectRuntime {
    let (output, _events) = tokio::sync::mpsc::unbounded_channel();
    ProjectRuntime::initialize(
        ProjectRuntimeConfig {
            project_root: repo.into(),
            sessions_dir: root.join("sessions"),
            profile_config_path: root.join("config.toml"),
        },
        issuer,
        output,
    )
    .unwrap()
    .0
}
struct TestPaneCleanup(Arc<gwt_terminal::PtyHandle>);
impl Drop for TestPaneCleanup {
    fn drop(&mut self) {
        let _ = crate::session_finalizer::kill_and_reap(&self.0, "owner-test");
    }
}
fn install_live_owner_test_pane(
    runtime: &mut ProjectRuntime,
    id: &str,
    session: gwt_agent::Session,
) -> TestPaneCleanup {
    let (command, args) = if cfg!(windows) {
        (
            "cmd",
            vec!["/d".into(), "/c".into(), "set /p owner_test_input=".into()],
        )
    } else {
        ("/bin/cat", Vec::new())
    };
    let pane = gwt_terminal::Pane::new(
        id.into(),
        command.into(),
        args,
        80,
        24,
        HashMap::new(),
        Some(runtime.project_root.clone()),
    )
    .unwrap();
    let pty = pane.shared_pty();
    let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
        .unwrap()
        .unwrap();
    let incarnation = super::owner::next_window_runtime_incarnation();
    let pid = pane.pty().process_id().unwrap();
    gwt_agent::persist_session_running_state_if_execution_identity_matches(
        &runtime.sessions_dir,
        &identity,
        incarnation,
        crate::process::host_process_start_time(std::process::id()).unwrap(),
        pid,
        crate::process::host_process_start_time(pid).unwrap(),
    )
    .unwrap();
    runtime.install_owned_pane(id, incarnation, pane, Some(session), Some(identity));
    TestPaneCleanup(pty)
}

#[test]
fn continue_work_authenticated_session_start_commits_successor_and_work_exactly_once() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    run_git(
        &repo,
        &["symbolic-ref", "HEAD", "refs/heads/work/issue-2359"],
    );

    let predecessor_session_id = "predecessor-session";
    let candidate_session_id = "candidate-session";
    let selected_work_id = "work-selected";
    let operation_id = "continue-op-commit";
    let readiness_nonce = "continue-ready-commit";
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        predecessor_session_id,
        "gwt-execute",
        false,
    )
    .expect("materialize predecessor execution");
    assert!(matches!(
        gwt::cli::execution_state::settle(
            &repo,
            predecessor_session_id,
            gwt::cli::execution_state::ExecutionSettlement::Completed,
        )
        .expect("settle predecessor"),
        gwt::cli::execution_state::SettleResult::Settled(_)
    ));
    let ledger = gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Unknown,
    )
    .expect("import completed predecessor");
    assert_eq!(
        ledger.current_effective_status(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Completed)
    );
    let predecessor_binding = gwt::cli::execution_state::current_execution_binding(&repo, owner)
        .expect("read predecessor binding")
        .expect("predecessor binding");

    let now = chrono::Utc::now();
    let request = gwt::cli::execution_state::SuccessorRequest {
        operation_id: operation_id.to_string(),
        principal_id: "gwt-host-continuation".to_string(),
        work_id: Some(selected_work_id.to_string()),
        source: "continue-work:resume".to_string(),
        session_binding_id: "binding-candidate".to_string(),
        initial_session_id: candidate_session_id.to_string(),
        entrypoint: "gwt-execute".to_string(),
        requested_at: now,
    };
    gwt::cli::execution_state::prepare_successor(&repo, owner, &request)
        .expect("prepare successor");
    let planned_identity =
        gwt::cli::execution_state::prepared_successor_execution_binding(&repo, owner, &request)
            .expect("derive Prepared binding");
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: candidate_session_id.to_string(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity: planned_identity.clone(),
        capability_generation: 1,
    };

    let mut start = gwt_core::workspace_projection::WorkEvent::new(
        gwt_core::workspace_projection::WorkEventKind::Start,
        selected_work_id,
        now,
    );
    start.title = Some("Continue selected Work".to_string());
    start.owner = Some("Issue #2359".to_string());
    start.agent_session_id = Some(predecessor_session_id.to_string());
    start.agent_id = Some("Codex".to_string());
    start.display_name = Some("Codex".to_string());
    start.execution_container = Some(
        gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
            branch: Some("work/issue-2359".to_string()),
            worktree_path: Some(repo.clone()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        },
    );
    gwt_core::workspace_projection::record_workspace_work_event(&repo, start)
        .expect("record selected Work");
    gwt_core::workspace_projection::record_workspace_work_event(
        &repo,
        gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            selected_work_id,
            now + chrono::Duration::seconds(1),
        ),
    )
    .expect("complete selected Work");

    let runtime_root = temp.path().join(".gwt");
    let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
        "http://127.0.0.1:43123/internal/hook-live",
        "ws://127.0.0.1:43124/ws",
        "ws://127.0.0.1:43123/internal/pane-ws",
    );
    let mut runtime = owner_for_test(&runtime_root, &repo, issuer.clone());
    let window_id = "tab-1::agent-1".to_string();
    runtime.active_agent_sessions.insert(
        window_id.clone(),
        ActiveAgentSession {
            window_id: window_id.clone(),
            session_id: candidate_session_id.into(),
            agent_id: "codex".into(),
            branch_name: "work/issue-2359".into(),
            display_name: "Codex".into(),
            worktree_path: repo.clone(),
            agent_project_root: repo.display().to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            tab_id: String::new(),
        },
    );
    let mut candidate_session =
        gwt_agent::Session::new(&repo, "work/issue-2359", gwt_agent::AgentId::Codex);
    candidate_session.id = candidate_session_id.to_string();
    candidate_session.project_state_root = Some(repo.clone());
    candidate_session.linked_issue_number = Some(owner.number);
    candidate_session
        .set_execution_binding(Some(binding.clone()))
        .expect("bind candidate Session");
    candidate_session
        .save(&runtime.sessions_dir)
        .expect("save candidate Session");

    let _pane_cleanup =
        install_live_owner_test_pane(&mut runtime, &window_id, candidate_session.clone());
    let capability = issuer
        .issue_prepared(&repo, candidate_session_id, binding.clone())
        .expect("issue Prepared capability");
    runtime.agent_capability_issuer = Some(issuer.clone());
    runtime
        .agent_capability_tokens
        .insert(window_id.clone(), capability.token.clone());
    runtime.pending_continue_work.insert(
        window_id.clone(),
        PendingContinueWork {
            client_id: "client-1".to_string(),
            operation_id: operation_id.to_string(),
            work_id: selected_work_id.to_string(),
            project_root: repo.clone(),
            worktree_path: repo.clone(),
            owner,
            work_branch: "work/issue-2359".to_string(),
            work_agent_id: gwt_agent::AgentId::Codex,
            work_agent_session_id: Some(predecessor_session_id.to_string()),
            execution: PendingContinueWorkExecution::Successor(request),
            binding: binding.clone(),
            readiness_nonce: readiness_nonce.to_string(),
            outcome: gwt::ContinueWorkOutcomeKind::ContinuedConversation,
            resume_context: WorkspaceResumeContext {
                title: Some("Continue selected Work".to_string()),
                owner: Some("Issue #2359".to_string()),
                summary: None,
                next_action: None,
            },
            predecessor_session_id: predecessor_session_id.to_string(),
            predecessor_binding: predecessor_binding.clone(),
        },
    );
    let committed_pending = runtime
        .pending_continue_work
        .get(&window_id)
        .expect("pending continuation")
        .clone();
    let _retry_focus = runtime.continue_work_events(&super::owner::ContinueRequest {
        project_root: repo.clone(),
        pane_id: window_id.clone(),
        client_id: "client-reconnected".into(),
        operation_id: operation_id.into(),
        work_id: selected_work_id.into(),
        cols: 80,
        rows: 24,
    });
    assert!(
        runtime
            .continue_work_waiters
            .get(operation_id)
            .is_some_and(|waiters| waiters.contains("client-reconnected")),
        "a reconnect retry must subscribe to the exact pending operation"
    );
    assert!(
        gwt::cli::execution_state::prepared_execution_binding_matches(
            &repo,
            owner,
            candidate_session_id,
            &binding.identity,
        )
        .expect("read Prepared authority"),
        "the candidate binding must match the durable Prepared attempt"
    );
    let prepared_probe = gwt::probe_authenticated_prepared_execution_binding(
        &repo,
        candidate_session_id,
        &binding,
        "continue-work-test-host",
        gwt::AgentExecutionBindingProbeRequest {
            schema_version: gwt::AGENT_EXECUTION_BINDING_PROBE_SCHEMA_VERSION,
            operation_id: operation_id.to_string(),
            nonce: "prepared-probe-nonce".to_string(),
        },
    );
    assert!(
        prepared_probe.is_ok(),
        "the Prepared Host probe must succeed before activation: {prepared_probe:?}"
    );

    assert!(
        runtime.continue_work_outcomes.is_empty(),
        "PTY spawn alone must not produce success"
    );
    assert_eq!(
        gwt::cli::execution_state::load_generation_ledger(&repo, owner)
            .expect("read Prepared ledger")
            .expect("Prepared ledger")
            .current_effective_status(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Completed),
        "Prepared launch must leave the predecessor current"
    );

    let events = runtime.finalize_continue_work_session_start(&window_id, Some(readiness_nonce));

    assert!(
        events.iter().any(|event| matches!(
            &event.event,
            BackendEvent::ContinueWorkOutcome {
                operation_id: emitted_operation_id,
                work_id,
                outcome: gwt::ContinueWorkOutcomeKind::ContinuedConversation,
                ..
            } if emitted_operation_id == operation_id && work_id == selected_work_id
        )),
        "authenticated readiness must emit one correlated success; events={events:?}, attempt={:?}",
        gwt::cli::execution_state::continuation_attempt_for_operation(&repo, owner, operation_id)
            .expect("read continuation attempt")
    );
    assert!(events.iter().any(|event| {
        matches!(
            (&event.target, &event.event),
            (
                DispatchTarget::Client(client_id),
                BackendEvent::ContinueWorkOutcome {
                    operation_id: emitted_operation_id,
                    outcome: gwt::ContinueWorkOutcomeKind::ContinuedConversation,
                    ..
                }
            ) if client_id == "client-reconnected" && emitted_operation_id == operation_id
        )
    }));
    assert!(!runtime.pending_continue_work.contains_key(&window_id));
    assert!(issuer.active_token_is_current(&capability.token, &binding));
    assert_eq!(
        gwt::cli::execution_state::current_execution_binding(&repo, owner)
            .expect("read committed binding"),
        Some(planned_identity)
    );
    assert!(
        !gwt::cli::execution_state::current_active_execution_binding_matches(
            &repo,
            owner,
            predecessor_session_id,
            &predecessor_binding,
        )
        .expect("verify predecessor fence"),
        "the predecessor binding must be rejected after activation"
    );
    let projection = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("load Work projection")
        .expect("Work projection");
    let selected = projection
        .work_items
        .iter()
        .find(|item| item.id == selected_work_id)
        .expect("selected Work");
    assert_eq!(
        selected.status_category,
        gwt_core::workspace_projection::WorkspaceStatusCategory::Active
    );
    assert!(selected
        .agents
        .iter()
        .any(|agent| agent.session_id == candidate_session_id));
    assert!(
        runtime
            .finalize_continue_work_session_start(&window_id, Some(readiness_nonce))
            .is_empty(),
        "the consumed readiness receipt must not emit a second success"
    );
    runtime.continue_work_outcomes.remove(operation_id);
    runtime
        .pending_continue_work
        .insert(window_id.clone(), committed_pending.clone());
    runtime.continue_work_waiters.insert(
        operation_id.to_string(),
        HashSet::from(["client-after-response-loss".to_string()]),
    );
    let late_error_events = runtime.launch_error_events_with_continue_work(
        window_id.clone(),
        "late PTY error after committed response loss".to_string(),
        None,
    );
    assert!(
        late_error_events.iter().any(|event| matches!(
            (&event.target, &event.event),
            (
                DispatchTarget::Client(client_id),
                BackendEvent::ContinueWorkOutcome {
                    operation_id: emitted_operation_id,
                    outcome: gwt::ContinueWorkOutcomeKind::ContinuedConversation,
                    retryable: false,
                    ..
                }
            ) if client_id == "client-after-response-loss" && emitted_operation_id == operation_id
        )),
        "an Activated late error must reconcile and fan out durable success: {late_error_events:?}"
    );
    assert!(
        !runtime.pending_continue_work.contains_key(&window_id),
        "post-commit launch errors must discard only the stale process-local receipt",
    );
    assert!(
        !runtime.continue_work_waiters.contains_key(operation_id),
        "the reconciled outcome must consume reconnect waiters exactly once",
    );
    assert!(runtime.active_agent_sessions.contains_key(&window_id));
    assert!(
        !matches!(
            runtime.window_status(&window_id),
            Some(WindowProcessStatus::Error | WindowProcessStatus::Stopped)
        ),
        "durably committed response-loss recovery must not tear down the exact live pane"
    );
    let same_host_retry = runtime.continue_work_events(&super::owner::ContinueRequest {
        project_root: repo.clone(),
        pane_id: window_id.clone(),
        client_id: "client-response-loss".into(),
        operation_id: operation_id.into(),
        work_id: selected_work_id.into(),
        cols: 80,
        rows: 24,
    });
    assert!(same_host_retry.iter().any(|event| matches!(
        &event.event,
        BackendEvent::ContinueWorkOutcome {
            outcome: gwt::ContinueWorkOutcomeKind::ContinuedConversation,
            retryable: false,
            ..
        }
    )));
    assert!(!runtime.continue_work_waiters.contains_key(operation_id));
    assert!(
        !runtime.pending_continue_work.contains_key(&window_id),
        "durable response-loss reconciliation must consume the stale pending receipt"
    );

    runtime.continue_work_outcomes.remove(operation_id);
    runtime
        .pending_continue_work
        .insert(window_id.clone(), committed_pending);
    runtime.continue_work_waiters.insert(
        operation_id.to_string(),
        HashSet::from(["client-error-pane".to_string()]),
    );
    runtime.panes[&window_id]
        .pane
        .lock()
        .unwrap()
        .mark_error("already-dead pane");
    assert!(
        runtime
            .continue_work_launch_failed_events(&window_id, "already-dead pane")
            .is_empty(),
        "a non-live pane must never be reconstructed as strong continuation success"
    );
    assert!(runtime.pending_continue_work.contains_key(&window_id));
    assert!(runtime.continue_work_waiters.contains_key(operation_id));

    let mut restarted_runtime = owner_for_test(&runtime_root, &repo, issuer.clone());
    let retry_events = restarted_runtime.continue_work_events(&super::owner::ContinueRequest {
        project_root: repo.clone(),
        pane_id: window_id.clone(),
        client_id: "client-retry".into(),
        operation_id: operation_id.into(),
        work_id: selected_work_id.into(),
        cols: 80,
        rows: 24,
    });
    assert!(
        retry_events.iter().all(|event| !matches!(
            &event.event,
            BackendEvent::ContinueWorkOutcome {
                outcome: gwt::ContinueWorkOutcomeKind::ContinuedConversation,
                ..
            }
        )),
        "ledger + Work state without a live exact pane must not replay strong success: {retry_events:?}"
    );
    assert!(retry_events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::ContinueWorkOutcome {
            operation_id: emitted_operation_id,
            work_id,
            outcome: gwt::ContinueWorkOutcomeKind::Failed,
            error_code: Some(code),
            retryable: true,
            ..
        } if emitted_operation_id == operation_id
            && work_id == selected_work_id
            && code == "continuation_reconciliation_required"
    )));
    let readback = gwt::cli::execution_state::load_generation_ledger(&repo, owner)
        .expect("load response-loss retry ledger")
        .expect("response-loss retry ledger");
    assert_eq!(readback.generations.len(), 2);
    assert_eq!(
        readback
            .continuation_attempts
            .iter()
            .filter(|attempt| {
                attempt.status == gwt::cli::execution_state::ContinuationAttemptStatus::Activated
            })
            .count(),
        1,
        "response-loss retry must not append another generation or activation"
    );
}

#[test]
fn genesis_receipt_cleanup_failure_discards_published_work_and_active_owner() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo-genesis-receipt-cleanup");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    let session_id = "genesis-receipt-cleanup-failure";
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        session_id,
        "$gwt-execute #2359",
        false,
    )
    .expect("materialize genesis execution");
    gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Live,
    )
    .expect("materialize genesis ledger");
    let identity = gwt::cli::execution_state::current_execution_binding(&repo, owner)
        .expect("read genesis binding")
        .expect("genesis binding");
    let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
        "http://127.0.0.1:45132/internal/hook-live",
        "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws",
    );
    let mut runtime = owner_for_test(temp.path(), &repo, issuer);
    let mut session = gwt_agent::Session::new(&repo, "work/issue-2359", gwt_agent::AgentId::Codex);
    session.id = session_id.to_string();
    session.project_state_root = Some(repo.clone());
    session.linked_issue_number = Some(owner.number);
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: session_id.to_string(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity,
        capability_generation: 1,
    };
    session
        .set_execution_binding(Some(binding.clone()))
        .expect("bind genesis Session");
    session
        .save(&runtime.sessions_dir)
        .expect("save genesis Session");
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::Genesis,
        session_id,
        &repo,
        &repo,
        owner,
        Some(&binding),
        Some(&gwt_agent::AgentId::Codex),
    )
    .expect("persist exact genesis recovery receipt");
    let receipt_path = runtime
        .sessions_dir
        .join("execution-launch-recovery")
        .join(format!("{session_id}.json"));
    fs::remove_file(&receipt_path).expect("remove receipt file");
    fs::create_dir(&receipt_path).expect("create receipt cleanup blocker");
    let window_id = "tab-1::agent-1".to_string();
    runtime.launch_resume_contexts.insert(
        window_id.clone(),
        WorkspaceResumeContext {
            title: Some("Genesis receipt rollback".to_string()),
            owner: Some("Issue #2359".to_string()),
            summary: None,
            next_action: None,
        },
    );
    let (command, args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "ping -n 31 127.0.0.1 >NUL".to_string(),
            ],
        )
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-lc".to_string(), "sleep 30".to_string()],
        )
    };

    let result = runtime.install_prepared_launch(
        &window_id, 80, 24,
        Ok((
            super::launch::ProcessLaunch {
                command,
                args,
                env: HashMap::new(),
                remove_env: Vec::new(),
                cwd: Some(repo.clone()),
                pending_tool_runtime_migration: None,
                resource_policy: None,
            },
            session_id.to_string(),
            "work/issue-2359".to_string(),
            "Codex".to_string(),
            repo.clone(),
            gwt_agent::AgentId::Codex,
            Some(owner.number),
            Some("origin/develop".to_string()),
            gwt_agent::LaunchRuntimeTarget::Host,
            gwt_agent::SessionMode::Normal,
            false,
            super::launch::AgentLaunchRuntimeContext {
                agent_project_root: repo.display().to_string(),
                expected_execution_identity: gwt_agent::SessionExecutionIdentity::from_session(&session).unwrap(),
                active_launch_handshake: None,
            },
        )),
    );

    // The same real PTY path must fail when readiness cannot settle its receipt.
    // Tear down before assertions so a RED leaves no child behind.
    let cleanup = runtime.panes.get(&window_id).map(|pane| pane.pane.lock().unwrap().shared_pty());
    let _cleanup = cleanup.map(TestPaneCleanup);
    assert!(result.is_err(), "receipt cleanup failure must reject launch readiness");
    assert!(!runtime.active_agent_sessions.contains_key(&window_id));
    let projection = gwt_core::workspace_projection::load_workspace_projection(&repo)
        .expect("read compensated Workspace")
        .expect("compensated Workspace projection");
    assert!(projection.latest_agent_for_session(session_id).is_none());
    let work_items = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("read compensated WorkItems")
        .expect("compensated WorkItems projection");
    assert_eq!(work_items.work_items.len(), 1);
    assert!(
        work_items.work_items[0].is_terminal() && work_items.work_items[0].discarded,
        "the published Work must be discarded when readiness cannot commit",
    );
    assert_eq!(
        gwt::cli::execution_state::load_generation_ledger(&repo, owner)
            .expect("read terminal genesis ledger")
            .expect("terminal genesis ledger")
            .current_effective_status(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Blocked),
    );
    assert!(
        receipt_path.is_dir(),
        "the injected cleanup blocker must remain"
    );
    assert!(gwt_agent::Session::load(&runtime.sessions_dir.join(format!("{session_id}.toml"))).is_err(),
        "the exact failed genesis Session must disappear even when durable cleanup remains pending");
}

#[cfg(unix)]
#[test]
fn restored_session_records_owner_validated_source_and_launch_origin() {
    let _guard = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("restore");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
        "http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws");
    let mut runtime = owner_for_test(home.path(), &repo, issuer);
    for (mode, expected_origin, expected_route) in [
        (super::owner::RestoreLaunchMode::Automatic, gwt_agent::SessionLaunchOrigin::AutomaticRestore, gwt_agent::LaunchRoute::Autonomous),
        (super::owner::RestoreLaunchMode::UserRequested, gwt_agent::SessionLaunchOrigin::UserRestart, gwt_agent::LaunchRoute::Manual),
    ] {
        let mut source = gwt_agent::Session::new(&repo, "main", gwt_agent::AgentId::Codex);
        source.project_state_root = Some(repo.clone());
        source.agent_session_id = Some("restore-native-conversation".into());
        source.launch_route = gwt_agent::LaunchRoute::Autonomous;
        source.restore_window_on_startup = true;
        source.save(&runtime.sessions_dir).unwrap();
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex).build();
        config.working_dir = Some(repo.clone());
        config.session_mode = gwt_agent::SessionMode::Resume;
        config.resume_session_id = source.agent_session_id.clone();
        let pane_id = format!("restore-{}", source.id);
        runtime.prepare_restore_launch(&pane_id, &repo, Some(super::owner::RestoreLaunchHint { source_session_id:source.id.clone(), mode }), &mut config).unwrap();
        let mut successor = gwt_agent::Session::new(&repo, "main", gwt_agent::AgentId::Codex);
        successor.project_state_root = Some(repo.clone());
        successor.launch_route = config.launch_route;
        successor.save(&runtime.sessions_dir).unwrap();
        let receipt = runtime.install_prepared_launch(&pane_id, 80, 24, Ok((
            super::launch::ProcessLaunch { command:"/bin/cat".into(), args:Vec::new(), env:HashMap::new(), remove_env:Vec::new(), cwd:Some(repo.clone()), pending_tool_runtime_migration:None, resource_policy:None },
            successor.id.clone(), "main".into(), "Codex".into(), repo.clone(), gwt_agent::AgentId::Codex, None, None,
            gwt_agent::LaunchRuntimeTarget::Host, gwt_agent::SessionMode::Resume, false, repo.display().to_string().into(),
        ))).unwrap();
        let _cleanup = TestPaneCleanup(runtime.panes[&pane_id].pane.lock().unwrap().shared_pty());
        let restored = gwt_agent::Session::load(&runtime.sessions_dir.join(format!("{}.toml", successor.id))).unwrap();
        assert_eq!(restored.restore_source_session_id.as_deref(), Some(source.id.as_str()));
        assert_eq!(restored.launch_origin, expected_origin);
        assert_eq!(restored.launch_route, expected_route);
        let stopped_source = gwt_agent::Session::load(&runtime.sessions_dir.join(format!("{}.toml", source.id))).unwrap();
        assert_eq!(stopped_source.status, gwt_agent::AgentStatus::Stopped);
        assert!(!stopped_source.restore_window_on_startup);
        runtime.close_exact(super::owner::CloseExactRequest { pane_id: receipt.pane_id, incarnation:receipt.incarnation, session_id:receipt.session_id, identity:receipt.identity }).unwrap();
    }
}

use std::collections::BTreeMap;
use std::io::Write as _;
fn replace_current_generation_authority_with_owner(
    worktree: &Path,
    owner: gwt::cli::execution_state::ExecutionOwnerKey,
    session_id: &str,
) {
    let trusted_dir = gwt::cli::trusted_store::trusted_dir_for_worktree(worktree)
        .expect("trusted worktree directory");
    for path in [
        trusted_dir.join("execution-control.json"),
        trusted_dir.join("execution-generation-pointer.json"),
        worktree.join(gwt::cli::execution_state::EXECUTION_CONTROL_STATE_RELATIVE),
        worktree.join(gwt::cli::execution_state::EXECUTION_GENERATION_POINTER_STATE_RELATIVE),
    ] {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("remove superseded authority artifact: {error}"),
        }
    }
    gwt::cli::execution_state::materialize_at_launch(
        worktree,
        owner.kind,
        owner.number,
        session_id,
        &format!("$gwt-execute #{}", owner.number),
        false,
    )
    .expect("materialize superseding owner");
    gwt::cli::execution_state::ensure_generation_ledger(
        worktree,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Live,
    )
    .expect("materialize superseding owner ledger");
}

fn current_generation_authority_artifacts(worktree: &Path) -> Vec<PathBuf> {
    let trusted_dir = gwt::cli::trusted_store::trusted_dir_for_worktree(worktree)
        .expect("trusted worktree directory");
    vec![
        trusted_dir.join("execution-control.json"),
        trusted_dir.join("execution-generation-pointer.json"),
        worktree.join(gwt::cli::execution_state::EXECUTION_CONTROL_STATE_RELATIVE),
        worktree.join(gwt::cli::execution_state::EXECUTION_GENERATION_POINTER_STATE_RELATIVE),
    ]
}

fn exact_continue_authority_artifacts(
    worktree: &Path,
    owner: gwt::cli::execution_state::ExecutionOwnerKey,
) -> Vec<PathBuf> {
    let trusted_dir = gwt::cli::trusted_store::trusted_dir_for_worktree(worktree)
        .expect("trusted worktree directory");
    let mut paths = current_generation_authority_artifacts(worktree);
    paths.push(
        trusted_dir
            .parent()
            .expect("trusted repository directory")
            .join("execution-owners")
            .join(format!("owner-{}", owner.number))
            .join("generation-ledger.json"),
    );
    paths
}

fn snapshot_optional_files(paths: &[PathBuf]) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    paths
        .iter()
        .map(|path| {
            let bytes = match fs::read(path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("read snapshot {}: {error}", path.display()),
            };
            (path.clone(), bytes)
        })
        .collect()
}

fn assert_optional_files_unchanged(snapshot: &[(PathBuf, Option<Vec<u8>>)]) {
    for (path, expected) in snapshot {
        let actual = match fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("read snapshot readback {}: {error}", path.display()),
        };
        assert_eq!(actual, *expected, "unexpected mutation: {}", path.display());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackedWorkEventStoreSnapshot {
    legacy: Option<Vec<u8>>,
    shards: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TrackedWorkspaceWorkStoreSnapshot {
    work_items: Option<Vec<u8>>,
    events: TrackedWorkEventStoreSnapshot,
}

fn tracked_work_event_store_snapshot(repo: &Path) -> TrackedWorkEventStoreSnapshot {
    let legacy = fs::read(gwt_core::paths::gwt_repo_local_work_events_path(repo)).ok();
    let events_dir = gwt_core::paths::gwt_repo_local_work_events_dir(repo);
    let mut shards = BTreeMap::new();
    match fs::read_dir(&events_dir) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.expect("read tracked Work event shard entry");
                let name = entry
                    .file_name()
                    .into_string()
                    .expect("UTF-8 tracked Work event shard name");
                let file_type = entry
                    .file_type()
                    .expect("read tracked Work event shard entry type");
                if file_type.is_file() {
                    shards.insert(
                        name,
                        fs::read(entry.path()).expect("read tracked Work event shard"),
                    );
                } else if file_type.is_dir() {
                    for bucket_entry in
                        fs::read_dir(entry.path()).expect("read Work event shard bucket")
                    {
                        let bucket_entry =
                            bucket_entry.expect("read bucketed Work event shard entry");
                        let bucket_name = bucket_entry
                            .file_name()
                            .into_string()
                            .expect("UTF-8 bucketed Work event shard name");
                        assert!(
                            bucket_entry
                                .file_type()
                                .expect("read bucketed Work event shard entry type")
                                .is_file(),
                            "tracked Work event bucket entries must be files: {}",
                            bucket_entry.path().display()
                        );
                        shards.insert(
                            format!("{name}/{bucket_name}"),
                            fs::read(bucket_entry.path()).expect("read bucketed Work event shard"),
                        );
                    }
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => panic!("read {}: {error}", events_dir.display()),
    }
    TrackedWorkEventStoreSnapshot { legacy, shards }
}

fn tracked_workspace_work_store_snapshot(repo: &Path) -> TrackedWorkspaceWorkStoreSnapshot {
    TrackedWorkspaceWorkStoreSnapshot {
        work_items: fs::read(gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(repo))
            .ok(),
        events: tracked_work_event_store_snapshot(repo),
    }
}

fn assert_tracked_workspace_work_store_unchanged(
    repo: &Path,
    expected: &TrackedWorkspaceWorkStoreSnapshot,
) {
    assert_eq!(
        tracked_workspace_work_store_snapshot(repo),
        *expected,
        "unexpected Work store mutation under {}",
        repo.display(),
    );
}

fn leave_fresh_execution_activated_before_projection_commit(
    fixture: &mut PendingFreshExecutionFixture,
) {
    fixture
        .issuer
        .promote_prepared(&fixture.token, &fixture.binding)
        .expect("promote Prepared capability before simulated commit response loss");
    let transaction = gwt_core::workspace_projection::transact_workspace_state_with_commit(
        &fixture.repo,
        &fixture.operation_id,
        |_projection, _work_items, _| Ok(((), Vec::new())),
        || {
            gwt::cli::execution_state::activate_successor(
                &fixture.repo,
                fixture.owner,
                &fixture
                    .runtime
                    .pending_fresh_execution_launches
                    .get(&fixture.window_id)
                    .expect("pending fresh launch")
                    .request,
            )
            .map_err(gwt_core::error::GwtError::Io)?;
            Err(gwt_core::error::GwtError::Other(
                "simulated response loss after ledger activation".to_string(),
            ))
        },
    );
    assert!(
        transaction.is_err(),
        "response loss must leave reconciliation work"
    );
    let trusted_dir = gwt::cli::trusted_store::trusted_dir_for_worktree(&fixture.repo)
        .expect("trusted worktree directory");
    for path in [
        trusted_dir.join("execution-control.json"),
        trusted_dir.join("execution-generation-pointer.json"),
        fixture
            .repo
            .join(gwt::cli::execution_state::EXECUTION_CONTROL_STATE_RELATIVE),
        fixture
            .repo
            .join(gwt::cli::execution_state::EXECUTION_GENERATION_POINTER_STATE_RELATIVE),
    ] {
        if path.exists() {
            fs::remove_file(&path).expect("remove partial activation projection artifact");
        }
    }
    assert!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, fixture.owner).is_err(),
        "the fixture must expose an Activated ledger with an incomplete projection/pointer"
    );
    assert!(durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));
}

#[cfg(unix)]
#[test]
fn fresh_execution_launch_failure_retains_dangling_session_without_mutation() {
    use std::os::unix::fs::symlink;

    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-dangling-live");
    let candidate_path = fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id));
    fs::remove_file(&candidate_path).expect("remove materialized candidate Session");
    let missing_target = fixture.runtime.sessions_dir.join("missing-live-candidate");
    symlink(&missing_target, &candidate_path).expect("create dangling candidate Session");
    let receipt_path = fixture
        .runtime
        .sessions_dir
        .join("execution-launch-recovery")
        .join(format!("{}.json", fixture.candidate_session_id));
    let receipt_before = fs::read(&receipt_path).expect("read recovery receipt");
    let authority_before = snapshot_optional_files(&exact_continue_authority_artifacts(
        &fixture.repo,
        fixture.owner,
    ));
    let work_before = tracked_workspace_work_store_snapshot(&fixture.repo);

    let _events = fixture
        .runtime
        .fresh_execution_launch_failed_events(&fixture.window_id, "simulated launch failure");

    assert!(fixture
        .runtime
        .pending_fresh_execution_launches
        .contains_key(&fixture.window_id));
    assert!(fs::symlink_metadata(&candidate_path)
        .expect("dangling candidate entry must remain")
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_link(&candidate_path).unwrap(), missing_target);
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
    assert_optional_files_unchanged(&authority_before);
    assert_tracked_workspace_work_store_unchanged(&fixture.repo, &work_before);
    assert_eq!(
        gwt::cli::execution_state::continuation_attempt_for_operation(
            &fixture.repo,
            fixture.owner,
            &fixture.operation_id,
        )
        .expect("read retained attempt")
        .expect("retained attempt")
        .status,
        gwt::cli::execution_state::ContinuationAttemptStatus::Prepared,
    );

    fs::remove_file(&candidate_path).expect("restore true Missing fresh startup state");
    fixture.runtime.reconcile_durable_fresh_execution_launches();
    assert!(!durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));
    assert_eq!(
        gwt::cli::execution_state::continuation_attempt_for_operation(
            &fixture.repo,
            fixture.owner,
            &fixture.operation_id,
        )
        .expect("read aborted attempt")
        .expect("aborted attempt")
        .status,
        gwt::cli::execution_state::ContinuationAttemptStatus::Aborted,
    );
}

#[test]
fn settled_fresh_execution_recovery_removes_only_receipt_without_republishing_authority() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-settled-no-write");
    leave_fresh_execution_activated_before_projection_commit(&mut fixture);
    let events = fixture
        .runtime
        .fresh_execution_launch_failed_events(&fixture.window_id, "settle fixture");
    assert!(!events.is_empty());
    assert!(!durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));
    persist_durable_launch_recovery(
        &fixture.runtime.sessions_dir,
        DurableLaunchRecoveryKind::FreshSuccessor {
            operation_id: fixture.operation_id.clone(),
        },
        &fixture.candidate_session_id,
        &fixture.repo,
        &fixture.repo,
        fixture.owner,
        Some(&fixture.binding),
        Some(&gwt_agent::AgentId::Codex),
    )
    .expect("restore receipt after simulated unlink response loss");
    assert!(matches!(
        gwt::cli::execution_state::settle(
            &fixture.repo,
            &fixture.candidate_session_id,
            gwt::cli::execution_state::ExecutionSettlement::Blocked {
                reason: "post-launch blocker after receipt unlink response loss".to_string(),
                missing_verification: Some("post-launch verification".to_string()),
            },
        )
        .expect("advance the activated generation lifecycle"),
        gwt::cli::execution_state::SettleResult::Settled(_)
    ));
    assert_ne!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, fixture.owner)
            .expect("read lifecycle-advanced binding"),
        Some(fixture.binding.identity.clone()),
        "the fixture must prove receipt cleanup no longer depends on the activation-time ledger head",
    );

    let trusted_dir = gwt::cli::trusted_store::trusted_dir_for_worktree(&fixture.repo)
        .expect("trusted worktree directory");
    let owner_ledger = trusted_dir
        .parent()
        .expect("trusted repository directory")
        .join("execution-owners")
        .join(format!("owner-{}", fixture.owner.number))
        .join("generation-ledger.json");
    let artifact_paths = [
        owner_ledger,
        trusted_dir.join("execution-control.json"),
        trusted_dir.join("execution-generation-pointer.json"),
        fixture
            .repo
            .join(gwt::cli::execution_state::EXECUTION_CONTROL_STATE_RELATIVE),
        fixture
            .repo
            .join(gwt::cli::execution_state::EXECUTION_GENERATION_POINTER_STATE_RELATIVE),
    ];
    let before = artifact_paths
        .iter()
        .map(|path| fs::read(path).expect("read settled authority artifact"))
        .collect::<Vec<_>>();
    let probes = artifact_paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let probe = temp
                .path()
                .join(format!("authority-artifact-{index}.probe"));
            fs::hard_link(path, &probe).expect("link authority artifact identity probe");
            probe
        })
        .collect::<Vec<_>>();

    fixture.runtime.reconcile_durable_fresh_execution_launches();

    assert!(!durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));
    for ((path, expected), probe) in artifact_paths.iter().zip(&before).zip(probes) {
        assert_eq!(
            fs::read(path).expect("read reconciled authority artifact"),
            *expected,
            "settled recovery must leave authority bytes unchanged: {}",
            path.display(),
        );
        let sentinel = b"\nsettled-recovery-same-file\n";
        OpenOptions::new()
            .append(true)
            .open(&probe)
            .expect("open authority identity probe")
            .write_all(sentinel)
            .expect("append authority identity probe");
        assert!(
            fs::read(path)
                .expect("read authority artifact after probe")
                .ends_with(sentinel),
            "settled recovery must not atomically replace authority artifact: {}",
            path.display(),
        );
    }
}

#[test]
fn historical_fresh_receipt_does_not_republish_over_a_different_current_owner() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-owner-superseded");
    leave_fresh_execution_activated_before_projection_commit(&mut fixture);
    let superseding_owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 3327,
    };
    replace_current_generation_authority_with_owner(
        &fixture.repo,
        superseding_owner,
        "superseding-owner-session",
    );
    let artifacts = current_generation_authority_artifacts(&fixture.repo);
    let before = artifacts
        .iter()
        .map(|path| fs::read(path).expect("read superseding authority artifact"))
        .collect::<Vec<_>>();

    fixture.runtime.reconcile_durable_fresh_execution_launches();

    assert!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, superseding_owner)
            .expect("read superseding authority")
            .is_some()
    );
    for (path, expected) in artifacts.iter().zip(before) {
        assert_eq!(
            fs::read(path).expect("read authority after historical cleanup"),
            expected,
            "historical fresh cleanup must not replace the current owner's authority: {}",
            path.display()
        );
    }
    assert!(!durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));
}

#[test]
fn historical_fresh_receipt_waits_for_a_foreign_owner_ledger_first_repair() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-owner-partial");
    leave_fresh_execution_activated_before_projection_commit(&mut fixture);
    let superseding_owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 3327,
    };
    let superseding_session_id = "partial-superseding-owner-session";
    replace_current_generation_authority_with_owner(
        &fixture.repo,
        superseding_owner,
        superseding_session_id,
    );
    assert!(matches!(
        gwt::cli::execution_state::settle(
            &fixture.repo,
            superseding_session_id,
            gwt::cli::execution_state::ExecutionSettlement::Blocked {
                reason: "prepare a foreign-owner successor crash".to_string(),
                missing_verification: Some("foreign owner verification".to_string()),
            },
        )
        .expect("block superseding owner"),
        gwt::cli::execution_state::SettleResult::Settled(_)
    ));
    let artifacts = current_generation_authority_artifacts(&fixture.repo);
    let blocked_authority = artifacts
        .iter()
        .map(|path| fs::read(path).expect("read blocked foreign authority"))
        .collect::<Vec<_>>();
    let foreign_successor = gwt::cli::execution_state::SuccessorRequest {
        operation_id: "foreign-owner-ledger-first-successor".to_string(),
        principal_id: "gwt-host-launch".to_string(),
        work_id: None,
        source: gwt::cli::execution_state::FRESH_LINKED_OWNER_LAUNCH_SOURCE.to_string(),
        session_binding_id: "foreign-owner-ledger-first-binding".to_string(),
        initial_session_id: "foreign-owner-ledger-first-session".to_string(),
        entrypoint: "$gwt-execute #3327".to_string(),
        requested_at: Utc::now(),
    };
    gwt::cli::execution_state::prepare_fresh_linked_owner_launch_successor(
        &fixture.repo,
        superseding_owner,
        &foreign_successor,
    )
    .expect("prepare foreign owner successor");
    gwt::cli::execution_state::activate_successor(
        &fixture.repo,
        superseding_owner,
        &foreign_successor,
    )
    .expect("activate foreign owner successor");
    for (path, old_bytes) in artifacts.iter().zip(&blocked_authority) {
        fs::write(path, old_bytes).expect("restore pre-activation foreign projection/pointer");
    }

    fixture.runtime.reconcile_durable_fresh_execution_launches();

    assert!(durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));
    for (path, expected) in artifacts.iter().zip(&blocked_authority) {
        assert_eq!(
            fs::read(path).expect("read partial foreign authority"),
            *expected,
            "old-owner recovery must retain and not overwrite a partial foreign authority: {}",
            path.display()
        );
    }

    gwt::cli::execution_state::activate_successor(
        &fixture.repo,
        superseding_owner,
        &foreign_successor,
    )
    .expect("repair foreign owner projection/pointer");
    fixture.runtime.reconcile_durable_fresh_execution_launches();
    assert!(!durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));
    assert!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, superseding_owner)
            .expect("read repaired foreign owner")
            .is_some()
    );
}

#[test]
fn startup_fresh_execution_recovery_rejects_same_id_session_replacement() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture =
        pending_fresh_execution_fixture(temp.path(), "fresh-startup-session-replacement");
    leave_fresh_execution_activated_before_projection_commit(&mut fixture);
    fixture.runtime.pending_fresh_execution_launches.clear();
    fixture.runtime.active_agent_sessions.clear();
    fixture.runtime.agent_capability_tokens.clear();
    let workspace_snapshot = snapshot_optional_files(&[
        gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&fixture.repo),
        gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&fixture.repo),
    ]);
    let sessions_dir = fixture.runtime.sessions_dir.clone();
    let session_id = fixture.candidate_session_id.clone();
    set_fresh_execution_pre_work_commit_hook_for_test(Box::new(move || {
        replace_fresh_candidate_session_incarnation(&sessions_dir, &session_id);
    }));

    fixture.runtime.reconcile_durable_fresh_execution_launches();

    assert_optional_files_unchanged(&workspace_snapshot);
    assert!(durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));
}

#[test]
fn startup_fresh_recovery_ignores_unindexed_historical_sessions() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fixture = pending_fresh_execution_fixture(temp.path(), "fresh-unindexed-history");
    clear_durable_launch_recovery(&fixture.runtime.sessions_dir, &fixture.candidate_session_id)
        .expect("remove recovery receipt to model settled historical Session");
    let candidate_path = fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id));
    assert!(candidate_path.exists());
    for index in 0..250 {
        fs::write(
            fixture
                .runtime
                .sessions_dir
                .join(format!("historical-{index}.toml")),
            "not = [valid",
        )
        .expect("write historical Session fixture");
    }

    let mut runtime = fixture.runtime;
    runtime.reconcile_durable_fresh_execution_launches();

    assert!(
        candidate_path.exists(),
        "unindexed Session must not be recovered"
    );
    assert_eq!(
        gwt::cli::execution_state::continuation_attempt_for_operation(
            &fixture.repo,
            fixture.owner,
            &fixture.operation_id,
        )
        .expect("read unindexed attempt")
        .expect("unindexed attempt")
        .status,
        gwt::cli::execution_state::ContinuationAttemptStatus::Prepared,
        "startup recovery must be proportional to pending receipts, not Session history",
    );
}

#[test]
fn startup_aborted_cleanup_retains_same_binding_agent_with_replaced_branch() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fixture =
        pending_fresh_execution_fixture(temp.path(), "fresh-aborted-same-ids-replacement");
    gwt::cli::execution_state::abort_successor(
        &fixture.repo,
        fixture.owner,
        &fixture
            .runtime
            .pending_fresh_execution_launches
            .get(&fixture.window_id)
            .expect("pending fresh launch")
            .request,
        "simulated crash after durable abort",
    )
    .expect("abort fresh candidate");
    gwt_agent::update_session(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
        |session| {
            session.branch = "work/replaced-after-validation".to_string();
            Ok(())
        },
    )
    .expect("persist same-binding and same-Agent replacement Session branch");
    let candidate_path = fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id));
    let replacement_before = fs::read(&candidate_path).expect("read replacement Session");
    let authority_before = snapshot_optional_files(&exact_continue_authority_artifacts(
        &fixture.repo,
        fixture.owner,
    ));
    let work_before = tracked_workspace_work_store_snapshot(&fixture.repo);
    let mut restarted = fixture.runtime;

    restarted.reconcile_durable_fresh_execution_launches();

    assert!(
        candidate_path.exists(),
        "recovery must not delete a replacement Session using a binding read from that replacement",
    );
    assert!(durable_launch_recovery_exists(
        &restarted.sessions_dir,
        &fixture.candidate_session_id,
    ));
    assert_eq!(
        fs::read(&candidate_path).expect("read retained replacement Session"),
        replacement_before,
    );
    assert_optional_files_unchanged(&authority_before);
    assert_tracked_workspace_work_store_unchanged(&fixture.repo, &work_before);
}

#[cfg(unix)]
#[test]
fn startup_retains_dangling_fresh_session_without_mutation() {
    use std::os::unix::fs::symlink;

    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-dangling-startup");
    let candidate_path = fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id));
    fs::remove_file(&candidate_path).expect("remove materialized candidate Session");
    let missing_target = fixture
        .runtime
        .sessions_dir
        .join("missing-startup-candidate");
    symlink(&missing_target, &candidate_path).expect("create dangling startup Session");
    let receipt_path = fixture
        .runtime
        .sessions_dir
        .join("execution-launch-recovery")
        .join(format!("{}.json", fixture.candidate_session_id));
    let receipt_before = fs::read(&receipt_path).expect("read recovery receipt");
    let authority_before = snapshot_optional_files(&exact_continue_authority_artifacts(
        &fixture.repo,
        fixture.owner,
    ));
    let work_before = tracked_workspace_work_store_snapshot(&fixture.repo);

    fixture.runtime.reconcile_durable_fresh_execution_launches();

    assert!(fs::symlink_metadata(&candidate_path)
        .expect("dangling startup Session must remain")
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_link(&candidate_path).unwrap(), missing_target);
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
    assert_optional_files_unchanged(&authority_before);
    assert_tracked_workspace_work_store_unchanged(&fixture.repo, &work_before);
    assert_eq!(
        gwt::cli::execution_state::continuation_attempt_for_operation(
            &fixture.repo,
            fixture.owner,
            &fixture.operation_id,
        )
        .expect("read retained attempt")
        .expect("retained attempt")
        .status,
        gwt::cli::execution_state::ContinuationAttemptStatus::Prepared,
    );
}

#[test]
fn startup_fresh_missing_cleanup_rechecks_same_id_materialization_before_mutation() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-missing-race");
    let candidate_path = fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id));
    fs::remove_file(&candidate_path).expect("observe missing startup candidate Session");
    let authority_before = snapshot_optional_files(&exact_continue_authority_artifacts(
        &fixture.repo,
        fixture.owner,
    ));
    let work_before = tracked_workspace_work_store_snapshot(&fixture.repo);
    let sessions_dir = fixture.runtime.sessions_dir.clone();
    let repo = fixture.repo.clone();
    let expected_session_id = fixture.candidate_session_id.clone();
    set_missing_session_cleanup_hook_for_test(Box::new(move |session_id| {
        assert_eq!(session_id, expected_session_id);
        let mut replacement =
            gwt_agent::Session::new(&repo, "work/replacement", gwt_agent::AgentId::Codex);
        replacement.id = session_id.to_string();
        replacement
            .save(&sessions_dir)
            .expect("materialize same-id Session after startup Missing observation");
    }));

    fixture.runtime.reconcile_durable_fresh_execution_launches();

    assert!(
        candidate_path.exists(),
        "replacement Session must be retained"
    );
    assert!(durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));
    assert_optional_files_unchanged(&authority_before);
    assert_tracked_workspace_work_store_unchanged(&fixture.repo, &work_before);
    assert_eq!(
        gwt::cli::execution_state::continuation_attempt_for_operation(
            &fixture.repo,
            fixture.owner,
            &fixture.operation_id,
        )
        .expect("read retained attempt")
        .expect("retained attempt")
        .status,
        gwt::cli::execution_state::ContinuationAttemptStatus::Prepared,
    );
}

#[test]
fn startup_retains_fresh_recovery_receipt_with_blank_operation_id() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fixture = pending_fresh_execution_fixture(temp.path(), "fresh-blank-receipt-op");
    let receipt_path = fixture
        .runtime
        .sessions_dir
        .join("execution-launch-recovery")
        .join(format!("{}.json", fixture.candidate_session_id));
    let mut receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt_path).expect("read launch recovery receipt"))
            .expect("parse launch recovery receipt");
    receipt["kind"]["fresh_successor"]["operation_id"] =
        serde_json::Value::String("   ".to_string());
    fs::write(
        &receipt_path,
        serde_json::to_vec_pretty(&receipt).expect("serialize malformed receipt"),
    )
    .expect("persist malformed receipt");
    let candidate_path = fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id));
    let mut restarted = fixture.runtime;

    restarted.reconcile_durable_fresh_execution_launches();

    assert!(
        receipt_path.exists(),
        "invalid receipt must be retained for explicit repair instead of being mistaken for settled state",
    );
    assert!(candidate_path.exists());
}

#[test]
fn startup_retains_schema_v2_recovery_receipt_without_full_session_identity() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-schema-v2-receipt");
    let receipt_path = fixture
        .runtime
        .sessions_dir
        .join("execution-launch-recovery")
        .join(format!("{}.json", fixture.candidate_session_id));
    let mut receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt_path).expect("read recovery receipt"))
            .expect("parse recovery receipt");
    receipt["schema_version"] = serde_json::Value::from(2);
    receipt
        .as_object_mut()
        .expect("receipt object")
        .remove("expected_session_identity");
    let receipt_before = serde_json::to_vec_pretty(&receipt).expect("serialize v2 receipt");
    fs::write(&receipt_path, &receipt_before).expect("persist v2 receipt");
    let candidate_path = fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id));
    let candidate_before = fs::read(&candidate_path).expect("read candidate Session");
    let authority_before = snapshot_optional_files(&exact_continue_authority_artifacts(
        &fixture.repo,
        fixture.owner,
    ));
    let work_before = tracked_workspace_work_store_snapshot(&fixture.repo);

    fixture.runtime.reconcile_durable_fresh_execution_launches();

    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
    assert_eq!(fs::read(&candidate_path).unwrap(), candidate_before);
    assert_optional_files_unchanged(&authority_before);
    assert_tracked_workspace_work_store_unchanged(&fixture.repo, &work_before);
}

#[test]
fn startup_retains_bound_fresh_receipt_when_owner_ledger_is_missing() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-missing-ledger");
    let candidate_path = fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id));
    fs::remove_file(&candidate_path).expect("remove candidate Session");
    let trusted_dir = gwt::cli::trusted_store::trusted_dir_for_worktree(&fixture.repo)
        .expect("trusted worktree directory");
    let ledger_path = trusted_dir
        .parent()
        .expect("trusted repository directory")
        .join("execution-owners")
        .join(format!("owner-{}", fixture.owner.number))
        .join("generation-ledger.json");
    fs::remove_file(&ledger_path).expect("remove owner ledger");

    fixture.runtime.reconcile_durable_fresh_execution_launches();

    assert!(durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id,
    ));
}

#[test]
fn startup_retains_missing_session_fresh_receipt_after_binding_identity_mismatch() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture =
        pending_fresh_execution_fixture(temp.path(), "fresh-receipt-binding-mismatch");
    let candidate_path = fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id));
    fs::remove_file(&candidate_path).expect("remove candidate Session");
    let receipt_path = fixture
        .runtime
        .sessions_dir
        .join("execution-launch-recovery")
        .join(format!("{}.json", fixture.candidate_session_id));
    let mut receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt_path).expect("read recovery receipt"))
            .expect("parse recovery receipt");
    receipt["expected_binding"]["identity"]["ledger_head_hash"] =
        serde_json::Value::String("mismatched-ledger-head".to_string());
    fs::write(
        &receipt_path,
        serde_json::to_vec_pretty(&receipt).expect("serialize mismatched recovery receipt"),
    )
    .expect("persist mismatched recovery receipt");

    fixture.runtime.reconcile_durable_fresh_execution_launches();

    assert!(receipt_path.exists());
    assert_eq!(
        gwt::cli::execution_state::continuation_attempt_for_operation(
            &fixture.repo,
            fixture.owner,
            &fixture.operation_id,
        )
        .expect("read retained attempt")
        .expect("retained attempt")
        .status,
        gwt::cli::execution_state::ContinuationAttemptStatus::Prepared,
        "a mismatched recovery binding must not authorize aborting the candidate",
    );
}

#[test]
fn startup_retains_aborted_cleanup_after_io_failure_and_retries_successfully() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let fixture = pending_fresh_execution_fixture(temp.path(), "fresh-aborted-io-retry");
    gwt::cli::execution_state::abort_successor(
        &fixture.repo,
        fixture.owner,
        &fixture
            .runtime
            .pending_fresh_execution_launches
            .get(&fixture.window_id)
            .expect("pending fresh launch")
            .request,
        "simulated crash after durable abort",
    )
    .expect("abort fresh candidate");
    let candidate_path = fixture
        .runtime
        .sessions_dir
        .join(format!("{}.toml", fixture.candidate_session_id));
    let removal_blocker = fixture
        .runtime
        .sessions_dir
        .join("runtime")
        .join("424242")
        .join(format!("{}.json", fixture.candidate_session_id));
    fs::create_dir_all(&removal_blocker)
        .expect("create directory-shaped runtime sidecar removal blocker");
    let runtime_root = temp.path().join(".gwt");
    drop(fixture.runtime);
    let mut restarted = owner_for_test(&runtime_root, &fixture.repo, fixture.issuer.clone());

    restarted.reconcile_durable_fresh_execution_launches();

    assert!(
        candidate_path.exists(),
        "cleanup I/O failure must retain the Session as durable retry evidence",
    );
    assert!(durable_launch_recovery_exists(
        &restarted.sessions_dir,
        &fixture.candidate_session_id,
    ));
    fs::remove_dir(&removal_blocker).expect("clear cleanup I/O blocker");

    restarted.reconcile_durable_fresh_execution_launches();

    assert!(
        !candidate_path.exists(),
        "a later startup reconciliation must finish cleanup after the I/O blocker clears",
    );
    assert!(!durable_launch_recovery_exists(
        &restarted.sessions_dir,
        &fixture.candidate_session_id,
    ));
    assert_eq!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, fixture.owner)
            .expect("read preserved predecessor after retry"),
        Some(fixture.predecessor_binding),
    );
}

#[cfg(unix)]
#[test]
fn owner_work_close_blocks_live_agent_then_records_terminal_without_removing_worktree() {
    let _guard = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("work-close");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
        "http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws");
    let mut runtime = owner_for_test(temp.path(), &repo, issuer);
    let mut session = gwt_agent::Session::new(&repo, "main", gwt_agent::AgentId::Codex);
    session.project_state_root = Some(repo.clone());
    session.save(&runtime.sessions_dir).unwrap();
    let receipt = runtime.install_prepared_launch("another-gui::agent", 80, 24, Ok((
        super::launch::ProcessLaunch { command:"/bin/cat".into(), args:Vec::new(), env:HashMap::new(), remove_env:Vec::new(), cwd:Some(repo.clone()), pending_tool_runtime_migration:None, resource_policy:None },
        session.id.clone(), "main".into(), "Codex".into(), repo.clone(), gwt_agent::AgentId::Codex, None, None,
        gwt_agent::LaunchRuntimeTarget::Host, gwt_agent::SessionMode::Normal, false, repo.display().to_string().into(),
    ))).unwrap();
    let _cleanup = TestPaneCleanup(runtime.panes[&receipt.pane_id].pane.lock().unwrap().shared_pty());
    let work_id = format!("work-session-{}", session.id);
    let mut projection = gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
    let mut summary = super::workspace::active_agent_summary_from_session(&runtime.active_agent_sessions[&receipt.pane_id], Utc::now());
    summary.workspace_id = Some(work_id.clone());
    projection.agents.push(summary);
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection).unwrap();
    let request = super::owner::WorkCloseRequest { project_root:repo.clone(), work_id:work_id.clone(), close_kind:"done".into() };
    assert!(runtime.close_work(request.clone()).is_err(), "the owner must see a pane launched by another GUI");
    assert!(!gwt_core::workspace_projection::load_or_synthesize_workspace_work_items(&repo).unwrap().work_items.iter().any(|work| work.id == work_id && work.is_terminal()));
    runtime.close_exact(super::owner::CloseExactRequest { pane_id:receipt.pane_id, incarnation:receipt.incarnation, session_id:receipt.session_id, identity:receipt.identity }).unwrap();
    runtime.close_work(request.clone()).expect("a stopped Work can be closed by the owner");
    runtime.close_work(request).expect("terminal close is idempotent");
    let works = gwt_core::workspace_projection::load_or_synthesize_workspace_work_items(&repo).unwrap();
    let work = works.work_items.iter().find(|work| work.id == work_id).unwrap();
    assert_eq!(work.status_category, gwt_core::workspace_projection::WorkspaceStatusCategory::Done);
    assert!(!work.discarded);
    assert!(repo.join(".git").exists(), "Work close must retain the worktree and branch");
}
#[test]
fn startup_genesis_receipt_imports_flat_authority_and_terminalizes_crash_window() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    let session_id = "genesis-flat-crash-window";
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        session_id,
        "$gwt-execute #2359",
        false,
    )
    .expect("materialize flat genesis authority");
    assert!(
        gwt::cli::execution_state::load_generation_ledger(&repo, owner)
            .expect("read absent genesis ledger")
            .is_none()
    );
    let mut runtime = owner_for_test(temp.path(), &repo, crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws"));
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::Genesis,
        session_id,
        &repo,
        &repo,
        owner,
        None,
        None,
    )
    .expect("persist genesis crash receipt");

    runtime.reconcile_durable_fresh_execution_launches();

    let ledger = gwt::cli::execution_state::load_generation_ledger(&repo, owner)
        .expect("read recovered genesis ledger")
        .expect("recovered genesis ledger");
    assert_eq!(
        ledger.current_effective_status(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Blocked),
    );
    assert!(!durable_launch_recovery_exists(
        &runtime.sessions_dir,
        session_id,
    ));
}

#[cfg(unix)]
#[test]
fn startup_genesis_recovery_retains_dangling_session_entry_without_mutation() {
    use std::os::unix::fs::symlink;

    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo-genesis-dangling-session");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    let session_id = "genesis-dangling-session";
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        session_id,
        "$gwt-execute #2359",
        false,
    )
    .expect("materialize genesis execution");
    gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Live,
    )
    .expect("materialize genesis ledger");
    let identity = gwt::cli::execution_state::current_execution_binding(&repo, owner)
        .expect("read genesis binding")
        .expect("genesis binding");
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: session_id.to_string(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity,
        capability_generation: 1,
    };
    let mut runtime = owner_for_test(temp.path(), &repo, crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws"));
    let mut session = gwt_agent::Session::new(&repo, "work/issue-2359", gwt_agent::AgentId::Codex);
    session.id = session_id.to_string();
    session.project_state_root = Some(repo.clone());
    session.linked_issue_number = Some(owner.number);
    session
        .set_execution_binding(Some(binding.clone()))
        .expect("bind genesis Session");
    session
        .save(&runtime.sessions_dir)
        .expect("save genesis Session");
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::Genesis,
        session_id,
        &repo,
        &repo,
        owner,
        Some(&binding),
        Some(&gwt_agent::AgentId::Codex),
    )
    .expect("persist genesis receipt");
    let session_path = runtime.sessions_dir.join(format!("{session_id}.toml"));
    fs::remove_file(&session_path).expect("remove Session before dangling entry");
    let dangling_target = runtime.sessions_dir.join("missing-session-target");
    symlink(&dangling_target, &session_path).expect("create dangling Session entry");
    let receipt_path = runtime
        .sessions_dir
        .join("execution-launch-recovery")
        .join(format!("{session_id}.json"));
    let receipt_before = fs::read(&receipt_path).expect("read recovery receipt");
    let authority_before =
        snapshot_optional_files(&exact_continue_authority_artifacts(&repo, owner));
    let work_before = tracked_workspace_work_store_snapshot(&repo);

    runtime.reconcile_durable_fresh_execution_launches();

    assert!(fs::symlink_metadata(&session_path)
        .expect("dangling Session entry must remain")
        .file_type()
        .is_symlink(),);
    assert_eq!(fs::read_link(&session_path).unwrap(), dangling_target);
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
    assert_optional_files_unchanged(&authority_before);
    assert_tracked_workspace_work_store_unchanged(&repo, &work_before);

    fs::remove_file(&session_path).expect("restore genuinely missing genesis Session");
    let sessions_dir = runtime.sessions_dir.clone();
    let replacement_repo = repo.clone();
    set_missing_session_cleanup_hook_for_test(Box::new(move |observed_session_id| {
        assert_eq!(observed_session_id, session_id);
        let mut replacement = gwt_agent::Session::new(
            &replacement_repo,
            "work/replacement",
            gwt_agent::AgentId::Codex,
        );
        replacement.id = observed_session_id.to_string();
        replacement
            .save(&sessions_dir)
            .expect("materialize same-id genesis Session after Missing observation");
    }));

    runtime.reconcile_durable_fresh_execution_launches();

    assert!(
        session_path.exists(),
        "replacement genesis Session must remain"
    );
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
    assert_optional_files_unchanged(&authority_before);
    assert_tracked_workspace_work_store_unchanged(&repo, &work_before);

    fs::remove_file(&session_path).expect("restore true Missing genesis state");
    runtime.reconcile_durable_fresh_execution_launches();
    assert_eq!(
        gwt::cli::execution_state::load_generation_ledger(&repo, owner)
            .expect("read terminalized genesis ledger")
            .expect("terminalized genesis ledger")
            .current_effective_status(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Blocked),
    );
    assert!(!durable_launch_recovery_exists(
        &runtime.sessions_dir,
        session_id,
    ));
}

#[test]
fn startup_repairs_ledger_first_genesis_terminalization_before_cleanup() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo-genesis-ledger-first-restart");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    let session_id = "genesis-ledger-first-restart";
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        session_id,
        "$gwt-execute #2359",
        false,
    )
    .expect("materialize genesis execution");
    gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Live,
    )
    .expect("materialize genesis ledger");
    let identity = gwt::cli::execution_state::current_execution_binding(&repo, owner)
        .expect("read genesis binding")
        .expect("genesis binding");
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: session_id.to_string(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity,
        capability_generation: 1,
    };
    let mut runtime = owner_for_test(temp.path(), &repo, crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws"));
    let mut session = gwt_agent::Session::new(&repo, "work/issue-2359", gwt_agent::AgentId::Codex);
    session.id = session_id.to_string();
    session.project_state_root = Some(repo.clone());
    session.linked_issue_number = Some(owner.number);
    session
        .set_execution_binding(Some(binding.clone()))
        .expect("bind genesis Session");
    session
        .save(&runtime.sessions_dir)
        .expect("save genesis Session");
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::Genesis,
        session_id,
        &repo,
        &repo,
        owner,
        Some(&binding),
        Some(&gwt_agent::AgentId::Codex),
    )
    .expect("persist genesis receipt");
    let session_path = runtime.sessions_dir.join(format!("{session_id}.toml"));
    let mut replacement = session.clone();
    replacement.agent_id = gwt_agent::AgentId::Custom("review-bot".to_string());
    replacement
        .save(&runtime.sessions_dir)
        .expect("replace genesis Session Agent");
    let replacement_before = fs::read(&session_path).expect("read replacement Session");
    let authority_before =
        snapshot_optional_files(&exact_continue_authority_artifacts(&repo, owner));
    let work_before = tracked_workspace_work_store_snapshot(&repo);

    runtime.reconcile_durable_fresh_execution_launches();

    assert_eq!(
        fs::read(&session_path).expect("read retained replacement Session"),
        replacement_before,
    );
    assert!(durable_launch_recovery_exists(
        &runtime.sessions_dir,
        session_id,
    ));
    assert_optional_files_unchanged(&authority_before);
    assert_tracked_workspace_work_store_unchanged(&repo, &work_before);
    session
        .save(&runtime.sessions_dir)
        .expect("restore exact genesis Session");
    gwt::cli::execution_state::block_uncommitted_genesis_launch(
        &repo,
        owner,
        session_id,
        &binding.identity,
        "simulated launch failure",
    )
    .expect("commit terminal ledger event");
    let trusted_dir = gwt::cli::trusted_store::trusted_dir_for_worktree(&repo)
        .expect("trusted worktree directory");
    fs::remove_file(trusted_dir.join("execution-control.json"))
        .expect("remove committed projection");
    fs::remove_file(trusted_dir.join("execution-generation-pointer.json"))
        .expect("remove committed pointer");
    assert!(
        gwt::cli::execution_state::load_generation_ledger(&repo, owner).is_err(),
        "fixture must reproduce the ledger-first unreadable strict view",
    );

    runtime.reconcile_durable_fresh_execution_launches();

    assert_eq!(
        gwt::cli::execution_state::load_generation_ledger(&repo, owner)
            .expect("read repaired authority")
            .expect("repaired ledger")
            .current_effective_status(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Blocked),
    );
    assert!(!runtime
        .sessions_dir
        .join(format!("{session_id}.toml"))
        .exists());
    assert!(!durable_launch_recovery_exists(
        &runtime.sessions_dir,
        session_id,
    ));
}

#[test]
fn historical_genesis_receipt_does_not_terminalize_a_different_current_owner() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo-genesis-owner-superseded");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let old_owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    let session_id = "superseded-genesis-session";
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        old_owner.kind,
        old_owner.number,
        session_id,
        "$gwt-execute #2359",
        false,
    )
    .expect("materialize old genesis");
    gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        old_owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Live,
    )
    .expect("materialize old genesis ledger");
    let identity = gwt::cli::execution_state::current_execution_binding(&repo, old_owner)
        .expect("read old genesis binding")
        .expect("old genesis binding");
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: session_id.to_string(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: old_owner.kind.as_str().to_string(),
        owner_number: old_owner.number,
        identity,
        capability_generation: 1,
    };
    let mut runtime = owner_for_test(temp.path(), &repo, crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws"));
    let mut session = gwt_agent::Session::new(&repo, "work/issue-2359", gwt_agent::AgentId::Codex);
    session.id = session_id.to_string();
    session.project_state_root = Some(repo.clone());
    session.linked_issue_number = Some(old_owner.number);
    session
        .set_execution_binding(Some(binding.clone()))
        .expect("bind old genesis Session");
    session
        .save(&runtime.sessions_dir)
        .expect("save old genesis Session");
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::Genesis,
        session_id,
        &repo,
        &repo,
        old_owner,
        Some(&binding),
        Some(&gwt_agent::AgentId::Codex),
    )
    .expect("persist old genesis receipt");
    let mut old_agent = ActiveAgentSession {
        window_id: "window-old-owner".into(), session_id: "session-1".into(),
        agent_id: "codex".into(), branch_name: "feature/test".into(), display_name: "Codex".into(),
        worktree_path: repo.clone(), agent_project_root: repo.display().to_string(),
        runtime_target: gwt_agent::LaunchRuntimeTarget::Host, tab_id: "tab-old-owner".into(),
    };
    old_agent.session_id = session_id.to_string();
    old_agent.branch_name = "work/issue-2359".to_string();
    old_agent.worktree_path = repo.clone();
    old_agent.agent_project_root = repo.display().to_string();
    let old_work_context = WorkspaceResumeContext {
        title: Some("Superseded genesis Work".to_string()),
        owner: Some("Issue #2359".to_string()),
        summary: Some("Must be discarded without touching the new owner".to_string()),
        next_action: Some("Recover exact old launch".to_string()),
    };
    save_workspace_launch_projection(
        &repo,
        &old_agent,
        Some("develop"),
        Some(old_owner.number),
        None,
        Some(&old_work_context),
        WorkspaceLaunchProjectionKind::StartWork,
        &HashSet::from([session_id.to_string()]),
    )
    .expect("publish old genesis Work");
    let old_work_id = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("read old WorkItems")
        .expect("old WorkItems")
        .work_items
        .into_iter()
        .find(|item| {
            item.events
                .iter()
                .any(|event| event.agent_session_id.as_deref() == Some(session_id))
        })
        .expect("old genesis Work")
        .id;
    let unrelated_work_id = "unrelated-work-after-owner-change";
    let mut unrelated = gwt_core::workspace_projection::WorkEvent::new(
        gwt_core::workspace_projection::WorkEventKind::Start,
        unrelated_work_id,
        Utc::now(),
    );
    unrelated.title = Some("Unrelated current owner Work".to_string());
    unrelated.agent_session_id = Some("superseding-genesis-owner-session".to_string());
    gwt_core::workspace_projection::record_workspace_work_event(&repo, unrelated)
        .expect("publish unrelated Work");
    let superseding_owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 3327,
    };
    replace_current_generation_authority_with_owner(
        &repo,
        superseding_owner,
        "superseding-genesis-owner-session",
    );
    let artifacts = current_generation_authority_artifacts(&repo);
    assert!(matches!(
        gwt::cli::execution_state::settle(
            &repo,
            "superseding-genesis-owner-session",
            gwt::cli::execution_state::ExecutionSettlement::Blocked {
                reason: "prepare partial foreign genesis-owner successor".to_string(),
                missing_verification: Some("foreign genesis verification".to_string()),
            },
        )
        .expect("block foreign genesis owner"),
        gwt::cli::execution_state::SettleResult::Settled(_)
    ));
    let blocked_authority = artifacts
        .iter()
        .map(|path| fs::read(path).expect("read blocked foreign genesis authority"))
        .collect::<Vec<_>>();
    let foreign_successor = gwt::cli::execution_state::SuccessorRequest {
        operation_id: "foreign-genesis-owner-ledger-first-successor".to_string(),
        principal_id: "gwt-host-launch".to_string(),
        work_id: None,
        source: gwt::cli::execution_state::FRESH_LINKED_OWNER_LAUNCH_SOURCE.to_string(),
        session_binding_id: "foreign-genesis-owner-ledger-first-binding".to_string(),
        initial_session_id: "foreign-genesis-owner-ledger-first-session".to_string(),
        entrypoint: "$gwt-execute #3327".to_string(),
        requested_at: Utc::now(),
    };
    gwt::cli::execution_state::prepare_fresh_linked_owner_launch_successor(
        &repo,
        superseding_owner,
        &foreign_successor,
    )
    .expect("prepare foreign genesis-owner successor");
    gwt::cli::execution_state::activate_successor(&repo, superseding_owner, &foreign_successor)
        .expect("activate foreign genesis-owner successor");
    for (path, old_bytes) in artifacts.iter().zip(&blocked_authority) {
        fs::write(path, old_bytes).expect("restore partial foreign genesis authority");
    }

    runtime.reconcile_durable_fresh_execution_launches();

    assert!(durable_launch_recovery_exists(
        &runtime.sessions_dir,
        session_id
    ));
    assert!(runtime
        .sessions_dir
        .join(format!("{session_id}.toml"))
        .exists());
    for (path, expected) in artifacts.iter().zip(&blocked_authority) {
        assert_eq!(
            fs::read(path).expect("read partial foreign genesis authority"),
            *expected,
            "old genesis recovery must not overwrite a partial foreign authority: {}",
            path.display()
        );
    }
    let pending_work_items = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("read WorkItems while foreign authority is partial")
        .expect("WorkItems while foreign authority is partial");
    assert!(
        pending_work_items
            .work_items
            .iter()
            .find(|item| item.id == old_work_id)
            .is_some_and(|item| !item.discarded),
        "cleanup must wait until the different owner's authority is recoverably valid"
    );

    gwt::cli::execution_state::activate_successor(&repo, superseding_owner, &foreign_successor)
        .expect("repair foreign genesis-owner projection/pointer");
    let before = artifacts
        .iter()
        .map(|path| fs::read(path).expect("read repaired superseding genesis artifact"))
        .collect::<Vec<_>>();
    runtime.reconcile_durable_fresh_execution_launches();

    assert!(
        gwt::cli::execution_state::current_execution_binding(&repo, superseding_owner)
            .expect("read superseding genesis authority")
            .is_some()
    );
    for (path, expected) in artifacts.iter().zip(before) {
        assert_eq!(
            fs::read(path).expect("read authority after genesis cleanup"),
            expected,
            "historical genesis cleanup must not replace the current owner's authority: {}",
            path.display()
        );
    }
    assert!(!runtime
        .sessions_dir
        .join(format!("{session_id}.toml"))
        .exists());
    assert!(!durable_launch_recovery_exists(
        &runtime.sessions_dir,
        session_id
    ));
    let projection = gwt_core::workspace_projection::load_workspace_projection(&repo)
        .expect("read Workspace after historical genesis cleanup")
        .expect("Workspace after historical genesis cleanup");
    assert!(
        projection.latest_agent_for_session(session_id).is_none(),
        "the superseded genesis Agent must be removed from the current Workspace"
    );
    let work_items = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("read WorkItems after historical genesis cleanup")
        .expect("WorkItems after historical genesis cleanup");
    assert!(
        work_items
            .work_items
            .iter()
            .find(|item| item.id == old_work_id)
            .is_some_and(|item| item.discarded),
        "the brand-new Work published only by the failed genesis must be discarded"
    );
    assert!(
        work_items
            .work_items
            .iter()
            .find(|item| item.id == unrelated_work_id)
            .is_some_and(|item| !item.discarded),
        "the different owner's Work must remain untouched"
    );
}

#[test]
fn startup_clears_unbound_fresh_receipt_only_when_no_attempt_exists() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo-unbound-fresh-no-attempt");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    let mut runtime = owner_for_test(temp.path(), &repo, crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws"));
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::FreshSuccessor {
            operation_id: "unbound-fresh-no-attempt".to_string(),
        },
        "unbound-fresh-session",
        &repo,
        &repo,
        owner,
        None,
        None,
    )
    .expect("persist unbound pre-prepare receipt");

    runtime.reconcile_durable_fresh_execution_launches();

    assert!(!durable_launch_recovery_exists(
        &runtime.sessions_dir,
        "unbound-fresh-session",
    ));
}

#[test]
fn startup_retains_bound_genesis_receipt_when_all_execution_authority_is_missing() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo-bound-genesis-missing-authority");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    let session_id = "bound-genesis-missing-authority";
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        session_id,
        "$gwt-execute #2359",
        false,
    )
    .expect("materialize genesis authority");
    gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Live,
    )
    .expect("materialize genesis ledger");
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: session_id.to_string(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity: gwt::cli::execution_state::current_execution_binding(&repo, owner)
            .expect("read genesis binding")
            .expect("genesis binding"),
        capability_generation: 1,
    };
    let mut runtime = owner_for_test(temp.path(), &repo, crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws"));
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::Genesis,
        session_id,
        &repo,
        &repo,
        owner,
        Some(&binding),
        Some(&gwt_agent::AgentId::Codex),
    )
    .expect("persist bound genesis receipt");
    let trusted_dir = gwt::cli::trusted_store::trusted_dir_for_worktree(&repo)
        .expect("trusted worktree directory");
    fs::remove_file(
        trusted_dir
            .parent()
            .expect("trusted repository directory")
            .join("execution-owners")
            .join(format!("owner-{}", owner.number))
            .join("generation-ledger.json"),
    )
    .expect("remove owner ledger");
    for path in current_generation_authority_artifacts(&repo) {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("remove execution authority artifact: {error}"),
        }
    }

    runtime.reconcile_durable_fresh_execution_launches();

    assert!(durable_launch_recovery_exists(
        &runtime.sessions_dir,
        session_id,
    ));
}

#[test]
fn startup_retains_bound_genesis_receipt_when_ledger_is_missing_but_flat_projection_remains() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo-bound-genesis-flat-only");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    let session_id = "bound-genesis-flat-only";
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        session_id,
        "$gwt-execute #2359",
        false,
    )
    .expect("materialize genesis authority");
    gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Live,
    )
    .expect("materialize genesis ledger");
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: session_id.to_string(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity: gwt::cli::execution_state::current_execution_binding(&repo, owner)
            .expect("read genesis binding")
            .expect("genesis binding"),
        capability_generation: 1,
    };
    let mut runtime = owner_for_test(temp.path(), &repo, crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws"));
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::Genesis,
        session_id,
        &repo,
        &repo,
        owner,
        Some(&binding),
        Some(&gwt_agent::AgentId::Codex),
    )
    .expect("persist bound genesis receipt");
    let authority_paths = current_generation_authority_artifacts(&repo);
    let authority_before = authority_paths
        .iter()
        .map(|path| fs::read(path).expect("read flat authority artifact"))
        .collect::<Vec<_>>();
    let trusted_dir = gwt::cli::trusted_store::trusted_dir_for_worktree(&repo)
        .expect("trusted worktree directory");
    let ledger_path = trusted_dir
        .parent()
        .expect("trusted repository directory")
        .join("execution-owners")
        .join(format!("owner-{}", owner.number))
        .join("generation-ledger.json");
    fs::remove_file(&ledger_path).expect("remove owner ledger");

    runtime.reconcile_durable_fresh_execution_launches();

    assert!(durable_launch_recovery_exists(
        &runtime.sessions_dir,
        session_id,
    ));
    assert!(
        !ledger_path.exists(),
        "bound recovery must not recreate the ledger"
    );
    for (path, expected) in authority_paths.iter().zip(authority_before) {
        assert_eq!(
            fs::read(path).expect("read retained flat authority artifact"),
            expected,
            "bound recovery must not rewrite flat authority: {}",
            path.display(),
        );
    }
}

#[test]
fn startup_retains_blocked_genesis_receipt_after_full_binding_head_mismatch() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo-genesis-binding-head-mismatch");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    let session_id = "genesis-binding-head-mismatch";
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        session_id,
        "$gwt-execute #2359",
        false,
    )
    .expect("materialize genesis authority");
    gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Live,
    )
    .expect("materialize genesis ledger");
    let identity = gwt::cli::execution_state::current_execution_binding(&repo, owner)
        .expect("read genesis binding")
        .expect("genesis binding");
    let mut receipt_binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: session_id.to_string(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity: identity.clone(),
        capability_generation: 1,
    };
    receipt_binding.identity.ledger_head_hash = "mismatched-genesis-ledger-head".to_string();
    let mut runtime = owner_for_test(temp.path(), &repo, crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws"));
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::Genesis,
        session_id,
        &repo,
        &repo,
        owner,
        Some(&receipt_binding),
        Some(&gwt_agent::AgentId::Codex),
    )
    .expect("persist mismatched bound genesis receipt");
    gwt::cli::execution_state::block_uncommitted_genesis_launch(
        &repo,
        owner,
        session_id,
        &identity,
        "simulated terminalization before Host restart",
    )
    .expect("terminalize exact genesis generation");
    let authority_paths = current_generation_authority_artifacts(&repo);
    let authority_before = authority_paths
        .iter()
        .map(|path| fs::read(path).expect("read blocked authority artifact"))
        .collect::<Vec<_>>();

    runtime.reconcile_durable_fresh_execution_launches();

    assert!(durable_launch_recovery_exists(
        &runtime.sessions_dir,
        session_id,
    ));
    for (path, expected) in authority_paths.iter().zip(authority_before) {
        assert_eq!(
            fs::read(path).expect("read retained blocked authority artifact"),
            expected,
            "binding mismatch must perform no authority repair: {}",
            path.display(),
        );
    }
}

#[cfg(unix)]
#[test]
fn owner_pm_launch_is_singleflight_and_registers_the_real_child() {
    let _guard = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("pm-owner");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let pm_path = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
    for args in [
        vec!["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-qm", "initial"],
        vec!["worktree", "add", "--detach", pm_path.to_str().unwrap(), "HEAD"],
    ] {
        assert!(gwt_core::process::hidden_command("git").args(args).current_dir(&repo).output().unwrap().status.success());
    }
    let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
        "http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws");
    let mut runtime = owner_for_test(temp.path(), &repo, issuer);
    let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex).build();
    config.working_dir = Some(pm_path.clone());
    runtime.prepare_pm_launch("first-gui::pm", &repo, &config, true).unwrap();
    assert!(runtime.prepare_pm_launch("second-gui::pm", &repo, &config, true).is_err(), "two GUIs cannot prepare concurrent PM owners");
    let mut session = gwt_agent::Session::new(&pm_path, "main", gwt_agent::AgentId::Codex);
    session.project_state_root = Some(repo.clone());
    session.save(&runtime.sessions_dir).unwrap();
    let receipt = runtime.install_prepared_launch("first-gui::pm", 80, 24, Ok((
        super::launch::ProcessLaunch { command:"/bin/cat".into(), args:Vec::new(), env:HashMap::new(), remove_env:Vec::new(), cwd:Some(pm_path.clone()), pending_tool_runtime_migration:None, resource_policy:None },
        session.id.clone(), "main".into(), "PM".into(), pm_path, gwt_agent::AgentId::Codex, None, None,
        gwt_agent::LaunchRuntimeTarget::Host, gwt_agent::SessionMode::Normal, false, repo.display().to_string().into(),
    ))).unwrap();
    let _cleanup = TestPaneCleanup(runtime.panes[&receipt.pane_id].pane.lock().unwrap().shared_pty());
    let registration = crate::pm_registry::load_pm_prefs(&crate::pm_registry::pm_prefs_path_for_repo_path(&repo)).unwrap().registration.unwrap();
    assert_eq!(registration.session_id, session.id, "only the spawned Session receives the durable PM role");
    assert!(runtime.prepare_pm_launch("second-gui::pm", &repo, &config, true).is_err(), "live registered PM remains the single owner");
    runtime.close_exact(super::owner::CloseExactRequest { pane_id:receipt.pane_id, incarnation:receipt.incarnation, session_id:receipt.session_id, identity:receipt.identity }).unwrap();
}

#[cfg(unix)]
#[test]
fn shell_request_publishes_work_and_returns_sessionless_exact_receipt() {
    let _guard = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let _process_home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
    let _process_userprofile = gwt_core::test_support::ScopedEnvVar::set("USERPROFILE", temp.path());
    let repo = temp.path().join("shell-request");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test(
        "http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws");
    let (output, _events) = tokio::sync::mpsc::unbounded_channel();
    let owner = ProjectRuntime::spawn(ProjectRuntimeConfig {
        project_root:repo.clone(), sessions_dir:temp.path().join("sessions"), profile_config_path:temp.path().join("config.toml"),
    }, issuer, output).unwrap();
    let (reply, receiver) = tokio::sync::oneshot::channel();
    owner.sender.send(super::owner::ProjectRuntimeCommand::Shell {
        request:super::owner::ShellRequest {
            project_root:repo.clone(),pane_id:"shell-gui::work".into(),operation_id:"shell-work".into(),cols:80,rows:24,
            config:crate::launch_wizard::ShellLaunchConfig {
                working_dir:Some(repo.clone()),branch:None,base_branch:None,display_name:"Shell".into(),
                runtime_target:gwt_agent::LaunchRuntimeTarget::Host,docker_service:None,
                docker_lifecycle_intent:gwt_agent::DockerLifecycleIntent::Connect,windows_shell:None,
                env_vars:HashMap::new(),remove_env:Vec::new(),command_override:Some("/bin/cat".into()),command_args_override:Some(Vec::new()),
            },
        }, reply,
    }).unwrap();
    let receipt = receiver.blocking_recv().unwrap().unwrap();
    let (reply, receiver) = tokio::sync::oneshot::channel();
    owner.sender.send(super::owner::ProjectRuntimeCommand::CloseExact {
        request:super::owner::CloseExactRequest {pane_id:receipt.pane_id.clone(),incarnation:receipt.incarnation,session_id:receipt.session_id.clone(),identity:receipt.identity.clone()},reply,
    }).unwrap();
    let closed = receiver.blocking_recv().unwrap();
    owner.shutdown_and_wait().unwrap();
    closed.unwrap();
    assert!(receipt.session_id.is_none());
    assert!(receipt.identity.is_none());
    let projection = gwt_core::workspace_projection::load_workspace_projection(&repo).unwrap().expect("owner publishes the Shell Work");
    assert!(projection.agents.iter().any(|agent| agent.window_id.as_deref() == Some(receipt.pane_id.as_str())), "Shell Work remains represented after its exact PTY close");
}

pub(super) fn publication_owner_fixture(root: &Path, repo: &Path) -> ProjectRuntime {
    if !repo.join(".git").exists() { init_repo(repo); }
    owner_for_test(root, repo, crate::agent_capability::AgentCapabilityIssuer::for_test(
        "http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws"))
}

/// Build the durable unbound Session that the former GUI-only completion
/// fixtures omitted, then execute the same owner installation used in production.
pub(super) fn install_unbound_launch_fixture(runtime: &mut ProjectRuntime, pane_id: String,
    result: super::launch::AgentLaunchResult,
) -> Result<super::owner::LaunchReceipt, String> {
    if let Ok((_, session_id, branch, _, worktree, agent, issue, _, target, mode, _, _)) = &result {
        let mut session = gwt_agent::Session::new(worktree, branch, agent.clone());
        session.id = session_id.clone();
        session.project_state_root = Some(runtime.project_root.clone());
        session.repo_hash = Some(runtime.project_key.to_string());
        session.linked_issue_number = *issue;
        session.runtime_target = *target;
        session.session_mode = *mode;
        session.save(&runtime.sessions_dir).unwrap();
    }
    runtime.install_prepared_launch(&pane_id, 80, 24, result)
}
#[test]
fn app_runtime_start_work_launch_completion_registers_unassigned_agent() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
    let repo = temp.path().join("repo");
    let worktree = temp.path().join("repo-work-20260504-1234");
    fs::create_dir_all(&repo).expect("create repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    let mut runtime = publication_owner_fixture(temp.path(), &repo);
    let window_id = "tab-1::agent-1".to_string();
    let (command, args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "exit /b 0".to_string(),
            ],
        )
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-lc".to_string(), "exit 0".to_string()],
        )
    };

    let _events = install_unbound_launch_fixture(&mut runtime,
        window_id,
        Ok((
            super::launch::ProcessLaunch {
                command,
                args,
                env: HashMap::new(),
                remove_env: Vec::new(),
                cwd: Some(worktree.clone()),
                pending_tool_runtime_migration: None,
                resource_policy: None,
            },
            "session-1".to_string(),
            "work/20260504-1234".to_string(),
            "Codex".to_string(),
            worktree.clone(),
            gwt_agent::AgentId::Codex,
            None,
            Some("origin/main".to_string()),
            gwt_agent::LaunchRuntimeTarget::Host,
            gwt_agent::SessionMode::Normal,
            false,
            worktree.display().to_string().into(),
        )),
    );

    let projection = gwt_core::workspace_projection::load_workspace_projection(&repo)
        .expect("load projection")
        .expect("projection");
    assert_eq!(
        projection.status_category,
        gwt_core::workspace_projection::WorkspaceStatusCategory::Unknown,
        "Start Work must not make an unassigned Agent an active Workspace"
    );
    assert!(projection.git_details.is_none());
    assert_eq!(projection.agents.len(), 1);
    assert_eq!(projection.agents[0].session_id, "session-1");
    assert_eq!(
        projection.agents[0].affiliation_status,
        gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Unassigned
    );
    assert_eq!(
        projection.agents[0].branch.as_deref(),
        Some("work/20260504-1234")
    );
    assert_eq!(
        projection.agents[0].worktree_path.as_deref(),
        Some(worktree.as_path())
    );
    let work_items =
        gwt_core::workspace_projection::load_workspace_work_items(&repo).expect("load work items");
    assert!(
        work_items.is_none(),
        "Start Work launch must not create Workspace history before explicit assignment"
    );
}

#[test]
fn app_runtime_non_work_launch_registers_unassigned_agent() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    let mut runtime = publication_owner_fixture(temp.path(), &repo);
    let window_id = "tab-1::agent-1".to_string();
    let (command, args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "exit /b 0".to_string(),
            ],
        )
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-lc".to_string(), "exit 0".to_string()],
        )
    };

    let _events = install_unbound_launch_fixture(&mut runtime,
        window_id,
        Ok((
            super::launch::ProcessLaunch {
                command,
                args,
                env: HashMap::new(),
                remove_env: Vec::new(),
                cwd: Some(repo.clone()),
                pending_tool_runtime_migration: None,
                resource_policy: None,
            },
            "session-develop".to_string(),
            "develop".to_string(),
            "Codex".to_string(),
            repo.clone(),
            gwt_agent::AgentId::Codex,
            None,
            Some("origin/develop".to_string()),
            gwt_agent::LaunchRuntimeTarget::Host,
            gwt_agent::SessionMode::Normal,
            false,
            repo.display().to_string().into(),
        )),
    );

    let projection = gwt_core::workspace_projection::load_workspace_projection(&repo)
        .expect("load projection")
        .expect("projection");
    assert_eq!(projection.agents.len(), 1);
    assert_eq!(projection.agents[0].session_id, "session-develop");
    assert_eq!(
        projection.agents[0].affiliation_status,
        gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Unassigned
    );
    assert_eq!(projection.agents[0].branch.as_deref(), Some("develop"));
}

#[test]
fn app_runtime_workspace_resume_launch_completion_carries_context_to_projection() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
    let repo = temp.path().join("repo");
    let worktree = temp.path().join("repo-work-20260507-0001");
    fs::create_dir_all(&repo).expect("create repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    let mut runtime = publication_owner_fixture(temp.path(), &repo);
    let window_id = "tab-1::agent-1".to_string();
    runtime.launch_resume_contexts.insert(
        window_id.clone(),
        WorkspaceResumeContext {
            title: Some("Suspended review".to_string()),
            owner: Some("SPEC-2359".to_string()),
            summary: Some("Resume the suspended Work card.".to_string()),
            next_action: Some("Resume the review".to_string()),
        },
    );
    let (command, args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "exit /b 0".to_string(),
            ],
        )
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-lc".to_string(), "exit 0".to_string()],
        )
    };

    let _events = install_unbound_launch_fixture(&mut runtime,
        window_id,
        Ok((
            super::launch::ProcessLaunch {
                command,
                args,
                env: HashMap::new(),
                remove_env: Vec::new(),
                cwd: Some(worktree.clone()),
                pending_tool_runtime_migration: None,
                resource_policy: None,
            },
            "session-1".to_string(),
            "work/20260507-0001".to_string(),
            "Codex".to_string(),
            worktree.clone(),
            gwt_agent::AgentId::Codex,
            Some(2359),
            None,
            gwt_agent::LaunchRuntimeTarget::Host,
            gwt_agent::SessionMode::Resume,
            true,
            worktree.display().to_string().into(),
        )),
    );

    let projection = gwt_core::workspace_projection::load_workspace_projection(&repo)
        .expect("load projection")
        .expect("projection");
    let details = projection.git_details.expect("git details");
    assert_eq!(projection.title, "Suspended review");
    assert_eq!(projection.owner.as_deref(), Some("SPEC-2359"));
    assert_eq!(
        projection.summary.as_deref(),
        Some("Resume the suspended Work card.")
    );
    assert_eq!(projection.next_action.as_deref(), Some("Resume the review"));
    assert_eq!(details.branch.as_deref(), Some("work/20260507-0001"));
    assert_eq!(details.worktree_path.as_deref(), Some(worktree.as_path()));
    assert!(details.created_by_start_work);
    assert_eq!(projection.agents.len(), 1);
    assert_eq!(projection.agents[0].session_id, "session-1");
    let work_items = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("load work items")
        .expect("work items");
    assert_eq!(
        work_items.work_items[0].events[0].kind,
        gwt_core::workspace_projection::WorkEventKind::Resume
    );
}

#[test]
fn app_runtime_unlinked_resume_launch_completion_records_work_projection() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
    let repo = temp.path().join("repo");
    let worktree = temp.path().join("repo-work-20260507-resume");
    fs::create_dir_all(&repo).expect("create repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    init_repo(&repo);
    let mut runtime = publication_owner_fixture(temp.path(), &repo);
    let window_id = "tab-1::agent-1".to_string();
    runtime.launch_resume_contexts.insert(
        window_id.clone(),
        WorkspaceResumeContext {
            title: Some("Resumed session".to_string()),
            owner: None,
            summary: Some("Resume the prior conversation.".to_string()),
            next_action: None,
        },
    );
    let (command, args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "exit /b 0".to_string(),
            ],
        )
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-lc".to_string(), "exit 0".to_string()],
        )
    };

    let _events = install_unbound_launch_fixture(&mut runtime,
        window_id.clone(),
        Ok((
            super::launch::ProcessLaunch {
                command,
                args,
                env: HashMap::new(),
                remove_env: Vec::new(),
                cwd: Some(worktree.clone()),
                pending_tool_runtime_migration: None,
                resource_policy: None,
            },
            "session-unlinked-resume".to_string(),
            "work/issue-2359".to_string(),
            "Codex".to_string(),
            worktree,
            gwt_agent::AgentId::Codex,
            None,
            None,
            gwt_agent::LaunchRuntimeTarget::Host,
            gwt_agent::SessionMode::Resume,
            false,
            repo.display().to_string().into(),
        )),
    );

    assert!(
        runtime.active_agent_sessions.contains_key(&window_id),
        "the resumed session owns a visible pane"
    );
    let projection = gwt_core::workspace_projection::load_workspace_projection(&repo)
        .expect("load projection")
        .expect("an unlinked resume must create or update the Workspace projection");
    assert_eq!(projection.title, "Resumed session");
    let work_items = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("load Work projection")
        .expect("an unlinked resume must append its Work events");
    assert_eq!(
        work_items.work_items[0].events[0].kind,
        gwt_core::workspace_projection::WorkEventKind::Resume
    );
}

#[test]
fn app_runtime_issue_launch_completion_records_issue_owned_start_work_event() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
    let repo = temp.path().join("repo");
    let worktree = temp.path().join("repo-work-issue-3096");
    fs::create_dir_all(&repo).expect("create repo");
    fs::create_dir_all(&worktree).expect("create worktree");
    init_repo(&repo);
    let mut runtime = publication_owner_fixture(temp.path(), &repo);
    let window_id = "tab-1::agent-1".to_string();
    runtime.launch_resume_contexts.insert(
        window_id.clone(),
        WorkspaceResumeContext {
            title: Some("Fix Launch Agent trace".to_string()),
            owner: Some("Issue #3096".to_string()),
            summary: None,
            next_action: None,
        },
    );
    let (command, args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "exit /b 0".to_string(),
            ],
        )
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-lc".to_string(), "exit 0".to_string()],
        )
    };

    let _events = install_unbound_launch_fixture(&mut runtime,
        window_id,
        Ok((
            super::launch::ProcessLaunch {
                command,
                args,
                env: HashMap::new(),
                remove_env: Vec::new(),
                cwd: Some(worktree.clone()),
                pending_tool_runtime_migration: None,
                resource_policy: None,
            },
            "session-issue-3096".to_string(),
            "work/issue-3096".to_string(),
            "Codex".to_string(),
            worktree.clone(),
            gwt_agent::AgentId::Codex,
            Some(3096),
            Some("develop".to_string()),
            gwt_agent::LaunchRuntimeTarget::Host,
            gwt_agent::SessionMode::Normal,
            false,
            worktree.display().to_string().into(),
        )),
    );

    let work_items = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("load work items")
        .expect("work items");
    let item = work_items
        .work_items
        .iter()
        .find(|item| item.owner.as_deref() == Some("Issue #3096"))
        .expect("issue-owned work item");
    assert_eq!(item.title, "Fix Launch Agent trace");
    assert_eq!(item.agents[0].session_id, "session-issue-3096");
    assert_eq!(
        item.events[0].kind,
        gwt_core::workspace_projection::WorkEventKind::Start
    );
    assert_eq!(
        item.execution_containers[0].branch.as_deref(),
        Some("work/issue-3096")
    );
}
#[test]
fn fresh_execution_ready_timeout_aborts_candidate_and_preserves_blocked_predecessor() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-timeout-operation");

    // The fixture never spawned a PTY, so the base deadline sees no liveness
    // evidence and aborts without spending any extension budget.
    let events = fixture.runtime.handle_continue_work_ready_timeout(
        &fixture.window_id,
        &super::launch::ContinueWorkReadinessWatch::new(fixture.operation_id.clone()),
    );

    assert!(!events.is_empty());
    assert_pending_fresh_execution_was_rolled_back(&fixture);
}

#[test]
fn fresh_execution_continue_repairs_activated_response_loss_before_acknowledging() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-continue-response-loss");
    run_git(
        &fixture.repo,
        &["symbolic-ref", "HEAD", "refs/heads/work/issue-2359"],
    );
    leave_fresh_execution_activated_before_projection_commit(&mut fixture);
    let (result, _) = fixture.runtime.resend_fresh_execution_ready(
        &fixture.issuer.grant_for_test(&fixture.token).unwrap(),
        &gwt::AgentExecutionContinuationRequest {
            schema_version: 1,
            operation_id: "retry-ready-request".to_string(),
            readiness_nonce: None,
        },
    );
    assert!(result
        .expect("Active capability retry must repair the matching pending fresh coordinator")
        .is_some());
    assert!(!fixture
        .runtime
        .pending_fresh_execution_launches
        .contains_key(&fixture.window_id));
    assert_eq!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, fixture.owner).unwrap(),
        Some(fixture.binding.identity)
    );
    assert!(!durable_launch_recovery_exists(
        &fixture.runtime.sessions_dir,
        &fixture.candidate_session_id
    ));
}

#[test]
fn fresh_execution_continue_refuses_wrong_nonce_without_mutation() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-continue-wrong-nonce");
    run_git(
        &fixture.repo,
        &["symbolic-ref", "HEAD", "refs/heads/work/issue-2359"],
    );
    let before =
        gwt::cli::execution_state::load_generation_ledger(&fixture.repo, fixture.owner).unwrap();
    let diagnosis =
        gwt::cli::execution_state::diagnose(&fixture.repo, Some(&fixture.candidate_session_id));
    assert!(
        !diagnosis
            .available_recoveries
            .iter()
            .any(|operation| operation == "execution.adopt" || operation == "execution.continue"),
        "Prepared recovery needs Host readiness proof: {diagnosis:?}"
    );
    assert_eq!(
        diagnosis.recovery_hint.as_deref(),
        Some("prepared_launch_readiness_required")
    );
    let (result, events) = fixture.runtime.resend_fresh_execution_ready(
        &fixture.issuer.grant_for_test(&fixture.token).unwrap(),
        &gwt::AgentExecutionContinuationRequest {
            schema_version: 1,
            operation_id: "continue-ready-request".to_string(),
            readiness_nonce: Some("wrong-nonce".to_string()),
        },
    );
    assert!(result.is_err());
    assert!(events.is_empty());
    assert_eq!(
        gwt::cli::execution_state::load_generation_ledger(&fixture.repo, fixture.owner).unwrap(),
        before
    );
    assert!(fixture
        .issuer
        .prepared_token_is_current(&fixture.token, &fixture.binding));
    assert!(fixture
        .runtime
        .pending_fresh_execution_launches
        .contains_key(&fixture.window_id));
}

#[test]
fn fresh_execution_activated_response_loss_repairs_projection_pointer_and_workspace_commit() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-activated-repair");
    leave_fresh_execution_activated_before_projection_commit(&mut fixture);

    let events = fixture
        .runtime
        .fresh_execution_launch_failed_events(&fixture.window_id, "simulated response loss");

    assert!(
        !events.is_empty(),
        "Activated reconciliation must converge to the normal completion events"
    );
    assert!(!fixture
        .runtime
        .pending_fresh_execution_launches
        .contains_key(&fixture.window_id));
    assert_eq!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, fixture.owner)
            .expect("read repaired current binding"),
        Some(fixture.binding.identity.clone()),
    );
    assert_eq!(
        gwt_core::workspace_projection::resolve_workspace_state_external_commit(
            &fixture.repo,
            &fixture.operation_id,
            gwt_core::workspace_projection::ExternalWorkspaceCommitDecision::Commit,
        )
        .expect("read committed Workspace transaction"),
        gwt_core::workspace_projection::ExternalWorkspaceCommitResolution::Committed,
    );
}

#[cfg(unix)]
#[test]
fn unbound_authenticated_hook_metadata_allows_exact_close_after_completed_stop() {
    let _guard = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo-unbound-hook");
    fs::create_dir_all(&repo).unwrap();
    let mut owner = publication_owner_fixture(temp.path(), &repo);
    let receipt = install_unbound_launch_fixture(&mut owner, "tab::hook-agent".into(), Ok((
        super::launch::ProcessLaunch { command: "/bin/cat".into(), args: Vec::new(), env: HashMap::new(),
            remove_env: Vec::new(), cwd: Some(repo.clone()), pending_tool_runtime_migration: None, resource_policy: None },
        "unbound-hook-session".into(), "develop".into(), "Codex".into(), repo.clone(), gwt_agent::AgentId::Codex,
        None, None, gwt_agent::LaunchRuntimeTarget::Host, gwt_agent::SessionMode::Normal, false,
        repo.display().to_string().into(),
    ))).unwrap();
    let session_id = receipt.session_id.clone().unwrap();
    let tokio = TokioRuntime::new().unwrap();
    let listener = tokio.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let address = listener.local_addr().unwrap();
    let registry = crate::agent_capability::AgentCapabilityRegistry::default();
    let issuer = crate::agent_capability::AgentCapabilityIssuer::new(
        format!("http://{address}/internal/hook-live"), format!("ws://{address}/ws"),
        format!("ws://{address}/internal/pane-ws"), registry.clone());
    let target = issuer.issue(&repo, &session_id).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let state = crate::project_transport::TransportState::new(
        crate::project_transport::ClientHub::default(), registry, "unbound-hook-test".into(),
        Arc::new(move |event| { tx.send(event).unwrap(); }));
    let router = crate::project_transport::agent_router(state, crate::project_transport::AccessLogSink::default());
    let server = tokio.spawn(async move { axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap(); });
    let client = reqwest::blocking::Client::builder().timeout(Duration::from_secs(30)).build().unwrap();
    for source in ["SessionStart", "Stop"] {
        gwt_agent::persist_session_hook_metadata_with_wait(&owner.sessions_dir, &session_id, source,
            Some("provider-native-session"), Some(&repo), Duration::from_secs(1)).unwrap();
        let event = crate::RuntimeHookEvent {
            kind: crate::RuntimeHookEventKind::RuntimeState, source_event: Some(source.into()),
            gwt_session_id: Some(session_id.clone()), continuation_readiness_nonce: None,
            agent_session_id: Some("provider-native-session".into()), project_root: Some("/provider/workspace".into()),
            branch: None, status: None, tool_name: None, message: None, occurred_at: Utc::now().to_rfc3339(),
        };
        assert_eq!(client.post(&target.url).bearer_auth(&target.token).json(&event).send().unwrap().status(), reqwest::StatusCode::NO_CONTENT);
        owner.handle_transport(rx.recv_timeout(Duration::from_secs(30)).unwrap());
    }
    // The real Stop dispatcher completes this write after forwarding the hook.
    gwt_agent::persist_session_completed_stop(&owner.sessions_dir, &session_id).unwrap();
    let target = super::owner::CloseExactRequest {
        pane_id: receipt.pane_id.clone(), incarnation: receipt.incarnation,
        session_id: receipt.session_id, identity: receipt.identity,
    };
    let session_path = owner.sessions_dir.join(format!("{session_id}.toml"));
    let legitimate = gwt_agent::Session::load(&session_path).unwrap();
    let mut replaced = legitimate.clone();
    replaced.branch = "work/replacement-owner".into();
    replaced.save(&owner.sessions_dir).unwrap();
    let replacement_bytes = fs::read(&session_path).unwrap();
    assert!(owner.close_exact(target.clone()).is_err(), "hook metadata must not authorize changed launch provenance");
    assert_eq!(fs::read(&session_path).unwrap(), replacement_bytes);
    // Restore the fixture's actual incarnation to exercise its valid close.
    legitimate.save(&owner.sessions_dir).unwrap();
    let close = owner.close_exact(target);
    // Reap on RED as well, so this regression never leaves a PTY behind.
    if close.is_err() { owner.teardown_owned_pane(&receipt.pane_id).unwrap(); }
    server.abort();
    close.expect("legitimate hook observations must not invalidate exact unbound close");
    let saved = gwt_agent::Session::load(&owner.sessions_dir.join(format!("{session_id}.toml"))).unwrap();
    assert_eq!(saved.status, gwt_agent::AgentStatus::Stopped);
    assert_eq!(saved.agent_session_id.as_deref(), Some("provider-native-session"));
    assert!(saved.last_completed_stop_at.is_some());
    assert!(!saved.restore_window_on_startup);
}


pub(super) fn install_manual_launch_holder(
    runtime: &mut ProjectRuntime,
    repo: &Path,
    session_id: &str,
    status: gwt_agent::AgentStatus,
    local_window_id: Option<&str>,
) -> gwt_agent::SessionExecutionIdentity {
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 42,
    };
    let mut session = gwt_agent::Session::new(repo, "feature/demo", gwt_agent::AgentId::Codex);
    session.id = session_id.to_string();
    session.project_state_root = Some(repo.to_path_buf());
    session.linked_issue_number = Some(owner.number);
    session.status = status;
    session
        .save(&runtime.sessions_dir)
        .expect("save manual launch holder Session");
    gwt::cli::execution_state::materialize_at_launch(
        repo,
        owner.kind,
        owner.number,
        session_id,
        "gwt-execute",
        false,
    )
    .expect("materialize manual holder execution");
    gwt::cli::execution_state::ensure_generation_ledger(
        repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Live,
    )
    .expect("materialize manual holder ledger");
    let identity = gwt::cli::execution_state::current_execution_binding(repo, owner)
        .expect("read manual holder binding")
        .expect("manual holder binding");
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: session_id.to_string(),
        repo_hash: session.repo_hash.clone().expect("holder repository hash"),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity,
        capability_generation: 1,
    };
    session
        .set_execution_binding(Some(binding))
        .expect("bind manual holder Session");
    session
        .save(&runtime.sessions_dir)
        .expect("persist bound manual holder Session");
    if let Some(window_id) = local_window_id {
        runtime.active_agent_sessions.insert(
            window_id.to_string(),
            ActiveAgentSession {
                window_id: window_id.to_string(),
                session_id: session_id.to_string(),
                agent_id: "codex".to_string(),
                branch_name: "feature/demo".to_string(),
                display_name: "Codex".to_string(),
                worktree_path: repo.to_path_buf(),
                agent_project_root: repo.display().to_string(),
                runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                tab_id: "tab-1".to_string(),
            },
        );
        runtime
            .window_pty_statuses
            .insert(window_id.to_string(), WindowProcessStatus::Running);
    }
    let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
        .expect("validate holder Session identity")
        .expect("holder Session identity");
    if matches!(
        status,
        gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted
    ) {
        gwt_agent::SessionRuntimeState::for_execution_process(
            status,
            &identity,
            1,
            gwt::process::host_process_start_time(std::process::id())
                .expect("test Host process start time"),
            i32::MAX as u32,
            1,
        )
        .save(&gwt_agent::runtime_state_path(
            &runtime.sessions_dir,
            session_id,
        ))
        .expect("persist terminal holder runtime proof");
    }
    identity
}

fn bound_runtime_launch_completion(
    repo: &Path,
    session_id: &str,
    expected_identity: gwt_agent::SessionExecutionIdentity,
    command: String,
    args: Vec<String>,
) -> super::launch::AgentLaunchCompletion {
    (
        super::launch::ProcessLaunch {
            command,
            args,
            env: HashMap::new(),
            remove_env: Vec::new(),
            cwd: Some(repo.to_path_buf()),
            pending_tool_runtime_migration: None,
            resource_policy: None,
        },
        session_id.to_string(),
        "feature/demo".to_string(),
        "Codex".to_string(),
        repo.to_path_buf(),
        gwt_agent::AgentId::Codex,
        Some(42),
        None,
        gwt_agent::LaunchRuntimeTarget::Host,
        gwt_agent::SessionMode::Resume,
        false,
        super::launch::AgentLaunchRuntimeContext {
            agent_project_root: repo.display().to_string(),
            expected_execution_identity: Some(expected_identity),
            active_launch_handshake: None,
        },
    )
}

#[test]
fn production_bound_agent_launch_publishes_exact_runtime_and_natural_exit_retains_it() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let (output, mut outputs) = tokio::sync::mpsc::unbounded_channel();
    let (mut runtime, commands) = ProjectRuntime::initialize(ProjectRuntimeConfig {
        project_root: repo.clone(), sessions_dir: temp.path().join("sessions"),
        profile_config_path: temp.path().join("config.toml"),
    }, crate::agent_capability::AgentCapabilityIssuer::for_test(
        "http://127.0.0.1:45132/internal/hook-live", "ws://127.0.0.1:46242/ws", "ws://127.0.0.1:45132/internal/pane-ws"), output).unwrap();
    let session_id = "bound-runtime-natural-exit";
    let identity = install_manual_launch_holder(
        &mut runtime,
        &repo,
        session_id,
        gwt_agent::AgentStatus::Running,
        None,
    );
    let handshake = gwt::cli::execution_state::begin_active_session_launch_handshake(
        &runtime.sessions_dir,
        &identity,
    )
    .expect("begin bound launch handshake")
    .expect("acquire bound launch handshake");
    let runtime_path = gwt_agent::runtime_state_path(&runtime.sessions_dir, session_id);
    gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running)
        .save(&runtime_path)
        .expect("save pre-spawn runtime state");
    let window_id = "tab-1::agent-1".to_string();
    let (command, args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "exit /b 0".to_string(),
            ],
        )
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-lc".to_string(), "exit 0".to_string()],
        )
    };

    let mut completion =
        bound_runtime_launch_completion(&repo, session_id, identity.clone(), command, args);
    completion.11.active_launch_handshake = Some(handshake);
    let events = runtime.install_prepared_launch(&window_id, 80, 24, Ok(completion));

    events.expect("bound launch succeeds");
    let incarnation = runtime
        .panes
        .get(&window_id)
        .expect("spawned bound runtime")
        .incarnation;
    let running = gwt_agent::SessionRuntimeState::load(&runtime_path)
        .expect("load exact Running runtime state");
    assert_eq!(running.status, gwt_agent::AgentStatus::Running);
    assert_eq!(running.execution_identity.as_ref(), Some(&identity));
    assert_eq!(running.runtime_incarnation, Some(incarnation));
    assert!(running.child_pid.is_some_and(|pid| pid > 0));
    assert!(running
        .child_started_at
        .is_some_and(|started_at| started_at > 0));
    assert!(
        !gwt_agent::active_launch_handshake_path(&runtime.sessions_dir, session_id).exists(),
        "Running publication must clear the exact child-spawned gate marker"
    );
    loop {
        let command = commands.recv_timeout(Duration::from_secs(30)).expect("real child exit event");
        if let super::owner::ProjectRuntimeCommand::Pane(event) = command {
            runtime.handle_pane_event(event);
        }
        let mut finalized = false;
        while let Ok(output) = outputs.try_recv() {
            if let super::owner::ProjectRuntimeOutput::PaneFinalized { target, .. } = output {
                finalized |= target.pane_id == window_id && target.incarnation == incarnation;
            }
        }
        if finalized { break; }
    }

    let stopped = gwt_agent::SessionRuntimeState::load(&runtime_path)
        .expect("load naturally stopped runtime state");
    assert_eq!(stopped.status, gwt_agent::AgentStatus::Stopped);
    assert_eq!(stopped.execution_identity.as_ref(), Some(&identity));
    assert_eq!(stopped.runtime_incarnation, Some(incarnation));
    assert_eq!(stopped.child_pid, running.child_pid);
    assert_eq!(stopped.child_started_at, running.child_started_at);
}

#[test]
fn production_bound_agent_launch_rejects_replaced_identity_without_runtime_sidecar_rewrite() {
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let mut runtime = publication_owner_fixture(temp.path(), &repo);
    let session_id = "bound-runtime-replaced";
    let identity = install_manual_launch_holder(
        &mut runtime,
        &repo,
        session_id,
        gwt_agent::AgentStatus::Running,
        None,
    );
    let runtime_path = gwt_agent::runtime_state_path(&runtime.sessions_dir, session_id);
    gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Idle)
        .save(&runtime_path)
        .expect("save sentinel runtime state");
    let sentinel_bytes = fs::read(&runtime_path).expect("read sentinel runtime state");
    let session_path = runtime.sessions_dir.join(format!("{session_id}.toml"));
    let mut replacement = gwt_agent::Session::load(&session_path).expect("load bound Session");
    replacement.agent_id = gwt_agent::AgentId::Custom("replacement".to_string());
    replacement
        .save(&runtime.sessions_dir)
        .expect("save same-id replacement");
    let replacement_bytes = fs::read(&session_path).expect("read replacement Session");
    let window_id = "tab-1::agent-1".to_string();
    let (command, args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "ping -n 31 127.0.0.1 >NUL".to_string(),
            ],
        )
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-lc".to_string(), "sleep 30".to_string()],
        )
    };

    let events = runtime.install_prepared_launch(
        &window_id, 80, 24,
        Ok(bound_runtime_launch_completion(
            &repo, session_id, identity, command, args,
        )),
    );

    assert!(events.unwrap_err().contains("Session identity changed"));
    assert!(!runtime.panes.contains_key(&window_id));
    assert!(!runtime.active_agent_sessions.contains_key(&window_id));
    assert_eq!(
        fs::read(&runtime_path).expect("read retained sentinel runtime state"),
        sentinel_bytes,
    );
    assert_eq!(
        fs::read(&session_path).expect("read retained replacement Session"),
        replacement_bytes,
    );
}

#[test]
fn production_bound_agent_spawn_failure_never_publishes_exact_runtime_proof() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = gwt_core::test_support::ScopedEnvVar::set("USERPROFILE", temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let mut runtime = publication_owner_fixture(temp.path(), &repo);
    let session_id = "bound-runtime-spawn-failure";
    let identity = install_manual_launch_holder(
        &mut runtime,
        &repo,
        session_id,
        gwt_agent::AgentStatus::Running,
        None,
    );
    let runtime_path = gwt_agent::runtime_state_path(&runtime.sessions_dir, session_id);
    gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running)
        .save(&runtime_path)
        .expect("save pre-spawn runtime state");
    let window_id = "tab-1::agent-1".to_string();
    super::launch::set_bound_pty_gate_program_for_test(PathBuf::from(
        "/definitely/missing/gwt-pty-start-gate",
    ));

    let events = runtime.install_prepared_launch(
        &window_id, 80, 24,
        Ok(bound_runtime_launch_completion(
            &repo,
            session_id,
            identity,
            "/definitely/missing/gwt-bound-agent".to_string(),
            Vec::new(),
        )),
    );

    assert!(events.is_err(), "spawn failure must return an error");
    assert!(!runtime.panes.contains_key(&window_id));
    let runtime_state = gwt_agent::SessionRuntimeState::load(&runtime_path)
        .expect("load failed spawn runtime state");
    assert!(runtime_state.execution_identity.is_none());
    assert!(runtime_state.runtime_incarnation.is_none());
}

#[test]
fn genesis_pty_spawn_failure_terminalizes_generation_and_allows_successor_retry() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    let session_id = "genesis-pty-failure";
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        session_id,
        "$gwt-execute #2359",
        false,
    )
    .expect("materialize genesis execution");
    gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Live,
    )
    .expect("materialize genesis ledger");
    let identity = gwt::cli::execution_state::current_execution_binding(&repo, owner)
        .expect("read genesis binding")
        .expect("genesis binding");

    let mut runtime = publication_owner_fixture(temp.path(), &repo);
    let mut session = gwt_agent::Session::new(&repo, "work/issue-2359", gwt_agent::AgentId::Codex);
    session.id = session_id.to_string();
    session.project_state_root = Some(repo.clone());
    session.linked_issue_number = Some(owner.number);
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: session_id.to_string(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity,
        capability_generation: 1,
    };
    session
        .set_execution_binding(Some(binding.clone()))
        .expect("bind genesis Session");
    session
        .save(&runtime.sessions_dir)
        .expect("save genesis Session");
    persist_durable_launch_recovery(
        &runtime.sessions_dir,
        DurableLaunchRecoveryKind::Genesis,
        session_id,
        &repo,
        &repo,
        owner,
        Some(&binding),
        Some(&gwt_agent::AgentId::Codex),
    )
    .expect("persist exact genesis recovery receipt");
    let window_id = "tab-1::agent-1".to_string();
    runtime
        .window_hook_states
        .insert(window_id.clone(), WindowProcessStatus::Running);

    let events = runtime.install_prepared_launch(
        &window_id, 80, 24,
        Ok((
            super::launch::ProcessLaunch {
                command: "/definitely/missing/gwt-agent".to_string(),
                args: Vec::new(),
                env: HashMap::new(),
                remove_env: Vec::new(),
                cwd: Some(repo.clone()),
                pending_tool_runtime_migration: None,
                resource_policy: None,
            },
            session_id.to_string(),
            "work/issue-2359".to_string(),
            "Codex".to_string(),
            repo.clone(),
            gwt_agent::AgentId::Codex,
            Some(owner.number),
            Some("origin/develop".to_string()),
            gwt_agent::LaunchRuntimeTarget::Host,
            gwt_agent::SessionMode::Normal,
            false,
            super::launch::AgentLaunchRuntimeContext {
                agent_project_root: repo.display().to_string(),
                expected_execution_identity: gwt_agent::SessionExecutionIdentity::from_session(&session).unwrap(),
                active_launch_handshake: None,
            },
        )),
    );

    assert!(events.is_err(), "missing provider must fail: {events:?}");
    assert!(!events.as_ref().unwrap_err().contains("identity changed"), "fixture must reach PTY spawn: {events:?}");
    assert_eq!(runtime.window_pty_statuses.get(&window_id), Some(&WindowProcessStatus::Error));
    let ledger = gwt::cli::execution_state::load_generation_ledger(&repo, owner)
        .expect("read failed genesis ledger")
        .expect("failed genesis ledger");
    assert_eq!(
        ledger.current_effective_status(),
        Some(gwt::cli::execution_state::ExecutionControlStatus::Blocked),
        "PTY spawn failure must never leave a ghost Active generation",
    );
    assert!(
        !runtime.active_agent_sessions.contains_key(&window_id),
        "a failed genesis pane must not remain a process-local Active owner",
    );
    assert!(
        !runtime
            .sessions_dir
            .join(format!("{session_id}.toml"))
            .exists(),
        "the exact failed genesis Session must be removed",
    );
    assert!(!durable_launch_recovery_exists(
        &runtime.sessions_dir,
        session_id,
    ));
    let work_items = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("read WorkItems after failed genesis");
    assert!(
        work_items.is_none_or(|items| items.work_items.is_empty()),
        "a pre-readiness genesis failure must not synthesize a Paused ghost Work",
    );
    let request = gwt::cli::execution_state::SuccessorRequest {
        operation_id: "genesis-pty-retry".to_string(),
        principal_id: "gwt-host-launch".to_string(),
        work_id: None,
        source: gwt::cli::execution_state::FRESH_LINKED_OWNER_LAUNCH_SOURCE.to_string(),
        session_binding_id: "genesis-pty-retry-binding".to_string(),
        initial_session_id: "genesis-pty-retry-session".to_string(),
        entrypoint: "$gwt-execute #2359".to_string(),
        requested_at: Utc::now(),
    };
    gwt::cli::execution_state::prepare_fresh_linked_owner_launch_successor(&repo, owner, &request)
        .expect("terminal genesis must permit a fresh successor retry");
}


#[cfg(unix)]
fn assert_owner_prepare_preserves_selected_launch(mode: gwt_agent::SessionMode) {
    let _guard = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().unwrap();
    let _home = ScopedGwtHome::set(temp.path());
    let _process_home = gwt_core::test_support::ScopedEnvVar::set("HOME", temp.path());
    let repo = temp.path().join("repo-selected-launch");
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    run_git(&repo, &["symbolic-ref", "HEAD", "refs/heads/work/issue-2359"]);
    run_git(&repo, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-m", "fixture"]);
    let fake = temp.path().join("selected-provider");
    fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::ClaudeCode)
        .working_dir(&repo).branch("work/issue-2359").model("selected-model")
        .reasoning_level("high").skip_permissions(true).fast_mode(true)
        .launch_route(gwt_agent::LaunchRoute::Autonomous).session_mode(mode).build();
    config.command = fake.display().to_string();
    config.tool_version = Some("2.1.0".into());
    config.linked_issue_number = Some(2359);
    config.env_vars.insert("GWT_AUTONOMOUS_EXECUTION".into(), "1".into());
    config.env_vars.insert("SELECTED_PROFILE_MARKER".into(), "preserved".into());
    config.args = vec!["--model".into(), "selected-model".into(), "--effort".into(), "high".into(), "--dangerously-skip-permissions".into()];
    if mode == gwt_agent::SessionMode::Resume {
        config.resume_session_id = Some("selected-native-session".into());
        config.args.extend(["--resume".into(), "selected-native-session".into()]);
    } else {
        config.args.push("$gwt-execute #2359".into());
    }
    let expected_args = config.args.clone();
    let mut owner = publication_owner_fixture(temp.path(), &repo);
    let completion = super::launch::prepare_launch(owner.sender.clone(), owner.sessions_dir.clone(),
        repo.display().to_string(), "selection::agent".into(), config,
        temp.path().join("config.toml"), owner.agent_capability_issuer.clone(), None, None)
        .expect("canonical owner launch preparation");
    let process = &completion.0;
    let session = gwt_agent::Session::load(&owner.sessions_dir.join(format!("{}.toml", completion.1))).unwrap();
    assert_eq!(completion.5, gwt_agent::AgentId::ClaudeCode);
    assert_eq!(process.command, fake.display().to_string());
    assert_eq!(process.args, expected_args);
    assert_eq!(process.env.get("SELECTED_PROFILE_MARKER").map(String::as_str), Some("preserved"));
    assert_eq!(process.env.get("GWT_AUTONOMOUS_EXECUTION").map(String::as_str), Some("1"));
    assert_eq!(process.env.get(gwt_agent::GWT_SESSION_ID_ENV), Some(&session.id));
    assert!(process.env.contains_key(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV));
    assert_eq!(session.agent_id, gwt_agent::AgentId::ClaudeCode);
    assert_eq!(session.model.as_deref(), Some("selected-model"));
    assert_eq!(session.reasoning_level.as_deref(), Some("high"));
    assert_eq!(session.tool_version.as_deref(), Some("2.1.0"));
    assert!(session.skip_permissions);
    assert!(session.fast_mode);
    assert_eq!(session.session_mode, mode);
    assert_eq!(session.launch_route, gwt_agent::LaunchRoute::Autonomous);
    assert_eq!(session.linked_issue_number, Some(2359));
    assert_eq!(session.launch_args, expected_args);
    assert_eq!(session.agent_session_id.as_deref(), (mode == gwt_agent::SessionMode::Resume).then_some("selected-native-session"));
    if mode == gwt_agent::SessionMode::Normal {
        assert_eq!(session.execution_binding.as_ref().map(|binding| binding.owner_number), Some(2359));
    }
    owner.discard_prepared_launch(&completion);
}

#[cfg(unix)]
#[test]
fn owner_fresh_prepare_preserves_selected_provider_profile_and_autonomous_owner() {
    assert_owner_prepare_preserves_selected_launch(gwt_agent::SessionMode::Normal);
}

#[cfg(unix)]
#[test]
fn owner_resume_prepare_preserves_selected_provider_profile_and_native_identity() {
    assert_owner_prepare_preserves_selected_launch(gwt_agent::SessionMode::Resume);
}

#[test]
fn automatic_restore_preparation_failure_disables_only_its_exact_source() {
    let home = tempdir().unwrap();
    let _home = ScopedGwtHome::set(home.path());
    let repo = home.path().join("restore-failure");
    fs::create_dir_all(&repo).unwrap();
    let mut owner = publication_owner_fixture(home.path(), &repo);
    let mut source = gwt_agent::Session::new(&repo, "main", gwt_agent::AgentId::Codex);
    source.project_state_root = Some(repo.clone());
    source.agent_session_id = Some("native-source".into());
    source.restore_window_on_startup = true;
    source.save(&owner.sessions_dir).unwrap();
    let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex).build();
    config.session_mode = gwt_agent::SessionMode::Resume;
    config.resume_session_id = source.agent_session_id.clone();
    owner.prepare_restore_launch("restore", &repo, Some(super::owner::RestoreLaunchHint {
        source_session_id: source.id.clone(), mode: super::owner::RestoreLaunchMode::Automatic,
    }), &mut config).unwrap();
    assert!(owner.install_prepared_launch("restore", 80, 24, Err("provider preparation failed".into())).is_err());
    let stopped = gwt_agent::Session::load(&owner.sessions_dir.join(format!("{}.toml", source.id))).unwrap();
    assert!(!stopped.restore_window_on_startup, "a failed automatic restore must not return next startup");
    assert_eq!(stopped.status, gwt_agent::AgentStatus::Stopped);
}

#[test]
fn continue_work_launch_failure_aborts_without_pausing_candidate_work() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);

    let selected_work_id = "work-selected";
    let candidate_session_id = "candidate-session";
    let now = chrono::Utc::now();
    let mut start = gwt_core::workspace_projection::WorkEvent::new(
        gwt_core::workspace_projection::WorkEventKind::Start,
        selected_work_id,
        now,
    );
    start.title = Some("Continue selected Work".to_string());
    start.owner = Some("Issue #2359".to_string());
    start.agent_session_id = Some("predecessor-session".to_string());
    start.execution_container = Some(
        gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
            branch: Some("work/issue-2359".to_string()),
            worktree_path: Some(repo.clone()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        },
    );
    gwt_core::workspace_projection::record_workspace_work_event(&repo, start)
        .expect("record selected Work");
    gwt_core::workspace_projection::record_workspace_work_event(
        &repo,
        gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            selected_work_id,
            now + chrono::Duration::seconds(1),
        ),
    )
    .expect("complete selected Work");

    let mut runtime = publication_owner_fixture(temp.path(), &repo);
    let window_id = "tab-1::agent-1".to_string();
    let active = super::workspace::ActiveAgentSession {
        window_id: window_id.clone(), session_id: candidate_session_id.to_string(),
        agent_id: "codex".into(), branch_name: "work/issue-2359".into(),
        display_name: "candidate".into(), worktree_path: repo.clone(),
        agent_project_root: repo.display().to_string(),
        runtime_target: gwt_agent::LaunchRuntimeTarget::Host, tab_id: "tab-1".into(),
    };
    runtime
        .active_agent_sessions
        .insert(window_id.clone(), active);

    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        number: 2359,
    };
    gwt::cli::execution_state::materialize_at_launch(
        &repo,
        owner.kind,
        owner.number,
        "predecessor-session",
        "gwt-execute",
        false,
    )
    .expect("materialize predecessor");
    assert!(matches!(
        gwt::cli::execution_state::settle(
            &repo,
            "predecessor-session",
            gwt::cli::execution_state::ExecutionSettlement::Completed,
        )
        .expect("settle predecessor"),
        gwt::cli::execution_state::SettleResult::Settled(_)
    ));
    gwt::cli::execution_state::ensure_generation_ledger(
        &repo,
        owner,
        gwt::cli::execution_state::LegacyActiveDisposition::Unknown,
    )
    .expect("import predecessor");
    let predecessor_binding = gwt::cli::execution_state::current_execution_binding(&repo, owner)
        .expect("read predecessor binding")
        .expect("predecessor binding");
    let request = gwt::cli::execution_state::SuccessorRequest {
        operation_id: "continue-op-1".to_string(),
        principal_id: "gwt-host-continuation".to_string(),
        work_id: Some(selected_work_id.to_string()),
        source: "continue-work:resume".to_string(),
        session_binding_id: "binding-candidate".to_string(),
        initial_session_id: candidate_session_id.to_string(),
        entrypoint: "gwt-execute".to_string(),
        requested_at: now,
    };
    gwt::cli::execution_state::prepare_successor(&repo, owner, &request)
        .expect("prepare successor");
    let planned =
        gwt::cli::execution_state::prepared_successor_execution_binding(&repo, owner, &request)
            .expect("derive successor binding");
    let binding = gwt_agent::SessionExecutionBinding {
        schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
        session_id: candidate_session_id.to_string(),
        repo_hash: detect_repo_hash(&repo).expect("repo hash").to_string(),
        owner_kind: owner.kind.as_str().to_string(),
        owner_number: owner.number,
        identity: planned,
        capability_generation: 1,
    };
    let mut candidate_session =
        gwt_agent::Session::new(&repo, "work/issue-2359", gwt_agent::AgentId::Codex);
    candidate_session.id = candidate_session_id.to_string();
    candidate_session.project_state_root = Some(repo.clone());
    candidate_session.linked_issue_number = Some(owner.number);
    candidate_session
        .set_execution_binding(Some(binding.clone()))
        .expect("bind candidate Session");
    candidate_session
        .save(&runtime.sessions_dir)
        .expect("save candidate Session");
    let candidate_runtime_path =
        gwt_agent::runtime_state_path(&runtime.sessions_dir, candidate_session_id);
    gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running)
        .save(&candidate_runtime_path)
        .expect("save candidate runtime");
    runtime.pending_continue_work.insert(
        window_id.clone(),
        PendingContinueWork {
            client_id: "client-1".to_string(),
            operation_id: "continue-op-1".to_string(),
            work_id: selected_work_id.to_string(),
            project_root: repo.clone(),
            worktree_path: repo.clone(),
            owner,
            work_branch: "work/issue-2359".to_string(),
            work_agent_id: gwt_agent::AgentId::Codex,
            work_agent_session_id: Some("predecessor-session".to_string()),
            execution: PendingContinueWorkExecution::Successor(request),
            binding,
            readiness_nonce: "continue-ready-1".to_string(),
            outcome: gwt::ContinueWorkOutcomeKind::ContinuedConversation,
            resume_context: WorkspaceResumeContext {
                title: Some("Continue selected Work".to_string()),
                owner: Some("Issue #2359".to_string()),
                summary: None,
                next_action: None,
            },
            predecessor_session_id: "predecessor-session".to_string(),
            predecessor_binding,
        },
    );

    let candidate_path = runtime
        .sessions_dir
        .join(format!("{candidate_session_id}.toml"));
    let mut replacement = candidate_session.clone();
    replacement.branch = "work/replacement-race".to_string();
    replacement
        .save(&runtime.sessions_dir)
        .expect("replace candidate after launch validation");
    let replacement_before = fs::read(&candidate_path).expect("read replacement before callback");
    let work_items_path = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&repo);
    let work_items_before = fs::read(&work_items_path).expect("read Work projection before race");
    let work_events_before = tracked_work_event_store_snapshot(&repo);
    let authority_before =
        snapshot_optional_files(&exact_continue_authority_artifacts(&repo, owner));

    let rejected = runtime.launch_error_events_with_continue_work(
        window_id.clone(), "candidate replacement race".into(), None,
    );

    assert!(rejected.iter().any(|event| matches!(
        &event.event,
        BackendEvent::ContinueWorkOutcome {
            outcome: gwt::ContinueWorkOutcomeKind::ConflictUnknown,
            retryable: true,
            ..
        }
    )));
    assert!(runtime.pending_continue_work.contains_key(&window_id));
    assert_eq!(
        fs::read(&candidate_path).expect("read retained replacement"),
        replacement_before,
    );
    assert_eq!(
        fs::read(&work_items_path).expect("read Work projection after race"),
        work_items_before,
    );
    assert_eq!(tracked_work_event_store_snapshot(&repo), work_events_before,);
    assert_optional_files_unchanged(&authority_before);

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        fs::remove_file(&candidate_path).expect("remove branch-replacement candidate");
        let missing_target = runtime.sessions_dir.join("missing-live-continue-candidate");
        symlink(&missing_target, &candidate_path).expect("create dangling live Continue candidate");

        let dangling = runtime.launch_error_events_with_continue_work(
            window_id.clone(), "dangling candidate replacement race".into(), None,
        );

        assert!(
            dangling.iter().any(|event| matches!(
                &event.event,
                BackendEvent::ContinueWorkOutcome {
                    outcome: gwt::ContinueWorkOutcomeKind::Failed,
                    error_code: Some(code),
                    retryable: true,
                    ..
                } if code == "continuation_reconciliation_required"
            )),
            "dangling candidate outcome: {dangling:?}"
        );
        assert!(runtime.pending_continue_work.contains_key(&window_id));
        assert!(fs::symlink_metadata(&candidate_path)
            .expect("dangling Continue Session must remain")
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&candidate_path).unwrap(), missing_target);
        assert_eq!(
            fs::read(&work_items_path).expect("read Work projection after dangling race"),
            work_items_before,
        );
        assert_eq!(tracked_work_event_store_snapshot(&repo), work_events_before,);
        assert_optional_files_unchanged(&authority_before);
        fs::remove_file(&candidate_path).expect("remove dangling Continue candidate");
    }
    candidate_session
        .save(&runtime.sessions_dir)
        .expect("restore exact candidate after race");

    let events = runtime
        .launch_error_events_with_continue_work(window_id.clone(), "candidate spawn failed".into(), None);

    assert!(
        events.iter().any(|event| matches!(
            &event.event,
            BackendEvent::ContinueWorkOutcome {
                operation_id,
                work_id,
                outcome: gwt::ContinueWorkOutcomeKind::Failed,
                error_code: Some(error_code),
                ..
            } if operation_id == "continue-op-1"
                && work_id == selected_work_id
                && error_code == "launch_failed"
        )),
        "pre-activation launch failure must settle the correlated operation",
    );
    assert!(!runtime.pending_continue_work.contains_key(&window_id));
    assert!(!runtime.active_agent_sessions.contains_key(&window_id));
    assert!(
        !runtime
            .sessions_dir
            .join(format!("{candidate_session_id}.toml"))
            .exists(),
        "the exact aborted candidate Session must be discarded",
    );
    assert!(
        !candidate_runtime_path.exists(),
        "the aborted candidate runtime sidecar must be discarded",
    );

    let projection = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("load Work projection")
        .expect("Work projection");
    assert!(
        projection
            .work_items
            .iter()
            .all(|item| item.id != format!("work-session-{candidate_session_id}")),
        "candidate failure must not materialize a ghost Paused Work",
    );
    let selected = projection
        .work_items
        .iter()
        .find(|item| item.id == selected_work_id)
        .expect("selected Work");
    assert_eq!(
        selected.status_category,
        gwt_core::workspace_projection::WorkspaceStatusCategory::Done,
        "the settled predecessor Work must remain unchanged",
    );
}

fn readiness_watch_at_last_extension(
    operation_id: &str,
    output_bytes: u64,
) -> super::launch::ContinueWorkReadinessWatch {
    let mut watch = super::launch::ContinueWorkReadinessWatch::new(operation_id.to_string());
    loop {
        match super::launch::continue_work_readiness_decision(&watch, super::launch::ReadinessPaneEvidence::Live, output_bytes) {
            super::launch::ReadinessDeadlineDecision::Extend(next) => watch = next,
            super::launch::ReadinessDeadlineDecision::HandOff { .. } | super::launch::ReadinessDeadlineDecision::Abort { .. } => {
                return watch
            }
        }
    }
}

#[test]
fn fresh_execution_launch_completion_recovers_prepared_receipt_and_defers_projection_until_ready() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-launch-completion");
    fixture
        .runtime
        .pending_fresh_execution_launches
        .remove(&fixture.window_id);
    fixture
        .runtime
        .active_agent_sessions
        .remove(&fixture.window_id);
    fixture
        .runtime
        .agent_capability_tokens
        .remove(&fixture.window_id);
    let readiness_nonce = "fresh-launch-completion-readiness";
    let (command, args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "ping -n 31 127.0.0.1 >NUL".to_string(),
            ],
        )
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-lc".to_string(), "sleep 30".to_string()],
        )
    };
    assert!(fixture.runtime.readiness_deadlines.is_empty(), "preparation cannot arm readiness");
    let (outbound, mut received) = tokio::sync::mpsc::unbounded_channel();
    fixture.runtime.outbound = outbound;
    fixture.runtime.install_prepared_launch(
        &fixture.window_id, 80, 24,
        Ok((
            super::launch::ProcessLaunch {
                command,
                args,
                env: HashMap::from([
                    (
                        gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV.to_string(),
                        fixture.token.clone(),
                    ),
                    (
                        gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV.to_string(),
                        readiness_nonce.to_string(),
                    ),
                ]),
                remove_env: Vec::new(),
                cwd: Some(fixture.repo.clone()),
                pending_tool_runtime_migration: None,
                resource_policy: None,
            },
            fixture.candidate_session_id.clone(),
            "work/issue-2359".to_string(),
            "Codex".to_string(),
            fixture.repo.clone(),
            gwt_agent::AgentId::Codex,
            Some(fixture.owner.number),
            Some("origin/develop".to_string()),
            gwt_agent::LaunchRuntimeTarget::Host,
            gwt_agent::SessionMode::Normal,
            false,
            super::launch::AgentLaunchRuntimeContext {
                agent_project_root: fixture.repo.display().to_string(),
                expected_execution_identity: gwt_agent::SessionExecutionIdentity::from_session(
                    &gwt_agent::Session::load(&fixture.runtime.sessions_dir.join(format!("{}.toml", fixture.candidate_session_id))).unwrap()
                ).unwrap(),
                active_launch_handshake: None,
            },
        )),
    ).expect("owner PTY handoff");
    let _cleanup = TestPaneCleanup(fixture.runtime.panes[&fixture.window_id].pane.lock().unwrap().shared_pty());
    assert!(fixture.runtime.readiness_deadlines.contains_key(&fixture.window_id), "PTY handoff arms readiness");
    let events: Vec<_> = std::iter::from_fn(|| received.try_recv().ok()).filter_map(|event| match event {
        super::owner::ProjectRuntimeOutput::Frontend(event) => Some(event), _ => None,
    }).collect();

    let pending = fixture
        .runtime
        .pending_fresh_execution_launches
        .get(&fixture.window_id)
        .expect("launch completion must recover the Prepared receipt");
    assert_eq!(pending.operation_id, fixture.operation_id);
    assert_eq!(pending.readiness_nonce, readiness_nonce);
    assert_eq!(pending.binding, fixture.binding);
    assert_eq!(
        gwt::cli::execution_state::current_execution_binding(&fixture.repo, fixture.owner)
            .expect("read pre-readiness binding"),
        Some(fixture.predecessor_binding.clone()),
        "PTY spawn must not activate the fresh generation",
    );
    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::TerminalStatus { detail: Some(detail), .. }
            if detail == "Waiting for authenticated SessionStart..."
    )));

    // Issue #3475: the spawned pane is alive but silent, so the deadline first
    // spends its bounded extension budget.
    assert!(fixture
        .runtime
        .handle_continue_work_ready_timeout(
            &fixture.window_id,
            &super::launch::ContinueWorkReadinessWatch::new(fixture.operation_id.clone()),
        )
        .is_empty());
    // Issue #3482: the terminal deadline hands the launch off instead of
    // killing a pane whose process is still the exact live launch pane.
    let handoff = fixture.runtime.handle_continue_work_ready_timeout(
        &fixture.window_id,
        &readiness_watch_at_last_extension(&fixture.operation_id, 0),
    );
    assert!(!handoff.is_empty());
    assert!(fixture
        .runtime
        .pending_fresh_execution_launches
        .contains_key(&fixture.window_id));
    assert!(fixture.runtime.panes.contains_key(&fixture.window_id));

    // Issue #3482 AC-3: once that pane really dies, the supervised deadline
    // still performs the same bounded rollback.
    fixture
        .runtime
        .stop_window_runtime_without_session_projection(&fixture.window_id);
    fixture
        .runtime
        .window_pty_statuses
        .insert(fixture.window_id.clone(), WindowProcessStatus::Stopped);
    let cleanup = fixture.runtime.handle_continue_work_ready_timeout(
        &fixture.window_id,
        &super::launch::ContinueWorkReadinessWatch {
            handed_off: true,
            ..readiness_watch_at_last_extension(&fixture.operation_id, 0)
        },
    );
    assert!(!cleanup.is_empty());
    assert_pending_fresh_execution_was_rolled_back(&fixture);
}

fn issue_monitor_review_launch_completion(
    repo: &Path,
    session_id: &str,
) -> super::launch::AgentLaunchCompletion {
    let (command, args) = if cfg!(windows) {
        (
            "cmd".to_string(),
            vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                "ping -n 31 127.0.0.1 >NUL".to_string(),
            ],
        )
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-lc".to_string(), "sleep 30".to_string()],
        )
    };
    (
        super::launch::ProcessLaunch {
            command,
            args,
            env: HashMap::new(),
            remove_env: Vec::new(),
            cwd: Some(repo.to_path_buf()),
            pending_tool_runtime_migration: None,
            resource_policy: None,
        },
        session_id.to_string(),
        "work/issue-42".to_string(),
        "Codex".to_string(),
        repo.to_path_buf(),
        gwt_agent::AgentId::Codex,
        Some(42),
        Some("origin/develop".to_string()),
        gwt_agent::LaunchRuntimeTarget::Host,
        gwt_agent::SessionMode::Normal,
        false,
        repo.display().to_string().into(),
    )
}

#[test]
fn review_dispatch_launch_completion_keeps_the_implementation_binding() {
    // Issue #4041: on 2026-09-06 the review dispatches for #4037 / #4033 were
    // ACKed as the Issues' launches, so `launched_issues` moved to the review
    // windows, the implementation claims vanished, and the implementation
    // windows lost their Work authority. A review window's launch completion
    // must leave the Issue's binding, claim, and audit untouched; an ordinary
    // launch completion for the same Issue still binds (and is audited as a
    // replacement, AC-3).
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo-review-dispatch-binding");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    let prefs_path = gwt::issue_monitor_prefs_path_for_repo_path(&repo);
    gwt::save_issue_monitor_prefs(
        &prefs_path,
        &gwt::IssueMonitorPrefs {
            enabled: true,
            autonomous_mode: true,
            launched_issues: vec![gwt::IssueMonitorLaunchedIssue {
                issue_number: 42,
                window_id: "tab-1::agent-impl".to_string(),
            }],
            launched_claims: std::collections::BTreeMap::from([(42, "claim-impl".to_string())]),
            ..gwt::IssueMonitorPrefs::default()
        },
    )
    .expect("seed the running implementation launch");
    let mut runtime = publication_owner_fixture(temp.path(), &repo);
    let review_window_id = "tab-1::agent-review".to_string();
    let result = install_unbound_launch_fixture(&mut runtime,
        review_window_id.clone(),
        Ok(issue_monitor_review_launch_completion(
            &repo,
            "review-session-42",
        )),
    );
    runtime.stop_window_runtime_without_session_projection(&review_window_id);

    result.expect("review owner installs its separate pane");
    let prefs = gwt::load_issue_monitor_prefs(&prefs_path).expect("reload prefs");
    assert_eq!(
        prefs.launched_issues,
        vec![gwt::IssueMonitorLaunchedIssue {
            issue_number: 42,
            window_id: "tab-1::agent-impl".to_string(),
        }],
        "a review dispatch must not take over the implementation binding"
    );
    assert_eq!(
        prefs.launched_claims.get(&42).map(String::as_str),
        Some("claim-impl"),
        "a review dispatch must not drop the implementation claim"
    );
    assert!(
        prefs.requeue_audit.is_empty(),
        "nothing was replaced, so nothing is audited: {:?}",
        prefs.requeue_audit
    );
}

#[test]
fn fresh_execution_session_start_requires_gwt_session_identity_before_nonce_validation() {
    let _env_guard = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedGwtHome::set(temp.path());
    let mut fixture = pending_fresh_execution_fixture(temp.path(), "fresh-foreign-gwt-session");
    let readiness_nonce = fixture
        .runtime
        .pending_fresh_execution_launches
        .get(&fixture.window_id)
        .expect("pending fresh launch")
        .readiness_nonce
        .clone();
    let mut session_start = crate::RuntimeHookEvent {
        kind: crate::RuntimeHookEventKind::RuntimeState, source_event: Some("SessionStart".into()),
        gwt_session_id: Some("foreign-gwt-session".into()), continuation_readiness_nonce: None,
        agent_session_id: None, project_root: None, branch: None, status: Some("Working".into()),
        tool_name: None, message: None, occurred_at: Utc::now().to_rfc3339(),
    };
    session_start.agent_session_id = Some(fixture.candidate_session_id.clone());
    session_start.continuation_readiness_nonce = Some(readiness_nonce);
    session_start.project_root = Some(fixture.repo.display().to_string());
    session_start.branch = Some("work/issue-2359".to_string());

    let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
    fixture.runtime.outbound = sent;
    fixture.runtime.handle_runtime_hook(session_start);
    let events: Vec<_> = std::iter::from_fn(|| received.try_recv().ok()).filter_map(|event| match event {
        super::owner::ProjectRuntimeOutput::Frontend(event) => Some(event), _ => None,
    }).collect();

    assert!(fixture
        .runtime
        .pending_fresh_execution_launches
        .contains_key(&fixture.window_id));
    assert!(fixture
        .runtime
        .active_agent_sessions
        .contains_key(&fixture.window_id));
    assert!(
        fixture
            .issuer
            .prepared_token_is_current(&fixture.token, &fixture.binding),
        "foreign gwt identity must neither activate nor abort the candidate"
    );
    assert!(
        events.iter().all(|outbound| !matches!(
            &outbound.event,
            BackendEvent::TerminalStatus { id, .. } if id == &fixture.window_id
        )),
        "foreign gwt identity must not emit candidate status events: {events:#?}"
    );
}
