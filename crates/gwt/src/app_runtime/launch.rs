//! Session / launch lifecycle split out of `app_runtime/mod.rs` for
//! SPEC-3064 Phase 1 (Pass 2).
//!
//! Owns:
//! - The launch payload types ([`ProcessLaunch`], [`AgentLaunchCompletion`],
//!   [`AgentLaunchResult`]) and the success dispatch bridge
//!   (`dispatch_agent_launch_success`)
//! - [`LaunchWizardMemoryCache`] (session cache backing the Launch Wizard)
//!   and `launch_config_from_persisted_session`
//! - SPEC-2809 launch stage correlation (`next_agent_launch_stage_id`
//!   fed by the `AppRuntime::agent_launch_stage_counter` field per
//!   SPEC-3064 FR-002, `emit_agent_launch_stage`) and the
//!   SPEC-2359 in-flight launch dedup (`INFLIGHT_LAUNCH_TTL`,
//!   `inflight_launch_key`)
//! - Issue<->branch link persistence (`IssueBranchLinkStore`,
//!   `record_issue_branch_link_with_cache_dir`, ...) and the codex managed
//!   hook discovery / trust registration helpers
//! - The launch / spawn / close-work method surface
//!   ([`AppRuntime::handle_launch_complete`], [`AppRuntime::start_window`],
//!   [`AppRuntime::spawn_agent_window_async`], [`AppRuntime::close_work`],
//!   [`AppRuntime::mark_agent_session_stopped`], ...)
//!
//! Behavior-preserving move: `WindowRuntime`, `LaunchWizardSession`, and
//! `AppRuntime::new` stay in `mod.rs` and are reached via `super`.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

pub use gwt::project_runtime::launch::{PendingToolRuntimeMigration, ProcessLaunch};
use gwt::project_runtime::{
    client::{ProjectClient, ProjectConnectionState},
    owner::{CloseExactRequest, LaunchIntent, LaunchReceipt, LaunchRequest, LaunchSettings},
};

#[derive(Clone)]
pub(crate) struct ProjectLaunchCompleted {
    pub(crate) context: super::ProjectContext,
    pub(crate) window_id: String,
    pub(crate) client: ProjectClient,
    pub(crate) result: Result<Option<LaunchReceipt>, String>,
    pub(crate) monitor_failure_committed: bool,
    pub(crate) session: Option<gwt_agent::Session>,
    pub(crate) continuation: Option<(String, String, String)>,
}

#[derive(Debug, Clone)]
pub(crate) struct MonitorPresentationCompleted {
    pub(crate) context: super::ProjectContext,
    pub(crate) delivery_id: String,
    pub(crate) target: CloseExactRequest,
    pub(crate) result: Result<(), String>,
}

#[derive(Debug, Clone)]
pub(crate) struct MonitorPreparationCompleted {
    pub(crate) context: super::ProjectContext,
    pub(crate) delivery_id: String,
    pub(crate) message: String,
    pub(crate) result: Result<(), String>,
}

pub(super) enum ProjectLaunchRequest {
    Agent(LaunchRequest),
    Monitor(LaunchRequest),
    Shell(gwt::project_runtime::owner::ShellRequest),
    Continue(gwt::project_runtime::owner::ContinueRequest),
}

impl std::fmt::Debug for ProjectLaunchCompleted {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProjectLaunchCompleted")
            .field("window_id", &self.window_id)
            .field("context", &self.context)
            .field("ok", &self.result.is_ok())
            .finish_non_exhaustive()
    }
}
use gwt::project_runtime::ActiveLaunchHandshakeCleanup;
#[cfg(test)]
pub(super) use gwt::session_launch::apply_resume_identity_to_session;
use gwt::session_launch::{initialize_launch_session, persist_finalized_launch_session};
use gwt_agent::resolve_host_runner_health_checked;

use super::continuation::{
    bind_durable_launch_recovery_session_identity, clear_durable_launch_recovery,
    compensate_terminalized_genesis_workspace_projection, durable_launch_recovery_exists,
    durable_launch_recovery_session_identity, pending_execution_activation_status,
    pending_fresh_execution_activation_status, persist_durable_launch_recovery,
    persist_durable_launch_recovery_with_identity, DurableLaunchRecoveryKind,
};
use super::{
    active_agent_session_matches_work, agent_launch_purpose_title,
    apply_windows_host_shell_wrapper, combined_window_id,
    finalize_docker_agent_launch_config_with_binding, geometry_to_pty_size,
    install_launch_gwt_bin_env, intake_hook_config_is_disposable, is_ephemeral_worktree_path,
    launch_output_mirror, mark_auto_resume_source_completed, next_window_runtime_incarnation,
    normalize_branch_name, prepare_docker_runtime_for_launch,
    refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode,
    register_codex_managed_hook_trust_in_docker, register_codex_managed_project_trust_in_docker,
    resolve_docker_agent_program_with_binding, resolve_launch_worktree, same_worktree_path,
    save_resumed_workspace_projection, save_start_work_workspace_projection, ActiveAgentSession,
    AgentCapabilityIssuer, AgentKanbanLaunchTarget, AppEventProxy, AppRuntime, DockerLaunchBinding,
    IssueMonitorLaunchDeliveryState, LaunchFeedbackContext, LiveSessionEntry, OutboundEvent, Pane,
    PendingContinueWork, PendingFreshExecutionLaunch, UserEvent, WindowGeometry, WindowPreset,
    WindowProcessStatus, WindowRuntime, WorkspaceResumeContext,
};

#[cfg(test)]
thread_local! {
    static BOUND_PTY_GATE_PROGRAM_HOOK: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn set_bound_pty_gate_program_for_test(program: PathBuf) {
    BOUND_PTY_GATE_PROGRAM_HOOK.with(|slot| *slot.borrow_mut() = Some(program));
}

#[cfg(test)]
fn bound_pty_gate_program() -> Result<PathBuf, String> {
    BOUND_PTY_GATE_PROGRAM_HOOK
        .with(|slot| slot.borrow_mut().take())
        .map_or_else(
            || std::env::current_exe().map_err(|error| error.to_string()),
            Ok,
        )
}

#[cfg(not(test))]
fn bound_pty_gate_program() -> Result<PathBuf, String> {
    let current_exe = std::env::current_exe().map_err(|error| error.to_string())?;
    gwt::pty_start_gate::resolve_pty_start_gate_program(&current_exe)
}

/// SPEC #1921 Phase 86 (#3813): resolve the AgentBootstrap resource policy
/// for a launch whose repository is `repo_path`, handing the build
/// parallelism to build tools through `env` where it is not already pinned. Settings come from
/// the global profile config; `max_active` from the repository's persisted
/// Issue Monitor preferences (missing preferences count as one agent).
fn resolve_agent_resource_launch(
    profile_config_path: &Path,
    repo_path: &Path,
    env: &mut HashMap<String, String>,
) -> Result<Option<gwt_terminal::pty::ProcessPolicy>, String> {
    let settings = if profile_config_path.exists() {
        gwt_config::Settings::load_from_path(profile_config_path).map_err(|error| {
            format!(
                "load agent resource policy from {}: {error}",
                profile_config_path.display()
            )
        })?
    } else {
        gwt_config::Settings::default()
    };
    let max_active =
        gwt::load_issue_monitor_prefs(&gwt::issue_monitor_prefs_path_for_repo_path(repo_path))
            .map_or(1, |prefs| prefs.max_active_agents);
    let logical_cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let resolved = gwt::agent_resource_policy::resolve_agent_resource_policy(
        &settings.agent.resource,
        max_active,
        logical_cores,
    )
    .map_err(|error| format!("agent resource policy: {error}"))?;
    gwt::agent_resource_policy::inject_build_parallelism_env(env, resolved.build_jobs);
    Ok(resolved.process_policy)
}

/// Resolve the trusted PTY start-gate program and its hidden entry arguments.
fn pty_gate_launch_parts() -> Result<(PathBuf, Vec<String>), String> {
    let gate_program = bound_pty_gate_program()
        .map_err(|error| format!("resolve PTY start-gate program: {error}"))?;
    #[cfg(not(test))]
    let gate_args = vec![gwt::pty_start_gate::PTY_START_GATE_ARG.to_string()];
    #[cfg(test)]
    let gate_args = vec![
        "app_runtime::tests::pty_start_gate_helper".to_string(),
        "--exact".to_string(),
        "--nocapture".to_string(),
    ];
    Ok((gate_program, gate_args))
}

#[allow(clippy::too_many_arguments)]
fn pending_fresh_execution_launch_from_session(
    sessions_dir: &Path,
    session_id: &str,
    worktree_path: &Path,
    agent_project_root: &str,
    linked_issue_number: Option<u64>,
    base_branch: Option<String>,
    resume_context: Option<WorkspaceResumeContext>,
    launch_feedback_context: Option<LaunchFeedbackContext>,
    readiness_nonce: &str,
    expected_agent_id: &gwt_agent::AgentId,
) -> Result<PendingFreshExecutionLaunch, String> {
    let session_path = sessions_dir.join(format!("{session_id}.toml"));
    let session = gwt_agent::Session::load(&session_path).map_err(|error| {
        format!(
            "fresh linked-owner launch Session could not be read at {}: {error}",
            session_path.display()
        )
    })?;
    if session.id != session_id
        || &session.agent_id != expected_agent_id
        || !same_worktree_path(&session.worktree_path, worktree_path)
    {
        return Err(
            "fresh linked-owner launch Session does not match its materialized worktree"
                .to_string(),
        );
    }
    let binding = session.execution_binding.clone().ok_or_else(|| {
        "fresh linked-owner launch Session has no Prepared execution binding".to_string()
    })?;
    if binding.session_id != session_id
        || session.linked_issue_number != Some(binding.owner_number)
        || linked_issue_number != Some(binding.owner_number)
    {
        return Err(
            "fresh linked-owner launch owner does not match its persisted Session binding"
                .to_string(),
        );
    }
    let owner_kind = match binding.owner_kind.as_str() {
        "spec" => gwt::cli::execution_state::ExecutionOwnerKind::Spec,
        "issue" => gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        _ => return Err("fresh linked-owner launch owner kind is not canonical".to_string()),
    };
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: owner_kind,
        number: binding.owner_number,
    };
    let ledger = gwt::cli::execution_state::load_generation_ledger(worktree_path, owner)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "fresh linked-owner launch owner ledger is missing".to_string())?;
    let attempt = gwt::cli::execution_state::prepared_fresh_linked_owner_launch_for_session(
        worktree_path,
        owner,
        session_id,
    )
    .map_err(|error| error.to_string())?
    .ok_or_else(|| {
        "fresh linked-owner launch has no unique Prepared successor attempt".to_string()
    })?;
    let expected_status = match attempt.predecessor_status {
        gwt::cli::execution_state::SuccessorPredecessorStatus::Blocked => {
            gwt::cli::execution_state::ExecutionControlStatus::Blocked
        }
        gwt::cli::execution_state::SuccessorPredecessorStatus::Completed => {
            gwt::cli::execution_state::ExecutionControlStatus::Completed
        }
        gwt::cli::execution_state::SuccessorPredecessorStatus::Active => {
            gwt::cli::execution_state::ExecutionControlStatus::Active
        }
    };
    if ledger.current_effective_status() != Some(expected_status) {
        return Err("fresh linked-owner launch predecessor status changed".to_string());
    }
    if !gwt::cli::execution_state::prepared_execution_binding_matches(
        worktree_path,
        owner,
        session_id,
        &binding.identity,
    )
    .map_err(|error| error.to_string())?
    {
        return Err(
            "fresh linked-owner launch Session does not match its Prepared successor".to_string(),
        );
    }
    let predecessor_binding =
        gwt::cli::execution_state::current_execution_binding(worktree_path, owner)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| {
                "fresh linked-owner launch predecessor binding is missing".to_string()
            })?;
    if predecessor_binding == binding.identity {
        return Err(
            "fresh linked-owner launch candidate is already the current generation".to_string(),
        );
    }
    let project_root = session
        .project_state_root
        .clone()
        .or_else(|| {
            (!agent_project_root.trim().is_empty()).then(|| PathBuf::from(agent_project_root))
        })
        .ok_or_else(|| {
            "fresh linked-owner launch canonical Project State root is missing".to_string()
        })?;
    let session_identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
        .map_err(|error| format!("fresh linked-owner Session identity is invalid: {error}"))?
        .ok_or_else(|| "fresh linked-owner Session identity is missing".to_string())?;
    if durable_launch_recovery_session_identity(sessions_dir, session_id)?
        != Some(session_identity.clone())
    {
        return Err(
            "fresh linked-owner Session no longer matches its durable launch identity".to_string(),
        );
    }
    Ok(PendingFreshExecutionLaunch {
        operation_id: attempt.request.operation_id.clone(),
        project_root,
        worktree_path: worktree_path.to_path_buf(),
        owner,
        request: attempt.request,
        binding,
        session_identity,
        readiness_nonce: readiness_nonce.to_string(),
        predecessor_binding,
        base_branch,
        linked_issue_number,
        resume_context,
        launch_feedback_context,
    })
}

fn rollback_materialized_fresh_execution_launch(
    sessions_dir: &Path,
    session_id: &str,
    worktree_path: &Path,
    reason: &str,
    expected_agent_id: &gwt_agent::AgentId,
) -> Result<(), String> {
    let session_path = sessions_dir.join(format!("{session_id}.toml"));
    let session = gwt_agent::Session::load(&session_path).map_err(|error| error.to_string())?;
    let binding = session.execution_binding.clone().ok_or_else(|| {
        "fresh linked-owner rollback cannot prove the candidate Session binding".to_string()
    })?;
    let session_identity = durable_launch_recovery_session_identity(sessions_dir, session_id)?
        .ok_or_else(|| "fresh linked-owner rollback identity is missing".to_string())?;
    if session.id != session_id
        || &session.agent_id != expected_agent_id
        || binding.session_id != session_id
        || !same_worktree_path(&session.worktree_path, worktree_path)
    {
        return Err("fresh linked-owner rollback candidate identity no longer matches".to_string());
    }
    let owner_kind = match binding.owner_kind.as_str() {
        "spec" => gwt::cli::execution_state::ExecutionOwnerKind::Spec,
        "issue" => gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        _ => {
            return Err("fresh linked-owner rollback candidate owner is not canonical".to_string())
        }
    };
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: owner_kind,
        number: binding.owner_number,
    };
    let attempt = gwt::cli::execution_state::prepared_fresh_linked_owner_launch_for_session(
        worktree_path,
        owner,
        session_id,
    )
    .map_err(|error| error.to_string())?
    .ok_or_else(|| "fresh linked-owner rollback found no unique Prepared candidate".to_string())?;
    if !gwt::cli::execution_state::prepared_execution_binding_matches(
        worktree_path,
        owner,
        session_id,
        &binding.identity,
    )
    .map_err(|error| error.to_string())?
    {
        return Err(
            "fresh linked-owner rollback candidate binding is no longer Prepared".to_string(),
        );
    }
    match gwt::cli::execution_state::abort_successor_and_remove_exact_session(
        worktree_path,
        owner,
        &attempt.request,
        reason,
        sessions_dir,
        &session_identity,
        || Ok(()),
    ) {
        Ok(true) => clear_durable_launch_recovery(sessions_dir, session_id),
        Ok(false) => Err(
            "fresh linked-owner rollback retained a Session whose binding no longer matches"
                .to_string(),
        ),
        Err(error) => Err(error.to_string()),
    }
}

#[derive(Clone)]
struct MaterializedGenesisLaunch {
    worktree_path: PathBuf,
    owner: gwt::cli::execution_state::ExecutionOwnerKey,
    session_id: String,
    binding: gwt_agent::SessionExecutionBinding,
    session_identity: gwt_agent::SessionExecutionIdentity,
}

fn materialized_genesis_launch_from_session(
    sessions_dir: &Path,
    session_id: &str,
    worktree_path: &Path,
    project_state_root: &Path,
    branch: &str,
    linked_issue_number: Option<u64>,
    expected_agent_id: &gwt_agent::AgentId,
) -> Result<Option<MaterializedGenesisLaunch>, String> {
    let session_path = sessions_dir.join(format!("{session_id}.toml"));
    match std::fs::symlink_metadata(&session_path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    }
    let session = gwt_agent::Session::load(&session_path).map_err(|error| {
        format!(
            "materialized genesis Session could not be read at {}: {error}",
            session_path.display()
        )
    })?;
    let Some(binding) = session.execution_binding.clone() else {
        return Ok(None);
    };
    if session.id != session_id
        || &session.agent_id != expected_agent_id
        || binding.session_id != session_id
        || !same_worktree_path(&session.worktree_path, worktree_path)
        || session.linked_issue_number != Some(binding.owner_number)
        || linked_issue_number != Some(binding.owner_number)
    {
        return Err(
            "materialized genesis Session no longer matches its launch identity".to_string(),
        );
    }
    let owner_kind = match binding.owner_kind.as_str() {
        "spec" => gwt::cli::execution_state::ExecutionOwnerKind::Spec,
        "issue" => gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        _ => return Err("materialized genesis owner kind is not canonical".to_string()),
    };
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: owner_kind,
        number: binding.owner_number,
    };
    if gwt::cli::execution_state::current_execution_binding(worktree_path, owner)
        .map_err(|error| error.to_string())?
        != Some(binding.identity.clone())
    {
        return Err(
            "materialized genesis Session is not the current execution generation".to_string(),
        );
    }
    let ledger = gwt::cli::execution_state::load_generation_ledger(worktree_path, owner)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "materialized genesis generation ledger is missing".to_string())?;
    if ledger.generations.len() != 1
        || ledger.current_effective_status()
            != Some(gwt::cli::execution_state::ExecutionControlStatus::Active)
    {
        return Ok(None);
    }
    let session_identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
        .map_err(|error| format!("materialized genesis identity is invalid: {error}"))?
        .ok_or_else(|| "materialized genesis identity is missing".to_string())?;
    let mut expected_session =
        gwt_agent::Session::new(worktree_path, branch, expected_agent_id.clone());
    expected_session.id = session_id.to_string();
    expected_session.project_state_root = Some(project_state_root.to_path_buf());
    expected_session.repo_hash = Some(binding.repo_hash.clone());
    expected_session.linked_issue_number = linked_issue_number;
    let expected_session_identity =
        gwt_agent::SessionExecutionIdentity::for_binding(&expected_session, &binding)?;
    if session_identity != expected_session_identity {
        return Err("materialized genesis durable Session identity changed".to_string());
    }
    if let Ok(Some(receipt_identity)) =
        durable_launch_recovery_session_identity(sessions_dir, session_id)
    {
        if receipt_identity != expected_session_identity {
            return Err("materialized genesis recovery identity changed".to_string());
        }
    }
    Ok(Some(MaterializedGenesisLaunch {
        worktree_path: worktree_path.to_path_buf(),
        owner,
        session_id: session_id.to_string(),
        binding,
        session_identity,
    }))
}

fn terminalize_materialized_genesis_launch(
    sessions_dir: &Path,
    genesis: Option<&MaterializedGenesisLaunch>,
    reason: &str,
) -> Result<(), String> {
    let Some(genesis) = genesis else {
        return Ok(());
    };
    let removed = gwt::cli::execution_state::block_genesis_and_remove_exact_session(
        &genesis.worktree_path,
        genesis.owner,
        &genesis.session_id,
        &genesis.binding.identity,
        reason,
        sessions_dir,
        &genesis.session_identity,
        || Ok(()),
    )
    .map_err(|error| error.to_string())?;
    if !removed {
        return Err("terminal genesis Session identity changed before exact cleanup".to_string());
    }
    clear_durable_launch_recovery(sessions_dir, &genesis.session_id)
}

fn terminalized_genesis_failure_detail(
    sessions_dir: &Path,
    genesis: Option<&MaterializedGenesisLaunch>,
    reason: &str,
    detail: impl Into<String>,
) -> String {
    let detail = detail.into();
    let Some(genesis) = genesis else {
        return detail;
    };
    match terminalize_materialized_genesis_launch(sessions_dir, Some(genesis), reason) {
        Ok(()) => format!("{detail}; genesis authority was terminalized"),
        Err(error) => format!(
            "{detail}; failed genesis terminalization retained exact evidence for retry: {error}"
        ),
    }
}

pub(super) fn claim_prepared_manual_successor_launch(
    sessions_dir: &Path,
    project_root: &Path,
    config: &gwt_agent::LaunchConfig,
) -> Result<Option<gwt_agent::SessionActiveLaunchHandshake>, String> {
    let gwt_agent::ExecutionLaunchIntent::PreparedManualSuccessor(binding) =
        &config.execution_intent
    else {
        return Ok(None);
    };
    let owner_kind = match binding.owner_kind.as_str() {
        "spec" => gwt::cli::execution_state::ExecutionOwnerKind::Spec,
        "issue" => gwt::cli::execution_state::ExecutionOwnerKind::Issue,
        _ => return Err("Prepared manual successor owner kind is not canonical".to_string()),
    };
    let owner = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: owner_kind,
        number: binding.owner_number,
    };
    let worktree_path = config
        .working_dir
        .as_deref()
        .ok_or_else(|| "Prepared manual successor has no exact worktree".to_string())?;
    let branch = config
        .branch
        .as_deref()
        .filter(|branch| !branch.trim().is_empty())
        .ok_or_else(|| "Prepared manual successor has no canonical branch".to_string())?;
    let mut candidate = gwt_agent::Session::new(worktree_path, branch, config.agent_id.clone());
    candidate.id = binding.session_id.clone();
    candidate.project_state_root = Some(project_root.to_path_buf());
    candidate.repo_hash = Some(binding.repo_hash.clone());
    candidate.linked_issue_number = Some(owner.number);
    candidate.set_execution_binding(Some(binding.clone()))?;
    candidate.update_status(gwt_agent::AgentStatus::Running);
    let expected =
        bind_durable_launch_recovery_session_identity(sessions_dir, &candidate, binding)?;
    gwt::cli::execution_state::claim_prepared_session_launch(
        &expected.worktree_path,
        owner,
        sessions_dir,
        &candidate,
    )
    .map_err(|error| error.to_string())?
    .map(Some)
    .ok_or_else(|| {
        "Prepared manual successor is already being materialized by another Host".to_string()
    })
}

fn persist_genesis_session_binding_with<F>(
    sessions_dir: &Path,
    session: &mut gwt_agent::Session,
    genesis: &MaterializedGenesisLaunch,
    persist: F,
) -> Result<(), String>
where
    F: FnOnce(&gwt_agent::Session) -> std::io::Result<bool>,
{
    match persist(session) {
        Ok(true) => Ok(()),
        Ok(false) => {
            let _ = session.set_execution_binding(None);
            Err(terminalized_genesis_failure_detail(
                sessions_dir,
                Some(genesis),
                "genesis Session binding persistence conflict",
                "failed to persist the genesis Session binding: same-id Session changed",
            ))
        }
        Err(error) => {
            let _ = session.set_execution_binding(None);
            Err(terminalized_genesis_failure_detail(
                sessions_dir,
                Some(genesis),
                "genesis Session binding persistence failed",
                format!("failed to persist the genesis Session binding: {error}"),
            ))
        }
    }
}

impl AppRuntime {
    pub(crate) fn finalize_tool_runtime_migration_session_start(
        &mut self,
        window_id: &str,
    ) -> Result<(), String> {
        let Some(pending) = self.pending_tool_runtime_migrations.get(window_id).cloned() else {
            return Ok(());
        };
        let active_session = self.active_agent_sessions.get(window_id).ok_or_else(|| {
            "the launched pane has no active Session for provenance migration".to_string()
        })?;
        if active_session.session_id != pending.target_session_id {
            return Err(format!(
                "tool runtime provenance migration target changed from Session {} to {}",
                pending.target_session_id, active_session.session_id
            ));
        }
        persist_lazy_tool_runtime_provenance_migration(&self.sessions_dir, &pending)?;
        self.pending_tool_runtime_migrations.remove(window_id);
        Ok(())
    }
}

fn install_agent_capability_env(
    env: &mut HashMap<String, String>,
    issuer: Option<&AgentCapabilityIssuer>,
    project_root: &Path,
    session_id: &str,
    runtime_target: gwt_agent::LaunchRuntimeTarget,
    container_runtime: Option<&gwt_docker::detect::ResolvedContainerRuntime>,
) -> Result<(), String> {
    install_agent_capability_env_with_binding(
        env,
        issuer,
        project_root,
        session_id,
        None,
        runtime_target,
        container_runtime,
    )
}

fn install_agent_capability_env_with_binding(
    env: &mut HashMap<String, String>,
    issuer: Option<&AgentCapabilityIssuer>,
    project_root: &Path,
    session_id: &str,
    execution_binding: Option<&gwt_agent::SessionExecutionBinding>,
    runtime_target: gwt_agent::LaunchRuntimeTarget,
    container_runtime: Option<&gwt_docker::detect::ResolvedContainerRuntime>,
) -> Result<(), String> {
    let Some(issuer) = issuer else {
        return Ok(());
    };
    let endpoints = preflight_agent_capability_endpoints(
        issuer,
        project_root,
        session_id,
        runtime_target,
        container_runtime,
    )?;
    issue_preflighted_agent_capability_env(
        env,
        issuer,
        project_root,
        session_id,
        execution_binding.map_or(
            AgentCapabilityLaunchAuthority::Unbound,
            AgentCapabilityLaunchAuthority::Active,
        ),
        endpoints,
    )
}

struct PreflightedAgentCapabilityEndpoints {
    forward_url: String,
    pane_websocket_url: String,
}

fn preflight_agent_capability_endpoints(
    issuer: &AgentCapabilityIssuer,
    project_root: &Path,
    session_id: &str,
    runtime_target: gwt_agent::LaunchRuntimeTarget,
    container_runtime: Option<&gwt_docker::detect::ResolvedContainerRuntime>,
) -> Result<PreflightedAgentCapabilityEndpoints, String> {
    issuer.preflight_issue(project_root, session_id)?;
    let runtime_kind = container_runtime.map(gwt_docker::detect::ResolvedContainerRuntime::kind);
    let pane_websocket_url = gwt_agent::pane_websocket_url_for_launch_runtime(
        issuer.pane_websocket_url(),
        issuer.agent_pane_websocket_url(),
        runtime_target,
        runtime_kind,
    )?;
    let forward_url = gwt_agent::hook_forward_url_for_launch_runtime(
        issuer.hook_forward_url(),
        runtime_target,
        runtime_kind,
    )?;
    Ok(PreflightedAgentCapabilityEndpoints {
        forward_url,
        pane_websocket_url,
    })
}

fn issue_preflighted_agent_capability_env(
    env: &mut HashMap<String, String>,
    issuer: &AgentCapabilityIssuer,
    project_root: &Path,
    session_id: &str,
    execution_authority: AgentCapabilityLaunchAuthority<'_>,
    endpoints: PreflightedAgentCapabilityEndpoints,
) -> Result<(), String> {
    let target = match execution_authority {
        AgentCapabilityLaunchAuthority::Unbound => issuer.issue(project_root, session_id)?,
        AgentCapabilityLaunchAuthority::Prepared(binding) => {
            issuer.issue_prepared(project_root, session_id, binding.clone())?
        }
        AgentCapabilityLaunchAuthority::Active(binding) => {
            issuer.issue_bound(project_root, session_id, binding.clone())?
        }
    };
    env.insert(
        gwt_agent::GWT_HOOK_FORWARD_URL_ENV.to_string(),
        endpoints.forward_url,
    );
    env.insert(
        gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV.to_string(),
        target.token,
    );
    env.insert(
        gwt_agent::GWT_PANE_WS_URL_ENV.to_string(),
        endpoints.pane_websocket_url,
    );
    Ok(())
}

#[derive(Clone, Copy)]
enum AgentCapabilityLaunchAuthority<'a> {
    Unbound,
    Prepared(&'a gwt_agent::SessionExecutionBinding),
    Active(&'a gwt_agent::SessionExecutionBinding),
}

/// Issue #3759: best-effort republication of a lost worktree pointer/projection
/// pair from the committed owner ledger, run before a strict authority read.
///
/// The repair is idempotent and never touches the owner ledger. Any failure
/// is logged only: the strict read that follows reports the real state, so a
/// heal error can never mask or replace the authoritative refusal.
pub(crate) fn heal_lost_generation_publication_best_effort(
    worktree: &Path,
    owner: gwt::cli::execution_state::ExecutionOwnerKey,
) {
    use gwt::cli::execution_state::GenerationPublicationHeal;
    match gwt::cli::execution_state::heal_missing_generation_publication(worktree, owner) {
        Ok(GenerationPublicationHeal::Republished) => tracing::warn!(
            owner_kind = owner.kind.as_str(),
            owner_number = owner.number,
            worktree = %worktree.display(),
            "execution generation pointer/projection were missing after ledger ownership; republished from the owner ledger"
        ),
        Ok(GenerationPublicationHeal::ForeignWorktree) => tracing::warn!(
            owner_kind = owner.kind.as_str(),
            owner_number = owner.number,
            worktree = %worktree.display(),
            "execution generation pointer is missing and the current generation belongs to another worktree; left fail-closed"
        ),
        Ok(
            GenerationPublicationHeal::NoLedger
            | GenerationPublicationHeal::AlreadyPublished
            | GenerationPublicationHeal::NotApplicable,
        ) => {}
        Err(error) => tracing::warn!(
            owner_kind = owner.kind.as_str(),
            owner_number = owner.number,
            worktree = %worktree.display(),
            %error,
            "execution generation publication heal failed; the strict authority read decides"
        ),
    }
}

/// Issue #3423 / Issue #4207: install a continuation whose generation is
/// already current and Active.
///
/// Both answers of the resume coordinator land here. `ReboundCurrent`
/// re-validated the predecessor Session against the generation it already
/// held; `SuccessorCreated` minted the next generation *and activated it* in
/// the same lease (`activate_successor_with_session_rebind`). Neither leaves a
/// Prepared attempt behind, so neither can be validated as one — the authority
/// they carry is re-proved against the live owner ledger instead.
struct ActiveContinuationInstall<'a> {
    issuer: Option<&'a AgentCapabilityIssuer>,
    sessions_dir: &'a Path,
    session: &'a gwt_agent::Session,
    project_root: &'a Path,
    worktree: &'a Path,
    owner: gwt::cli::execution_state::ExecutionOwnerKey,
    binding: &'a gwt_agent::SessionExecutionBinding,
    runtime_target: gwt_agent::LaunchRuntimeTarget,
    container_runtime: Option<&'a gwt_docker::detect::ResolvedContainerRuntime>,
    /// How a refusal names this continuation, so the message keeps saying
    /// which launch shape was actually being installed.
    label: &'a str,
}

impl ActiveContinuationInstall<'_> {
    fn install(
        self,
        env: &mut HashMap<String, String>,
    ) -> Result<Option<gwt_agent::SessionActiveLaunchHandshake>, String> {
        let Self {
            issuer,
            sessions_dir,
            session,
            project_root,
            worktree,
            owner,
            binding,
            runtime_target,
            container_runtime,
            label,
        } = self;
        if gwt::cli::execution_state::current_execution_binding(worktree, owner)
            .map_err(|error| error.to_string())?
            .as_ref()
            != Some(&binding.identity)
        {
            return Err(format!(
                "{label} no longer matches the current execution generation"
            ));
        }
        if session.execution_binding.as_ref() != Some(binding) {
            return Err(format!(
                "{label} Session binding changed before capability issuance"
            ));
        }
        let expected = gwt_agent::SessionExecutionIdentity::for_binding(session, binding)?;
        let handshake = gwt::cli::execution_state::begin_active_session_launch_handshake(
            sessions_dir,
            &expected,
        )
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{label} lost the exact Active launch handshake race"))?;
        if let Err(error) = install_agent_capability_env_with_binding(
            env,
            issuer,
            project_root,
            &session.id,
            Some(binding),
            runtime_target,
            container_runtime,
        ) {
            let _ = gwt::cli::execution_state::finish_active_session_launch_handshake(
                sessions_dir,
                &handshake,
            );
            return Err(error);
        }
        Ok(Some(handshake))
    }
}

/// Issue #3625 / SPEC #3393 FR-026: install an authenticated Active resume
/// binding on the Session before capability issuance.
///
/// The continuation coordinator already activated and persisted this exact
/// binding for the owner it names. A Session that lost its linked owner is
/// repaired from the binding; a Session that names a different owner is left
/// untouched and the launch fails closed.
fn install_authenticated_active_resume_binding(
    session: &mut gwt_agent::Session,
    launch_linked_issue_number: &mut Option<u64>,
    binding: &gwt_agent::SessionExecutionBinding,
) -> Result<(), String> {
    if session
        .linked_issue_number
        .is_some_and(|owner_number| owner_number != binding.owner_number)
    {
        return Err(
            "Authenticated Resume owner does not match the linked Session owner".to_string(),
        );
    }

    session.id = binding.session_id.clone();
    session.linked_issue_number = Some(binding.owner_number);
    session.set_execution_binding(Some(binding.clone()))?;
    *launch_linked_issue_number = Some(binding.owner_number);
    Ok(())
}

/// SPEC #3248 FR-239 / AS-216: drop the producing owner when this launch opens
/// a *delivered* one — closed, with its whole source state already in the
/// configured base.
///
/// Dropping it here is what makes Inspection zero-mutation: no Execution
/// Control Record, no Work, no action obligation, and therefore no
/// verification, commit, push, or PR is ever demanded of a session that has
/// nothing to deliver. That demand is the bug — an already shipped Issue could
/// only settle as terminally Blocked, because no new PR existed to point at.
///
/// The GitHub Issue is never touched either way. Only an explicit follow-up
/// intent produces against a delivered owner (FR-240); ambiguity about the
/// source surface falls to Inspection rather than to producing work.
fn producing_owner_after_delivery_check(
    worktree: &Path,
    producing_owner: Option<gwt::cli::execution_state::ExecutionOwnerKey>,
    explicit_follow_up: bool,
) -> Option<gwt::cli::execution_state::ExecutionOwnerKey> {
    producing_owner.filter(|owner| {
        let disposition = gwt::cli::delivered_owner::classify_launch_for_owner(
            worktree,
            worktree,
            owner.number,
            if explicit_follow_up {
                gwt::cli::delivered_owner::FollowUpIntent::ExplicitFollowUp
            } else {
                gwt::cli::delivered_owner::FollowUpIntent::Default
            },
        );
        if disposition.is_inspection() {
            tracing::info!(
                owner = owner.number,
                disposition = disposition.describe(),
                "delivered owner opens for inspection; no execution was materialized"
            );
        }
        !disposition.is_inspection()
    })
}

#[cfg(test)]
mod delivered_owner_launch_tests {
    use super::*;

    fn git(worktree: &Path, args: &[&str]) {
        let status = gwt_core::process::hidden_command("git")
            .arg("-C")
            .arg(worktree)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// A worktree whose `origin/develop` already contains its whole source
    /// state — the shape a delivered owner leaves behind.
    fn delivered_worktree(worktree: &Path) {
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "t@example.com"],
            vec!["config", "user.name", "t"],
            vec![
                "remote",
                "add",
                "origin",
                "https://example.com/t/delivered-owner.git",
            ],
            vec!["commit", "--allow-empty", "-qm", "init"],
            vec!["update-ref", "refs/remotes/origin/develop", "HEAD"],
            vec!["checkout", "-q", "-b", "work/issue-3290"],
        ] {
            git(worktree, &args);
        }
    }

    fn cache_owner_state(worktree: &Path, number: u64, state: &str) {
        let root = gwt::issue_cache::issue_cache_root_for_repo_path(worktree)
            .expect("the fixture repo resolves a repo hash");
        let dir = root.join(number.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("meta.json"),
            serde_json::json!({"number": number, "state": state, "labels": []}).to_string(),
        )
        .unwrap();
    }

    fn owner(number: u64) -> gwt::cli::execution_state::ExecutionOwnerKey {
        gwt::cli::execution_state::ExecutionOwnerKey {
            kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
            number,
        }
    }

    // AC-1 / AS-216: opening a closed, zero-diff owner drops the producing
    // owner, which is what keeps the launch zero-mutation.
    #[test]
    fn a_delivered_owner_opens_for_inspection() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        delivered_worktree(dir.path());
        cache_owner_state(dir.path(), 3290, "closed");

        assert_eq!(
            producing_owner_after_delivery_check(dir.path(), Some(owner(3290)), false),
            None,
            "a delivered owner materializes no execution"
        );
    }

    // AC-1 / AS-217: an explicit follow-up is the one intent that produces
    // against a delivered owner.
    #[test]
    fn an_explicit_follow_up_produces_against_a_delivered_owner() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        delivered_worktree(dir.path());
        cache_owner_state(dir.path(), 3290, "closed");

        assert_eq!(
            producing_owner_after_delivery_check(dir.path(), Some(owner(3290)), true),
            Some(owner(3290))
        );
    }

    // AC-1: an open owner, and a closed owner that still holds source work,
    // both keep the unchanged producing path. This is the regression that
    // matters most — the check must not quietly stop ordinary launches.
    #[test]
    fn open_owners_and_undelivered_source_keep_producing() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        delivered_worktree(dir.path());
        cache_owner_state(dir.path(), 4545, "open");
        assert_eq!(
            producing_owner_after_delivery_check(dir.path(), Some(owner(4545)), false),
            Some(owner(4545)),
            "an open owner is never delivered"
        );

        // An owner the cache does not know is not evidence of delivery.
        assert_eq!(
            producing_owner_after_delivery_check(dir.path(), Some(owner(9999)), false),
            Some(owner(9999))
        );

        cache_owner_state(dir.path(), 3290, "closed");
        std::fs::create_dir_all(dir.path().join("crates/gwt/src")).unwrap();
        std::fs::write(dir.path().join("crates/gwt/src/new.rs"), "pub fn x() {}\n").unwrap();
        assert_eq!(
            producing_owner_after_delivery_check(dir.path(), Some(owner(3290)), false),
            Some(owner(3290)),
            "a closed owner with undelivered source still produces"
        );
    }

    // AC-1: a launch with no linked owner is untouched by the check.
    #[test]
    fn an_unlinked_launch_is_unaffected() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            producing_owner_after_delivery_check(dir.path(), None, false),
            None
        );
    }
}

struct FinalizedAgentCapabilityLaunch<'a> {
    issuer: Option<&'a AgentCapabilityIssuer>,
    sessions_dir: &'a Path,
    session: &'a mut gwt_agent::Session,
    project_root: &'a Path,
    worktree: &'a Path,
    producing_owner: Option<gwt::cli::execution_state::ExecutionOwnerKey>,
    prepared_continuation: Option<&'a gwt_agent::SessionExecutionBinding>,
    /// Issue #3423: a `ReboundCurrent` continuation re-validated the current
    /// generation for the predecessor Session. It carries no Prepared attempt,
    /// so it installs as Active authority instead of the Prepared path.
    rebound_continuation: Option<&'a gwt_agent::SessionExecutionBinding>,
    execution_entrypoint: &'a str,
    runtime_target: gwt_agent::LaunchRuntimeTarget,
    container_runtime: Option<&'a gwt_docker::detect::ResolvedContainerRuntime>,
    /// Issue #4543 AC-5: the Permission Mode Decision this launch was
    /// materialized under, recorded onto the Execution Control Record this
    /// install creates. `None` for the test installs that stand a record up
    /// without a `LaunchConfig`.
    permission_decision: Option<&'a gwt_agent::PermissionModeDecision>,
}

impl FinalizedAgentCapabilityLaunch<'_> {
    #[cfg(test)]
    fn install(
        self,
        env: &mut HashMap<String, String>,
    ) -> Result<Option<gwt_agent::SessionActiveLaunchHandshake>, String> {
        self.install_with_prepared_claim(env, None)
    }

    fn install_with_prepared_claim(
        self,
        env: &mut HashMap<String, String>,
        prepared_claim: Option<&gwt_agent::SessionActiveLaunchHandshake>,
    ) -> Result<Option<gwt_agent::SessionActiveLaunchHandshake>, String> {
        let Self {
            issuer,
            sessions_dir,
            session,
            project_root,
            worktree,
            producing_owner,
            prepared_continuation,
            rebound_continuation,
            execution_entrypoint,
            runtime_target,
            container_runtime,
            permission_decision,
        } = self;
        if let Some(binding) = prepared_continuation {
            if producing_owner.is_some() {
                return Err(
                    "Prepared continuation cannot enter the genesis execution launch path"
                        .to_string(),
                );
            }
            let issuer = issuer.ok_or_else(|| {
                "Prepared continuation is missing its Host capability issuer".to_string()
            })?;
            if session.execution_binding.as_ref() != Some(binding) {
                return Err(
                    "Prepared continuation Session binding changed before capability issuance"
                        .to_string(),
                );
            }
            let owner_kind = match binding.owner_kind.as_str() {
                "spec" => gwt::cli::execution_state::ExecutionOwnerKind::Spec,
                "issue" => gwt::cli::execution_state::ExecutionOwnerKind::Issue,
                _ => return Err("Prepared continuation owner kind is not canonical".to_string()),
            };
            let owner = gwt::cli::execution_state::ExecutionOwnerKey {
                kind: owner_kind,
                number: binding.owner_number,
            };
            if !gwt::cli::execution_state::prepared_execution_binding_matches(
                worktree,
                owner,
                &session.id,
                &binding.identity,
            )
            .map_err(|error| error.to_string())?
            {
                // Issue #4207 AC-2: a binding that is already the current
                // generation is not a stale Prepared attempt — it is Active
                // authority that was activated before it got here. Recover it
                // as such instead of refusing, or the owner is parked for as
                // long as the label disagrees with the ledger. Anything that
                // is neither Prepared nor current is a genuine mismatch and
                // still fails closed.
                //
                // A launch that already holds an Active claim for this exact
                // Session is excluded: this arm would have to take a second
                // handshake over the one the caller is holding, and the caller
                // owns finishing that one. Only the manual successor path
                // arrives with a claim, and it carries a real Prepared attempt.
                if prepared_claim.is_none()
                    && gwt::cli::execution_state::current_execution_binding(worktree, owner)
                        .map_err(|error| error.to_string())?
                        .as_ref()
                        == Some(&binding.identity)
                {
                    return ActiveContinuationInstall {
                        issuer: Some(issuer),
                        sessions_dir,
                        session,
                        project_root,
                        worktree,
                        owner,
                        binding,
                        runtime_target,
                        container_runtime,
                        label: "Prepared continuation",
                    }
                    .install(env);
                }
                return Err(
                    "Prepared continuation no longer matches its owner generation attempt"
                        .to_string(),
                );
            }
            let expected = gwt_agent::SessionExecutionIdentity::for_binding(session, binding)?;
            if let Some(claim) = prepared_claim {
                if claim.execution_identity != expected {
                    return Err(
                        "Prepared continuation launch claim does not match the exact Session"
                            .to_string(),
                    );
                }
                if !session
                    .save_if_execution_identity_matches(sessions_dir, &expected)
                    .map_err(|error| error.to_string())?
                {
                    return Err(
                        "Prepared continuation Session claim changed before capability issuance"
                            .to_string(),
                    );
                }
            } else {
                match session.save_if_absent(sessions_dir) {
                Ok(true) => {}
                Ok(false) => {
                    return Err(
                        "Prepared continuation Session already exists; reconcile the operation before retrying"
                            .to_string(),
                    )
                }
                Err(error) => {
                    return Err(format!(
                        "failed to create the Prepared continuation Session binding before capability issuance: {error}"
                    ))
                }
                }
            }
            let endpoints = preflight_agent_capability_endpoints(
                issuer,
                project_root,
                &session.id,
                runtime_target,
                container_runtime,
            )?;
            issue_preflighted_agent_capability_env(
                env,
                issuer,
                project_root,
                &session.id,
                AgentCapabilityLaunchAuthority::Prepared(binding),
                endpoints,
            )?;
            return Ok(prepared_claim.cloned());
        }
        if let Some(binding) = rebound_continuation {
            // Issue #3423: the continuation coordinator re-validated and
            // persisted this binding for the predecessor Session
            // (`ReboundCurrent`). There is no Prepared attempt to activate —
            // re-check the binding against the live owner ledger and issue
            // Active authority for the in-place relaunch.
            if producing_owner.is_some() {
                return Err(
                    "Rebound continuation cannot enter the genesis execution launch path"
                        .to_string(),
                );
            }
            let owner_kind = match binding.owner_kind.as_str() {
                "spec" => gwt::cli::execution_state::ExecutionOwnerKind::Spec,
                "issue" => gwt::cli::execution_state::ExecutionOwnerKind::Issue,
                _ => return Err("Rebound continuation owner kind is not canonical".to_string()),
            };
            let owner = gwt::cli::execution_state::ExecutionOwnerKey {
                kind: owner_kind,
                number: binding.owner_number,
            };
            return ActiveContinuationInstall {
                issuer,
                sessions_dir,
                session,
                project_root,
                worktree,
                owner,
                binding,
                runtime_target,
                container_runtime,
                label: "Rebound continuation",
            }
            .install(env);
        }
        let Some(owner) = producing_owner else {
            install_agent_capability_env(
                env,
                issuer,
                project_root,
                &session.id,
                runtime_target,
                container_runtime,
            )?;
            return Ok(None);
        };
        let issuer = issuer.ok_or_else(|| {
            "producing launch is missing its Host capability issuer; no execution was materialized"
                .to_string()
        })?;
        let endpoints = preflight_agent_capability_endpoints(
            issuer,
            project_root,
            &session.id,
            runtime_target,
            container_runtime,
        )?;

        // Issue #3759: the owner ledger commits before the worktree
        // pointer/projection pair, and trusted-store GC of a removed
        // worktree drops that pair while the ledger stays. Rebuild a lost
        // publication from the ledger before the strict authority read
        // below; otherwise every relaunch on this worktree dies before the
        // PTY and burns the Issue Monitor retry budget. A heal failure is
        // logged and the strict read reports the real state.
        heal_lost_generation_publication_best_effort(worktree, owner);
        super::continuation::reconcile_unindexed_prepared_fresh_launches(
            sessions_dir,
            worktree,
            owner,
        )?;
        let mut current_binding =
            gwt::cli::execution_state::current_execution_binding(worktree, owner)
                .map_err(|error| error.to_string())?;
        if current_binding.is_none()
            && gwt::cli::execution_state::load(worktree)
                .map_err(|error| error.to_string())?
                .is_some_and(|legacy| {
                    legacy.owner_kind == owner.kind
                        && legacy.owner_number == owner.number
                        && legacy.status
                            == gwt::cli::execution_state::ExecutionControlStatus::Blocked
                })
        {
            // A pre-generation terminal ECR is still authoritative audit
            // evidence. Import its exact bytes before any launch writer can
            // materialize a new Active record over it; the ordinary Blocked
            // successor transaction below then owns readiness/activation.
            gwt::cli::execution_state::ensure_generation_ledger(
                worktree,
                owner,
                gwt::cli::execution_state::LegacyActiveDisposition::Unknown,
            )
            .map_err(|error| error.to_string())?;
            current_binding = gwt::cli::execution_state::current_execution_binding(worktree, owner)
                .map_err(|error| error.to_string())?;
        }
        if let Some(current) = current_binding {
            let ledger = gwt::cli::execution_state::load_generation_ledger(worktree, owner)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| {
                    "the current execution binding has no integrity-valid owner ledger".to_string()
                })?;
            // Issue #3457 / Issue #3472: only an Active generation whose
            // holder can still return legitimately blocks a fresh launch.
            // Blocked and Completed predecessors are terminal — they can never
            // produce again — so they always release to a successor, and an
            // Active holder with decisive dead-runtime evidence is superseded
            // through the exact terminal proof transaction instead of
            // refusing forever.
            enum FreshSuccessorRoute {
                Blocked,
                Completed,
                DeadHolder(
                    Box<gwt_agent::SessionExecutionIdentity>,
                    gwt_agent::ManualLaunchRuntimeEvidence,
                ),
                /// SPEC #3590 FR-001: the holder is alive and keeps producing.
                Concurrent,
            }
            let route = match ledger.current_effective_status() {
                Some(gwt::cli::execution_state::ExecutionControlStatus::Blocked) => {
                    FreshSuccessorRoute::Blocked
                }
                Some(gwt::cli::execution_state::ExecutionControlStatus::Completed) => {
                    FreshSuccessorRoute::Completed
                }
                _ => match gwt::cli::execution_state::unreachable_current_generation_holder(
                    sessions_dir,
                    worktree,
                    owner,
                )
                .map_err(|error| error.to_string())?
                {
                    Some((holder, evidence)) => {
                        FreshSuccessorRoute::DeadHolder(Box::new(holder), evidence)
                    }
                    // SPEC #3590 FR-001 / FR-002: a live Active holder is no
                    // longer a reason to refuse. The launch starts its own
                    // generation beside the holder's, and both Sessions settle
                    // the generation they own (FR-009).
                    //
                    // The one case that is not concurrency is this exact
                    // Session relaunching itself: its own generation is mid
                    // transaction, so a second generation for the same Session
                    // would strand the first. That is a same-lifetime resume,
                    // and Continue work owns it.
                    None => {
                        if gwt::cli::execution_state::load(worktree)
                            .map_err(|error| error.to_string())?
                            .is_some_and(|record| record.primary_session_id == session.id)
                        {
                            return Err(format!(
                                "this Session already holds an unreconciled active execution generation for {} #{}; use Continue work to resume it, or run the execution.status JSON operation for the exact recovery route",
                                owner.kind.as_str(),
                                owner.number,
                            ));
                        }
                        // Issue #4200 AC-2: concurrency is for a holder that is
                        // actually producing. A launch that died before its
                        // agent ever authenticated — a directory-trust prompt is
                        // how it happens in production — leaves a holder that
                        // every liveness reading here is structurally unable to
                        // tell apart from a live one, so its generation would
                        // otherwise stay Active forever and every later launch
                        // would file itself beside a producer that does not
                        // exist. The holder's own lifecycle record settles it: a
                        // Session that never delivered a hook never ran a turn,
                        // and terminalizing it interrupts nothing. Anything less
                        // certain than that — including an agent still inside the
                        // start-up grace — falls through to concurrency.
                        match gwt::cli::execution_state::release_unstarted_launch_generation(
                            worktree,
                            owner,
                            sessions_dir,
                            "the launch holding this generation never started an agent",
                        ) {
                            Ok(gwt::cli::execution_state::LaunchGenerationRelease::Released {
                                generation_id,
                                holder_session_id,
                            }) => {
                                tracing::info!(
                                    owner = owner.number,
                                    %generation_id,
                                    %holder_session_id,
                                    "released an execution generation whose launch never started an agent"
                                );
                                FreshSuccessorRoute::Blocked
                            }
                            _ => FreshSuccessorRoute::Concurrent,
                        }
                    }
                },
            };

            let repo_hash = session
                .repo_hash
                .clone()
                .filter(|repo_hash| !repo_hash.trim().is_empty())
                .ok_or_else(|| {
                    "producing Session is missing its canonical repository hash".to_string()
                })?;
            let source = match &route {
                FreshSuccessorRoute::Completed => {
                    gwt::cli::execution_state::MANUAL_COMPLETED_OWNER_LAUNCH_SOURCE
                }
                FreshSuccessorRoute::Blocked | FreshSuccessorRoute::DeadHolder(..) => {
                    gwt::cli::execution_state::FRESH_LINKED_OWNER_LAUNCH_SOURCE
                }
                FreshSuccessorRoute::Concurrent => {
                    gwt::cli::execution_state::CONCURRENT_LINKED_OWNER_LAUNCH_SOURCE
                }
            };
            let request = gwt::cli::execution_state::SuccessorRequest {
                operation_id: format!("fresh-launch-{}", uuid::Uuid::new_v4()),
                principal_id: "gwt-host-launch".to_string(),
                work_id: None,
                source: source.to_string(),
                session_binding_id: uuid::Uuid::new_v4().to_string(),
                initial_session_id: session.id.clone(),
                entrypoint: execution_entrypoint.to_string(),
                requested_at: chrono::Utc::now(),
            };
            persist_durable_launch_recovery(
                sessions_dir,
                DurableLaunchRecoveryKind::FreshSuccessor {
                    operation_id: request.operation_id.clone(),
                },
                &session.id,
                project_root,
                worktree,
                owner,
                None,
                None,
            )?;
            let prepared = match &route {
                FreshSuccessorRoute::DeadHolder(holder, evidence) => {
                    gwt::cli::execution_state::prepare_exact_terminal_active_successor(
                        worktree,
                        owner,
                        &request,
                        sessions_dir,
                        holder,
                        *evidence,
                        "holder Host exited without settling its execution generation",
                    )
                    .map(|_| ())
                }
                // A settled Completed predecessor needs no liveness proof: the
                // holder already handed its authority back, so the transaction
                // only has to re-prove that the exact generation it settled is
                // still the current one.
                FreshSuccessorRoute::Completed => {
                    gwt::cli::execution_state::prepare_exact_manual_launch_successor(
                        worktree,
                        owner,
                        &request,
                        gwt::cli::execution_state::ExactManualLaunchPredecessor {
                            sessions_dir,
                            session: None,
                            runtime: None,
                            binding: &current,
                            status:
                                gwt::cli::execution_state::SuccessorPredecessorStatus::Completed,
                            terminal_reason:
                                "predecessor generation settled Completed before this launch",
                        },
                    )
                    .map(|_| ())
                }
                FreshSuccessorRoute::Blocked => {
                    gwt::cli::execution_state::prepare_fresh_linked_owner_launch_successor(
                        worktree, owner, &request,
                    )
                    .map(|_| ())
                }
                // The live predecessor is left untouched on purpose: no
                // lifecycle event, no fence, no binding change.
                FreshSuccessorRoute::Concurrent => {
                    gwt::cli::execution_state::prepare_concurrent_linked_owner_launch_successor(
                        worktree, owner, &request,
                    )
                    .map(|_| ())
                }
            };
            if let Err(error) = prepared {
                if gwt::cli::execution_state::continuation_attempt_for_operation(
                    worktree,
                    owner,
                    &request.operation_id,
                )
                .is_ok_and(|attempt| attempt.is_none())
                {
                    let _ = clear_durable_launch_recovery(sessions_dir, &session.id);
                }
                return Err(error.to_string());
            }
            let abort_prepared = |reason: &str| {
                gwt::cli::execution_state::abort_successor(worktree, owner, &request, reason)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            };
            let identity = match gwt::cli::execution_state::prepared_successor_execution_binding(
                worktree, owner, &request,
            ) {
                Ok(identity) => identity,
                Err(error) => {
                    let abort = abort_prepared("fresh launch binding derivation failed");
                    if abort.is_ok() {
                        let _ = clear_durable_launch_recovery(sessions_dir, &session.id);
                    }
                    return Err(match abort {
                        Ok(()) => error.to_string(),
                        Err(abort_error) => format!(
                            "{error}; failed to abort fresh launch successor: {abort_error}"
                        ),
                    });
                }
            };
            let binding = gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: session.id.clone(),
                repo_hash,
                owner_kind: owner.kind.as_str().to_string(),
                owner_number: owner.number,
                identity,
                capability_generation: 1,
            };
            let session_identity =
                gwt_agent::SessionExecutionIdentity::for_binding(session, &binding)?;
            let unbound_session_snapshot = session.clone();
            if let Err(error) = persist_durable_launch_recovery_with_identity(
                sessions_dir,
                DurableLaunchRecoveryKind::FreshSuccessor {
                    operation_id: request.operation_id.clone(),
                },
                &session.id,
                project_root,
                worktree,
                owner,
                Some(&binding),
                Some(&session.agent_id),
                Some(&session_identity),
            ) {
                let abort = abort_prepared("fresh launch recovery binding persistence failed");
                if abort.is_ok() {
                    let _ = clear_durable_launch_recovery(sessions_dir, &session.id);
                }
                return Err(match abort {
                    Ok(()) => format!(
                        "failed to persist exact fresh launch recovery binding: {error}"
                    ),
                    Err(abort_error) => format!(
                        "failed to persist exact fresh launch recovery binding: {error}; failed to abort fresh launch successor: {abort_error}"
                    ),
                });
            }
            if let Err(error) = session.set_execution_binding(Some(binding.clone())) {
                let abort = abort_prepared("fresh launch Session binding failed");
                if abort.is_ok() {
                    let _ = clear_durable_launch_recovery(sessions_dir, &session.id);
                }
                return Err(match abort {
                    Ok(()) => error,
                    Err(abort_error) => {
                        format!("{error}; failed to abort fresh launch successor: {abort_error}")
                    }
                });
            }
            let save_result = session
                .save_if_absent_or_unchanged(sessions_dir, &unbound_session_snapshot)
                .and_then(|saved| {
                    if saved {
                        Ok(())
                    } else {
                        Err(std::io::Error::new(
                            std::io::ErrorKind::AlreadyExists,
                            "same-id Session already exists",
                        ))
                    }
                });
            if let Err(error) = save_result {
                let _ = session.set_execution_binding(None);
                let cleanup = gwt::cli::execution_state::abort_successor_and_remove_exact_session(
                    worktree,
                    owner,
                    &request,
                    "fresh launch Session persistence failed",
                    sessions_dir,
                    &session_identity,
                    || Ok(()),
                );
                if cleanup.as_ref().is_ok_and(|removed| *removed) {
                    let _ = clear_durable_launch_recovery(sessions_dir, &session.id);
                }
                return Err(format!(
                    "failed to persist fresh launch Session binding: {error}; exact rollback: {}",
                    cleanup
                        .err()
                        .map(|error| error.to_string())
                        .unwrap_or_else(|| "retained replacement".to_string())
                ));
            }
            if let Err(error) = issue_preflighted_agent_capability_env(
                env,
                issuer,
                project_root,
                &session.id,
                AgentCapabilityLaunchAuthority::Prepared(&binding),
                endpoints,
            ) {
                let cleanup = gwt::cli::execution_state::abort_successor_and_remove_exact_session(
                    worktree,
                    owner,
                    &request,
                    "fresh launch capability issuance failed",
                    sessions_dir,
                    &session_identity,
                    || Ok(()),
                );
                return Err(match cleanup {
                    Ok(true) => {
                        let _ = clear_durable_launch_recovery(sessions_dir, &session.id);
                        error
                    }
                    Ok(false) => {
                        format!("{error}; fresh launch rollback retained a replacement Session")
                    }
                    Err(cleanup_error) => format!(
                        "{error}; fresh launch rollback retained exact evidence: {cleanup_error}"
                    ),
                });
            }
            env.insert(
                gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV.to_string(),
                uuid::Uuid::new_v4().to_string(),
            );
            return Ok(None);
        }

        let repo_hash = session
            .repo_hash
            .clone()
            .filter(|repo_hash| !repo_hash.trim().is_empty())
            .ok_or_else(|| {
                "producing Session is missing its canonical repository hash".to_string()
            })?;
        persist_durable_launch_recovery(
            sessions_dir,
            DurableLaunchRecoveryKind::Genesis,
            &session.id,
            project_root,
            worktree,
            owner,
            None,
            None,
        )?;
        gwt::cli::execution_state::materialize_at_launch_with_permission_decision(
            worktree,
            owner.kind,
            owner.number,
            &session.id,
            execution_entrypoint,
            false,
            permission_decision,
        )
        .map_err(|error| error.to_string())?;
        gwt::cli::execution_state::ensure_generation_ledger(
            worktree,
            owner,
            gwt::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .map_err(|error| error.to_string())?;
        let identity = gwt::cli::execution_state::current_execution_binding(worktree, owner)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| {
                "execution generation materialization did not publish a current binding".to_string()
            })?;
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash,
            owner_kind: owner.kind.as_str().to_string(),
            owner_number: owner.number,
            identity,
            capability_generation: 1,
        };
        let session_identity = gwt_agent::SessionExecutionIdentity::for_binding(session, &binding)?;
        let unbound_session_snapshot = session.clone();
        let genesis_session_id = session.id.clone();
        let terminalize_genesis = |reason: &str| {
            gwt::cli::execution_state::block_uncommitted_genesis_launch(
                worktree,
                owner,
                &genesis_session_id,
                &binding.identity,
                reason,
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
        };
        if let Err(error) = persist_durable_launch_recovery_with_identity(
            sessions_dir,
            DurableLaunchRecoveryKind::Genesis,
            &session.id,
            project_root,
            worktree,
            owner,
            Some(&binding),
            Some(&session.agent_id),
            Some(&session_identity),
        ) {
            let terminalized = terminalize_genesis("genesis recovery binding persistence failed");
            if terminalized.is_ok() {
                let _ = clear_durable_launch_recovery(sessions_dir, &genesis_session_id);
            }
            return Err(match terminalized {
                Ok(()) => {
                    format!("failed to persist exact genesis recovery binding: {error}")
                }
                Err(terminal_error) => format!(
                    "failed to persist exact genesis recovery binding: {error}; failed to terminalize the generation: {terminal_error}"
                ),
            });
        }
        if let Err(error) = session.set_execution_binding(Some(binding.clone())) {
            let terminalized = terminalize_genesis("genesis Session binding validation failed");
            if terminalized.is_ok() {
                let _ = clear_durable_launch_recovery(sessions_dir, &genesis_session_id);
            }
            return Err(match terminalized {
                Ok(()) => format!(
                    "genesis Session binding validation failed and the generation was terminally Blocked: {error}"
                ),
                Err(terminal_error) => format!(
                    "genesis Session binding validation failed: {error}; failed to terminalize the generation: {terminal_error}"
                ),
            });
        }
        let genesis = MaterializedGenesisLaunch {
            worktree_path: worktree.to_path_buf(),
            owner,
            session_id: genesis_session_id.clone(),
            binding: binding.clone(),
            session_identity: session_identity.clone(),
        };
        persist_genesis_session_binding_with(sessions_dir, session, &genesis, |session| {
            session.save_if_absent_or_unchanged(sessions_dir, &unbound_session_snapshot)
        })?;

        match issue_preflighted_agent_capability_env(
            env,
            issuer,
            project_root,
            &session.id,
            AgentCapabilityLaunchAuthority::Active(&binding),
            endpoints,
        ) {
            Ok(()) => Ok(None),
            Err(error) => {
                let cleanup = gwt::cli::execution_state::block_genesis_and_remove_exact_session(
                    worktree,
                    owner,
                    &genesis_session_id,
                    &binding.identity,
                    "genesis capability issuance failed",
                    sessions_dir,
                    &session_identity,
                    || Ok(()),
                );
                if cleanup.as_ref().is_ok_and(|removed| *removed) {
                    let _ = session.set_execution_binding(None);
                }
                match cleanup {
                    Ok(true) => {
                        let _ = clear_durable_launch_recovery(sessions_dir, &genesis_session_id);
                        Err(error)
                    }
                    Ok(false) => Err(format!(
                        "{error}; genesis failure retained a replacement Session"
                    )),
                    Err(cleanup_error) => Err(format!(
                        "{error}; genesis failure retained exact recovery evidence: {cleanup_error}"
                    )),
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentLaunchRuntimeContext {
    pub(crate) agent_project_root: String,
    pub(crate) expected_execution_identity: Option<gwt_agent::SessionExecutionIdentity>,
    pub(crate) active_launch_handshake: Option<gwt_agent::SessionActiveLaunchHandshake>,
}

impl From<String> for AgentLaunchRuntimeContext {
    fn from(agent_project_root: String) -> Self {
        Self {
            agent_project_root,
            expected_execution_identity: None,
            active_launch_handshake: None,
        }
    }
}

/// (process launch, session id, branch name, display name, worktree path,
/// agent id, linked issue number, base branch, runtime target, session mode,
/// prepared-execution flag, runtime context)
pub type AgentLaunchCompletion = (
    ProcessLaunch,
    String,
    String,
    String,
    PathBuf,
    gwt_agent::AgentId,
    Option<u64>,
    Option<String>,
    gwt_agent::LaunchRuntimeTarget,
    gwt_agent::SessionMode,
    bool,
    AgentLaunchRuntimeContext,
);

pub type AgentLaunchResult = Result<AgentLaunchCompletion, String>;

pub(super) fn dispatch_agent_launch_success<F>(
    proxy: AppEventProxy,
    window_id: String,
    completion: AgentLaunchCompletion,
    spawn_project_index_bootstrap: F,
) where
    F: FnOnce(AppEventProxy, PathBuf),
{
    let project_index_root = completion.4.clone();
    proxy.send(UserEvent::LaunchComplete {
        window_id,
        result: Box::new(Ok(completion)),
    });
    spawn_project_index_bootstrap(proxy, project_index_root);
}

/// Why a restored Session cannot be handed to the agent CLI as `--resume`
/// (SPEC-3966 AC-4).
///
/// `None` means the Session does carry a usable handle. Every other answer is
/// the reason the restore falls back to a brand-new conversation, so the
/// fallback is never silent.
pub(super) fn resume_handle_unavailable_reason(
    session: &gwt_agent::Session,
) -> Option<&'static str> {
    if session.exact_resume_session_id().is_some() {
        return None;
    }
    match session.agent_session_id.as_deref().map(str::trim) {
        None => Some(
            "no agent_session_id was ever persisted for this Session \
             (the SessionStart managed hook never reached persist_agent_session_id)",
        ),
        Some("") => Some("the persisted agent_session_id is empty"),
        Some(_) => Some(
            "the persisted agent_session_id is the Codex placeholder, not a conversation handle",
        ),
    }
}

/// Carry a restored launch's conversation identity onto the successor Session
/// record (SPEC-3966 AC-5).
///
/// Without this the successor is written with no `agent_session_id`, so the
/// *next* restore has nothing to resume from either and every restart leaves
/// one more handle-less Session behind.
pub(super) fn launch_config_from_persisted_session(
    session: &gwt_agent::Session,
) -> gwt_agent::LaunchConfig {
    let agent_id = session.agent_id.clone();
    let mut builder = gwt_agent::AgentLaunchBuilder::new(agent_id);
    builder = builder.working_dir(session.worktree_path.clone());
    if !session.branch.is_empty() {
        builder = builder.branch(session.branch.clone());
    }
    if let Some(model) = session.model.clone() {
        builder = builder.model(model);
    }
    if let Some(version) = session.tool_version.clone() {
        builder = builder.version(version);
    }
    if let Some(level) = session.reasoning_level.clone() {
        builder = builder.reasoning_level(level);
    }
    if session.skip_permissions {
        builder = builder.skip_permissions(true);
    }
    if session.fast_mode_enabled() {
        builder = builder.fast_mode(true);
    }
    builder = builder.runtime_target(session.runtime_target);
    if let Some(service) = session.docker_service.clone() {
        builder = builder.docker_service(service);
    }
    builder = builder.docker_lifecycle_intent(session.docker_lifecycle_intent);
    if let Some(shell) = session.windows_shell {
        builder = builder.windows_shell(shell);
    }
    if let Some(linked) = session.linked_issue_number {
        builder = builder.linked_issue_number(linked);
    }
    if let Some(provenance) = session.tool_runtime_provenance.clone() {
        builder = builder.tool_runtime_provenance(provenance);
    }
    builder = builder.tool_runtime_source_session_id(session.id.clone());
    // Issue #4217 FR-002: a rebuilt config keeps the route the launcher
    // originally stamped, so a restored or resumed monitor launch does not
    // quietly become a human-driven one.
    builder = builder.launch_route(session.launch_route);

    // Issue #3965: the PM bootstrap prompt is a property of the PM role, not of
    // any structured `Session` field, so rebuilding a config here used to drop
    // it and restore the PM as a plain agent under no PM contract. Re-apply it
    // from the same PM detection that already restores the scratch dir below —
    // unconditionally, because a persisted `launch_args` that still records the
    // prompt is not consulted by the builder and would otherwise lose it too.
    let pm_scratch = gwt::pm_registry::pm_scratch_dir_for_pm_worktree(&session.worktree_path);
    if pm_scratch.is_some() {
        builder = builder.extra_arg(super::pm::PM_BOOTSTRAP_PROMPT);
    }

    if let Some(resume_id) = session.exact_resume_session_id() {
        builder = builder
            .session_mode(gwt_agent::SessionMode::Resume)
            .resume_session_id(resume_id.to_string())
            .predecessor_session_id(session.id.clone());
    } else {
        // SPEC-3966 AC-4: restoring without a resume handle silently started a
        // brand-new conversation, which is how the resident PM lost its whole
        // decision history on every gwt restart without anyone noticing. Say so
        // instead, with the reason, so the next reader does not have to
        // reverse-engineer it from an empty Session TOML.
        tracing::warn!(
            session_id = %session.id,
            worktree = %session.worktree_path.display(),
            agent = ?session.agent_id,
            reason = resume_handle_unavailable_reason(session).unwrap_or("unknown"),
            "restored Session has no resume handle; launching a new conversation instead of --resume"
        );
        builder = builder.session_mode(gwt_agent::SessionMode::Normal);
    }

    let mut config = builder.build();
    if let Some(version) = session.tool_version.clone() {
        config.tool_version = Some(version);
    }
    if !session.display_name.is_empty() {
        config.display_name = session.display_name.clone();
    }
    if let Some(scratch) = pm_scratch {
        config.env_vars.insert(
            gwt::pm_registry::GWT_PM_SCRATCH_DIR_ENV.to_string(),
            scratch.to_string_lossy().into_owned(),
        );
        config.suppress_execution_control = true;
    }
    config
}

fn hydrate_tool_runtime_provenance_from_source_session(
    sessions_dir: &Path,
    config: &mut gwt_agent::LaunchConfig,
) -> Result<Option<gwt_agent::Session>, String> {
    let Some(source_session_id) = config.tool_runtime_source_session_id.as_deref() else {
        return Ok(None);
    };
    gwt_agent::validate_session_id_path_component(source_session_id)?;
    let path = sessions_dir.join(format!("{source_session_id}.toml"));
    let source = match gwt_agent::Session::load(&path) {
        Ok(source) => source,
        Err(error) => {
            return Err(format!(
                "failed to restore tool runtime provenance from Session {source_session_id}: {error}"
            ));
        }
    };
    if source.id != source_session_id {
        return Err(format!(
            "tool runtime provenance Session id mismatch: requested {source_session_id}, loaded {}",
            source.id
        ));
    }
    if source.agent_id != config.agent_id {
        return Err(format!(
            "tool runtime provenance agent mismatch for Session {source_session_id}"
        ));
    }
    if let Some(config_provenance) = config.tool_runtime_provenance.as_ref() {
        if source.tool_runtime_provenance.as_ref() != Some(config_provenance) {
            return Err(format!(
                "tool runtime provenance changed for source Session {source_session_id}; retry launch"
            ));
        }
        return Ok(None);
    }
    if let Some(provenance) = source.tool_runtime_provenance.clone() {
        config.tool_runtime_provenance = Some(provenance);
        Ok(None)
    } else {
        Ok(Some(source))
    }
}

/// Stage the legacy provenance backfill for a source Session, when the launch
/// actually resolved a provenance to backfill.
///
/// Issue #3527: runner resolution legitimately produces no provenance — a
/// healthy direct runner returns early, and only the Windows targeted package
/// plan mints one at all, so no macOS or Linux launch ever carries one. The
/// migration exists to record what the launch resolved; with nothing resolved
/// there is nothing to record, and that must degrade to "skip the migration"
/// rather than abort the launch before PTY.
fn pending_lazy_tool_runtime_provenance_migration(
    source: gwt_agent::Session,
    config: &gwt_agent::LaunchConfig,
    target_session_id: String,
) -> Result<Option<PendingToolRuntimeMigration>, String> {
    let Some(provenance) = config.tool_runtime_provenance.clone() else {
        tracing::debug!(
            session = %source.id,
            agent = %config.agent_id,
            "launch resolved no tool runtime provenance; leaving the legacy Session unmigrated"
        );
        return Ok(None);
    };
    Ok(Some(PendingToolRuntimeMigration {
        source,
        provenance,
        target_session_id,
    }))
}

fn persist_lazy_tool_runtime_provenance_migration(
    sessions_dir: &Path,
    pending: &PendingToolRuntimeMigration,
) -> Result<(), String> {
    let source = &pending.source;
    let mut migrated = source.clone();
    migrated.migrate_legacy_launch_args();
    migrated.tool_runtime_provenance = Some(pending.provenance.clone());
    match migrated.save_if_unchanged(sessions_dir, source) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!(
            "tool runtime provenance migration raced with another Session {} update; retry launch",
            source.id
        )),
        Err(error) => Err(format!(
            "failed to persist tool runtime provenance migration for Session {}: {error}",
            source.id
        )),
    }
}

fn apply_post_resolution_bun_cache_fast_path(
    config: &mut gwt_agent::LaunchConfig,
) -> gwt_agent::HostBunxCacheFastPath {
    if config.tool_runtime_provenance.is_some() {
        return gwt_agent::HostBunxCacheFastPath::NotApplicable;
    }
    gwt_agent::apply_host_bunx_cache_fast_path(config)
}

/// Issue #3857 AC-5: terminal line shown in the agent window when a validated
/// Bun package cache entry resolved to a bin target gwt could not launch. It
/// names the resolved path and the reason, then states that the launch falls
/// back to the package runner.
fn bun_cache_fast_path_rejection_terminal_bytes(executable: &Path, reason: &str) -> Vec<u8> {
    format!(
        "[gwt] Bun package cache entry {} was not launched directly: {}. Falling back to the bunx package runner.\r\n",
        executable.display(),
        reason.trim().trim_end_matches('.')
    )
    .into_bytes()
}

fn initial_agent_window_status(_config: &gwt_agent::LaunchConfig) -> WindowProcessStatus {
    #[cfg(windows)]
    if _config.runtime_target == gwt_agent::LaunchRuntimeTarget::Host
        && matches!(
            _config.agent_id,
            gwt_agent::AgentId::Codex | gwt_agent::AgentId::ClaudeCode
        )
    {
        return WindowProcessStatus::Starting;
    }
    WindowProcessStatus::Running
}

#[derive(Debug, Clone)]
enum AgentWindowPlacement {
    Centered(WindowGeometry),
    Exact(WindowGeometry),
}

impl AgentWindowPlacement {
    fn bounds(&self) -> WindowGeometry {
        match self {
            Self::Centered(bounds) | Self::Exact(bounds) => bounds.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct AgentWindowSpawnOptions {
    pm: bool,
    restore: Option<gwt::project_runtime::owner::RestoreLaunchHint>,
    placement: AgentWindowPlacement,
    workspace_resume_context: Option<WorkspaceResumeContext>,
    launch_feedback_context: Option<LaunchFeedbackContext>,
    agent_kanban_target: Option<AgentKanbanLaunchTarget>,
    continuation: Option<PendingContinueWork>,
}

/// Provenance carried only by Issue Monitor launches. Possessing this value is
/// not sufficient to trust a path: [`validate_issue_monitor_managed_codex_worktree`]
/// still reconciles it with the resolved launch and Git's authoritative
/// worktree inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct IssueMonitorTrustCandidate {
    pub(super) issue_number: u64,
    pub(super) project_root: PathBuf,
    pub(super) session_mode: gwt_agent::SessionMode,
}

/// A canonical worktree whose Issue Monitor ownership and Git inventory have
/// been checked together. Keep the path private so an arbitrary launch cwd
/// cannot be passed directly to the Codex trust writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ManagedCodexWorktree(PathBuf);

impl ManagedCodexWorktree {
    fn path(&self) -> &Path {
        &self.0
    }
}

pub(super) fn issue_monitor_trust_candidate_from_feedback(
    agent_id: &gwt_agent::AgentId,
    context: Option<&LaunchFeedbackContext>,
) -> Result<Option<IssueMonitorTrustCandidate>, String> {
    if agent_id != &gwt_agent::AgentId::Codex {
        return Ok(None);
    }
    let Some((context, issue_number)) = context.and_then(|context| {
        context
            .issue_monitor_issue_number
            .map(|issue_number| (context, issue_number))
    }) else {
        return Ok(None);
    };
    let project_root = context.issue_monitor_project_root.clone().ok_or_else(|| {
        format!("Issue Monitor launch for Issue #{issue_number} has no project root provenance")
    })?;
    let session_mode = context.issue_monitor_session_mode.ok_or_else(|| {
        format!("Issue Monitor launch for Issue #{issue_number} has no session mode provenance")
    })?;
    if !matches!(
        session_mode,
        gwt_agent::SessionMode::Normal | gwt_agent::SessionMode::Resume
    ) {
        return Err(format!(
            "Issue Monitor managed Codex trust requires Normal or Resume session mode, got {session_mode:?}"
        ));
    }
    Ok(Some(IssueMonitorTrustCandidate {
        issue_number,
        project_root,
        session_mode,
    }))
}

/// SPEC-3864 T-006: install detection runs off the startup critical path.
/// The slot starts as a background thread and is joined on first wizard
/// access; clones share the same slot so a joined result is reused.
#[derive(Debug)]
enum AgentOptionsSlot {
    Loading(Option<std::thread::JoinHandle<Vec<gwt::AgentOption>>>),
    Ready(Vec<gwt::AgentOption>),
}

#[derive(Debug)]
pub struct LaunchWizardMemoryCache {
    sessions_dir: PathBuf,
    // Issue #4377: the ledger holds every Session ever launched, stopped ones
    // included (1,124 files on one host), so it is parsed on a background
    // thread and joined on first read instead of inside `AppRuntime::new`.
    sessions: OnceLock<Vec<gwt_agent::Session>>,
    pending_sessions: Mutex<Option<thread::JoinHandle<Vec<gwt_agent::Session>>>>,
    agent_options: Arc<Mutex<AgentOptionsSlot>>,
    // SPEC-3170 FR-001: Claude capability detection may read settings and run
    // `claude --version` once per process. The wizard stores the booleans at
    // cache load time and reuses them on every open.
    claude_ultracode_supported: bool,
    claude_workflows_enabled: bool,
}

impl Clone for LaunchWizardMemoryCache {
    fn clone(&self) -> Self {
        Self {
            sessions_dir: self.sessions_dir.clone(),
            sessions: OnceLock::from(self.sessions().clone()),
            pending_sessions: Mutex::new(None),
            agent_options: self.agent_options.clone(),
            claude_ultracode_supported: self.claude_ultracode_supported,
            claude_workflows_enabled: self.claude_workflows_enabled,
        }
    }
}

impl LaunchWizardMemoryCache {
    pub(crate) fn load(sessions_dir: &Path) -> Self {
        let claude_capabilities = gwt_agent::claude_capability_snapshot();
        Self {
            sessions_dir: sessions_dir.to_path_buf(),
            sessions: OnceLock::new(),
            pending_sessions: Self::spawn_session_load(sessions_dir),
            agent_options: Self::spawn_agent_options_detection(),
            claude_ultracode_supported: claude_capabilities.ultracode_supported,
            claude_workflows_enabled: claude_capabilities.workflows_enabled,
        }
    }

    #[cfg(test)]
    pub(crate) fn load_with_agent_options(
        sessions_dir: &Path,
        agent_options: Vec<gwt::AgentOption>,
    ) -> Self {
        Self::load_with_agent_options_and_capabilities(sessions_dir, agent_options, false, false)
    }

    #[cfg(test)]
    pub(crate) fn load_with_agent_options_and_capabilities(
        sessions_dir: &Path,
        agent_options: Vec<gwt::AgentOption>,
        claude_ultracode_supported: bool,
        claude_workflows_enabled: bool,
    ) -> Self {
        Self {
            sessions_dir: sessions_dir.to_path_buf(),
            sessions: OnceLock::new(),
            pending_sessions: Self::spawn_session_load(sessions_dir),
            agent_options: Arc::new(Mutex::new(AgentOptionsSlot::Ready(agent_options))),
            claude_ultracode_supported,
            claude_workflows_enabled,
        }
    }

    fn load_sessions(sessions_dir: &Path) -> Vec<gwt_agent::Session> {
        let Ok(entries) = std::fs::read_dir(sessions_dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                (path.extension().and_then(|ext| ext.to_str()) == Some("toml")).then_some(path)
            })
            .filter_map(|path| gwt_agent::Session::load_and_migrate(&path).ok())
            .filter(|session| !durable_launch_recovery_exists(sessions_dir, &session.id))
            .collect()
    }

    /// A thread that cannot be spawned leaves the slot empty, and the first
    /// read then loads inline, so the ledger is never silently empty.
    fn spawn_session_load(
        sessions_dir: &Path,
    ) -> Mutex<Option<thread::JoinHandle<Vec<gwt_agent::Session>>>> {
        let sessions_dir = sessions_dir.to_path_buf();
        let handle = thread::Builder::new()
            .name("gwt-session-ledger".to_string())
            .spawn(move || Self::load_sessions(&sessions_dir));
        Mutex::new(match handle {
            Ok(handle) => Some(handle),
            Err(error) => {
                tracing::warn!(error = %error, "session ledger thread unavailable; loading on first read");
                None
            }
        })
    }

    fn sessions(&self) -> &Vec<gwt_agent::Session> {
        self.sessions.get_or_init(|| {
            self.pending_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .and_then(|handle| handle.join().ok())
                .unwrap_or_else(|| Self::load_sessions(&self.sessions_dir))
        })
    }

    fn sessions_mut(&mut self) -> &mut Vec<gwt_agent::Session> {
        self.sessions();
        self.sessions
            .get_mut()
            .expect("session ledger resolved above")
    }

    fn load_agent_options() -> Vec<gwt::AgentOption> {
        gwt::load_agent_options(&gwt_agent::VersionCache::load(
            &gwt::default_wizard_version_cache_path(),
        ))
    }

    /// Start install detection on a background thread so `load` (and thus
    /// app startup / settings updates) never waits on `<agent> --version`
    /// probes. A thread that cannot be spawned falls back to synchronous
    /// detection so the options are never silently empty.
    fn spawn_agent_options_detection() -> Arc<Mutex<AgentOptionsSlot>> {
        let slot = match std::thread::Builder::new()
            .name("gwt-agent-detect".to_string())
            .spawn(Self::load_agent_options)
        {
            Ok(handle) => AgentOptionsSlot::Loading(Some(handle)),
            Err(error) => {
                tracing::warn!(error = %error, "agent detection thread unavailable; detecting inline");
                AgentOptionsSlot::Ready(Self::load_agent_options())
            }
        };
        Arc::new(Mutex::new(slot))
    }

    pub(super) fn refresh_agent_options(&mut self) {
        self.agent_options = Self::spawn_agent_options_detection();
    }

    pub(super) fn agent_options(&self) -> Vec<gwt::AgentOption> {
        let mut slot = self
            .agent_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let AgentOptionsSlot::Loading(handle) = &mut *slot {
            let options = handle
                .take()
                .and_then(|handle| handle.join().ok())
                .unwrap_or_else(Self::load_agent_options);
            *slot = AgentOptionsSlot::Ready(options);
        }
        match &*slot {
            AgentOptionsSlot::Ready(options) => options.clone(),
            AgentOptionsSlot::Loading(_) => unreachable!("slot joined above"),
        }
    }

    /// SPEC-3170 FR-001: cached `claude --version`-derived ultracode capability,
    /// resolved once at load time so wizard open never re-spawns the probe.
    pub(super) fn claude_ultracode_supported(&self) -> bool {
        self.claude_ultracode_supported
    }

    /// SPEC-3170 FR-001: cached Claude dynamic-workflows capability, resolved
    /// once at load time so wizard open never re-reads the settings file.
    pub(super) fn claude_workflows_enabled(&self) -> bool {
        self.claude_workflows_enabled
    }

    pub(super) fn quick_start_entries(
        &self,
        repo_path: &Path,
        branch_name: &str,
    ) -> Vec<gwt::QuickStartEntry> {
        let sessions = self.visible_sessions();
        gwt::launch_wizard::quick_start_entries_from_sessions(repo_path, branch_name, &sessions)
    }

    fn visible_sessions(&self) -> Vec<gwt_agent::Session> {
        // `sessions` is recovery-filtered at every ingest boundary
        // (`load_sessions`, `replace_sessions`, and `record_session`). Keep UI
        // reads cache-only so opening or sorting the wizard never performs one
        // filesystem probe per Session on the tao thread.
        self.sessions().clone()
    }

    fn latest_resumable_branch_session(
        &self,
        repo_path: &Path,
        branch_name: &str,
    ) -> Option<gwt_agent::Session> {
        let entry = self
            .quick_start_entries(repo_path, branch_name)
            .into_iter()
            .find(|entry| entry.resume_session_id.is_some())?;
        self.sessions()
            .iter()
            .find(|session| session.id == entry.session_id)
            .cloned()
    }

    /// Replace all cached sessions with a freshly disk-loaded set. Called from
    /// the off-thread branch load (#2995) so resume availability and resolution
    /// observe session TOMLs the hook CLI wrote out-of-process after launch,
    /// without ever blocking the main UI thread on disk I/O.
    fn replace_sessions(&mut self, sessions: Vec<gwt_agent::Session>) {
        let sessions: Vec<_> = sessions
            .into_iter()
            .filter(|session| !durable_launch_recovery_exists(&self.sessions_dir, &session.id))
            .collect();
        // A still-running startup load is superseded; dropping it detaches.
        *self
            .pending_sessions
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.sessions = OnceLock::from(sessions);
    }

    pub(super) fn session_by_id(&self, session_id: &str) -> Option<&gwt_agent::Session> {
        self.sessions()
            .iter()
            .find(|session| session.id == session_id)
    }

    pub(super) fn agent_preferences(&self) -> gwt::LaunchWizardPreviousProfiles {
        gwt::launch_wizard::previous_launch_profiles_from_sessions(&self.visible_sessions())
    }

    pub(super) fn previous_profiles(&self, repo_path: &Path) -> gwt::LaunchWizardPreviousProfiles {
        gwt::launch_wizard::previous_launch_profiles_for_repo_from_sessions(
            repo_path,
            &self.visible_sessions(),
        )
    }

    fn record_session(&mut self, session: gwt_agent::Session) {
        if durable_launch_recovery_exists(&self.sessions_dir, &session.id) {
            self.forget_session(&session.id);
            return;
        }
        let sessions = self.sessions_mut();
        if let Some(existing) = sessions
            .iter_mut()
            .find(|existing| existing.id == session.id)
        {
            *existing = session;
        } else {
            sessions.push(session);
        }
    }

    pub(super) fn mark_stopped(&mut self, session_id: &str) {
        if let Some(session) = self
            .sessions_mut()
            .iter_mut()
            .find(|session| session.id == session_id)
        {
            session.update_status(gwt_agent::AgentStatus::Stopped);
        }
    }

    pub(super) fn forget_session(&mut self, session_id: &str) {
        self.sessions_mut()
            .retain(|session| session.id != session_id);
    }
}

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
pub(super) struct IssueBranchLinkStore {
    #[serde(default)]
    pub(super) branches: HashMap<String, u64>,
}

/// SPEC-2809 — per-spawn correlation id for Launch Wizard stages so the
/// Console window's `agent` tab can group multiple stage events (binary
/// resolve / env prep / worktree create / PTY handoff) under one
/// invocation header. Atomic so parallel wizard sessions do not collide.
/// SPEC-3064 FR-002: the counter is the per-instance
/// `AppRuntime::agent_launch_stage_counter` field threaded in by callers.
pub(crate) fn next_agent_launch_stage_id(counter: &std::sync::atomic::AtomicU64) -> u64 {
    counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Emit a `gwt.process.summary` event for one Launch Wizard stage so the
/// Console window's `agent` tab surfaces the pipeline that ends in the
/// PTY spawn. Stage semantics (`start`, `done`, `error`) follow the same
/// vocabulary as the `spawn_logged` summary contract.
pub(crate) fn emit_agent_launch_stage(spawn_id: u64, stage: &str, detail: &str) {
    tracing::info!(
        target: "gwt.process.summary",
        kind = "agent",
        spawn_id = spawn_id,
        stage = stage,
        detail = detail,
        "agent launch stage",
    );
    // Also push a synthetic line into the hub so the agent tab shows the
    // stage banner in real time (the summary event alone lives in
    // canonical log + Logs window only).
    let hub = gwt_core::process_console::global();
    let label = format!("[{stage}] {detail}");
    hub.push(gwt_core::process_console::ProcessLine::new(
        gwt_core::process_console::ProcessKind::AgentBootstrap,
        spawn_id,
        gwt_core::process_console::ProcessStream::Stdout,
        label,
    ));
}

fn launch_argv_summary(args: &[String]) -> String {
    format!("argc={}", args.len())
}

/// SPEC-2359 W-17 (FR-398): dedup window for launches that are past window
/// registration but not yet live. Entries also clear on launch completion.
const INFLIGHT_LAUNCH_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// Issue #3475: base deadline for the authenticated SessionStart receipt of a
/// candidate launch, measured from the PTY handoff. The previous fixed 60s
/// aborted a healthy launch that resumed a 12.5 MB Codex conversation in
/// ~60.3s, so the base now carries real headroom before the progress-aware
/// extensions below take over.
const CONTINUE_WORK_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);
/// Issue #3475: one extension granted when the deadline arrives and the pane
/// process is still alive.
const CONTINUE_WORK_READY_EXTENSION: std::time::Duration = std::time::Duration::from_secs(60);
/// Issue #3475: absolute cap on extensions (90s + 4 × 60s = 330s). Bounds the
/// wait for an agent that never reports SessionStart no matter how busy it looks.
const CONTINUE_WORK_READY_MAX_EXTENSIONS: u32 = 4;
/// Issue #3475: cap on *consecutive* extensions granted without new PTY output
/// (90s + 2 × 60s = 210s). New output resets the streak, so a pane that is
/// visibly working keeps the full budget above while a wedged one gives up sooner.
const CONTINUE_WORK_READY_MAX_SILENT_EXTENSIONS: u32 = 2;

/// Issue #3475: progress-aware state for one authenticated SessionStart
/// readiness deadline.
///
/// It rides on the correlated timer event rather than living in an
/// `AppRuntime` map, so an extension needs no extra teardown path and a late
/// timer for a superseded launch stays as harmless as it was before. `waited`
/// is derived from the granted extension count instead of a measured clock so
/// tests never depend on wall-clock absolutes (Issue #3339).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinueWorkReadinessWatch {
    /// The launch operation this deadline is correlated with.
    pub operation_id: String,
    /// Extensions already granted; `0` is the base deadline.
    pub extensions: u32,
    /// Consecutive extensions granted without new PTY output.
    pub silent_extensions: u32,
    /// Cumulative PTY output bytes observed when this deadline was armed.
    pub observed_output_bytes: u64,
    /// Issue #3482: the wait budget is spent and the launch was handed to the
    /// user with its live pane intact. The deadline keeps firing from here on,
    /// but only to reap the candidate once the pane stops being ours.
    pub handed_off: bool,
}

impl ContinueWorkReadinessWatch {
    pub(crate) fn new(operation_id: String) -> Self {
        Self {
            operation_id,
            extensions: 0,
            silent_extensions: 0,
            observed_output_bytes: 0,
            handed_off: false,
        }
    }

    /// How long the launch has already waited when this deadline fires.
    fn waited(&self) -> std::time::Duration {
        CONTINUE_WORK_READY_TIMEOUT + CONTINUE_WORK_READY_EXTENSION * self.extensions
    }

    /// How long this deadline sleeps before firing.
    fn delay(&self) -> std::time::Duration {
        if self.extensions == 0 {
            CONTINUE_WORK_READY_TIMEOUT
        } else {
            CONTINUE_WORK_READY_EXTENSION
        }
    }

    /// Issue #3482: freeze this watch into supervision mode. The budget fields
    /// stop moving because nothing is being waited for any more.
    fn handed_off(&self) -> Self {
        Self {
            handed_off: true,
            ..self.clone()
        }
    }
}

/// Issue #3482: what a fired readiness deadline can prove about the pane in the
/// launch's window. A window id can outlive the runtime that was installed in
/// it, so liveness alone is not enough to decide who may be torn down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadinessPaneEvidence {
    /// gwt still owns the window, the exact candidate Session is bound to it,
    /// and the PTY process is running.
    Live,
    /// The launch's own pane is gone: no PTY runtime, or the process watcher
    /// reported an exit or error.
    Dead,
    /// The window is gone, or another Session owns it now. Nothing in that
    /// window belongs to this launch.
    Foreign,
}

/// Issue #3482: whether rolling a failed launch back may also tear down the
/// pane and window it was launched into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaunchPaneDisposition {
    /// The pane belongs to this launch, so it goes down with it.
    Teardown,
    /// Something else owns the window now — clean up durable state only.
    Retain,
}

/// Issue #3475: what a fired readiness deadline should do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReadinessDeadlineDecision {
    /// Keep waiting; re-arm with this updated watch.
    Extend(ContinueWorkReadinessWatch),
    /// Issue #3482: stop waiting without stopping the agent. The pane is still
    /// the exact live launch pane, so it and its prepared candidate are left
    /// alone and the deadline re-arms as a supervisor. `detail` is `Some` only
    /// on the transition, so supervision does not repeat the diagnostic.
    HandOff {
        watch: ContinueWorkReadinessWatch,
        detail: Option<String>,
    },
    /// Roll the launch back. `detail` names the total wait and what never
    /// happened; `pane` says whether cleanup owns the window it fired for.
    Abort {
        detail: String,
        pane: LaunchPaneDisposition,
    },
}

/// Issue #3475 / #3482: decide a fired readiness deadline from evidence instead
/// of a fixed expiry. A live pane buys an extension, and new PTY output resets
/// the silent streak so a busy bootstrap keeps the larger budget.
///
/// Both budgets stay capped, but Issue #3482 draws the line the cap was
/// crossing: the deadline's authority is over *waiting*, not over a live
/// Session. Spending the budget on a pane that is provably still this launch's
/// own live pane hands the launch to the user instead of destroying an
/// in-flight resume. Only a dead pane — or a window some other Session owns
/// now — is rolled back, and the foreign case is rolled back without touching
/// whatever is running there.
///
/// Pure so the policy is unit-testable without a PTY or a clock.
pub(crate) fn continue_work_readiness_decision(
    watch: &ContinueWorkReadinessWatch,
    evidence: ReadinessPaneEvidence,
    output_bytes: u64,
) -> ReadinessDeadlineDecision {
    let waited = watch.waited().as_secs();
    match evidence {
        ReadinessPaneEvidence::Foreign => {
            return ReadinessDeadlineDecision::Abort {
                detail: readiness_timeout_detail(
                    waited,
                    "this launch no longer owns the pane in its window",
                ),
                pane: LaunchPaneDisposition::Retain,
            };
        }
        ReadinessPaneEvidence::Dead => {
            return ReadinessDeadlineDecision::Abort {
                detail: readiness_timeout_detail(waited, "the agent process is no longer running"),
                pane: LaunchPaneDisposition::Teardown,
            };
        }
        ReadinessPaneEvidence::Live => {}
    }
    if watch.handed_off {
        return ReadinessDeadlineDecision::HandOff {
            watch: watch.clone(),
            detail: None,
        };
    }
    if watch.extensions >= CONTINUE_WORK_READY_MAX_EXTENSIONS {
        return ReadinessDeadlineDecision::HandOff {
            watch: watch.handed_off(),
            detail: Some(readiness_handoff_detail(
                waited,
                "the agent process kept running but never reported an authenticated SessionStart",
            )),
        };
    }
    let silent_extensions = if output_bytes > watch.observed_output_bytes {
        0
    } else {
        watch.silent_extensions + 1
    };
    if silent_extensions > CONTINUE_WORK_READY_MAX_SILENT_EXTENSIONS {
        return ReadinessDeadlineDecision::HandOff {
            watch: watch.handed_off(),
            detail: Some(readiness_handoff_detail(
                waited,
                if output_bytes > 0 {
                    "the agent process is still running but stopped producing output before reporting an authenticated SessionStart"
                } else {
                    "the agent process is still running but never produced any output"
                },
            )),
        };
    }
    ReadinessDeadlineDecision::Extend(ContinueWorkReadinessWatch {
        operation_id: watch.operation_id.clone(),
        extensions: watch.extensions + 1,
        silent_extensions,
        observed_output_bytes: output_bytes,
        handed_off: false,
    })
}

fn readiness_timeout_detail(waited_secs: u64, observation: &str) -> String {
    format!("authenticated SessionStart readiness timed out after {waited_secs}s: {observation}")
}

/// Issue #3482: the user-facing half of a handoff. It has to say how long gwt
/// waited, what never happened, and that the pane was deliberately left alive —
/// otherwise a pane that simply stops progressing looks like a hang with no
/// explanation.
fn readiness_handoff_detail(waited_secs: u64, observation: &str) -> String {
    format!(
        "still waiting for an authenticated SessionStart after {waited_secs}s: {observation}. \
         gwt stopped waiting but left this agent running — keep waiting for it, or stop the \
         window to cancel the launch."
    )
}

/// Identity of a launch for in-flight dedup. Includes the agent and the
/// resume conversation so parallel restores of *different* Sessions on the
/// same Work (startup auto-resume) and multi-agent launches on one Work stay
/// allowed — only a re-request of the *same* launch dedupes. `None` when the
/// config carries neither a branch nor a working dir: such launches have no
/// stable Work identity and must never dedup against each other.
pub(super) fn inflight_launch_key(
    tab_id: &str,
    config: &gwt_agent::LaunchConfig,
) -> Option<String> {
    let branch = config
        .branch
        .as_deref()
        .map(normalize_branch_name)
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_default();
    let dir = config
        .working_dir
        .as_deref()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    if branch.is_empty() && dir.is_empty() {
        return None;
    }
    let agent = config.agent_id.command();
    let resume = config.resume_session_id.as_deref().unwrap_or_default();
    Some(format!(
        "{tab_id}\u{001f}{agent}\u{001f}{branch}\u{001f}{dir}\u{001f}{resume}"
    ))
}

pub(super) fn record_issue_branch_link_with_cache_dir(
    repo_path: &Path,
    branch_name: &str,
    issue_number: u64,
    cache_dir: &Path,
) -> Result<(), String> {
    update_issue_branch_link_with_cache_dir(repo_path, branch_name, Some(issue_number), cache_dir)
}

fn clear_issue_branch_link_with_cache_dir(
    repo_path: &Path,
    branch_name: &str,
    cache_dir: &Path,
) -> Result<(), String> {
    update_issue_branch_link_with_cache_dir(repo_path, branch_name, None, cache_dir)
}

fn update_issue_branch_link_with_cache_dir(
    repo_path: &Path,
    branch_name: &str,
    issue_number: Option<u64>,
    cache_dir: &Path,
) -> Result<(), String> {
    let branch_name = branch_name.trim();
    if branch_name.is_empty() {
        return Ok(());
    }
    let Some(repo_hash) = gwt::index_worker::detect_repo_hash(repo_path) else {
        return Err("repository hash is unavailable for issue linkage".to_string());
    };
    let path = cache_dir
        .join("issue-links")
        .join(format!("{}.json", repo_hash.as_str()));

    let mut store = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<IssueBranchLinkStore>(&bytes)
            .map_err(|error| format!("failed to parse issue linkage store: {error}"))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            IssueBranchLinkStore::default()
        }
        Err(error) => return Err(format!("failed to read issue linkage store: {error}")),
    };

    match issue_number {
        Some(issue_number) => {
            store.branches.insert(branch_name.to_string(), issue_number);
        }
        None => {
            if store.branches.remove(branch_name).is_none() {
                return Ok(());
            }
        }
    }

    let bytes = serde_json::to_vec_pretty(&store)
        .map_err(|error| format!("failed to serialize issue linkage store: {error}"))?;
    gwt_github::cache::write_atomic(&path, &bytes)
        .map_err(|error| format!("failed to write issue linkage store: {error}"))
}

pub(super) fn codex_hook_discovery_mode_for_launch_config(
    config: &gwt_agent::LaunchConfig,
    health_report: Option<&gwt_agent::HostRunnerHealthReport>,
) -> gwt_skills::CodexHookDiscoveryMode {
    if config.agent_id != gwt_agent::AgentId::Codex {
        return gwt_skills::CodexHookDiscoveryMode::WorkspaceHome;
    }
    if let Some(mode) =
        codex_hook_discovery_mode_from_selected_codex_version(config.tool_version.as_deref())
    {
        return mode;
    }
    if config.runtime_target != gwt_agent::LaunchRuntimeTarget::Host {
        return gwt_skills::CodexHookDiscoveryMode::Both;
    }
    let Some(report) = health_report else {
        return gwt_skills::CodexHookDiscoveryMode::Both;
    };
    // Issue #3481 AC-2: measured evidence from the runner probe outranks the
    // "we switched to the latest package, so it must be new" heuristic. Both
    // describe the same launch, but only the probe ran the executable.
    if let Some(mode) = report
        .version_output
        .as_deref()
        .and_then(codex_hook_discovery_mode_from_codex_version_output)
    {
        return mode;
    }
    if report.switched_to_fallback {
        return gwt_skills::CodexHookDiscoveryMode::WorkspaceHome;
    }
    gwt_skills::CodexHookDiscoveryMode::Both
}

pub(super) fn codex_hook_discovery_mode_from_selected_codex_version(
    version: Option<&str>,
) -> Option<gwt_skills::CodexHookDiscoveryMode> {
    let version = version?.trim();
    // Issue #3481 AC-1: `installed` and `latest` are selectors, not versions.
    // Neither states what the resolved binary can do, so both defer to the
    // runner-probe evidence gathered for this launch. Only an explicitly
    // pinned version is already the exact identity of the package that the
    // launch argv will materialize.
    if version.is_empty() || version == "installed" || version == "latest" {
        return None;
    }
    codex_hook_discovery_mode_from_semver(version)
}

pub(super) fn codex_hook_discovery_mode_from_codex_version_output(
    output: &str,
) -> Option<gwt_skills::CodexHookDiscoveryMode> {
    output
        .split_whitespace()
        .find_map(codex_hook_discovery_mode_from_semver)
}

fn codex_hook_discovery_mode_from_semver(raw: &str) -> Option<gwt_skills::CodexHookDiscoveryMode> {
    let token = raw
        .trim()
        .trim_start_matches('v')
        .trim_matches(|c| c == ',' || c == ';');
    let version = semver::Version::parse(token).ok()?;
    let boundary =
        semver::Version::parse("0.131.0-alpha.21").expect("valid Codex hook discovery boundary");
    Some(if version < boundary {
        gwt_skills::CodexHookDiscoveryMode::WorktreeLocal
    } else {
        gwt_skills::CodexHookDiscoveryMode::WorkspaceHome
    })
}

// Session and LaunchConfig keep the project checkout as their identity. Only
// the provider process discovers instructions from the isolated PM runtime.
fn pm_provider_runtime_dir(config: &gwt_agent::LaunchConfig) -> Option<PathBuf> {
    if config.runtime_target != gwt_agent::LaunchRuntimeTarget::Host {
        return None;
    }
    config
        .working_dir
        .as_deref()
        .and_then(gwt::pm_registry::pm_runtime_dir_for_pm_worktree)
}

/// `generated_hook_bin` is the fallback binary the materialization that just
/// ran pinned into the hook commands it wrote (#3967). Trust has to compare
/// against that exact value: the pin is released when materialization returns,
/// and re-deriving it here answered `target/debug/gwtd` — reduced to the bare
/// `gwtd` for a config outside that checkout — for every gwt started from a
/// development build, while the generated command carried the installed
/// absolute path. All five managed hooks then failed the exact-command match
/// and Codex stopped the launch on `Hooks need review`.
#[allow(clippy::too_many_arguments)]
pub(super) fn maybe_register_codex_managed_hook_trust_for_launch(
    profile_config_path: &Path,
    worktree_path: &Path,
    config: &gwt_agent::LaunchConfig,
    docker_binding: Option<&DockerLaunchBinding>,
    codex_hook_discovery_mode: gwt_skills::CodexHookDiscoveryMode,
    generated_hook_bin: Option<&str>,
) -> Result<Option<gwt_skills::CodexHookTrustReport>, String> {
    if config.agent_id != gwt_agent::AgentId::Codex {
        return Ok(None);
    }

    let settings = if profile_config_path.exists() {
        match gwt_config::Settings::load_from_path(profile_config_path) {
            Ok(settings) => settings,
            Err(error) => {
                tracing::warn!(
                    profile_config = %profile_config_path.display(),
                    error = %error,
                    "failed to read gwt config while preparing Codex hook trust; continuing launch"
                );
                gwt_config::Settings::default()
            }
        }
    } else {
        gwt_config::Settings::default()
    };
    if settings.agent.codex_trust_managed_hooks == Some(false) {
        return Ok(None);
    }

    match config.runtime_target {
        gwt_agent::LaunchRuntimeTarget::Host => {
            let pm_runtime = pm_provider_runtime_dir(config);
            let child_cwd = pm_runtime
                .as_deref()
                .or(config.working_dir.as_deref())
                .unwrap_or(worktree_path);
            let hooks_root = pm_runtime.as_deref().unwrap_or(worktree_path);
            let codex_config_path = match effective_host_codex_config_path(
                child_cwd,
                &config.env_vars,
                HostEnvKeySemantics::native(),
                dirs::home_dir().as_deref(),
            ) {
                Ok(path) => path,
                Err(error) => {
                    tracing::warn!(
                        profile_config = %profile_config_path.display(),
                        error = %error,
                        "cannot derive Codex config path while preparing Codex hook trust; continuing launch"
                    );
                    return Ok(None);
                }
            };
            // Issue #3967 AC-1: trust every managed hooks file that can exist
            // on disk, not just the one this launch would generate. The
            // `Both`-mode managed-asset writers (startup self-heal, hook front
            // door, health repair, SessionStart re-materialization) keep the
            // worktree-local copy refreshed even when generation targets the
            // workspace-home copy, and Codex discovers whichever it finds
            // first. Narrowing trust to the generation mode left the other copy
            // orphaned — present, gwt-generated, and untrusted. Trust state is
            // keyed by absolute hooks path, so entries for a file Codex does
            // not read are inert.
            let report = gwt_skills::register_codex_managed_hook_trust_for_mode_with_expected_bin(
                hooks_root,
                &codex_config_path,
                gwt::managed_assets::MANAGED_CODEX_HOOK_DISCOVERY_MODE,
                generated_hook_bin,
            )
            .map_err(|error| {
                format!(
                    "Codex hook trust registration failed for worktree {} (config {}): {error}",
                    worktree_path.display(),
                    codex_config_path.display()
                )
            })?;
            // Issue #4071 AC-2: the reason says whether any trust state was
            // written and what each hooks file was compared against, so a
            // skipped registration and a trusted_hash / path-form mismatch
            // are told apart in the launch failure record.
            if let Some(reason) = report.hooks_need_review_reason() {
                return Err(reason);
            }
            Ok(Some(report))
        }
        gwt_agent::LaunchRuntimeTarget::Docker => {
            let Some(binding) = docker_binding else {
                tracing::warn!(
                    worktree = %worktree_path.display(),
                    "Docker launch has no resolved binding while preparing Codex hook trust; continuing launch"
                );
                return Ok(None);
            };
            let host_gwt_bin = std::env::current_exe()
                .map_err(|error| format!("current_exe: {error}"))
                .map(|current_exe| {
                    gwt_agent::resolve_public_gwt_bin_with_lookup(&current_exe, |command| {
                        which::which(command).ok()
                    })
                })
                .and_then(|path| {
                    path.into_os_string()
                        .into_string()
                        .map_err(|_| "host gwtd path is not valid UTF-8".to_string())
                });
            let result = host_gwt_bin.and_then(|host_gwt_bin| {
                register_codex_managed_hook_trust_in_docker(
                    binding,
                    &config.env_vars,
                    &host_gwt_bin,
                    codex_hook_discovery_mode,
                )
            });
            if let Err(error) = result {
                tracing::warn!(
                    worktree = %worktree_path.display(),
                    error = %error,
                    "failed to register gwt-managed Codex hook trust in Docker; continuing launch"
                );
            }
            Ok(None)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostEnvKeySemantics {
    CaseSensitive,
    WindowsCaseInsensitive,
}

impl HostEnvKeySemantics {
    fn native() -> Self {
        if cfg!(windows) {
            Self::WindowsCaseInsensitive
        } else {
            Self::CaseSensitive
        }
    }
}

fn effective_host_env_value<'a>(
    env_vars: &'a HashMap<String, String>,
    key: &str,
    semantics: HostEnvKeySemantics,
) -> Result<Option<&'a str>, String> {
    match semantics {
        HostEnvKeySemantics::CaseSensitive => Ok(env_vars.get(key).map(String::as_str)),
        HostEnvKeySemantics::WindowsCaseInsensitive => {
            let mut values = env_vars
                .iter()
                .filter(|(candidate, _)| candidate.eq_ignore_ascii_case(key));
            let value = values.next().map(|(_, value)| value.as_str());
            if values.next().is_some() {
                return Err(format!(
                    "ambiguous {key}: the final Windows child environment contains multiple case-insensitive variants"
                ));
            }
            Ok(value)
        }
    }
}

/// Resolve the Codex config file exactly as Codex 0.148 resolves its home.
///
/// A configured CODEX_HOME is resolved from the final child cwd and must
/// already exist before Codex canonicalizes it. Without CODEX_HOME, Unix uses
/// an absolute HOME while Windows uses the OS known-folder home and ignores
/// HOME/USERPROFILE environment overrides.
pub(super) fn effective_host_codex_config_path(
    child_cwd: &Path,
    env_vars: &HashMap<String, String>,
    semantics: HostEnvKeySemantics,
    os_user_home: Option<&Path>,
) -> Result<PathBuf, String> {
    let codex_home = effective_host_env_value(env_vars, "CODEX_HOME", semantics)?
        .filter(|value| !value.is_empty());
    if let Some(codex_home) = codex_home {
        let codex_home = Path::new(codex_home);
        let resolved = if codex_home.is_absolute() {
            codex_home.to_path_buf()
        } else {
            child_cwd.join(codex_home)
        };
        return canonical_launch_path(&resolved, "CODEX_HOME").map(|home| home.join("config.toml"));
    }

    let user_home = match semantics {
        HostEnvKeySemantics::CaseSensitive => {
            effective_host_env_value(env_vars, "HOME", semantics)?
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        }
        HostEnvKeySemantics::WindowsCaseInsensitive => os_user_home.map(Path::to_path_buf),
    }
    .ok_or_else(|| match semantics {
        HostEnvKeySemantics::CaseSensitive => {
            "cannot determine HOME for the Codex child environment".to_string()
        }
        HostEnvKeySemantics::WindowsCaseInsensitive => {
            "cannot determine the OS user home for Codex".to_string()
        }
    })?;
    if !user_home.is_absolute() {
        return Err(format!(
            "HOME must be absolute when CODEX_HOME is unset, got {}",
            user_home.display()
        ));
    }
    Ok(user_home.join(".codex").join("config.toml"))
}

fn canonical_launch_path(path: &Path, role: &str) -> Result<PathBuf, String> {
    std::fs::canonicalize(path)
        .map(|path| gwt_core::paths::normalize_windows_child_process_path(&path))
        .map_err(|error| format!("failed to canonicalize {role} {}: {error}", path.display()))
}

pub(super) fn validate_issue_monitor_managed_codex_worktree(
    candidate: Option<&IssueMonitorTrustCandidate>,
    actual_project_root: &Path,
    config: &gwt_agent::LaunchConfig,
    worktrees: &[gwt_git::WorktreeInfo],
) -> Result<Option<ManagedCodexWorktree>, String> {
    if config.agent_id != gwt_agent::AgentId::Codex {
        return Ok(None);
    }
    let Some(candidate) = candidate else {
        return Ok(None);
    };

    let candidate_root =
        canonical_launch_path(&candidate.project_root, "Issue Monitor project root")?;
    let actual_root = canonical_launch_path(actual_project_root, "launch project root")?;
    if candidate_root != actual_root {
        return Err(format!(
            "Issue Monitor project root {} does not match launch project root {}",
            candidate_root.display(),
            actual_root.display()
        ));
    }
    if config.linked_issue_number != Some(candidate.issue_number) {
        return Err(format!(
            "Issue Monitor linked Issue #{} does not match launch metadata {:?}",
            candidate.issue_number, config.linked_issue_number
        ));
    }
    if !matches!(
        candidate.session_mode,
        gwt_agent::SessionMode::Normal | gwt_agent::SessionMode::Resume
    ) || config.session_mode != candidate.session_mode
    {
        return Err(format!(
            "Issue Monitor session mode {:?} does not match launch session mode {:?}; managed trust requires matching Normal or Resume provenance",
            candidate.session_mode, config.session_mode
        ));
    }

    let expected_branch = format!("work/issue-{}", candidate.issue_number);
    if config.branch.as_deref() != Some(expected_branch.as_str()) {
        return Err(format!(
            "Issue Monitor branch must be {expected_branch}, got {:?}",
            config.branch
        ));
    }

    let configured_worktree = config.working_dir.as_deref().ok_or_else(|| {
        "Issue Monitor Codex launch has no resolved working directory to validate".to_string()
    })?;
    let configured_worktree = canonical_launch_path(configured_worktree, "launch worktree")?;
    let authoritative_worktree =
        crate::usable_worktree_path_for_branch(worktrees, &expected_branch).ok_or_else(|| {
            format!("Issue Monitor branch {expected_branch} has no authoritative gwt worktree")
        })?;
    let authoritative_worktree =
        canonical_launch_path(&authoritative_worktree, "authoritative gwt worktree")?;
    if configured_worktree != authoritative_worktree {
        return Err(format!(
            "launch worktree {} is not the authoritative gwt worktree {} for {expected_branch}",
            configured_worktree.display(),
            authoritative_worktree.display()
        ));
    }

    Ok(Some(ManagedCodexWorktree(authoritative_worktree)))
}

pub(super) fn register_codex_managed_project_trust_for_resolved_launch(
    profile_config_path: &Path,
    managed_worktree: &ManagedCodexWorktree,
    config: &gwt_agent::LaunchConfig,
    docker_binding: Option<&DockerLaunchBinding>,
) -> Result<Option<gwt_skills::CodexProjectTrustReport>, String> {
    register_codex_managed_project_trust_for_resolved_launch_with_host_context(
        profile_config_path,
        managed_worktree,
        config,
        docker_binding,
        std::env::var_os("CODEX_HOME").as_deref(),
        dirs::home_dir().as_deref(),
    )
}

pub(super) fn register_codex_managed_project_trust_for_resolved_launch_with_host_context(
    _profile_config_path: &Path,
    managed_worktree: &ManagedCodexWorktree,
    config: &gwt_agent::LaunchConfig,
    docker_binding: Option<&DockerLaunchBinding>,
    process_codex_home: Option<&OsStr>,
    os_user_home: Option<&Path>,
) -> Result<Option<gwt_skills::CodexProjectTrustReport>, String> {
    match config.runtime_target {
        gwt_agent::LaunchRuntimeTarget::Host => {
            let child_cwd = config.working_dir.as_deref().ok_or_else(|| {
                format!(
                    "failed to trust gwt-managed Codex worktree {}: launch has no final child cwd",
                    managed_worktree.path().display()
                )
            })?;
            let child_codex_config_path = effective_host_codex_config_path(
                child_cwd,
                &config.env_vars,
                HostEnvKeySemantics::native(),
                os_user_home,
            )
            .map_err(|error| {
                format!(
                    "failed to trust gwt-managed Codex worktree {}: {error}",
                    managed_worktree.path().display()
                )
            })?;
            let Some(codex_config_path) =
                gwt::managed_assets::process_stable_codex_config_path_for_worktree_with(
                    managed_worktree.path(),
                    process_codex_home,
                    os_user_home,
                )
            else {
                return Ok(None);
            };
            if !gwt::managed_assets::codex_config_paths_equivalent(
                &child_codex_config_path,
                &codex_config_path,
            ) {
                tracing::info!(
                    worktree = %managed_worktree.path().display(),
                    "skipping project trust for a profile-owned Codex config"
                );
                return Ok(None);
            }
            gwt_skills::register_codex_managed_project_trust(
                managed_worktree.path(),
                &codex_config_path,
            )
            .map(Some)
            .map_err(|error| {
                format!(
                    "failed to trust gwt-managed Codex worktree {} using config {}: {error}",
                    managed_worktree.path().display(),
                    codex_config_path.display()
                )
            })
        }
        gwt_agent::LaunchRuntimeTarget::Docker => {
            let binding = docker_binding.ok_or_else(|| {
                format!(
                    "failed to trust gwt-managed Codex worktree {}: Docker launch has no resolved binding",
                    managed_worktree.path().display()
                )
            })?;
            register_codex_managed_project_trust_in_docker(binding, &config.env_vars)
                .map(|()| None)
                .map_err(|error| {
                    format!(
                        "failed to trust gwt-managed Codex worktree {}: {error}",
                        managed_worktree.path().display()
                    )
                })
        }
    }
}

impl AppRuntime {
    pub(super) fn latest_resumable_branch_session(
        &self,
        project_root: &Path,
        branch_name: &str,
    ) -> Option<gwt_agent::Session> {
        // Resolve from the in-memory cache so the Resume click never blocks the
        // main UI thread on disk I/O. Freshness is guaranteed by
        // [`apply_refreshed_launch_wizard_sessions`], which the off-thread
        // branch load dispatches before any Resume button is enabled (#2995).
        let normalized_branch_name = normalize_branch_name(branch_name);
        self.launch_wizard_cache
            .latest_resumable_branch_session(project_root, &normalized_branch_name)
    }

    /// Apply a freshly disk-loaded session set to the Launch Wizard cache.
    /// Dispatched from the off-thread branch load (#2995) so branch Resume
    /// availability and the subsequent cache-based resume resolution reflect
    /// session TOMLs the hook CLI wrote out-of-process after launch — without
    /// the main thread ever performing the session-directory scan.
    pub(crate) fn apply_refreshed_launch_wizard_sessions(
        &mut self,
        mut sessions: Vec<gwt_agent::Session>,
    ) {
        sessions.retain(|session| !durable_launch_recovery_exists(&self.sessions_dir, &session.id));
        self.launch_wizard_cache.replace_sessions(sessions);
    }

    /// SPEC-2359 US-83 / FR-444: update the live wizard's "open existing branch"
    /// picker candidates (computed off the UI thread after `fetch_origin`) and
    /// re-emit its state so the picker renders. Scoped to the matching
    /// `wizard_id` so a stale background result can't clobber a newer wizard.
    pub(crate) fn apply_launch_wizard_branch_candidates(
        &mut self,
        wizard_id: String,
        candidates: Vec<String>,
    ) -> Vec<OutboundEvent> {
        let Some(context) = self.project_context_for_wizard(&wizard_id) else {
            return Vec::new();
        };
        let Some(session) = self.launch_wizard_for_mut(&context) else {
            return Vec::new();
        };
        session.wizard.open_branch_candidates = candidates;
        vec![self.launch_wizard_state_outbound(&context)]
    }

    pub(crate) fn live_sessions_for_branch(
        &self,
        tab_id: &str,
        branch_name: &str,
    ) -> Vec<LiveSessionEntry> {
        let mut entries = self
            .active_agent_sessions
            .values()
            .filter(|session| session.tab_id == tab_id && session.branch_name == branch_name)
            .map(|session| LiveSessionEntry {
                session_id: session.session_id.clone(),
                window_id: session.window_id.clone(),
                agent_id: session.agent_id.clone(),
                kind: "agent".to_string(),
                name: session.display_name.clone(),
                detail: Some(session.worktree_path.display().to_string()),
                active: true,
                runtime_status: self
                    .window_status(&session.window_id)
                    .unwrap_or(WindowProcessStatus::Running),
            })
            .collect::<Vec<_>>();
        entries.sort_by(|left, right| {
            match (
                self.launch_wizard_cache.session_by_id(&left.session_id),
                self.launch_wizard_cache.session_by_id(&right.session_id),
            ) {
                (Some(left_session), Some(right_session)) => right_session
                    .last_activity_at
                    .cmp(&left_session.last_activity_at)
                    .then_with(|| right_session.updated_at.cmp(&left_session.updated_at))
                    .then_with(|| right_session.created_at.cmp(&left_session.created_at))
                    .then_with(|| right_session.id.cmp(&left_session.id)),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => left.name.cmp(&right.name),
            }
        });
        entries
    }

    pub(crate) fn active_session_branches_for_tab(
        &self,
        tab_id: &str,
    ) -> std::collections::HashSet<String> {
        self.active_agent_sessions
            .values()
            .filter(|session| session.tab_id == tab_id)
            .map(|session| session.branch_name.clone())
            .collect()
    }

    /// Release only the exact durable launch carried by a stale worker. The
    /// reopened project's window and pending-operation maps are never touched.
    pub(crate) fn cleanup_stale_project_completion(&self, event: &UserEvent) {
        let completion = match event {
            UserEvent::LaunchComplete { result, .. } => match result.as_ref() {
                Ok(completion) => completion,
                Err(_) => return, // The worker already rolls back failed preparation.
            },
            UserEvent::ProjectCompletion { event, .. } => {
                self.cleanup_stale_project_completion(event);
                return;
            }
            _ => return,
        };
        let (launch, session_id, branch, _, worktree, agent, issue, _, _, mode, prepared, runtime) =
            completion;
        self.revoke_unbound_agent_capability(
            launch
                .env
                .get(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV)
                .map(String::as_str),
        );
        let cleanup = (|| -> Result<(), String> {
            if let Some(handshake) = &runtime.active_launch_handshake {
                if !gwt::cli::execution_state::finish_active_session_launch_handshake(
                    &self.sessions_dir,
                    handshake,
                )
                .map_err(|error| error.to_string())?
                {
                    return Ok(()); // A newer launch owns this Session's handshake.
                }
            }
            if self
                .active_agent_sessions
                .values()
                .any(|active| &active.session_id == session_id)
            {
                return Ok(());
            }
            let Some(expected) = runtime.expected_execution_identity.as_ref() else {
                return Ok(());
            };
            let current =
                gwt_agent::Session::load(&self.sessions_dir.join(format!("{session_id}.toml")))
                    .ok()
                    .and_then(|session| {
                        gwt_agent::SessionExecutionIdentity::from_session(&session).ok()
                    })
                    .flatten();
            if current.as_ref() != Some(expected) {
                return Ok(());
            }
            let reason = "project generation closed before launch PTY handoff";
            if let Some(pending) = self.pending_continue_work.values().find(|pending| {
                pending.binding.session_id == *session_id
                    && super::continuation::pending_continue_work_session_identity(pending)
                        .as_ref()
                        .ok()
                        == Some(expected)
            }) {
                super::continuation::abort_prepared_execution_and_remove_exact_session(
                    &pending.worktree_path,
                    pending.owner,
                    &pending.execution,
                    reason,
                    &self.sessions_dir,
                    expected,
                    || Ok(()),
                )
                .map_err(|error| error.to_string())?;
                return Ok(());
            }
            if launch
                .env
                .contains_key(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV)
            {
                return rollback_materialized_fresh_execution_launch(
                    &self.sessions_dir,
                    session_id,
                    worktree,
                    reason,
                    agent,
                );
            }
            if *prepared || *mode == gwt_agent::SessionMode::Normal {
                let genesis = materialized_genesis_launch_from_session(
                    &self.sessions_dir,
                    session_id,
                    worktree,
                    expected.project_state_root.as_deref().unwrap_or(worktree),
                    branch,
                    *issue,
                    agent,
                )?;
                terminalize_materialized_genesis_launch(
                    &self.sessions_dir,
                    genesis.as_ref(),
                    reason,
                )?;
            }
            Ok(())
        })();
        if let Err(error) = cleanup {
            tracing::warn!(%session_id, %error, "stale project launch retained exact recovery evidence");
        }
    }

    pub(super) fn project_client_for_launch(
        &self,
        context: &super::ProjectContext,
    ) -> Result<ProjectClient, String> {
        if self.pending_project_closes.contains(&context.tab_id) {
            return Err("Project close is in progress".into());
        }
        match self.project_clients.state(&context.project_key) {
            ProjectConnectionState::Ready(client) => Ok(client),
            ProjectConnectionState::Degraded { reason } => {
                Err(format!("Project daemon is unavailable: {reason}"))
            }
            _ => Err("Project daemon is not connected; retry after the project reconnects.".into()),
        }
    }

    pub(super) fn queue_project_launch(
        &mut self,
        context: super::ProjectContext,
        window_id: String,
        client: ProjectClient,
        request: ProjectLaunchRequest,
    ) -> Result<(), String> {
        let pending_window_id = window_id.clone();
        let proxy = self.proxy.clone();
        let sessions_dir = self.sessions_dir.clone();
        let continuation = match &request {
            ProjectLaunchRequest::Continue(request) => Some((
                request.client_id.clone(),
                request.operation_id.clone(),
                request.work_id.clone(),
            )),
            _ => None,
        };
        let queued = self.blocking_tasks
            .try_spawn(move || {
                // Capture only an existing Monitor binding. Disk readback below
                // decides whether its diagnostic has durably replaced this reservation.
                let monitor_binding = match &request {
                    ProjectLaunchRequest::Monitor(launch) | ProjectLaunchRequest::Agent(launch) => {
                        launch.settings.linked_issue_number.and_then(|issue| {
                            let path = gwt::issue_monitor_prefs_path_for_repo_path(&launch.project_root);
                            let prefs = gwt::load_issue_monitor_prefs(&path).ok()?;
                            let delivery = launch.monitor_delivery_id.clone();
                            let bound = delivery.as_ref().is_some_and(|id| prefs.pending_launch_deliveries.iter()
                                .any(|pending| pending.delivery_id == *id && pending.issue_number == issue))
                                || (launch.restore.is_some() && prefs.launched_issues.iter()
                                    .any(|active| active.issue_number == issue && active.window_id == launch.pane_id));
                            bound.then_some((path, issue, delivery, launch.pane_id.clone()))
                        })
                    }
                    _ => None,
                };
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| error.to_string())
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            match request {
                                ProjectLaunchRequest::Agent(request) => {
                                    client.launch(&request).await.map(Some)
                                }
                                ProjectLaunchRequest::Monitor(request) => {
                                    client.monitor_launch(&request).await
                                }
                                ProjectLaunchRequest::Shell(request) => {
                                    client.shell(&request).await.map(Some)
                                }
                                ProjectLaunchRequest::Continue(request) => {
                                    client.continue_work(&request).await
                                }
                            }
                        })
                    });
                let monitor_failure_committed = result.as_ref().err().and_then(|error| {
                    let message = error.strip_prefix("project daemon request failed (409 Conflict): ")?;
                    let (path, issue, delivery, pane_id) = monitor_binding.as_ref()?;
                    let prefs = gwt::load_issue_monitor_prefs(path).ok()?;
                    Some(prefs.failed_issues.iter().any(|failure|
                        failure.issue_number == *issue && failure.message == message)
                        && !prefs.launched_issues.iter().any(|active|
                            active.issue_number == *issue && active.window_id == *pane_id)
                        && !prefs.pending_launch_deliveries.iter().any(|pending|
                            delivery.as_ref() == Some(&pending.delivery_id)))
                }).unwrap_or(false);
                if result.is_err() {
                    let sessions = std::fs::read_dir(&sessions_dir).into_iter().flatten()
                        .filter_map(Result::ok)
                        .map(|entry| entry.path())
                        .filter(|path| path.extension().is_some_and(|extension| extension == "toml"))
                        .filter_map(|path| gwt_agent::Session::load(&path).ok())
                        .collect();
                    proxy.send(UserEvent::RefreshLaunchWizardSessions(sessions));
                }
                // Presentation only. Close authority below always comes from the
                // daemon receipt, never a Session decoded from disk.
                let session = result
                    .as_ref()
                    .ok()
                    .and_then(|receipt| receipt.as_ref())
                    .and_then(|receipt| receipt.session_id.as_ref())
                    .and_then(|id| {
                        gwt_agent::Session::load(
                            &sessions_dir.join(format!("{id}.toml")),
                        )
                        .ok()
                    });
                proxy.send(UserEvent::ProjectLaunchCompleted(Box::new(
                    ProjectLaunchCompleted {
                        context,
                        window_id,
                        client,
                        result,
                        monitor_failure_committed,
                        session,
                        continuation,
                    },
                )));
            })
            .map_err(|error| error.to_string());
        queued?;
        self.pending_project_launches.insert(pending_window_id);
        Ok(())
    }

    pub(crate) fn handle_project_launch_completed(
        &mut self,
        completion: ProjectLaunchCompleted,
    ) -> Vec<OutboundEvent> {
        let ProjectLaunchCompleted {
            context,
            window_id,
            client,
            result,
            monitor_failure_committed,
            session,
            continuation,
        } = completion;
        self.pending_project_launches.remove(&window_id);
        let early_completions = self.pending_remote_pane_completions.remove(&window_id).unwrap_or_default();
        self.inflight_launches.retain(|_, (id, _)| id != &window_id);
        if result.is_err()
            && self.remote_panes.contains_key(&window_id)
            && self.window_status(&window_id).is_some_and(|status| {
                !matches!(status, WindowProcessStatus::Stopped | WindowProcessStatus::Error)
            })
        {
            return Vec::new();
        }
        self.pending_auto_resume_sources.remove(&window_id);
        let receipt = match result {
            Ok(Some(receipt)) if receipt.pane_id == window_id => receipt,
            Ok(None) => {
                self.forget_project_launch_reservation(&window_id);
                if !self.project_context_is_current(&context)
                    || self.pending_project_closes.contains(&context.tab_id)
                {
                    return Vec::new();
                }
                let existing = continuation.as_ref().and_then(|(_, _, work_id)| {
                    let state = self.project_state(&context)?;
                    let cache = state.active_work_projection_cache.borrow();
                    let view = cache.get(&context.tab_id)?;
                    view.active_works.iter().flat_map(|workspace| &workspace.works)
                        .filter(|work| &work.id == work_id)
                        .flat_map(|work| &work.agents)
                        .filter_map(|agent| agent.window_id.as_ref())
                        .find(|id| self.remote_panes.contains_key(*id)
                            && self.window_lookup.get(*id).is_some_and(|address| address.tab_id == context.tab_id))
                        .cloned()
                });
                return existing.map(|id| self.focus_existing_live_work_agent_events(&id, None))
                    .unwrap_or_else(|| vec![self.workspace_state_broadcast(&context)]);
            }
            Ok(_) => {
                return self.project_launch_error_events(
                    window_id,
                    "Project daemon returned a different pane identity".into(),
                )
            }
            Err(error) => {
                if !self.project_context_is_current(&context)
                    || !self.window_lookup.contains_key(&window_id)
                {
                    return Vec::new();
                }
                if monitor_failure_committed {
                    tracing::warn!(%window_id, %error, "Monitor launch diagnostic committed by project daemon");
                    self.forget_project_launch_reservation(&window_id);
                    let _ = self.persist();
                    return vec![self.workspace_state_broadcast(&context)];
                }
                let mut events = self.project_launch_error_events(window_id, error.clone());
                if let Some((client_id, operation_id, work_id)) = continuation {
                    events.extend(self.continue_work_uncached_failure_events(
                        &client_id,
                        operation_id,
                        work_id,
                        super::continuation::ContinueWorkFailure::failed(
                            "launch_dispatch_failed",
                            error,
                            true,
                        ),
                    ));
                }
                return events;
            }
        };
        let close = CloseExactRequest {
            pane_id: receipt.pane_id.clone(),
            incarnation: receipt.incarnation,
            session_id: receipt.session_id.clone(),
            identity: receipt.identity.clone(),
        };
        if !self.project_context_is_current(&context)
            || self.pending_project_closes.contains(&context.tab_id)
            || !self.window_lookup.contains_key(&window_id)
        {
            // A close can race the HTTP result while another GUI keeps the
            // daemon alive. Compensate with the captured client's exact receipt.
            let task = move || match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => {
                    if let Err(error) = runtime.block_on(client.close(&close)) {
                        tracing::error!(%error, pane_id = %close.pane_id, "failed to close a late project launch");
                    }
                }
                Err(error) => {
                    tracing::error!(%error, "could not schedule late project launch close")
                }
            };
            std::thread::spawn(task);
            return Vec::new();
        }
        self.remote_panes.insert(window_id.clone(), close);
        if let Some(started) = receipt.started_at_ms {
            self.remote_runtime_started_at_ms.insert(window_id.clone(), started);
        } else {
            self.remote_runtime_started_at_ms.remove(&window_id);
        }
        if let Some(address) = self.window_lookup.get(&window_id).cloned() {
            if let Some(tab) = self.tab_mut(&address.tab_id) {
                tab.workspace.set_session_id(&address.raw_id, receipt.session_id.clone());
                tab.workspace.set_status(&address.raw_id, WindowProcessStatus::Running);
            }
        }

        if let Some(session) =
            session.filter(|session| receipt.session_id.as_deref() == Some(session.id.as_str()))
        {
            if let Some(address) = self.window_lookup.get(&window_id).cloned() {
                if let Some(tab) = self.tab_mut(&address.tab_id) {
                    tab.workspace.set_agent_id(&address.raw_id, session.agent_id.command());
                }
            }
            self.launch_wizard_cache.record_session(session.clone());
            self.active_agent_sessions.insert(
                window_id.clone(),
                ActiveAgentSession {
                    window_id: window_id.clone(),
                    session_id: session.id,
                    agent_id: session.agent_id.command().into(),
                    branch_name: session.branch,
                    display_name: session.display_name,
                    worktree_path: session.worktree_path.clone(),
                    agent_project_root: session
                        .project_state_root
                        .as_ref()
                        .unwrap_or(&context.project_root)
                        .display()
                        .to_string(),
                    runtime_target: session.runtime_target,
                    tab_id: context.tab_id.clone(),
                },
            );
        }
        let _ = self.persist();
        self.record_restore_window_outcome(&window_id, Ok(()));
        self.restore_launch_windows.remove(&window_id);
        self.launch_error_terminal_details.remove(&window_id);
        // Monitor presentation acknowledgement captures this exact saved layout
        // before its launch feedback is removed below.
        if let Some(delivery_id) = self.pending_launch_feedback_contexts.get(&window_id)
            .and_then(|feedback| feedback.issue_monitor_delivery_id.clone())
        {
            if let Err(error) = self.queue_monitor_presentation(&context, &window_id, &delivery_id) {
                tracing::warn!(%error, %delivery_id, "Monitor presentation remains pending");
            }
        }
        self.pending_workspace_resume_contexts.remove(&window_id);
        self.pending_launch_feedback_contexts.remove(&window_id);
        self.window_pty_statuses
            .insert(window_id.clone(), WindowProcessStatus::Running);
        let mut events = self.status_events(window_id, WindowProcessStatus::Running, None);
        events.push(self.workspace_state_broadcast(&context));
        for completion in early_completions {
            events.extend(self.handle_remote_pane_completed(completion));
        }
        events
    }

    pub(super) fn queue_monitor_preparation_failure(&mut self, context: &super::ProjectContext,
        issue_number: u64, delivery_id: &str, message: &str, session_mode: gwt_agent::SessionMode,
    ) -> Result<(), String> {
        self.issue_monitor_launch_deliveries.insert(delivery_id.into(),
            super::IssueMonitorLaunchDeliveryState::LaunchFailed { message:message.into(), session_mode });
        let client = self.project_client_for_launch(context)?;
        let tab = self.tab(&context.tab_id).ok_or("Monitor project tab disappeared")?;
        let request = gwt::project_runtime::monitor::MonitorPreparationFailure {
            project_root:context.project_root.clone(),issue_number,delivery_id:delivery_id.into(),
            pane_id:super::combined_window_id(&context.tab_id, &tab.workspace.next_window_id_preview(WindowPreset::Agent)),
            message:message.into(),session_mode,
        };
        let context = context.clone();
        let proxy = self.proxy.clone();
        self.blocking_tasks.try_spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread().enable_all().build()
                .map_err(|error| error.to_string())
                .and_then(|runtime| runtime.block_on(client.monitor_preparation_failed(&request)));
            proxy.send(UserEvent::MonitorPreparationCompleted(Box::new(MonitorPreparationCompleted {
                context,delivery_id:request.delivery_id,message:request.message,result,
            })));
        })
    }

    pub(crate) fn handle_monitor_preparation_completed(&mut self, completion: MonitorPreparationCompleted) {
        if !self.project_context_is_current(&completion.context) { return; }
        if let Err(error) = completion.result {
            tracing::warn!(%error, project_root = %completion.context.project_root.display(),
                "Monitor preparation failure acknowledgement remains pending");
        } else if matches!(self.issue_monitor_launch_deliveries.get(&completion.delivery_id),
            Some(super::IssueMonitorLaunchDeliveryState::LaunchFailed {message,..}) if message == &completion.message) {
            self.issue_monitor_launch_deliveries.remove(&completion.delivery_id);
        }
    }

    pub(crate) fn handle_monitor_presentation_requested(&mut self, context: &super::ProjectContext,
        request: gwt::project_runtime::monitor::MonitorPresentationRequest) {
        if !self.project_context_is_current(context)
            || self.remote_panes.get(&request.target.pane_id) != Some(&request.target) { return; }
        if let Err(error) = self.queue_monitor_presentation(context, &request.target.pane_id, &request.delivery_id) {
            tracing::warn!(%error, "Monitor owner presentation request remains pending");
        }
    }

    pub(super) fn queue_monitor_presentation(
        &mut self, context: &super::ProjectContext, window_id: &str, delivery_id: &str,
    ) -> Result<(), String> {
        let target = self.remote_panes.get(window_id).cloned()
            .ok_or("Monitor presentation has no exact daemon pane receipt")?;
        self.issue_monitor_launch_deliveries.insert(delivery_id.into(),
            super::IssueMonitorLaunchDeliveryState::LaunchedPendingAck { window_id: window_id.into() });
        let client = self.project_client_for_launch(context)?;
        self.persist_issue_monitor_delivery_workspace(&context.project_root, window_id)
            .map_err(|error| error.to_string())?;
        let context = context.clone();
        let delivery_id = delivery_id.to_string();
        let proxy = self.proxy.clone();
        self.blocking_tasks.try_spawn(move || {
            let request = gwt::project_runtime::monitor::MonitorPresentationRequest {
                delivery_id: delivery_id.clone(), target: target.clone(),
            };
            let result = tokio::runtime::Builder::new_current_thread().enable_all().build()
                .map_err(|error| error.to_string())
                .and_then(|runtime| runtime.block_on(client.monitor_presentation(&request)));
            proxy.send(UserEvent::MonitorPresentationCompleted(Box::new(MonitorPresentationCompleted {
                context, delivery_id, target, result,
            })));
        })
    }

    pub(crate) fn handle_monitor_presentation_completed(
        &mut self, completion: MonitorPresentationCompleted,
    ) -> Vec<OutboundEvent> {
        // Replaced panes and reopened projects cannot consume an older ACK.
        if !self.project_context_is_current(&completion.context)
            || self.remote_panes.get(&completion.target.pane_id) != Some(&completion.target)
        {
            return Vec::new();
        }
        match completion.result {
            Ok(()) => {
                self.issue_monitor_launch_deliveries.insert(completion.delivery_id,
                    super::IssueMonitorLaunchDeliveryState::Launched {
                        window_id: completion.target.pane_id,
                    });
                Vec::new()
            }
            Err(error) => {
                tracing::warn!(%error, delivery_id = %completion.delivery_id,
                    "Monitor presentation acknowledgement remains pending");
                Vec::new()
            }
        }
    }

    fn project_launch_error_events(
        &mut self,
        window_id: String,
        error: String,
    ) -> Vec<OutboundEvent> {
        self.log_window_launch_error("project_daemon_launch", &window_id, &error);
        self.record_restore_window_outcome(
            &window_id, Err(super::startup::RestoreRefusal::LaunchNotStarted),
        );
        let restored = self.restore_launch_windows.remove(&window_id).is_some();
        let context = self.window_lookup.get(&window_id)
            .and_then(|address| self.project_context(&address.tab_id));
        // A Monitor-owned failure remains visible until its daemon commits
        // the failure. Only the canvas reservation is owned by this adapter.
        let can_close_restore = restored
            && self.pending_launch_feedback_contexts.get(&window_id)
                .is_none_or(|feedback| feedback.issue_monitor_issue_number.is_none())
            && context.as_ref().is_some_and(|context| {
                gwt::load_issue_monitor_prefs(&gwt::issue_monitor_prefs_path_for_repo_path(&context.project_root))
                    .is_ok_and(|prefs| !prefs.launched_issues.iter().any(|launch| launch.window_id == window_id))
            });
        self.pending_workspace_resume_contexts.remove(&window_id);
        self.pending_launch_feedback_contexts.remove(&window_id);
        self.window_pty_statuses
            .insert(window_id.clone(), WindowProcessStatus::Error);
        let detail = Self::user_facing_launch_error_detail(&error);
        self.window_details.insert(window_id.clone(), detail.clone());
        self.launch_error_terminal_details.insert(window_id.clone(), detail.clone());
        let diagnostic = self.launch_error_terminal_output_event(window_id.clone(), &detail);
        let mut events = self.status_events(window_id.clone(), WindowProcessStatus::Error, Some(detail));
        events.extend(diagnostic);
        if can_close_restore {
            self.forget_project_launch_reservation(&window_id);
            self.window_details.remove(&window_id);
            self.launch_error_terminal_details.remove(&window_id);
            let _ = self.persist();
            if let Some(context) = context { events.push(self.workspace_state_broadcast(&context)); }
        }
        events
    }

    pub(crate) fn handle_projection_close_request(
        &mut self,
        context: super::ProjectContext,
        request: gwt::project_runtime::agent_frontend::ProjectionCloseRequest,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(&context) || self.remote_panes.contains_key(&request.window_id)
            || self.runtimes.contains_key(&request.window_id) { return Vec::new(); }
        let Some(address) = self.window_lookup.get(&request.window_id) else { return Vec::new(); };
        if address.tab_id != context.tab_id { return Vec::new(); }
        let actual = self.tab(&address.tab_id).and_then(|tab|tab.workspace.window(&address.raw_id));
        if actual.is_none_or(|window|window.session_id != request.session_id) { return Vec::new(); }
        let gwt::project_runtime::client::ProjectConnectionState::Ready(client) = self.project_clients.state(&context.project_key) else { return Vec::new(); };
        self.forget_project_launch_reservation(&request.window_id);
        let _ = self.persist();
        let result = gwt::project_runtime::agent_frontend::ProjectionCloseResult { request,closed:true };
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|error|error.to_string())
                .and_then(|runtime| runtime.block_on(client.projection_close_result(&result)));
            if let Err(error) = result { tracing::warn!(%error,"GUI projection close ACK failed"); }
        }) { tracing::warn!(%error,"GUI projection close ACK could not be queued"); }
        vec![self.workspace_state_broadcast(&context)]
    }

    pub(super) fn forget_project_launch_reservation(&mut self, window_id: &str) {
        self.remote_runtime_started_at_ms.remove(window_id);
        self.pending_project_launches.remove(window_id);
        self.pending_remote_pane_completions.remove(window_id);
        if let Some(address) = self.window_lookup.remove(window_id) {
            if let Some(tab) = self.tab_mut(&address.tab_id) {
                tab.workspace.close_window(&address.raw_id);
            }
        }
        self.inflight_launches.retain(|_, (id, _)| id != window_id);
        self.remote_continue_panes
            .retain(|_, (_, id)| id != window_id);
        self.window_pty_statuses.remove(window_id);
        self.pending_workspace_resume_contexts.remove(window_id);
        self.pending_launch_feedback_contexts.remove(window_id);
    }

    pub(crate) fn handle_launch_complete(
        &mut self,
        window_id: String,
        result: AgentLaunchResult,
    ) -> Vec<OutboundEvent> {
        // Issue #3851: an Err result is produced before this handler spawns a
        // PTY. If this window already owns a live agent runtime, the result is
        // necessarily from an older preparation attempt and must not consume
        // the current launch context or overwrite the live pane. Failures
        // after PTY spawn enter through the Ok arm below and remain visible.
        let stale_pre_pty_failure = result.is_err()
            && self.active_agent_sessions.contains_key(&window_id)
            && self.runtimes.contains_key(&window_id)
            && self.window_status(&window_id).is_some_and(|status| {
                !matches!(
                    status,
                    WindowProcessStatus::Stopped | WindowProcessStatus::Error
                )
            });
        if stale_pre_pty_failure {
            self.inflight_launches
                .retain(|_, (pending_window_id, _)| pending_window_id != &window_id);
            return Vec::new();
        }
        let is_continue_work = self.pending_continue_work.contains_key(&window_id);
        let workspace_resume_context = self.pending_workspace_resume_contexts.remove(&window_id);
        let mut launch_feedback_context = self.pending_launch_feedback_contexts.remove(&window_id);
        let auto_resume_source_session_id = self.pending_auto_resume_sources.remove(&window_id);
        // SPEC-3431 FR-001: a PM launch registers its session once it exists.
        // Removed unconditionally so a failed launch leaves no stale marker.
        let pending_pm_project_root = self
            .project_states
            .values_mut()
            .find_map(|state| state.pending_pm_launches.remove(&window_id));
        // Issue #4145 AC-1: `inflight_launches` already stamps the spawn
        // request, so the pane-create route is the span from that stamp to this
        // completion — worktree resolution, Docker probing, runner health
        // probes and Session persistence on the launch thread, plus the event
        // delivery back here. The PTY spawn below is not inside it. Issue
        // #4283 AC-5 records the per-phase split as `phase:pane.create.*`.
        // Recorded before the entry is dropped below.
        if let Some((_, (_, started_at))) = self
            .inflight_launches
            .iter()
            .find(|(_, (pending_window_id, _))| pending_window_id == &window_id)
        {
            gwt::perf::record_route(gwt::perf::PerfRoute::PaneCreate, started_at.elapsed());
        }
        self.inflight_launches
            .retain(|_, (pending_window_id, _)| pending_window_id != &window_id);
        match result {
            Ok((
                mut process_launch,
                session_id,
                branch_name,
                display_name,
                worktree_path,
                agent_id,
                linked_issue_number,
                base_branch,
                runtime_target,
                session_mode,
                had_prepared_execution,
                runtime_context,
            )) => {
                let AgentLaunchRuntimeContext {
                    agent_project_root,
                    expected_execution_identity,
                    active_launch_handshake,
                } = runtime_context;
                let autonomous_target_binding = (|| -> Result<(), String> {
                    let Some((context, handoff)) =
                        launch_feedback_context.as_ref().and_then(|context| {
                            context
                                .issue_monitor_autonomous_handoff
                                .as_ref()
                                .map(|handoff| (context, handoff))
                        })
                    else {
                        return Ok(());
                    };
                    let project_root =
                        context
                            .issue_monitor_project_root
                            .as_deref()
                            .ok_or_else(|| {
                                "answered handoff target Project State is unavailable".to_string()
                            })?;
                    let target_session = gwt_agent::Session::load(
                        &self.sessions_dir.join(format!("{session_id}.toml")),
                    )
                    .map_err(|error| {
                        format!("answered handoff target Session is unavailable: {error}")
                    })?;
                    if target_session.id != session_id || target_session.agent_id != agent_id {
                        return Err(
                            "answered handoff target Session changed before provider spawn"
                                .to_string(),
                        );
                    }
                    let target = super::autonomous_handoff_delivery_target_for_session(
                        &target_session,
                        handoff.issue_number,
                        &window_id,
                        context.issue_monitor_delivery_id.as_deref(),
                        &self.issue_monitor_materializer_id,
                    )?;
                    let prefs_path = gwt::issue_monitor_prefs_path_for_repo_path(project_root);
                    match gwt::bind_autonomous_handoff_delivery_target_from_prefs(
                        &prefs_path,
                        &handoff.handoff_id,
                        &handoff.session_id,
                        handoff.attempt,
                        &target,
                    ) {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(
                            "answered handoff target no longer matches its durable attempt"
                                .to_string(),
                        ),
                        Err(error) => {
                            Err(format!("failed to bind answered handoff target: {error}"))
                        }
                    }
                })();
                if let Err(error) = autonomous_target_binding {
                    return self.launch_error_events_with_continue_work(
                        window_id,
                        error,
                        launch_feedback_context,
                    );
                }
                let mut active_launch_handshake_cleanup = ActiveLaunchHandshakeCleanup::new(
                    self.sessions_dir.clone(),
                    active_launch_handshake,
                );
                let pending_tool_runtime_migration =
                    process_launch.pending_tool_runtime_migration.take();
                let issued_capability_token = process_launch
                    .env
                    .get(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV)
                    .cloned();
                let fresh_readiness_nonce = process_launch
                    .env
                    .get(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV)
                    .cloned();
                let pending_fresh_execution = if is_continue_work {
                    None
                } else if let Some(readiness_nonce) = fresh_readiness_nonce.as_deref() {
                    if !had_prepared_execution && session_mode != gwt_agent::SessionMode::Normal {
                        self.revoke_unbound_agent_capability(issued_capability_token.as_deref());
                        return self.launch_error_events(
                            window_id,
                            "a resume launch cannot carry fresh execution readiness".to_string(),
                            launch_feedback_context,
                        );
                    }
                    match pending_fresh_execution_launch_from_session(
                        &self.sessions_dir,
                        &session_id,
                        &worktree_path,
                        &agent_project_root,
                        linked_issue_number,
                        base_branch.clone(),
                        workspace_resume_context.clone(),
                        launch_feedback_context.clone(),
                        readiness_nonce,
                        &agent_id,
                    ) {
                        Ok(pending) => Some(pending),
                        Err(error) => {
                            self.revoke_unbound_agent_capability(
                                issued_capability_token.as_deref(),
                            );
                            let rollback = rollback_materialized_fresh_execution_launch(
                                &self.sessions_dir,
                                &session_id,
                                &worktree_path,
                                "fresh launch readiness reconstruction failed",
                                &agent_id,
                            );
                            let error = match rollback {
                                Ok(()) => error,
                                Err(rollback_error) => format!(
                                    "{error}; candidate rollback requires reconciliation: {rollback_error}"
                                ),
                            };
                            return self.launch_error_events(
                                window_id,
                                format!(
                                    "fresh linked-owner launch readiness could not be recovered: {error}"
                                ),
                                launch_feedback_context,
                            );
                        }
                    }
                } else {
                    None
                };
                let is_fresh_execution_launch = pending_fresh_execution.is_some();
                let project_state_root = self
                    .window_lookup
                    .get(&window_id)
                    .and_then(|address| self.tab(&address.tab_id))
                    .map(|tab| tab.project_root.clone())
                    .unwrap_or_else(|| PathBuf::from(&agent_project_root));
                let materialized_genesis = if (had_prepared_execution
                    || session_mode == gwt_agent::SessionMode::Normal)
                    && !is_continue_work
                    && !is_fresh_execution_launch
                {
                    match materialized_genesis_launch_from_session(
                        &self.sessions_dir,
                        &session_id,
                        &worktree_path,
                        &project_state_root,
                        &branch_name,
                        linked_issue_number,
                        &agent_id,
                    ) {
                        Ok(genesis) => genesis,
                        Err(error) => {
                            self.revoke_unbound_agent_capability(
                                issued_capability_token.as_deref(),
                            );
                            return self.launch_error_events(
                                window_id,
                                format!(
                                    "materialized genesis launch authority could not be authenticated: {error}"
                                ),
                                launch_feedback_context,
                            );
                        }
                    }
                } else {
                    None
                };
                if let Some(expected) = expected_execution_identity.as_ref() {
                    let current = gwt_agent::Session::load(
                        &self
                            .sessions_dir
                            .join(format!("{}.toml", expected.session_id)),
                    )
                    .ok()
                    .and_then(|session| {
                        gwt_agent::SessionExecutionIdentity::from_session(&session).ok()
                    })
                    .flatten();
                    if current.as_ref() != Some(expected) {
                        self.revoke_unbound_agent_capability(issued_capability_token.as_deref());
                        return self.launch_error_events_with_continue_work(
                            window_id,
                            "bound launch Session identity changed before PTY spawn".to_string(),
                            launch_feedback_context,
                        );
                    }
                }
                if let Some(pending) = pending_fresh_execution {
                    let operation_id = pending.operation_id.clone();
                    self.pending_fresh_execution_launches
                        .insert(window_id.clone(), pending);
                    self.arm_continue_work_readiness_deadline(&window_id, operation_id);
                }
                let Some(address) = self.window_lookup.get(&window_id).cloned() else {
                    self.revoke_unbound_agent_capability(issued_capability_token.as_deref());
                    let detail = terminalized_genesis_failure_detail(
                        &self.sessions_dir,
                        materialized_genesis.as_ref(),
                        "genesis launch window disappeared before PTY spawn",
                        "Window not found",
                    );
                    return self.launch_error_events_with_continue_work(
                        window_id,
                        detail,
                        launch_feedback_context.clone(),
                    );
                };
                let Some(tab) = self.tab(&address.tab_id) else {
                    self.revoke_unbound_agent_capability(issued_capability_token.as_deref());
                    let detail = terminalized_genesis_failure_detail(
                        &self.sessions_dir,
                        materialized_genesis.as_ref(),
                        "genesis launch project disappeared before PTY spawn",
                        "Project tab not found",
                    );
                    return self.launch_error_events_with_continue_work(
                        window_id,
                        detail,
                        launch_feedback_context.clone(),
                    );
                };
                // SPEC-2359 W-16 (FR-387): a launch fetches origin refs, so
                // piggyback the cross-machine intake (30s throttle keeps
                // launch bursts cheap).
                self.spawn_work_events_ingest(tab.project_root.clone(), false);
                let Some(window) = tab.workspace.window(&address.raw_id) else {
                    self.revoke_unbound_agent_capability(issued_capability_token.as_deref());
                    let detail = terminalized_genesis_failure_detail(
                        &self.sessions_dir,
                        materialized_genesis.as_ref(),
                        "genesis launch pane disappeared before PTY spawn",
                        "Window not found",
                    );
                    return self.launch_error_events_with_continue_work(
                        window_id,
                        detail,
                        launch_feedback_context.clone(),
                    );
                };
                let tab_id = address.tab_id.clone();
                let project_root = tab.project_root.clone();
                let geometry = window.geometry.clone();
                let session_id_for_restore = session_id.clone();

                if let Some(token) = issued_capability_token {
                    if let Some(previous) = self
                        .agent_capability_tokens
                        .insert(window_id.clone(), token.clone())
                    {
                        if previous != token {
                            self.revoke_unbound_agent_capability(Some(&previous));
                        }
                    }
                }
                self.active_agent_sessions.insert(
                    window_id.clone(),
                    ActiveAgentSession {
                        window_id: window_id.clone(),
                        session_id,
                        agent_id: agent_id.command().to_string(),
                        branch_name,
                        display_name,
                        worktree_path: worktree_path.clone(),
                        agent_project_root,
                        runtime_target,
                        tab_id: tab_id.clone(),
                    },
                );
                let origin = if auto_resume_source_session_id.is_some() {
                    if self.restore_launch_windows.contains_key(&window_id) {
                        gwt_agent::SessionLaunchOrigin::AutomaticRestore
                    } else {
                        gwt_agent::SessionLaunchOrigin::UserRestart
                    }
                } else {
                    gwt_agent::SessionLaunchOrigin::Launch
                };
                if let Err(error) = gwt_agent::update_session(
                    &self.sessions_dir,
                    &session_id_for_restore,
                    |session| {
                        session.restore_window_on_startup = true;
                        session.updated_at = chrono::Utc::now();
                        session.launch_origin = origin;
                        session.restore_source_session_id = auto_resume_source_session_id.clone();
                        Ok(())
                    },
                ) {
                    tracing::warn!(session_id = %session_id_for_restore, %error, "failed to persist launched Session window metadata");
                }
                if let Some(tab) = self.tab_mut(&tab_id) {
                    let _ = tab
                        .workspace
                        .set_session_id(&address.raw_id, Some(session_id_for_restore.clone()));
                }
                // SPEC-3431 FR-001/FR-003: write the PM registration for a
                // launch the ensure gate marked as PM, or for any resume whose
                // source session is the registered PM (succession keeps the
                // singleton pointing at the live conversation).
                let pm_registration_root = pending_pm_project_root.or_else(|| {
                    let source = auto_resume_source_session_id.as_ref()?;
                    let prefs_path = gwt::pm_registry::pm_prefs_path_for_repo_path(&project_root);
                    let prefs = gwt::pm_registry::load_pm_prefs(&prefs_path).ok()?;
                    (prefs.registration?.session_id == *source).then(|| project_root.clone())
                });
                if let Some(source_session_id) = auto_resume_source_session_id {
                    mark_auto_resume_source_completed(&self.sessions_dir, &source_session_id);
                }
                // SPEC-3431 FR-026: a completed PM launch is the moment
                // "running as" becomes true, so the settings panel is
                // refreshed from the post-spawn state below.
                let pm_launch_registered = pm_registration_root.is_some();
                if let Some(pm_project_root) = pm_registration_root {
                    self.register_pm_after_launch(
                        &pm_project_root,
                        &session_id_for_restore,
                        agent_id.command(),
                        &worktree_path,
                    );
                }
                self.refresh_launch_wizard_session_cache(&window_id);

                // SPEC-2809 — Launch Wizard always spawns an AI agent
                // launch sequence (binary resolve / env prep / PTY
                // spawn) so the Console window's `agent` tab shows the
                // wizard pipeline up to the moment xterm.js takes over.
                let stage_id = next_agent_launch_stage_id(&self.agent_launch_stage_counter);
                emit_agent_launch_stage(
                    stage_id,
                    "resolve_binary",
                    &format!("wizard launch {}", process_launch.command),
                );
                emit_agent_launch_stage(
                    stage_id,
                    "prepare_env",
                    &format!("worktree={}", worktree_path.display()),
                );
                emit_agent_launch_stage(
                    stage_id,
                    "spawn_pty",
                    &launch_argv_summary(&process_launch.args),
                );
                let spawn_result = if let Some(expected) = expected_execution_identity.as_ref() {
                    self.spawn_bound_process_window_with_console_kind(
                        &window_id,
                        geometry,
                        process_launch,
                        Some(gwt_core::process_console::ProcessKind::AgentBootstrap),
                        expected,
                        &mut active_launch_handshake_cleanup,
                    )
                } else {
                    self.spawn_process_window_with_console_kind(
                        &window_id,
                        geometry,
                        process_launch,
                        Some(gwt_core::process_console::ProcessKind::AgentBootstrap),
                    )
                };
                match spawn_result {
                    Ok(()) => {
                        if let Some(context) = launch_feedback_context.as_mut() {
                            if context.issue_monitor_autonomous_handoff.is_some() {
                                context.issue_monitor_autonomous_submit_started = true;
                            }
                        }
                        if let Err(error) = active_launch_handshake_cleanup.finish() {
                            self.stop_window_runtime_without_session_projection(&window_id);
                            self.active_agent_sessions.remove(&window_id);
                            self.revoke_agent_capability_for_window(&window_id);
                            return self.launch_error_events_with_continue_work(
                                window_id,
                                error,
                                launch_feedback_context,
                            );
                        }
                        if let Some(pending) = pending_tool_runtime_migration {
                            self.pending_tool_runtime_migrations
                                .insert(window_id.clone(), pending);
                        }
                        emit_agent_launch_stage(stage_id, "ready", "PTY handoff complete");
                        if is_continue_work {
                            if let Some(operation_id) = self
                                .pending_continue_work
                                .get(&window_id)
                                .map(|pending| pending.operation_id.clone())
                            {
                                self.arm_continue_work_readiness_deadline(&window_id, operation_id);
                            }
                        }
                        if !is_fresh_execution_launch {
                            let linkage_result = match linked_issue_number {
                                Some(issue_number) => record_issue_branch_link_with_cache_dir(
                                    &worktree_path,
                                    &self.active_agent_sessions[&window_id].branch_name,
                                    issue_number,
                                    &self.issue_link_cache_dir,
                                ),
                                None => clear_issue_branch_link_with_cache_dir(
                                    &worktree_path,
                                    &self.active_agent_sessions[&window_id].branch_name,
                                    &self.issue_link_cache_dir,
                                ),
                            };
                            if let Err(error) = linkage_result {
                                tracing::warn!(
                                    worktree = %worktree_path.display(),
                                    branch = %self.active_agent_sessions[&window_id].branch_name,
                                    ?linked_issue_number,
                                    error = %error,
                                    "issue branch linkage update skipped after agent launch"
                                );
                            }
                        }
                        let mut workspace_projection_updated = false;
                        let mut workspace_projection_error = None;
                        let live_session_ids: std::collections::HashSet<String> = self
                            .active_agent_sessions
                            .values()
                            .map(|session| session.session_id.clone())
                            .collect();
                        let active_session = self.active_agent_sessions[&window_id].clone();
                        if !is_continue_work && !is_fresh_execution_launch {
                            if let Some(base_branch) = base_branch.as_deref() {
                                match save_start_work_workspace_projection(
                                    &project_root,
                                    &active_session,
                                    base_branch,
                                    linked_issue_number,
                                    materialized_genesis.as_ref().map(|genesis| genesis.owner),
                                    workspace_resume_context.as_ref(),
                                    &live_session_ids,
                                ) {
                                    Ok(()) => {
                                        workspace_projection_updated = true;
                                    }
                                    Err(error) => {
                                        workspace_projection_error = Some(error.to_string());
                                        tracing::warn!(
                                            project_root = %project_root.display(),
                                            branch = %active_session.branch_name,
                                            error = %error,
                                            "workspace projection update failed before Start Work launch readiness"
                                        );
                                    }
                                }
                            } else if let Some(context) = workspace_resume_context.as_ref() {
                                match save_resumed_workspace_projection(
                                    &project_root,
                                    &active_session,
                                    None,
                                    linked_issue_number,
                                    context,
                                    &live_session_ids,
                                ) {
                                    Ok(()) => {
                                        workspace_projection_updated = true;
                                    }
                                    Err(error) => {
                                        workspace_projection_error = Some(error.to_string());
                                        tracing::warn!(
                                            project_root = %project_root.display(),
                                            branch = %active_session.branch_name,
                                            error = %error,
                                            "workspace projection update failed before Workspace Resume launch readiness"
                                        );
                                    }
                                }
                            }
                        }
                        if !workspace_projection_updated
                            && (workspace_projection_error.is_some()
                                || materialized_genesis.is_some())
                        {
                            let detail = workspace_projection_error.unwrap_or_else(|| {
                                "genesis launch did not publish its Work projection".to_string()
                            });
                            let detail = if let Some(genesis) = materialized_genesis.as_ref() {
                                match self.rollback_materialized_genesis_after_registration(
                                    &window_id,
                                    &project_root,
                                    genesis,
                                    "genesis Work publication failed before launch readiness",
                                ) {
                                    Ok(()) => detail,
                                    Err(error) => format!(
                                        "{detail}; failed genesis recovery retained exact evidence for retry: {error}"
                                    ),
                                }
                            } else {
                                detail
                            };
                            let failed_session_id = active_session.session_id.clone();
                            let failed_window_id = active_session.window_id.clone();
                            if self
                                .discard_failed_genesis_active_session(
                                    &failed_window_id,
                                    &failed_session_id,
                                )
                                .is_some()
                            {
                                self.stop_window_runtime_without_session_projection(
                                    &failed_window_id,
                                );
                            }
                            return self.launch_error_events_with_continue_work(
                                window_id,
                                detail,
                                launch_feedback_context,
                            );
                        }
                        if let Some(genesis) = materialized_genesis.as_ref() {
                            if let Err(error) = clear_durable_launch_recovery(
                                &self.sessions_dir,
                                &genesis.session_id,
                            ) {
                                let mut detail = format!(
                                    "genesis launch readiness could not be committed: {error}"
                                );
                                let rollback_failed = if let Err(rollback_error) = self
                                    .rollback_materialized_genesis_after_registration(
                                        &window_id,
                                        &project_root,
                                        genesis,
                                        "genesis recovery receipt could not be settled",
                                    ) {
                                    detail = format!(
                                        "{detail}; failed genesis recovery retained exact evidence for retry: {rollback_error}"
                                    );
                                    true
                                } else {
                                    false
                                };
                                if rollback_failed
                                    && self
                                        .discard_failed_genesis_active_session(
                                            &active_session.window_id,
                                            &active_session.session_id,
                                        )
                                        .is_some()
                                {
                                    self.stop_window_runtime_without_session_projection(
                                        &active_session.window_id,
                                    );
                                }
                                return self.launch_error_events_with_continue_work(
                                    window_id,
                                    detail,
                                    launch_feedback_context,
                                );
                            }
                        }
                        let _ = self.persist();
                        self.launch_error_terminal_details.remove(&window_id);
                        let mut events = self
                            .project_context(&tab_id)
                            .map(|context| self.workspace_state_broadcast(&context))
                            .into_iter()
                            .collect::<Vec<_>>();
                        if pm_launch_registered {
                            if let Some(context) = self.project_context(&tab_id) {
                                events.extend(self.pm_status_broadcast_events(&context));
                            }
                        }
                        if workspace_projection_updated {
                            // Issue #4406 AC-5: acknowledge the launch from the
                            // cached rail and rebuild off the event loop.
                            // Rebuilding here made `LaunchComplete` the second
                            // heaviest dispatch of the 20 minute window
                            // (436,894ms over 71 launches).
                            if let Some(event) =
                                self.cached_active_work_projection_broadcast_for_tab(&tab_id)
                            {
                                events.push(event);
                            }
                            if let Some(project_root) =
                                self.tab(&tab_id).map(|tab| tab.project_root.clone())
                            {
                                self.request_active_work_projection_refresh(&project_root);
                            }
                        }
                        let composed_status = self
                            .window_status(&window_id)
                            .unwrap_or(WindowProcessStatus::Running);
                        events.extend(
                            self.status_events(
                                window_id.clone(),
                                composed_status,
                                is_fresh_execution_launch.then(|| {
                                    "Waiting for authenticated SessionStart...".to_string()
                                }),
                            ),
                        );
                        let autonomous_handoff_delivery =
                            launch_feedback_context.as_ref().and_then(|context| {
                                context
                                    .issue_monitor_autonomous_handoff
                                    .as_ref()
                                    .map(|handoff| (context, handoff))
                            });
                        if let Some((context, handoff)) = autonomous_handoff_delivery {
                            let answer_project_root = context
                                .issue_monitor_project_root
                                .as_deref()
                                .unwrap_or(&project_root);
                            events.extend(self.issue_monitor_launch_completed_delivery_events(
                                answer_project_root,
                                handoff.issue_number,
                                &window_id,
                                context.issue_monitor_delivery_id.as_deref(),
                            ));
                            if let Some(delivery_id) = context.issue_monitor_delivery_id.as_deref()
                            {
                                if self.autonomous_answer_receipt_settled_delivery(
                                    answer_project_root,
                                    delivery_id,
                                    &handoff.handoff_id,
                                ) {
                                    self.issue_monitor_launch_deliveries.remove(delivery_id);
                                }
                            }
                        }
                        // A fresh execution launch is not producing yet: its
                        // delivery ACK is emitted from the SessionStart
                        // finalizer in `continuation.rs`, which owns the same
                        // `launch_feedback_context` (and therefore the same
                        // delivery id).
                        if !is_fresh_execution_launch && autonomous_handoff_delivery.is_none() {
                            // Issue #4041: a review dispatch window never
                            // ACKs the Issue's launch — that would rebind
                            // `launched_issues` away from the running
                            // implementation window.
                            if let Some(issue_number) =
                                launch_feedback_context.as_ref().and_then(|context| {
                                    context.issue_monitor_launch_binding_issue_number()
                                })
                            {
                                let delivery_id =
                                    launch_feedback_context.as_ref().and_then(|context| {
                                        context.issue_monitor_delivery_id.as_deref()
                                    });
                                let issue_monitor_project_root = launch_feedback_context
                                    .as_ref()
                                    .and_then(|context| {
                                        context.issue_monitor_project_root.as_deref()
                                    })
                                    .unwrap_or(&project_root);
                                events.extend(self.issue_monitor_launch_completed_delivery_events(
                                    issue_monitor_project_root,
                                    issue_number,
                                    &window_id,
                                    delivery_id,
                                ));
                            }
                        }
                        events
                    }
                    Err(error) => {
                        let child_started = active_launch_handshake_cleanup.child_started();
                        if child_started {
                            if let Some(context) = launch_feedback_context.as_mut() {
                                if context.issue_monitor_autonomous_handoff.is_some() {
                                    context.issue_monitor_autonomous_submit_started = true;
                                }
                            }
                            // The gate may have been released before the PTY
                            // handoff reported an uncertain failure. Preserve
                            // the durable marker so a later owner+Session
                            // reconciliation proves that exact process tree
                            // gone before permitting another writer.
                            active_launch_handshake_cleanup.retain_for_reconciliation();
                        }
                        let error = if let Some(genesis) = materialized_genesis.as_ref() {
                            match self.rollback_materialized_genesis_after_registration(
                                &window_id,
                                &project_root,
                                genesis,
                                "genesis PTY spawn failed before launch readiness",
                            ) {
                                Ok(()) => error,
                                Err(rollback_error) => format!(
                                    "{error}; failed genesis recovery retained exact evidence for retry: {rollback_error}"
                                ),
                            }
                        } else {
                            self.revoke_agent_capability_for_window(&window_id);
                            error
                        };
                        self.launch_error_events_with_continue_work(
                            window_id,
                            error,
                            launch_feedback_context,
                        )
                    }
                }
            }
            Err(error) => self.launch_error_events_with_continue_work(
                window_id,
                error,
                launch_feedback_context,
            ),
        }
    }

    pub(super) fn launch_error_events_with_continue_work(
        &mut self,
        window_id: String,
        detail: String,
        launch_feedback_context: Option<LaunchFeedbackContext>,
    ) -> Vec<OutboundEvent> {
        self.pending_tool_runtime_migrations.remove(&window_id);
        let is_answered_handoff = launch_feedback_context
            .as_ref()
            .is_some_and(|context| context.issue_monitor_autonomous_handoff.is_some());
        // Activation is the irreversible continuation commit. Reconcile its
        // exact durable/live state before the generic launch-error path can
        // tear down the pane, Session, or capability needed for readback and
        // waiter fan-out. An uncertain readback intentionally leaves the
        // pending receipt intact for the correlated retry path.
        if !is_answered_handoff {
            if let Some(pending) = self.pending_continue_work.get(&window_id) {
                match pending_execution_activation_status(pending) {
                    Some(true) | Some(false) => {
                        return self.continue_work_launch_failed_events(&window_id, &detail);
                    }
                    None => return Vec::new(),
                }
            }
            if let Some(pending) = self.pending_fresh_execution_launches.get(&window_id) {
                match pending_fresh_execution_activation_status(pending) {
                    Some(true) | Some(false) => {
                        return self.fresh_execution_launch_failed_events(&window_id, &detail);
                    }
                    None => return Vec::new(),
                }
            }
        }
        let mut events = Vec::new();
        if is_answered_handoff {
            // Execution-generation rollback may persist a stale copy of the
            // handoff. Settle that infrastructure state first, then let the
            // exact answered-attempt transition be the final disk writer.
            events.extend(self.continue_work_launch_failed_events(&window_id, &detail));
            events.extend(self.fresh_execution_launch_failed_events(&window_id, &detail));
            events.extend(self.launch_error_events(window_id, detail, launch_feedback_context));
            return events;
        }
        events.extend(self.launch_error_events(
            window_id.clone(),
            detail.clone(),
            launch_feedback_context,
        ));
        events.extend(self.continue_work_launch_failed_events(&window_id, &detail));
        events.extend(self.fresh_execution_launch_failed_events(&window_id, &detail));
        events
    }

    pub(crate) fn start_window(
        &mut self,
        tab_id: &str,
        raw_id: &str,
        preset: WindowPreset,
        geometry: WindowGeometry,
    ) -> Vec<OutboundEvent> {
        self.register_window(tab_id, raw_id);
        let window_id = combined_window_id(tab_id, raw_id);
        if !preset.requires_process() {
            self.set_window_status(tab_id, raw_id, WindowProcessStatus::Running);
            return self.status_events(window_id, WindowProcessStatus::Running, None);
        }
        let result = (|| {
            let context = self
                .project_context(tab_id)
                .ok_or("Project tab not found")?;
            let client = self.project_client_for_launch(&context)?;
            let (cols, rows) = geometry_to_pty_size(&geometry);
            let operation_id = uuid::Uuid::new_v4().to_string();
            let request = match preset {
                WindowPreset::Shell => {
                    ProjectLaunchRequest::Shell(gwt::project_runtime::owner::ShellRequest {
                        project_root: context.project_root.clone(),
                        pane_id: window_id.clone(),
                        operation_id,
                        cols,
                        rows,
                        config: crate::ShellLaunchConfig {
                            working_dir: Some(context.project_root.clone()),
                            branch: None,
                            base_branch: None,
                            display_name: "Shell".into(),
                            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                            docker_service: None,
                            docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
                            windows_shell: None,
                            env_vars: HashMap::new(),
                            remove_env: Vec::new(),
                            command_override: None,
                            command_args_override: None,
                        },
                    })
                }
                WindowPreset::Claude | WindowPreset::Codex => {
                    let agent = if preset == WindowPreset::Claude {
                        gwt_agent::AgentId::ClaudeCode
                    } else {
                        gwt_agent::AgentId::Codex
                    };
                    let config = gwt_agent::AgentLaunchBuilder::new(agent)
                        .working_dir(context.project_root.clone())
                        .build();
                    ProjectLaunchRequest::Agent(LaunchRequest {
                        pm: false,
                        restore: None,
                        project_root: context.project_root.clone(),
                        pane_id: window_id.clone(),
                        operation_id,
                        cols,
                        rows,
                        settings: LaunchSettings::try_from(config)?,
                        intent: LaunchIntent::Automatic,
                        workspace_resume_context: None,
                        monitor_delivery_id: None,
                    })
                }
                _ => return Err("This process preset requires the Launch Wizard".to_string()),
            };
            self.queue_project_launch(context, window_id.clone(), client, request)
        })();
        match result {
            Ok(()) => {
                self.set_window_status(tab_id, raw_id, WindowProcessStatus::Running);
                self.status_events(
                    window_id,
                    WindowProcessStatus::Running,
                    Some("Launching...".into()),
                )
            }
            Err(error) => self.project_launch_error_events(window_id, error),
        }
    }

    pub(crate) fn spawn_process_window_with_console_kind(
        &mut self,
        id: &str,
        geometry: WindowGeometry,
        launch: ProcessLaunch,
        console_kind: Option<gwt_core::process_console::ProcessKind>,
    ) -> Result<(), String> {
        let (cols, rows) = geometry_to_pty_size(&geometry);
        let resource_policy = launch.resource_policy;
        let spawn_config = gwt_terminal::pty::SpawnConfig {
            command: launch.command,
            args: launch.args,
            cols,
            rows,
            env: launch.env,
            remove_env: launch.remove_env,
            cwd: launch.cwd,
        };
        let policy_gate = resource_policy
            .map(|policy| pty_gate_launch_parts().map(|(program, args)| (policy, program, args)))
            .transpose()?;
        let incarnation = next_window_runtime_incarnation();
        let observation = self
            .active_agent_sessions
            .get(id)
            .map(|active| (self.sessions_dir.as_path(), active.session_id.as_str()));
        let pane = gwt::project_runtime::spawn_unbound_pane(
            id,
            spawn_config,
            policy_gate,
            incarnation,
            observation,
        )?;
        self.install_process_window(id, incarnation, pane, console_kind);
        Ok(())
    }

    fn spawn_bound_process_window_with_console_kind(
        &mut self,
        id: &str,
        geometry: WindowGeometry,
        launch: ProcessLaunch,
        console_kind: Option<gwt_core::process_console::ProcessKind>,
        expected: &gwt_agent::SessionExecutionIdentity,
        handshake_cleanup: &mut ActiveLaunchHandshakeCleanup,
    ) -> Result<(), String> {
        let (cols, rows) = geometry_to_pty_size(&geometry);
        let spawn_config = gwt_terminal::pty::SpawnConfig {
            command: launch.command,
            args: launch.args,
            cols,
            rows,
            env: launch.env,
            remove_env: launch.remove_env,
            cwd: launch.cwd,
        };
        let gate = pty_gate_launch_parts()?;
        let incarnation = next_window_runtime_incarnation();
        let pane = gwt::project_runtime::spawn_bound_pane(
            id,
            spawn_config,
            launch.resource_policy,
            gate,
            incarnation,
            expected,
            handshake_cleanup,
        )?;
        self.install_process_window(id, incarnation, pane, console_kind);
        Ok(())
    }

    fn install_process_window(
        &mut self,
        id: &str,
        incarnation: u64,
        pane: Pane,
        console_kind: Option<gwt_core::process_console::ProcessKind>,
    ) {
        let pane = Arc::new(Mutex::new(pane));
        let mut runtime = WindowRuntime::new(incarnation, pane.clone());
        let output_thread =
            self.spawn_output_thread(id.to_string(), incarnation, pane.clone(), console_kind);
        let status_thread = self.spawn_status_thread(id.to_string(), incarnation, pane.clone());
        runtime.output_thread = Some(output_thread);
        runtime.status_thread = Some(status_thread);
        if let Some(address) = self.window_lookup.get(id).cloned() {
            self.window_pty_statuses
                .insert(id.to_string(), WindowProcessStatus::Running);
            self.window_hook_states.remove(id);
            self.clear_runtime_approval_latch_without_status(id, true);
            self.set_window_status(
                &address.tab_id,
                &address.raw_id,
                WindowProcessStatus::Running,
            );
        }
        self.window_details.remove(id);
        // Publish the PTY handle to the WebSocket fast-path registry BEFORE
        // inserting the runtime so that the first `terminal_input` from the
        // frontend (which can arrive immediately after `TerminalStatus`) has a
        // target to write to. Registry holds a cloned `Arc<PtyHandle>`; the
        // real owner remains the `Mutex<Pane>` in `WindowRuntime`.
        self.register_pty_writer(id, &pane);
        self.runtimes.insert(id.to_string(), runtime);
        // Issue #4143 (AC-3): the PTY is live, so this restore no longer needs
        // the pre-PTY failure guard.
        self.restore_launch_windows.remove(id);
        self.record_restore_window_outcome(id, Ok(()));
    }

    /// Issue #3475: start the authenticated SessionStart readiness deadline for
    /// a candidate launch. The deadline is progress-aware from here on — see
    /// [`continue_work_readiness_decision`].
    pub(crate) fn arm_continue_work_readiness_deadline(
        &self,
        window_id: &str,
        operation_id: String,
    ) {
        let mut watch = ContinueWorkReadinessWatch::new(operation_id);
        watch.observed_output_bytes = self.observed_window_output_bytes(window_id);
        self.rearm_continue_work_readiness_deadline(window_id, watch);
    }

    pub(crate) fn rearm_continue_work_readiness_deadline(
        &self,
        window_id: &str,
        watch: ContinueWorkReadinessWatch,
    ) {
        let delay = watch.delay();
        let timeout_proxy = self.proxy.clone();
        let timeout_window_id = window_id.to_string();
        thread::spawn(move || {
            thread::sleep(delay);
            timeout_proxy.send(UserEvent::ContinueWorkReadyTimeout {
                window_id: timeout_window_id,
                watch,
            });
        });
    }

    /// Issue #3475 / #3482: evidence for a fired readiness deadline.
    ///
    /// Liveness alone is not enough to decide cleanup. A window id can be
    /// reused, so a background event has to prove the thing it is about to act
    /// on still belongs to it (see [`super::WindowRuntime::incarnation`]). The
    /// launch-level identity for that is the Session: the deadline only owns
    /// the pane while `expected_session_id` is the one bound to the window.
    pub(crate) fn readiness_pane_evidence(
        &self,
        window_id: &str,
        expected_session_id: &str,
    ) -> ReadinessPaneEvidence {
        if !self.window_lookup.contains_key(window_id) {
            return ReadinessPaneEvidence::Foreign;
        }
        let bound_session = self
            .active_agent_sessions
            .get(window_id)
            .map(|active| active.session_id.as_str());
        if bound_session != Some(expected_session_id) {
            return ReadinessPaneEvidence::Foreign;
        }
        if self.runtimes.contains_key(window_id)
            && self.window_pty_statuses.get(window_id) == Some(&WindowProcessStatus::Running)
        {
            ReadinessPaneEvidence::Live
        } else {
            ReadinessPaneEvidence::Dead
        }
    }

    /// Issue #3475: progress evidence for a fired readiness deadline.
    pub(crate) fn observed_window_output_bytes(&self, window_id: &str) -> u64 {
        self.window_output_bytes
            .get(window_id)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn spawn_agent_window(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        bounds: WindowGeometry,
        workspace_resume_context: Option<WorkspaceResumeContext>,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_placement(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                pm: false,
                restore: None,
                placement: AgentWindowPlacement::Centered(bounds),
                workspace_resume_context,
                launch_feedback_context: None,
                agent_kanban_target: None,
                continuation: None,
            },
        )
    }

    pub(crate) fn spawn_agent_window_with_feedback(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        bounds: WindowGeometry,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        launch_feedback_context: LaunchFeedbackContext,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_placement(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                pm: false,
                restore: None,
                placement: AgentWindowPlacement::Centered(bounds),
                workspace_resume_context,
                launch_feedback_context: Some(launch_feedback_context),
                agent_kanban_target: None,
                continuation: None,
            },
        )
    }

    pub(crate) fn spawn_agent_window_with_feedback_at_geometry(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        geometry: WindowGeometry,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        launch_feedback_context: LaunchFeedbackContext,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_placement(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                pm: false,
                restore: None,
                placement: AgentWindowPlacement::Exact(geometry),
                workspace_resume_context,
                launch_feedback_context: Some(launch_feedback_context),
                agent_kanban_target: None,
                continuation: None,
            },
        )
    }

    pub(crate) fn spawn_agent_window_in_agent_kanban(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        bounds: WindowGeometry,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        launch_feedback_context: Option<LaunchFeedbackContext>,
        target: AgentKanbanLaunchTarget,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_placement(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                pm: false,
                restore: None,
                placement: AgentWindowPlacement::Centered(bounds),
                workspace_resume_context,
                launch_feedback_context,
                agent_kanban_target: Some(target),
                continuation: None,
            },
        )
    }

    pub(crate) fn spawn_agent_window_at_geometry(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        geometry: WindowGeometry,
        workspace_resume_context: Option<WorkspaceResumeContext>,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_placement(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                pm: false,
                restore: None,
                placement: AgentWindowPlacement::Exact(geometry),
                workspace_resume_context,
                launch_feedback_context: None,
                agent_kanban_target: None,
                continuation: None,
            },
        )
    }

    pub(super) fn spawn_pm_agent_window_at_geometry(
        &mut self, tab_id:&str, config:gwt_agent::LaunchConfig, geometry:WindowGeometry,
    ) -> Result<Vec<OutboundEvent>,String> {
        self.spawn_agent_window_with_placement(tab_id,config,AgentWindowSpawnOptions {
            pm:true, restore:None, placement:AgentWindowPlacement::Exact(geometry),
            workspace_resume_context:None,launch_feedback_context:None,agent_kanban_target:None,continuation:None,
        })
    }

    pub(super) fn spawn_restored_agent_window_at_geometry(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        geometry: WindowGeometry,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        restore: gwt::project_runtime::owner::RestoreLaunchHint,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_placement(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                pm: false,
                restore: Some(restore),
                placement: AgentWindowPlacement::Exact(geometry),
                workspace_resume_context,
                launch_feedback_context: None,
                agent_kanban_target: None,
                continuation: None,
            },
        )
    }

    pub(crate) fn spawn_continue_work_window(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        bounds: WindowGeometry,
        workspace_resume_context: WorkspaceResumeContext,
        continuation: PendingContinueWork,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_placement(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                pm: false,
                restore: None,
                placement: AgentWindowPlacement::Centered(bounds),
                workspace_resume_context: Some(workspace_resume_context),
                launch_feedback_context: None,
                agent_kanban_target: None,
                continuation: Some(continuation),
            },
        )
    }

    pub(crate) fn live_agent_window_for_work(
        &self,
        tab_id: &str,
        branch: Option<&str>,
        worktree_path: Option<&Path>,
    ) -> Option<String> {
        let normalized_branch = branch
            .map(normalize_branch_name)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self.active_agent_sessions
            .iter()
            .find(|(window_id, session)| {
                session.tab_id == tab_id
                    && self.window_lookup.contains_key(window_id.as_str())
                    && self
                        .window_status(window_id.as_str())
                        .is_some_and(|status| {
                            !matches!(
                                status,
                                WindowProcessStatus::Stopped | WindowProcessStatus::Error
                            )
                        })
                    && active_agent_session_matches_work(
                        session,
                        normalized_branch.as_deref(),
                        worktree_path,
                    )
            })
            .map(|(window_id, _)| window_id.clone())
    }

    pub(crate) fn focus_existing_live_work_agent_events(
        &mut self,
        window_id: &str,
        bounds: Option<WindowGeometry>,
    ) -> Vec<OutboundEvent> {
        let events = self.focus_window_events(window_id, bounds);
        if events.is_empty() {
            self.window_lookup
                .get(window_id)
                .and_then(|address| self.project_context(&address.tab_id))
                .map(|context| self.workspace_state_broadcast(&context))
                .into_iter()
                .collect()
        } else {
            events
        }
    }

    fn spawn_agent_window_with_placement(
        &mut self,
        tab_id: &str,
        mut config: gwt_agent::LaunchConfig,
        options: AgentWindowSpawnOptions,
    ) -> Result<Vec<OutboundEvent>, String> {
        let context = self
            .project_context(tab_id)
            .ok_or_else(|| "Project tab not found".to_string())?;
        let client = self.project_client_for_launch(&context)?;
        let AgentWindowSpawnOptions {
            pm,
            restore,
            placement,
            workspace_resume_context,
            launch_feedback_context,
            agent_kanban_target,
            continuation,
        } = options;
        // Issue Monitor owns a stricter native-conversation writer preflight
        // than the generic branch singleton. Once that preflight authorizes a
        // Resume or chooses a fresh fallback, a same-branch window must not
        // replace the requested materialization. Durable deliveries also need
        // their own window so the exact delivery tuple can be ACKed.
        let issue_monitor_issue_number = launch_feedback_context
            .as_ref()
            .and_then(|context| context.issue_monitor_issue_number);
        let issue_monitor_launch = issue_monitor_issue_number.is_some();
        if continuation.is_some() {
            if let Some(window_id) =
                self.pending_continue_work
                    .iter()
                    .find_map(|(window_id, pending)| {
                        continuation
                            .as_ref()
                            .is_some_and(|candidate| {
                                pending.operation_id == candidate.operation_id
                                    && pending.work_id == candidate.work_id
                            })
                            .then(|| window_id.clone())
                    })
            {
                return Ok(self
                    .focus_existing_live_work_agent_events(&window_id, Some(placement.bounds())));
            }
        }
        if continuation.is_none() && !issue_monitor_launch {
            if let Some(window_id) = self.live_agent_window_for_work(
                tab_id,
                config.branch.as_deref(),
                config.working_dir.as_deref(),
            ) {
                return Ok(self
                    .focus_existing_live_work_agent_events(&window_id, Some(placement.bounds())));
            }
        }
        // SPEC-2359 W-17 (FR-398, Issue #3034): the live-window check above
        // only sees launches whose agent session is already live. A re-click
        // while the previous launch is still materializing (window registered,
        // session pending) must focus that pending window, not spawn a twin.
        let inflight_key = continuation
            .is_none()
            .then(|| inflight_launch_key(tab_id, &config))
            .flatten();
        {
            let window_lookup = &self.window_lookup;
            self.inflight_launches.retain(|_, (window_id, started)| {
                started.elapsed() < INFLIGHT_LAUNCH_TTL
                    && window_lookup.contains_key(window_id.as_str())
            });
        }
        if !issue_monitor_launch {
            if let Some(key) = inflight_key.as_deref() {
                if let Some((window_id, _)) = self.inflight_launches.get(key) {
                    let window_id = window_id.clone();
                    return Ok(self.focus_existing_live_work_agent_events(
                        &window_id,
                        Some(placement.bounds()),
                    ));
                }
            }
        }
        // Resolve every synchronously fallible launch dependency before adding
        // a window. A Continue work dispatch error must leave no untracked pane
        // for its caller to clean up after durably aborting the attempt.
        let issue_link_cache_dir = self.issue_link_cache_dir.clone();
        let continuation_project_root = continuation
            .as_ref()
            .map(|pending| pending.project_root.clone());
        if self.tab(tab_id).is_none() {
            return Err("Project tab not found".to_string());
        }
        let project_root_path = continuation_project_root.clone().unwrap_or_else(|| {
            self.tab(tab_id)
                .expect("tab checked above")
                .project_root
                .clone()
        });
        let (operation_id, intent) = match std::mem::replace(
            &mut config.execution_intent,
            gwt_agent::ExecutionLaunchIntent::Automatic,
        ) {
            gwt_agent::ExecutionLaunchIntent::Automatic => {
                (uuid::Uuid::new_v4().to_string(), LaunchIntent::Automatic)
            }
            gwt_agent::ExecutionLaunchIntent::ManualSuccessor {
                operation_id,
                expected_binding,
                expected_predecessor,
                expected_runtime,
                ..
            } => (
                operation_id,
                LaunchIntent::ManualSuccessor {
                    expected_binding,
                    expected_predecessor: expected_predecessor.map(|identity| *identity),
                    stop_existing: expected_runtime.is_some(),
                },
            ),
            _ => {
                return Err(
                    "Prepared execution authority must be resolved by the project daemon".into(),
                )
            }
        };
        let settings = LaunchSettings::try_from(config.clone())?;
        let tab = self
            .tab_mut(tab_id)
            .ok_or_else(|| "Project tab not found".to_string())?;
        let title = config.display_name.clone();
        let purpose_title = workspace_resume_context
            .as_ref()
            .and_then(WorkspaceResumeContext::purpose_title)
            .or_else(|| {
                agent_launch_purpose_title(
                    &project_root_path,
                    config.linked_issue_number,
                    config.branch.as_deref(),
                    &issue_link_cache_dir,
                )
            });
        let window = match placement {
            AgentWindowPlacement::Centered(bounds) => {
                tab.workspace
                    .add_window_with_title(WindowPreset::Agent, title, true, bounds)
            }
            AgentWindowPlacement::Exact(geometry) => tab
                .workspace
                .add_window_at_geometry_with_title(WindowPreset::Agent, title, true, geometry),
        };
        if let Some(purpose_title) = purpose_title {
            let _ = tab
                .workspace
                .set_purpose_title(&window.id, Some(purpose_title));
        }
        let _ = tab
            .workspace
            .set_agent_id(&window.id, config.agent_id.command().to_string());
        // SPEC-3885 FR-011: an Issue-originated launch produces an Issue window, not a
        // bare terminal, wherever it is drawn. FR-013 leaves a non-Issue session `None`.
        let _ = tab
            .workspace
            .set_linked_issue_number(&window.id, config.linked_issue_number);
        if let Some(target) = agent_kanban_target.as_ref() {
            let _ = tab.workspace.place_agent_window_in_kanban(
                &window.id,
                &target.board_id,
                target.lane_id,
                None,
            );
        } else if let Some(issue_number) = issue_monitor_issue_number {
            // SPEC-3671 FR-002: an Issue Monitor launch is mirrored inside the Issue
            // window instead of opening a canvas window. FR-003 keeps every manual
            // launch (Start Work / Launch Agent) on the canvas, and a tab with no
            // Issue window keeps the canvas fallback so the agent is never invisible.
            if let Some(issue_window_id) = tab.workspace.issue_preview_host_window_id() {
                let _ = tab.workspace.place_agent_window_in_issue_preview(
                    &window.id,
                    &issue_window_id,
                    issue_number,
                );
            }
        }
        self.register_window(tab_id, &window.id);
        let window_id = combined_window_id(tab_id, &window.id);

        let initial_status = initial_agent_window_status(&config);
        self.window_pty_statuses
            .insert(window_id.clone(), initial_status);
        self.window_hook_states.remove(&window_id);
        if let Some(key) = inflight_key {
            self.inflight_launches
                .insert(key, (window_id.clone(), std::time::Instant::now()));
        }

        let mut events = vec![self.workspace_state_broadcast(&context)];
        let composed_status = self.window_status(&window_id).unwrap_or(initial_status);
        events.extend(self.status_events(
            window_id.clone(),
            composed_status,
            Some("Launching...".to_string()),
        ));

        if let Some(context) = workspace_resume_context {
            self.pending_workspace_resume_contexts
                .insert(window_id.clone(), context);
        }
        if let Some(delivery_id) = launch_feedback_context
            .as_ref()
            .and_then(|context| context.issue_monitor_delivery_id.as_ref())
        {
            self.issue_monitor_launch_deliveries.insert(
                delivery_id.clone(),
                IssueMonitorLaunchDeliveryState::Materializing {
                    window_id: window_id.clone(),
                    started_at: std::time::Instant::now(),
                },
            );
        }
        if let Some(context) = launch_feedback_context {
            // Issue #4084 AC-2: remember which windows are independent review
            // dispatches (Issue #4041) so an idle one with a published verdict
            // is classified as review rather than as an unexplained stall.
            if context.issue_monitor_review_dispatch {
                self.issue_monitor_review_dispatch_windows
                    .insert(window_id.clone());
            }
            self.pending_launch_feedback_contexts
                .insert(window_id.clone(), context);
        }
        if let Some(continuation) = continuation {
            self.pending_continue_work
                .insert(window_id.clone(), continuation);
        }

        let (cols, rows) = geometry_to_pty_size(&window.geometry);
        let request = LaunchRequest {
            pm,
            restore,
                pane_id: window_id.clone(),
                project_root: project_root_path,
                operation_id,
                cols,
                rows,
                settings,
                intent,
                workspace_resume_context: self.pending_workspace_resume_contexts.get(&window_id).cloned(),
                monitor_delivery_id: self.pending_launch_feedback_contexts.get(&window_id)
                    .and_then(|feedback| feedback.issue_monitor_delivery_id.clone()),
            };
        let request = if request.monitor_delivery_id.is_some() {
            ProjectLaunchRequest::Monitor(request)
        } else {
            ProjectLaunchRequest::Agent(request)
        };
        if let Err(error) = self.queue_project_launch(
            context, window_id.clone(), client, request,
        ) {
            self.forget_project_launch_reservation(&window_id);
            return Err(error);
        }

        Ok(events)
    }

    #[cfg(test)]
    pub(crate) fn spawn_agent_window_async(
        proxy: AppEventProxy,
        sessions_dir: PathBuf,
        project_root: String,
        window_id: String,
        config: gwt_agent::LaunchConfig,
        profile_config_path: PathBuf,
        agent_capability_issuer: Option<AgentCapabilityIssuer>,
    ) {
        let prepared_manual_launch_claim = match claim_prepared_manual_successor_launch(
            &sessions_dir,
            Path::new(&project_root),
            &config,
        ) {
            Ok(claim) => claim,
            Err(error) => {
                proxy.send(UserEvent::LaunchComplete {
                    window_id,
                    result: Box::new(Err(error)),
                });
                return;
            }
        };
        Self::spawn_agent_window_async_with_claim(
            proxy,
            sessions_dir,
            project_root,
            window_id,
            config,
            profile_config_path,
            agent_capability_issuer,
            prepared_manual_launch_claim,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_agent_window_async_with_claim(
        proxy: AppEventProxy,
        sessions_dir: PathBuf,
        project_root: String,
        window_id: String,
        mut config: gwt_agent::LaunchConfig,
        profile_config_path: PathBuf,
        agent_capability_issuer: Option<AgentCapabilityIssuer>,
        prepared_manual_launch_claim: Option<gwt_agent::SessionActiveLaunchHandshake>,
        issue_monitor_trust_candidate: Option<IssueMonitorTrustCandidate>,
    ) {
        // SPEC-2014 FR-139..142 — while a Docker launch prepares (preflight,
        // compose ps/up incl. image build, exec probes), mirror docker-kind
        // Process Console lines into the agent terminal. Host launches keep
        // their immediate-PTY behavior untouched (FR-142).
        let docker_output_mirror =
            (config.runtime_target == gwt_agent::LaunchRuntimeTarget::Docker).then(|| {
                launch_output_mirror::start(
                    proxy.clone(),
                    window_id.clone(),
                )
            });
        let mut issued_capability_token = None;
        let mut active_launch_handshake_cleanup = prepared_manual_launch_claim;
        // Issue #4283 AC-5: attribute the pane-create route to its phases so
        // the next regression is read from the perf stream, not guessed.
        let mut phases = gwt::perf::RoutePhaseClock::start(gwt::perf::PerfRoute::PaneCreate);
        let result = (|| {
            proxy.send(UserEvent::LaunchProgress {
                window_id: window_id.clone(),
                message: "Preparing worktree...".to_string(),
            });
            resolve_launch_worktree(Path::new(&project_root), &mut config)?;
            let managed_codex_worktree = if issue_monitor_trust_candidate.is_some()
                && config.agent_id == gwt_agent::AgentId::Codex
            {
                let main_worktree_root =
                    gwt_git::worktree::main_worktree_root(Path::new(&project_root))
                        .map_err(|error| error.to_string())?;
                let worktrees = gwt_git::WorktreeManager::new(&main_worktree_root)
                    .list()
                    .map_err(|error| error.to_string())?;
                validate_issue_monitor_managed_codex_worktree(
                    issue_monitor_trust_candidate.as_ref(),
                    Path::new(&project_root),
                    &config,
                    &worktrees,
                )?
            } else {
                None
            };
            phases.mark("worktree");

            proxy.send(UserEvent::LaunchProgress {
                window_id: window_id.clone(),
                message: "Starting Docker service...".to_string(),
            });
            let docker_launch_binding =
                prepare_docker_runtime_for_launch(Path::new(&project_root), &mut config)?;
            phases.mark("docker");

            proxy.send(UserEvent::LaunchProgress {
                window_id: window_id.clone(),
                message: "Configuring work...".to_string(),
            });
            let worktree_path = gwt_core::paths::normalize_windows_child_process_path(
                &config
                    .working_dir
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(&project_root)),
            );
            if config.working_dir.is_some() {
                config.working_dir = Some(worktree_path.clone());
            }
            gwt_agent::LaunchEnvironment::from_active_profile(
                &profile_config_path,
                config.runtime_target,
            )?
            .with_project_root(&worktree_path)
            .apply_to_parts(&mut config.env_vars, &mut config.remove_env);
            if let Some(managed_worktree) = managed_codex_worktree.as_ref() {
                let report = register_codex_managed_project_trust_for_resolved_launch(
                    &profile_config_path,
                    managed_worktree,
                    &config,
                    docker_launch_binding.as_ref(),
                )?;
                if report.is_some() {
                    proxy.send(UserEvent::LaunchProgress {
                        window_id: window_id.clone(),
                        message: "Trusted the gwt-managed Codex worktree.".to_string(),
                    });
                }
            }
            resolve_docker_agent_program_with_binding(&mut config, docker_launch_binding.as_ref())?;
            let tool_runtime_migration_source =
                hydrate_tool_runtime_provenance_from_source_session(&sessions_dir, &mut config)?;
            phases.mark("environment");
            let runner_health_report = (config.runtime_target
                == gwt_agent::LaunchRuntimeTarget::Host)
                .then(|| resolve_host_runner_health_checked(&mut config))
                .transpose()?;
            phases.mark("runner_health");
            if let Some(report) = &runner_health_report {
                for message in &report.messages {
                    proxy.send(UserEvent::LaunchProgress {
                        window_id: window_id.clone(),
                        message: message.clone(),
                    });
                }
            }
            let codex_hook_discovery_mode =
                codex_hook_discovery_mode_for_launch_config(&config, runner_health_report.as_ref());
            let managed_assets =
                refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode(
                    &worktree_path,
                    &config.agent_id,
                    codex_hook_discovery_mode,
                    config.is_ephemeral,
                )
                .map_err(|error| {
                    // Attribute managed-asset failures to the worktree so the
                    // operator sees which worktree's setup failed, not a bare
                    // skill-writer error.
                    format!(
                        "managed asset setup failed for worktree {}: {error}",
                        worktree_path.display()
                    )
                })?;
            phases.mark("managed_assets");
            // Issue #4283 AC-5: a split of the phase above, not a sibling of
            // it. Materialization takes one lock per worktree and a short one
            // per repository; when this is most of `managed_assets` the fleet
            // is queueing rather than the work getting slower.
            gwt::perf::record_route_phase(
                gwt::perf::PerfRoute::PaneCreate,
                "asset_lock_wait",
                managed_assets.lock_wait,
            );
            if let Some(report) = maybe_register_codex_managed_hook_trust_for_launch(
                &profile_config_path,
                &worktree_path,
                &config,
                docker_launch_binding.as_ref(),
                codex_hook_discovery_mode,
                managed_assets.hook_bin.as_deref(),
            )? {
                if !report.trusted_entries.is_empty() {
                    proxy.send(UserEvent::LaunchProgress {
                        window_id: window_id.clone(),
                        message: format!(
                            "Trusted {} gwt-managed Codex hooks.",
                            report.trusted_entries.len()
                        ),
                    });
                }
            }

            if config.runtime_target == gwt_agent::LaunchRuntimeTarget::Host {
                match apply_post_resolution_bun_cache_fast_path(&mut config) {
                    gwt_agent::HostBunxCacheFastPath::Applied => {
                        tracing::debug!(
                            agent = %config.agent_id,
                            command = %config.command,
                            "reusing fresh Bun agent package cache"
                        );
                    }
                    gwt_agent::HostBunxCacheFastPath::Rejected { executable, reason } => {
                        tracing::warn!(
                            agent = %config.agent_id,
                            executable = %executable.display(),
                            reason = %reason,
                            "Bun agent package cache entry is not launchable; falling back to the package runner"
                        );
                        proxy.send(UserEvent::LaunchTerminalOutput {
                            window_id: window_id.clone(),
                            data: bun_cache_fast_path_rejection_terminal_bytes(
                                &executable,
                                &reason,
                            ),
                        });
                    }
                    gwt_agent::HostBunxCacheFastPath::NotApplicable => {}
                }
            }
            install_launch_gwt_bin_env(&mut config.env_vars, config.runtime_target)?;
            // SPEC #1921 Phase 86 (#3813): resolve the resource policy and
            // build parallelism before Docker materializes the exec environment
            // so container agents receive the same budget variables.
            let resource_policy = resolve_agent_resource_launch(
                &profile_config_path,
                Path::new(&project_root),
                &mut config.env_vars,
            )?;
            // SPEC-3248 P8a: derive the execution entrypoint from the raw
            // launch argv BEFORE the Windows host shell wrapper rewrites it
            // (the `$gwt-*` prompt token moves into an env var / embedded
            // script on wrapped launches).
            let execution_entrypoint = gwt::cli::execution_state::entrypoint_from_launch(
                &config.args,
                config.session_mode == gwt_agent::SessionMode::Resume,
            );
            let durable_tool_runtime_command = config
                .tool_runtime_provenance
                .as_ref()
                .map(|_| gwt_agent::durable_session_launch_command(&config));
            apply_windows_host_shell_wrapper(&mut config)?;

            let branch_name = config.branch.clone().unwrap_or_else(|| "work".to_string());

            let agent_id = config.agent_id.clone();
            let mut session = initialize_launch_session(
                &worktree_path,
                Path::new(&project_root),
                &config,
                durable_tool_runtime_command,
            );
            // SPEC-3393 FR-012 (AC-12) / #3410: a Resume/Continue launch
            // recovers producing authority through the continuation
            // coordinator before spawn. Failure degrades to an unbound,
            // input-capable launch — a resume must degrade, never block.
            //
            // Issue #3423 / Issue #4207: the coordinator answers with two
            // outcomes and *neither* leaves a Prepared attempt behind.
            // `ReboundCurrent` re-validated the predecessor Session's
            // current-generation binding; `SuccessorCreated` minted the next
            // generation and activated it in the same lease
            // (`activate_successor_with_session_rebind`). Routing
            // `SuccessorCreated` through the Prepared install arm asked the
            // Prepared validator for an attempt that was already `Activated`,
            // so every resume of a Session that had settled its generation —
            // i.e. every Issue that had progressed far enough to push — died
            // before the PTY. Both outcomes carry Active authority.
            let mut rebound_continuation: Option<gwt_agent::SessionExecutionBinding> = None;
            if matches!(
                &config.execution_intent,
                gwt_agent::ExecutionLaunchIntent::Automatic
            ) && matches!(
                config.session_mode,
                gwt_agent::SessionMode::Resume | gwt_agent::SessionMode::Continue
            ) {
                if let Some(predecessor) = config.predecessor_session_id.clone() {
                    if let Some((receipt, binding)) = gwt::prepare_resume_producing_authority(
                        Path::new(&project_root),
                        &predecessor,
                    ) {
                        match receipt.outcome {
                            gwt::AgentExecutionContinuationOutcome::SuccessorCreated
                            | gwt::AgentExecutionContinuationOutcome::ReboundCurrent => {
                                rebound_continuation = Some(binding);
                            }
                        }
                    }
                }
            }
            let manual_successor_prepared = matches!(
                &config.execution_intent,
                gwt_agent::ExecutionLaunchIntent::PreparedManualSuccessor(_)
            );
            let prepared_continuation = match &config.execution_intent {
                gwt_agent::ExecutionLaunchIntent::Automatic => None,
                gwt_agent::ExecutionLaunchIntent::PreparedContinuation(binding)
                | gwt_agent::ExecutionLaunchIntent::PreparedManualSuccessor(binding) => {
                    session.id = binding.session_id.clone();
                    session.set_execution_binding(Some(binding.clone()))?;
                    if manual_successor_prepared {
                        let owner_kind = match binding.owner_kind.as_str() {
                            "spec" => gwt::cli::execution_state::ExecutionOwnerKind::Spec,
                            "issue" => gwt::cli::execution_state::ExecutionOwnerKind::Issue,
                            _ => {
                                return Err("Prepared manual successor owner kind is not canonical"
                                    .to_string())
                            }
                        };
                        let owner = gwt::cli::execution_state::ExecutionOwnerKey {
                            kind: owner_kind,
                            number: binding.owner_number,
                        };
                        let attempt = gwt::cli::execution_state::prepared_fresh_linked_owner_launch_for_session(
                            &worktree_path,
                            owner,
                            &session.id,
                        )
                        .map_err(|error| error.to_string())?
                        .ok_or_else(|| {
                            "Prepared manual successor attempt is unavailable".to_string()
                        })?;
                        let session_identity =
                            gwt_agent::SessionExecutionIdentity::for_binding(&session, binding)?;
                        persist_durable_launch_recovery_with_identity(
                            &sessions_dir,
                            DurableLaunchRecoveryKind::FreshSuccessor {
                                operation_id: attempt.request.operation_id,
                            },
                            &session.id,
                            Path::new(&project_root),
                            &worktree_path,
                            owner,
                            Some(binding),
                            Some(&session.agent_id),
                            Some(&session_identity),
                        )?;
                    }
                    Some(binding.clone())
                }
                gwt_agent::ExecutionLaunchIntent::ManualSuccessor { .. } => {
                    return Err(
                        "Manual successor reached the launch worker before typed preparation"
                            .to_string(),
                    )
                }
            };
            if let Some(binding) = rebound_continuation.as_ref() {
                install_authenticated_active_resume_binding(
                    &mut session,
                    &mut config.linked_issue_number,
                    binding,
                )?;
            }

            let session_id = session.id.clone();
            let mut pending_tool_runtime_migration = tool_runtime_migration_source
                .map(|source| {
                    pending_lazy_tool_runtime_provenance_migration(
                        source,
                        &config,
                        session_id.clone(),
                    )
                })
                .transpose()?
                .flatten();
            if pending_tool_runtime_migration
                .as_ref()
                .is_some_and(|pending| pending.source.id == session_id)
            {
                session.tool_runtime_provenance = None;
            }
            let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
            config.env_vars.insert(
                gwt_agent::GWT_SESSION_ID_ENV.to_string(),
                session_id.clone(),
            );
            config.env_vars.insert(
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV.to_string(),
                runtime_path.display().to_string(),
            );
            let runtime_target = config.runtime_target;
            config
                .env_vars
                .entry("COLORTERM".to_string())
                .or_insert_with(|| "truecolor".to_string());
            let docker_runtime_worktree = finalize_docker_agent_launch_config_with_binding(
                &mut config,
                docker_launch_binding.as_ref(),
            )?;
            let agent_project_root = docker_runtime_worktree.unwrap_or_else(|| {
                config
                    .env_vars
                    .get("GWT_PROJECT_ROOT")
                    .cloned()
                    .unwrap_or_else(|| worktree_path.display().to_string())
            });

            if runtime_target == gwt_agent::LaunchRuntimeTarget::Docker {
                let project_state_root = session
                    .project_state_root
                    .as_deref()
                    .filter(|root| !root.as_os_str().is_empty())
                    .ok_or_else(|| {
                        "Docker launch is missing the host Project State root before Session persistence"
                            .to_string()
                    })?
                    .to_path_buf();
                session.bind_docker_runtime(&agent_project_root, &project_state_root)?;
            }

            // Genesis producing authority is minted only for a fresh linked
            // non-ephemeral launch that owns its execution lifecycle. Resume
            // and Continue launches recover producing authority exclusively
            // through the continuation coordinator; Continue work creates
            // successor generations through its coordinator instead of
            // falling through this genesis-only launch path.
            let session_mode = config.session_mode;
            let had_prepared_execution = prepared_continuation.is_some();
            let producing_owner = (!config.is_ephemeral
                && !config.suppress_execution_control
                && prepared_continuation.is_none()
                && session_mode == gwt_agent::SessionMode::Normal)
                .then(|| {
                    config.linked_issue_number.map(|owner_number| {
                        gwt::cli::execution_state::ExecutionOwnerKey {
                            kind: gwt::cli::execution_state::detect_owner_kind(
                                &worktree_path,
                                owner_number,
                            ),
                            number: owner_number,
                        }
                    })
                })
                .flatten();
            let producing_owner = producing_owner_after_delivery_check(
                &worktree_path,
                producing_owner,
                config.explicit_follow_up,
            );
            // Issue #4543 AC-5: cloned out of `config` so the record write can
            // borrow it while the install still holds `&mut config.env_vars`.
            let permission_decision = config.permission_decision.clone();
            // Issue #4544 AC-1: refuse a producing-work launch whose permission
            // mode cannot be honored, before anything observable exists.
            //
            // This sits above the capability install on purpose: everything the
            // AC names — the prompt the agent would be handed, the agent window,
            // the Execution Control Record that pass evidence hangs off, and any
            // PR or verification the session could then attempt — is downstream
            // of `install_with_prepared_claim`. Blocking here means an
            // unsupported launch produces a gate decision and nothing else.
            if let Some(owner) = producing_owner {
                gwt::cli::permission_readiness::block_launch_if_unready(
                    &worktree_path,
                    owner.kind.as_str(),
                    owner.number,
                    &session_id,
                    &permission_decision,
                )?;
            }
            let capability_install = FinalizedAgentCapabilityLaunch {
                issuer: agent_capability_issuer.as_ref(),
                sessions_dir: &sessions_dir,
                session: &mut session,
                project_root: Path::new(&project_root),
                worktree: &worktree_path,
                producing_owner,
                prepared_continuation: prepared_continuation.as_ref(),
                rebound_continuation: rebound_continuation.as_ref(),
                execution_entrypoint: &execution_entrypoint,
                runtime_target,
                container_runtime: docker_launch_binding
                    .as_ref()
                    .map(DockerLaunchBinding::runtime),
                permission_decision: Some(&permission_decision),
            }
            .install_with_prepared_claim(
                &mut config.env_vars,
                active_launch_handshake_cleanup.as_ref(),
            );
            issued_capability_token = config
                .env_vars
                .get(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV)
                .cloned();
            active_launch_handshake_cleanup = capability_install?;
            if manual_successor_prepared {
                config.env_vars.insert(
                    gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV.to_string(),
                    uuid::Uuid::new_v4().to_string(),
                );
            }
            let carries_fresh_execution_readiness = config
                .env_vars
                .contains_key(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV);
            let is_fresh_execution_install = carries_fresh_execution_readiness
                && ((producing_owner.is_some() && prepared_continuation.is_none())
                    || manual_successor_prepared);
            let materialized_genesis_install = producing_owner
                .filter(|_| !is_fresh_execution_install)
                .zip(session.execution_binding.clone())
                .map(|(owner, binding)| {
                    let session_identity =
                        gwt_agent::SessionExecutionIdentity::for_binding(&session, &binding)?;
                    Ok::<_, String>(MaterializedGenesisLaunch {
                        worktree_path: worktree_path.clone(),
                        owner,
                        session_id: session_id.clone(),
                        binding,
                        session_identity,
                    })
                })
                .transpose()?;
            if let Err(error) =
                persist_finalized_launch_session(&sessions_dir, &runtime_path, &mut session, None)
            {
                let rollback = if is_fresh_execution_install {
                    Some(rollback_materialized_fresh_execution_launch(
                        &sessions_dir,
                        &session_id,
                        &worktree_path,
                        "fresh launch final Session persistence failed",
                        &session.agent_id,
                    ))
                } else {
                    materialized_genesis_install.as_ref().map(|genesis| {
                        terminalize_materialized_genesis_launch(
                            &sessions_dir,
                            Some(genesis),
                            "genesis final Session persistence failed",
                        )
                    })
                };
                return Err(match rollback {
                    None | Some(Ok(())) => error,
                    Some(Err(rollback_error)) => format!(
                        "{error}; candidate rollback requires reconciliation: {rollback_error}"
                    ),
                });
            }
            if let Some(pending) = pending_tool_runtime_migration.as_mut() {
                if pending.source.id == session_id {
                    pending.source = gwt_agent::Session::load(
                        &sessions_dir.join(format!("{session_id}.toml")),
                    )
                    .map_err(|error| {
                        format!(
                            "failed to stage same-Session tool runtime provenance migration for Session {session_id}: {error}"
                        )
                    })?;
                }
            }

            let expected_execution_identity =
                gwt_agent::SessionExecutionIdentity::from_session(&session)?;

            let process_launch = ProcessLaunch {
                command: config.command.clone(),
                args: config.args.clone(),
                env: config.env_vars.clone(),
                remove_env: config.remove_env.clone(),
                cwd: pm_provider_runtime_dir(&config).or_else(|| config.working_dir.clone()),
                pending_tool_runtime_migration,
                resource_policy,
            };
            // Issue #3490 AC-1: without a Backend Override profile every Codex
            // process shares the user's `~/.codex`, and two of them
            // initializing its SQLite state together lose the race with
            // `database is locked`. gwt fans launches out in parallel, so it
            // owns the mitigation: hold the last step before dispatch until
            // the previous shared-`~/.codex` spawn has cleared its
            // initialization window. This runs on the per-launch worker
            // thread, never on the UI thread, and a worktree-local CODEX_HOME
            // has no contention to pace.
            phases.mark("session");
            if gwt_agent::shares_user_codex_state(&agent_id, runtime_target, &process_launch.env) {
                let waited = gwt_agent::pace_shared_codex_spawn();
                if !waited.is_zero() {
                    tracing::debug!(
                        waited_ms = waited.as_millis() as u64,
                        "paced Codex spawn to avoid shared ~/.codex state contention"
                    );
                }
                phases.mark("codex_pace");
            }
            Ok((
                process_launch,
                session_id,
                branch_name,
                config.display_name,
                worktree_path,
                agent_id,
                config.linked_issue_number,
                config.base_branch.clone(),
                runtime_target,
                session_mode,
                had_prepared_execution,
                AgentLaunchRuntimeContext {
                    agent_project_root,
                    expected_execution_identity,
                    active_launch_handshake: active_launch_handshake_cleanup.take(),
                },
            ))
        })();

        // Issue #4283 AC-5: everything above runs on this launch thread, while
        // `route:pane.create` is closed by the GUI event loop when it handles
        // the dispatch below. `route:pane.create` minus this sample is that
        // hand-back, which no mark on this thread can reach.
        phases.mark_total("launch_thread");

        // Drop (= final drain + join) BEFORE dispatching the result so the
        // tail of the mirrored docker output lands in the terminal ahead of
        // the success transition or the `[gwt] Launch failed` summary —
        // otherwise the failure summary gets buried mid-stream.
        drop(docker_output_mirror);

        match result {
            Ok((
                process_launch,
                session_id,
                branch_name,
                display_name,
                worktree_path,
                agent_id,
                linked_issue_number,
                base_branch,
                runtime_target,
                session_mode,
                had_prepared_execution,
                runtime_context,
            )) => {
                dispatch_agent_launch_success(
                    proxy,
                    window_id,
                    (
                        process_launch,
                        session_id,
                        branch_name,
                        display_name,
                        worktree_path,
                        agent_id,
                        linked_issue_number,
                        base_branch,
                        runtime_target,
                        session_mode,
                        had_prepared_execution,
                        runtime_context,
                    ),
                    |proxy, project_index_root| {
                        crate::project_index_bootstrap::request_project_index_refresh(
                            &proxy,
                            project_index_root,
                        );
                    },
                );
            }
            Err(error) => {
                if let Some(handshake) = active_launch_handshake_cleanup.as_ref() {
                    let _ = gwt::cli::execution_state::finish_active_session_launch_handshake(
                        &sessions_dir,
                        handshake,
                    );
                }
                if let (Some(issuer), Some(token)) = (
                    agent_capability_issuer.as_ref(),
                    issued_capability_token.as_deref(),
                ) {
                    issuer.revoke_token(token);
                }
                proxy.send(UserEvent::LaunchComplete {
                    window_id,
                    result: Box::new(Err(error)),
                });
            }
        }
    }

    /// SPEC-2359 Phase W-12 Slice 4 (FR-352): handle a user-initiated Work close
    /// from the Work surface. `close_kind` is `"done"` or `"discarded"`.
    ///
    /// Behavior:
    /// - If the owning agent session (derived from `work_id`) is still live, the
    ///   close is blocked and the worktree is left untouched (FR-352). The
    ///   owning agent must be stopped first.
    /// - Otherwise (a Paused Work with no running agent), only the terminal close
    ///   is recorded in Work history. Worktree, branch, and PR are unchanged;
    ///   worktree deletion remains an independent vetted cleanup operation. A
    ///   `done` close records a Done event and `discarded` records a Discard
    ///   event. Re-closing an already-closed Work is a noop.
    pub(crate) fn close_work(
        &mut self,
        context: &super::ProjectContext,
        work_id: &str,
        close_kind: &str,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) { return Vec::new(); }
        let client = match self.project_client_for_launch(context) {
            Ok(client) => client,
            Err(error) => {
                tracing::warn!(%error, "Work close refused without its project owner");
                return Vec::new();
            }
        };
        let request = gwt::project_runtime::owner::WorkCloseRequest {
            project_root: context.project_root.clone(),
            work_id: work_id.into(),
            close_kind: close_kind.into(),
        };
        let queued = self.blocking_tasks.try_spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread().enable_all().build()
                .map_err(|error| error.to_string())
                .and_then(|runtime| runtime.block_on(client.close_work(&request)));
            if let Err(error) = result { tracing::warn!(%error, "project owner refused Work close"); }
        });
        if let Err(error) = queued { tracing::warn!(%error, "Work close dispatch queue is full"); }
        Vec::new()
    }

    pub(crate) fn mark_agent_session_stopped(&mut self, window_id: &str) {
        self.mark_agent_session_stopped_with_persistence(window_id, true);
    }

    pub(super) fn mark_agent_session_stopped_with_persistence(
        &mut self,
        window_id: &str,
        persist_status: bool,
    ) {
        let Some(session) = self.active_agent_sessions.remove(window_id) else {
            self.revoke_agent_capability_for_window(window_id);
            return;
        };
        self.revoke_agent_capability_for_window(window_id);
        // SPEC-3214 (FR-002 / T-005 / T-007): an ephemeral session runs
        // in a throwaway detached `.intake-*` worktree and produces NO Work
        // identity. On session end, remove the worktree when clean; keep it
        // when dirty so uncommitted work is never lost. Skip the Paused-Work /
        // projection persistence entirely.
        if self.session_uses_ephemeral_worktree(&session) {
            self.finalize_ephemeral_worktree(&session);
            if persist_status {
                let _ = gwt_agent::persist_session_status(
                    &self.sessions_dir,
                    &session.session_id,
                    gwt_agent::AgentStatus::Stopped,
                );
            }
            self.launch_wizard_cache.mark_stopped(&session.session_id);
            return;
        }
        if let Some(project_root) = self
            .tab(&session.tab_id)
            .map(|tab| tab.project_root.clone())
        {
            // SPEC-2359 Phase W-12 Slice 5a (FR-350): persist a Paused marker
            // before clearing the agent from the live projection so the Work is
            // retained on the Work surface until the user explicitly closes it.
            self.persist_paused_work_for_stopped_session(&project_root, &session);
            if let Err(error) = gwt_core::workspace_projection::mark_workspace_agent_stopped(
                &project_root,
                &session.session_id,
                Some(&session.window_id),
            ) {
                tracing::warn!(
                    error = %error,
                    project_root = %project_root.display(),
                    session_id = %session.session_id,
                    window_id = %session.window_id,
                    "failed to clean stopped Agent from Workspace projection"
                );
            }
        }
        if persist_status {
            let _ = gwt_agent::persist_session_status(
                &self.sessions_dir,
                &session.session_id,
                gwt_agent::AgentStatus::Stopped,
            );
        }
        self.launch_wizard_cache.mark_stopped(&session.session_id);
    }

    fn rollback_materialized_genesis_after_registration(
        &mut self,
        window_id: &str,
        project_root: &Path,
        genesis: &MaterializedGenesisLaunch,
        reason: &str,
    ) -> Result<(), String> {
        let active = self
            .active_agent_sessions
            .get(window_id)
            .filter(|active| active.session_id == genesis.session_id)
            .cloned()
            .ok_or_else(|| {
                "failed genesis runtime registry no longer matches its Session".to_string()
            })?;
        let removed = gwt::cli::execution_state::block_genesis_and_remove_exact_session(
            &genesis.worktree_path,
            genesis.owner,
            &genesis.session_id,
            &genesis.binding.identity,
            reason,
            &self.sessions_dir,
            &genesis.session_identity,
            || {
                compensate_terminalized_genesis_workspace_projection(
                    project_root,
                    &genesis.worktree_path,
                    genesis.owner,
                    &genesis.session_id,
                    Some(&genesis.binding),
                    Some(&active.branch_name),
                )
                .map_err(std::io::Error::other)
            },
        )
        .map_err(|error| error.to_string())?;
        if !removed {
            return Err("failed genesis Session changed before exact rollback".to_string());
        }
        self.stop_window_runtime_without_session_projection(window_id);
        self.discard_failed_genesis_active_session(window_id, &genesis.session_id)
            .ok_or_else(|| {
                "failed genesis runtime registry changed during exact cleanup".to_string()
            })?;
        self.launch_wizard_cache.forget_session(&genesis.session_id);
        clear_durable_launch_recovery(&self.sessions_dir, &genesis.session_id)
    }

    fn discard_failed_genesis_active_session(
        &mut self,
        window_id: &str,
        expected_session_id: &str,
    ) -> Option<ActiveAgentSession> {
        if self
            .active_agent_sessions
            .get(window_id)
            .is_none_or(|session| session.session_id != expected_session_id)
        {
            return None;
        }
        self.clear_agent_window_startup_restore(window_id);
        self.recoverable_agent_error_windows.remove(window_id);
        self.provider_quota_holds.remove(window_id);
        self.window_hook_states.remove(window_id);
        let session = self.active_agent_sessions.remove(window_id);
        self.revoke_agent_capability_for_window(window_id);
        if let Some(session) = session.as_ref() {
            let _ = gwt_agent::persist_session_status(
                &self.sessions_dir,
                &session.session_id,
                gwt_agent::AgentStatus::Stopped,
            );
            self.launch_wizard_cache.mark_stopped(&session.session_id);
            if let Some(address) = self.window_lookup.get(window_id).cloned() {
                if let Some(tab) = self.tab_mut(&address.tab_id) {
                    let _ = tab.workspace.set_session_id(&address.raw_id, None);
                }
            }
        }
        session
    }

    /// SPEC-3214 (codex #3235 review): whether a stopped session uses an
    /// ephemeral worktree. The `.intake-*` basename alone is not enough —
    /// a normal branch worktree a user happens to name `.intake-*` must keep its
    /// Paused-Work / resume behavior. The definitive signal is that the
    /// ephemeral worktree is DETACHED (branchless), which only
    /// `create_detached` produces.
    /// A worktree that is already gone is treated as ephemeral (it was reaped).
    pub(super) fn session_uses_ephemeral_worktree(&self, session: &ActiveAgentSession) -> bool {
        let project_root = self
            .tab(&session.tab_id)
            .map(|tab| tab.project_root.as_path());
        Self::session_uses_ephemeral_worktree_for_project(project_root, session)
    }

    pub(super) fn session_uses_ephemeral_worktree_for_project(
        project_root: Option<&Path>,
        session: &ActiveAgentSession,
    ) -> bool {
        gwt::project_runtime::workspace::session_uses_ephemeral_worktree_for_project(project_root, session)
    }

    fn revoke_unbound_agent_capability(&self, token: Option<&str>) {
        if let (Some(issuer), Some(token)) = (self.agent_capability_issuer.as_ref(), token) {
            issuer.revoke_token(token);
        }
    }

    pub(super) fn revoke_agent_capability_for_window(&mut self, window_id: &str) {
        let token = self.agent_capability_tokens.remove(window_id);
        self.revoke_unbound_agent_capability(token.as_deref());
    }

    /// SPEC-3214 (FR-002): tear down an ephemeral worktree when its
    /// session ends. A clean worktree is force-removed; a dirty one is kept and
    /// logged so uncommitted work is never destroyed (the user-facing retention
    /// notice ships with the intake UI in a later phase).
    fn finalize_ephemeral_worktree(&self, session: &ActiveAgentSession) {
        let project_root = self
            .tab(&session.tab_id)
            .map(|tab| tab.project_root.as_path());
        Self::finalize_ephemeral_worktree_for_project(project_root, session);
    }

    pub(super) fn finalize_ephemeral_worktree_for_project(
        project_root: Option<&Path>,
        session: &ActiveAgentSession,
    ) {
        gwt::project_runtime::workspace::finalize_ephemeral_worktree_for_project(project_root, session)
    }

    /// Compatibility hook for the runtime-status path. Current ephemeral-worktree cleanup
    /// runs synchronously in `mark_agent_session_stopped()` after classifying
    /// the session by detached `.intake-*` worktree state, so there is no
    /// deferred queue to drain here.
    pub(crate) fn take_ephemeral_worktree_cleanup_events(&mut self) -> Vec<OutboundEvent> {
        Vec::new()
    }

    /// SPEC-2359 Phase W-12 Slice 5a (FR-350): record a Pause work event for a
    /// stopped agent session so the Work persists in the work history and keeps
    /// surfacing as Paused. The Work id is the session-derived canonical id
    /// (`work-session-<session_id>`) so a later resume groups the live agent onto
    /// the same row and dedupes the Paused entry away. Identity (title / branch /
    /// worktree / board refs) is recovered from the saved projection's matching
    /// agent and git details, falling back to the live session when unavailable.
    pub(super) fn paused_work_record_task(
        project_root: &Path,
        session: &ActiveAgentSession,
        updated_at: chrono::DateTime<chrono::Utc>,
    ) -> Option<Box<dyn FnOnce() + Send + 'static>> {
        gwt::project_runtime::workspace::paused_work_record_task(project_root, session, updated_at)
    }

    fn persist_paused_work_for_stopped_session(
        &self,
        project_root: &Path,
        session: &ActiveAgentSession,
    ) {
        let Some(task) = Self::paused_work_record_task(project_root, session, chrono::Utc::now())
        else {
            return;
        };
        // Close-latency root fix (2026-06-12): the record loads + saves the
        // repo-global WorkItems projection off the UI event loop.
        let record = thread::spawn(task);
        // Unit tests assert the projection immediately after a stop, so the
        // write is joined for determinism there; production detaches it.
        #[cfg(test)]
        let _ = record.join();
        #[cfg(not(test))]
        drop(record);
    }

    pub(crate) fn clear_agent_window_startup_restore(&self, window_id: &str) {
        let Some(session) = self.active_agent_sessions.get(window_id) else {
            return;
        };
        let _ = gwt_agent::persist_session_restore_window_on_startup(
            &self.sessions_dir,
            &session.session_id,
            false,
        );
    }

    fn refresh_launch_wizard_session_cache(&mut self, window_id: &str) {
        let Some(session) = self.active_agent_sessions.get(window_id) else {
            return;
        };
        let path = self
            .sessions_dir
            .join(format!("{}.toml", session.session_id));
        if durable_launch_recovery_exists(&self.sessions_dir, &session.session_id) {
            self.launch_wizard_cache.forget_session(&session.session_id);
            return;
        }
        match gwt_agent::Session::load_and_migrate(&path) {
            Ok(session) => self.launch_wizard_cache.record_session(session),
            Err(error) => tracing::warn!(
                path = %path.display(),
                error = %error,
                "failed to refresh Launch Wizard session cache"
            ),
        }
    }
}

#[cfg(test)]
#[path = "agent_launch_stage_tests.rs"]
mod agent_launch_stage_tests;

#[cfg(test)]
mod fr001_capability_cache_tests {
    use super::LaunchWizardMemoryCache;

    // SPEC-3170 FR-001: the Claude capability probes are resolved once at cache
    // load time and the getters return the stored booleans verbatim, so opening
    // the Launch wizard reads cached values instead of re-spawning
    // `claude --version` on the tao main event-loop thread.
    #[test]
    fn caches_claude_capabilities_for_reuse_without_reprobe() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(dir.path());

        let on = LaunchWizardMemoryCache::load_with_agent_options_and_capabilities(
            dir.path(),
            Vec::new(),
            true,
            true,
        );
        assert!(on.claude_ultracode_supported());
        assert!(on.claude_workflows_enabled());

        let off = LaunchWizardMemoryCache::load_with_agent_options_and_capabilities(
            dir.path(),
            Vec::new(),
            false,
            false,
        );
        assert!(!off.claude_ultracode_supported());
        assert!(!off.claude_workflows_enabled());
    }
}

#[cfg(test)]
mod lazy_session_ledger_tests {
    use super::LaunchWizardMemoryCache;

    /// Issue #4377 (AC-1 / AC-3): the Session ledger is parsed off the
    /// constructor (and so off `AppRuntime::new`); the first wizard read
    /// joins it and serves the same Sessions, stopped ones included.
    #[test]
    fn session_ledger_loads_off_the_constructor_and_serves_the_same_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let sessions_dir = dir.path().join("sessions");
        let worktree = dir.path().join("worktree");
        std::fs::create_dir_all(&worktree).expect("worktree");
        let mut stopped =
            gwt_agent::Session::new(&worktree, "work/stopped", gwt_agent::AgentId::Codex);
        stopped.id = "session-stopped".to_string();
        stopped.agent_session_id = Some("native-stopped".to_string());
        stopped.update_status(gwt_agent::AgentStatus::Stopped);
        stopped.save(&sessions_dir).expect("save stopped session");

        let cache = LaunchWizardMemoryCache::load_with_agent_options(&sessions_dir, Vec::new());

        assert!(
            cache.sessions.get().is_none(),
            "the constructor must not parse the Session ledger"
        );
        assert_eq!(
            cache
                .session_by_id("session-stopped")
                .map(|session| session.status),
            Some(gwt_agent::AgentStatus::Stopped)
        );
        assert!(cache.clone().session_by_id("session-stopped").is_some());
        let expected =
            gwt::launch_wizard::load_quick_start_entries(&worktree, &sessions_dir, "work/stopped");
        assert_eq!(
            expected.len(),
            1,
            "the stopped conversation remains resumable"
        );
        assert_eq!(
            cache.quick_start_entries(&worktree, "work/stopped"),
            expected
        );
        let resumed = cache
            .latest_resumable_branch_session(&worktree, "work/stopped")
            .expect("stopped session remains a restore candidate");
        assert_eq!(resumed.id, stopped.id);
        assert_eq!(resumed.agent_session_id, stopped.agent_session_id);
    }
}

#[cfg(all(test, windows))]
mod window_launch_status_tests {
    use super::*;
    #[test]
    fn targeted_windows_official_provider_stays_starting_during_pre_spawn_health_checks() {
        for agent_id in [gwt_agent::AgentId::Codex, gwt_agent::AgentId::ClaudeCode] {
            let config = gwt_agent::AgentLaunchBuilder::new(agent_id).build();
            assert_eq!(
                initial_agent_window_status(&config),
                WindowProcessStatus::Starting
            );
        }

        let generic = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::OpenCode).build();
        assert_eq!(
            initial_agent_window_status(&generic),
            WindowProcessStatus::Running
        );
    }
}
