//! Launch preparation used by the project lifecycle owner.
use std::{collections::HashMap, path::{Path, PathBuf}, ffi::OsStr};
use crate as gwt;
use crate::agent_capability::AgentCapabilityIssuer;
use crate::launch_runtime::{resolve_launch_worktree, install_launch_gwt_bin_env, apply_windows_host_shell_wrapper};
use crate::managed_assets::refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode;
use crate::session_launch::{initialize_launch_session, persist_finalized_launch_session};
use gwt_agent::resolve_host_runner_health_checked;

use crate::docker_launch::*;
use super::paths::{normalize_branch_name, same_worktree_path};
use super::workspace::WorkspaceResumeContext;
use super::owner::{PendingFreshExecutionLaunch, LaunchFeedbackContext};
use super::continuation::*;


#[derive(Clone)]
pub struct ProcessLaunch {
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub remove_env: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub pending_tool_runtime_migration: Option<PendingToolRuntimeMigration>,
    /// SPEC #1921 Phase 86 (#3813): resource policy applied to the PTY tree
    /// through the start gate before the target runs. `None` keeps the direct
    /// spawn route (Shell panes, or isolation disabled).
    pub resource_policy: Option<gwt_terminal::pty::ProcessPolicy>,
}

#[derive(Debug, Clone)]
pub struct PendingToolRuntimeMigration {
    pub source: gwt_agent::Session,
    pub provenance: gwt_agent::ToolRuntimeProvenance,
    pub target_session_id: String,
}

fn private_launch_env_key(key: &str) -> bool {
    matches!(
        key,
        gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV
            | gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV
            | gwt_agent::GWT_SESSION_ID_ENV
            | gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV
    )
}

fn private_launch_env_assignment(argument: &str) -> Option<&str> {
    let (key, _) = argument.split_once('=')?;
    private_launch_env_key(key).then_some(key)
}

impl std::fmt::Debug for ProcessLaunch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted_env = self
            .env
            .iter()
            .map(|(key, value)| {
                (
                    key.as_str(),
                    if private_launch_env_key(key) {
                        "<redacted>"
                    } else {
                        value.as_str()
                    },
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        let redacted_args = self
            .args
            .iter()
            .map(|argument| {
                private_launch_env_assignment(argument)
                    .map(|key| format!("{key}=<redacted>"))
                    .unwrap_or_else(|| argument.clone())
            })
            .collect::<Vec<_>>();
        formatter
            .debug_struct("ProcessLaunch")
            .field("command", &self.command)
            .field("args", &redacted_args)
            .field("env", &redacted_env)
            .field("remove_env", &self.remove_env)
            .field("cwd", &self.cwd)
            .finish()
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pending_fresh_execution_launch_from_session(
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

pub(super) fn rollback_materialized_fresh_execution_launch(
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

pub(super) fn materialized_genesis_launch_from_session(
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

pub(super) fn terminalize_materialized_genesis_launch(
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
        builder = builder.extra_arg(PM_BOOTSTRAP_PROMPT);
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

pub(super) fn persist_lazy_tool_runtime_provenance_migration(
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
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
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
    pub(super) fn delay(&self) -> std::time::Duration {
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
        super::paths::usable_worktree_path_for_branch(worktrees, &expected_branch).ok_or_else(|| {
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



#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_launch(
    sender: std::sync::mpsc::Sender<super::owner::ProjectRuntimeCommand>,
    sessions_dir: PathBuf,
    project_root: String,
    window_id: String,
    mut config: gwt_agent::LaunchConfig,
    profile_config_path: PathBuf,
    agent_capability_issuer: Option<AgentCapabilityIssuer>,
    prepared_manual_launch_claim: Option<gwt_agent::SessionActiveLaunchHandshake>,
    issue_monitor_trust_candidate: Option<IssueMonitorTrustCandidate>,
 ) -> AgentLaunchResult {
        let _docker_output_mirror = (config.runtime_target == gwt_agent::LaunchRuntimeTarget::Docker).then(|| {
            let sender = sender.clone();
            let window_id = window_id.clone();
            super::launch_output_mirror::DockerLaunchOutputMirror::start_with_hub(gwt_core::process_console::global(), move |data| {
                let _ = sender.send(super::owner::ProjectRuntimeCommand::LaunchTerminalOutput { window_id: window_id.clone(), data });
            })
        });
        let mut issued_capability_token = None;
        let mut active_launch_handshake_cleanup = prepared_manual_launch_claim;
        // Issue #4283 AC-5: attribute the pane-create route to its phases so
        // the next regression is read from the perf stream, not guessed.
        let mut phases = gwt::perf::RoutePhaseClock::start(gwt::perf::PerfRoute::PaneCreate);
        let result = (|| {
            let _ = sender.send(super::owner::ProjectRuntimeCommand::LaunchProgress {
                window_id: window_id.clone(),
                message: "Preparing worktree...".to_string(),
            });
            resolve_launch_worktree(Path::new(&project_root), &mut config)?;
            let expected_project = gwt_core::repo_hash::detect_repo_hash(Path::new(&project_root))
                .ok_or_else(|| "launch project identity is unavailable".to_string())?;
            if config.working_dir.as_deref().and_then(gwt_core::repo_hash::detect_repo_hash).as_ref() != Some(&expected_project) {
                return Err("resolved launch worktree belongs to another project".to_string());
            }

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

            let _ = sender.send(super::owner::ProjectRuntimeCommand::LaunchProgress {
                window_id: window_id.clone(),
                message: "Starting Docker service...".to_string(),
            });
            let docker_launch_binding =
                prepare_docker_runtime_for_launch(Path::new(&project_root), &mut config)?;
            phases.mark("docker");

            let _ = sender.send(super::owner::ProjectRuntimeCommand::LaunchProgress {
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
                    let _ = sender.send(super::owner::ProjectRuntimeCommand::LaunchProgress {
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
                    let _ = sender.send(super::owner::ProjectRuntimeCommand::LaunchProgress {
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
                    let _ = sender.send(super::owner::ProjectRuntimeCommand::LaunchProgress {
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
                        let _ = sender.send(super::owner::ProjectRuntimeCommand::LaunchTerminalOutput {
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


    if result.is_err() {
        if let Some(handshake) = active_launch_handshake_cleanup.as_ref() {
            let _ = gwt::cli::execution_state::finish_active_session_launch_handshake(&sessions_dir, handshake);
        }
        if let (Some(issuer), Some(token)) = (agent_capability_issuer.as_ref(), issued_capability_token.as_deref()) {
            issuer.revoke_token(token);
        }
    }
    result
}

pub const PM_BOOTSTRAP_PROMPT: &str = "$gwt-pm";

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

impl super::owner::ProjectRuntime {
 pub(super) fn discard_prepared_launch(&self, completion: &AgentLaunchCompletion) {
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
}

#[cfg(test)]
thread_local! {
    static BOUND_PTY_GATE_PROGRAM_HOOK: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn set_bound_pty_gate_program_for_test(program: PathBuf) {
    BOUND_PTY_GATE_PROGRAM_HOOK.with(|slot| *slot.borrow_mut() = Some(program));
}

fn owner_pty_gate_launch_parts() -> Result<(PathBuf, Vec<String>), String> {
    #[cfg(test)]
    if let Some(program) = BOUND_PTY_GATE_PROGRAM_HOOK.with(|slot| slot.borrow_mut().take()) {
        return Ok((program, Vec::new()));
    }
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    #[cfg(not(test))]
    {
        Ok((crate::pty_start_gate::resolve_pty_start_gate_program(&executable)?, vec![crate::pty_start_gate::PTY_START_GATE_ARG.into()]))
    }
    #[cfg(test)]
    {
        Ok((executable, vec!["project_runtime::launch::pty_start_gate_helper".into(), "--exact".into(), "--nocapture".into()]))
    }
}

#[cfg(test)]
#[test]
fn pty_start_gate_helper() {
    if std::env::var_os("GWT_INTERNAL_PTY_GATE_ENDPOINT").is_none() { return; }
    let outcome = gwt_terminal::pty::run_start_gate_from_env();
    #[cfg(unix)]
    // SAFETY: This is an isolated gate subprocess. Avoid coverage exit handlers
    // racing the owner's cleanup when the gate is aborted.
    unsafe { libc::_exit(if matches!(outcome, Ok(0)) { 0 } else { 1 }) }
    #[cfg(not(unix))]
    assert_eq!(outcome.expect("run PTY gate"), 0);
}

impl super::owner::ProjectRuntime {
    pub(super) fn install_prepared_launch(&mut self, id: &str, cols: u16, rows: u16, result: AgentLaunchResult) -> Result<super::owner::LaunchReceipt, String> {
        let completion = match result {
            Ok(completion) => completion,
            Err(detail) => {
                self.clear_pending_pm_launch(id);
                let events = self.launch_error_events_with_continue_work(id.into(), detail.clone(), None);
                self.publish(events);
                if !self.panes.contains_key(id) && !self.active_agent_sessions.contains_key(id) {
                    self.window_details.insert(id.into(), detail.clone());
                    self.window_pty_statuses.insert(id.into(), crate::WindowProcessStatus::Error);
                }
                self.launch_resume_contexts.remove(id);
                if let Err(error) = self.monitor_launch_failed(id, &detail) {
                    return Err(format!("{detail}; Monitor failure acknowledgement remains pending: {error}"));
                }
                if self.restore_sources.get(id).is_some_and(|(_, mode)|
                    *mode == super::owner::RestoreLaunchMode::Automatic)
                {
                    self.complete_restore_source(id).map_err(|error|
                        format!("{detail}; restore source cleanup remains pending: {error}"))?;
                }
                self.restore_sources.remove(id);
                return Err(detail);
            }
        };
        let result = self.install_prepared_launch_inner(id, cols, rows, completion.clone());
        if let Err(detail) = &result {
            if self.pending_fresh_execution_launches.contains_key(id) || self.pending_continue_work.contains_key(id) {
                let events = self.launch_error_events_with_continue_work(id.into(), detail.clone(), None);
                self.publish(events);
            } else {
                self.stop_window_runtime_without_session_projection(id);
                self.active_agent_sessions.remove(id);
                self.revoke_agent_capability_for_window(id);
                self.discard_prepared_launch(&completion);
            }
            if !self.panes.contains_key(id) && !self.active_agent_sessions.contains_key(id) {
                self.window_details.insert(id.into(), detail.clone());
                self.window_pty_statuses.insert(id.into(), crate::WindowProcessStatus::Error);
            }
            if let Err(error) = self.monitor_launch_failed(id, detail) { tracing::warn!(%error, "Monitor failure acknowledgement remains pending"); }
        }
        self.launch_resume_contexts.remove(id);
        self.restore_sources.remove(id);
        self.clear_pending_pm_launch(id);
        result
    }

    fn install_prepared_launch_inner(&mut self, id: &str, cols: u16, rows: u16, completion: AgentLaunchCompletion) -> Result<super::owner::LaunchReceipt, String> {
        let (mut process, session_id, branch_name, display_name, worktree_path, agent_id, linked_issue_number, base_branch, runtime_target, session_mode, had_prepared_execution, context) = completion;
        let AgentLaunchRuntimeContext { agent_project_root, expected_execution_identity, active_launch_handshake } = context;
        let mut handshake = super::ActiveLaunchHandshakeCleanup::new(self.sessions_dir.clone(), active_launch_handshake);
        let migration = process.pending_tool_runtime_migration.take();
        let token = process.env.get(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV).cloned();
        let nonce = process.env.get(gwt_agent::GWT_CONTINUE_WORK_READY_NONCE_ENV).cloned();
        if !self.pending_continue_work.contains_key(id) {
            if let Some(nonce) = nonce.as_deref() {
                if !had_prepared_execution && session_mode != gwt_agent::SessionMode::Normal {
                    return Err("a resume launch cannot carry fresh execution readiness".into());
                }
                let pending = pending_fresh_execution_launch_from_session(&self.sessions_dir, &session_id, &worktree_path, &agent_project_root, linked_issue_number, base_branch.clone(), self.launch_resume_contexts.get(id).cloned(), None, nonce, &agent_id)?;
                self.pending_fresh_execution_launches.insert(id.into(), pending);
            }
        }
        let is_continuation = self.pending_continue_work.contains_key(id);
        let is_fresh = self.pending_fresh_execution_launches.contains_key(id);
        let mut session = gwt_agent::Session::load(&self.sessions_dir.join(format!("{session_id}.toml"))).map_err(|error| error.to_string())?;
        // The provider root may be a container path. Work state belongs to the
        // persisted host project, whose key must match this runtime owner.
        let project_root = session.project_state_root.clone().unwrap_or_else(|| self.project_root.clone());
        if session.id != session_id || !self.owns_project_root(&project_root)
            || session.repo_hash.as_deref().is_some_and(|key| key != self.project_key.as_str())
            || (session.project_state_root.is_none() && !self.owns_project_root(&session.worktree_path)) {
            return Err("launch Session belongs to another project".into());
        }
        let materialized_genesis = if (had_prepared_execution || session_mode == gwt_agent::SessionMode::Normal) && !is_continuation && !is_fresh {
            materialized_genesis_launch_from_session(&self.sessions_dir, &session_id, &worktree_path, &project_root, &branch_name, linked_issue_number, &agent_id)?
        } else { None };
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session).map_err(|error| error.to_string())?;
        if identity != expected_execution_identity { return Err("bound launch Session identity changed before PTY spawn".into()); }
        self.bind_monitor_answer_target(id, &session)?;
        if let Some(token) = token { self.agent_capability_tokens.insert(id.into(), token); }
        self.active_agent_sessions.insert(id.into(), super::workspace::ActiveAgentSession {
            window_id: id.into(), session_id: session_id.clone(), agent_id: agent_id.command().into(), branch_name, display_name,
            worktree_path, agent_project_root, runtime_target, tab_id: String::new(),
        });
        let restore_metadata = self.restore_sources.get(id).map(|(source, mode)| (source.id.clone(), match mode {
            super::owner::RestoreLaunchMode::Automatic => gwt_agent::SessionLaunchOrigin::AutomaticRestore,
            super::owner::RestoreLaunchMode::UserRequested => gwt_agent::SessionLaunchOrigin::UserRestart,
        }));
        gwt_agent::update_session(&self.sessions_dir, &session_id, |session| {
            session.restore_window_on_startup = true;
            session.updated_at = chrono::Utc::now();
            session.launch_origin = restore_metadata.as_ref().map(|(_, origin)| *origin).unwrap_or(gwt_agent::SessionLaunchOrigin::Launch);
            session.restore_source_session_id = restore_metadata.as_ref().map(|(source, _)| source.clone());
            Ok(())
        }).map_err(|error| error.to_string())?;
        session = gwt_agent::Session::load(&self.sessions_dir.join(format!("{session_id}.toml"))).map_err(|error| error.to_string())?;
        if gwt_agent::SessionExecutionIdentity::from_session(&session).map_err(|error| error.to_string())? != identity {
            return Err("launch Session changed while registering startup restoration".into());
        }
        self.complete_restore_source(id)?;
        let config = gwt_terminal::pty::SpawnConfig { command: process.command, args: process.args, cols, rows, env: process.env, remove_env: process.remove_env, cwd: process.cwd };
        let incarnation = super::owner::next_window_runtime_incarnation();
        self.monitor_answer_submit_started(id);
        let pane = match identity.as_ref() {
            Some(expected) => super::spawn_bound_pane(id, config, process.resource_policy, owner_pty_gate_launch_parts()?, incarnation, expected, &mut handshake)?,
            None => {
                let policy = process.resource_policy.map(|policy| owner_pty_gate_launch_parts().map(|(program, args)| (policy, program, args))).transpose()?;
                super::spawn_unbound_pane(id, config, policy, incarnation, Some((&self.sessions_dir, &session_id)))?
            }
        };
        self.install_owned_pane(id, incarnation, pane, Some(session), identity.clone());
        handshake.finish()?;
        if !is_fresh {
            let active = &self.active_agent_sessions[id];
            let linkage = match linked_issue_number {
                Some(issue) => record_issue_branch_link_with_cache_dir(&active.worktree_path, &active.branch_name, issue, &gwt_core::paths::gwt_cache_dir()),
                None => clear_issue_branch_link_with_cache_dir(&active.worktree_path, &active.branch_name, &gwt_core::paths::gwt_cache_dir()),
            };
            if let Err(error) = linkage { tracing::warn!(%error, "issue linkage update skipped after launch"); }
        }
        if !is_continuation && !is_fresh {
            let active = self.active_agent_sessions[id].clone();
            let live = self.active_agent_sessions.values().map(|session| session.session_id.clone()).collect();
            let context = self.launch_resume_contexts.get(id);
            let projection = if let Some(base) = base_branch.as_deref() {
                super::workspace::save_start_work_workspace_projection(&project_root, &active, base, linked_issue_number, materialized_genesis.as_ref().map(|genesis| genesis.owner), context, &live).map(|_| true)
            } else if let Some(context) = context {
                super::workspace::save_resumed_workspace_projection(&project_root, &active, None, linked_issue_number, context, &live).map(|_| true)
            } else { Ok(false) };
            let readiness = projection.and_then(|published| {
                if !published && materialized_genesis.is_some() { return Err("genesis launch did not publish its Work projection".into()); }
                if let Some(genesis) = materialized_genesis.as_ref() { clear_durable_launch_recovery(&self.sessions_dir, &genesis.session_id)?; }
                Ok(published)
            });
            match readiness {
                Ok(published) => { if published { self.publish_workspace_changed(&project_root); } }
                Err(detail) => {
                    let detail = if let Some(genesis) = materialized_genesis.as_ref() {
                        match self.rollback_materialized_genesis_after_registration(id, &project_root, genesis, "genesis Work publication or readiness commit failed") {
                            Ok(()) => detail,
                            Err(error) => format!("{detail}; failed genesis recovery retained exact evidence for retry: {error}"),
                        }
                    } else { detail };
                    return Err(detail);
                }
            }
        }
        if let Err(error) = self.register_owned_pm_launch(id) {
            if let Some(receipt) = self.receipt_for_pane(id) {
                self.close_exact(super::owner::CloseExactRequest { pane_id:receipt.pane_id, incarnation:receipt.incarnation, session_id:receipt.session_id, identity:receipt.identity })
                    .map_err(|close| format!("{error}; PM launch compensation failed: {close}"))?;
            }
            return Err(error);
        }
        self.monitor_materialized(id)?;
        if !is_continuation && !is_fresh { self.monitor_activated(id)?; }
        let operation = self.pending_continue_work.get(id).map(|pending| pending.operation_id.clone())
            .or_else(|| self.pending_fresh_execution_launches.get(id).map(|pending| pending.operation_id.clone()));
        if let Some(operation) = operation { self.arm_continue_work_readiness_deadline(id, operation); }
        if is_fresh {
            self.publish(self.status_events(
                id.into(), self.window_status(id).unwrap_or(crate::WindowProcessStatus::Running),
                Some("Waiting for authenticated SessionStart...".into()),
            ));
        }
        if let Some(migration) = migration { self.pending_tool_runtime_migrations.insert(id.into(), migration); }
        Ok(super::owner::LaunchReceipt { started_at_ms: Some(self.panes[id].started_at_ms), pane_id: id.into(), session_id: Some(session_id), incarnation, identity })
    }
}

fn manual_successor_stable_component(prefix: &str, operation_id: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(operation_id.as_bytes());
    format!("{prefix}-{}", hex::encode(digest))
}

impl super::owner::ProjectRuntime {
    pub(crate) fn prepare_manual_successor_before_pane(
        &self,
        project_root: &Path,
        config: &mut gwt_agent::LaunchConfig,
    ) -> Result<(), String> {
        let gwt_agent::ExecutionLaunchIntent::ManualSuccessor {
            operation_id,
            expected_binding,
            expected_predecessor,
            expected_runtime,
            predecessor_kind,
        } = config.execution_intent.clone()
        else {
            return Ok(());
        };
        resolve_launch_worktree(project_root, config)?;
        let worktree = config
            .working_dir
            .clone()
            .ok_or_else(|| "Manual successor preflight did not resolve a worktree".to_string())?;
        let owner_number = config
            .linked_issue_number
            .ok_or_else(|| "Manual successor preflight requires a linked owner".to_string())?;
        let owner = gwt::cli::execution_state::ExecutionOwnerKey {
            kind: gwt::cli::execution_state::detect_owner_kind(&worktree, owner_number),
            number: owner_number,
        };
        if expected_predecessor.as_deref().is_some_and(|identity| {
            identity.execution_binding.owner_kind != owner.kind.as_str()
                || identity.execution_binding.owner_number != owner.number
                || identity.execution_binding.identity != expected_binding
        }) {
            return Err("Manual successor predecessor changed before preflight".to_string());
        }
        let issuer = self.agent_capability_issuer.as_ref().ok_or_else(|| {
            "Manual successor preflight is missing its Host capability issuer".to_string()
        })?;
        let reservation = if predecessor_kind
            == gwt_agent::ManualLaunchSuccessorPredecessor::ExactTerminalActive
        {
            let predecessor = expected_predecessor.as_deref().ok_or_else(|| {
                "Active manual successor requires an exact predecessor Session".to_string()
            })?;
            Some(issuer.reserve_manual_execution_handoff(&predecessor.execution_binding)?)
        } else {
            None
        };
        let result = (|| {
            let candidate_session_id =
                manual_successor_stable_component("manual-successor", &operation_id);
            let source = match predecessor_kind {
                gwt_agent::ManualLaunchSuccessorPredecessor::Completed => {
                    gwt::cli::execution_state::MANUAL_COMPLETED_OWNER_LAUNCH_SOURCE
                }
                gwt_agent::ManualLaunchSuccessorPredecessor::Blocked
                | gwt_agent::ManualLaunchSuccessorPredecessor::ExactTerminalActive => {
                    gwt::cli::execution_state::FRESH_LINKED_OWNER_LAUNCH_SOURCE
                }
            };
            let predecessor_status = match predecessor_kind {
                gwt_agent::ManualLaunchSuccessorPredecessor::Completed => {
                    gwt::cli::execution_state::SuccessorPredecessorStatus::Completed
                }
                gwt_agent::ManualLaunchSuccessorPredecessor::Blocked => {
                    gwt::cli::execution_state::SuccessorPredecessorStatus::Blocked
                }
                gwt_agent::ManualLaunchSuccessorPredecessor::ExactTerminalActive => {
                    gwt::cli::execution_state::SuccessorPredecessorStatus::Active
                }
            };
            let existing = gwt::cli::execution_state::continuation_attempt_for_operation(
                &worktree,
                owner,
                &operation_id,
            )
            .map_err(|error| error.to_string())?;
            let requested_at = gwt::cli::execution_state::load_generation_ledger(&worktree, owner)
                .map_err(|error| error.to_string())?
                .and_then(|ledger| {
                    ledger
                        .current_generation()
                        .map(|generation| generation.identity.activated_at)
                })
                .ok_or_else(|| {
                    "Manual successor predecessor generation is unavailable".to_string()
                })?;
            let request = existing.map(|attempt| attempt.request).unwrap_or_else(|| {
                gwt::cli::execution_state::SuccessorRequest {
                    operation_id: operation_id.clone(),
                    principal_id: "gwt-host-manual-launch".to_string(),
                    work_id: None,
                    source: source.to_string(),
                    session_binding_id: manual_successor_stable_component(
                        "manual-binding",
                        &operation_id,
                    ),
                    initial_session_id: candidate_session_id.clone(),
                    entrypoint: gwt::cli::execution_state::entrypoint_from_launch(
                        &config.args,
                        false,
                    ),
                    requested_at,
                }
            });
            super::continuation::persist_durable_launch_recovery(
                &self.sessions_dir,
                super::continuation::DurableLaunchRecoveryKind::FreshSuccessor {
                    operation_id: operation_id.clone(),
                },
                &request.initial_session_id,
                project_root,
                &worktree,
                owner,
                None,
                None,
            )?;
            let attempt = gwt::cli::execution_state::prepare_exact_manual_launch_successor(
                &worktree,
                owner,
                &request,
                gwt::cli::execution_state::ExactManualLaunchPredecessor {
                    sessions_dir: &self.sessions_dir,
                    session: expected_predecessor.as_deref(),
                    runtime: expected_runtime,
                    binding: &expected_binding,
                    status: predecessor_status,
                    terminal_reason:
                        "exact producing runtime terminated before manual Launch Agent",
                },
            );
            let attempt = match attempt {
                Ok(attempt) => attempt,
                Err(error) => {
                    if gwt::cli::execution_state::continuation_attempt_for_operation(
                        &worktree,
                        owner,
                        &operation_id,
                    )
                    .is_ok_and(|attempt| attempt.is_none())
                    {
                        let _ = super::continuation::clear_durable_launch_recovery(
                            &self.sessions_dir,
                            &request.initial_session_id,
                        );
                    }
                    return Err(error.to_string());
                }
            };
            if attempt.status != gwt::cli::execution_state::ContinuationAttemptStatus::Prepared {
                return Err(format!(
                    "Manual successor operation is {:?}; reconcile before retrying",
                    attempt.status
                ));
            }
            let identity = gwt::cli::execution_state::prepared_successor_execution_binding(
                &worktree,
                owner,
                &attempt.request,
            )
            .map_err(|error| error.to_string())?;
            let repo_hash = gwt_core::repo_hash::detect_repo_hash(&worktree)
                .ok_or_else(|| "Manual successor repository hash is unavailable".to_string())?;
            config.execution_intent = gwt_agent::ExecutionLaunchIntent::PreparedManualSuccessor(
                gwt_agent::SessionExecutionBinding {
                    schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                    session_id: attempt.request.initial_session_id,
                    repo_hash: repo_hash.as_str().to_string(),
                    owner_kind: owner.kind.as_str().to_string(),
                    owner_number: owner.number,
                    identity,
                    capability_generation: 1,
                },
            );
            Ok(())
        })();
        if let Some(reservation) = reservation.as_ref() {
            let finalized = if result.is_ok() {
                issuer.commit_manual_execution_handoff(reservation)
            } else {
                issuer.rollback_manual_execution_handoff(reservation)
            };
            if !finalized && result.is_ok() {
                return Err("Manual successor handoff reservation was lost".to_string());
            }
        }
        result
    }

}

impl super::owner::ProjectRuntime {
    pub(super) fn prepare_requested_manual_successor(
        &mut self,
        root: &Path,
        operation_id: &str,
        intent: super::owner::LaunchIntent,
        config: &mut gwt_agent::LaunchConfig,
    ) -> Result<(), String> {
        let super::owner::LaunchIntent::ManualSuccessor { expected_binding, expected_predecessor, stop_existing } = intent else { return Ok(()); };
        resolve_launch_worktree(root, config)?;
        let worktree = config.working_dir.as_deref().ok_or("manual launch worktree is unavailable")?;
        if gwt_core::repo_hash::detect_repo_hash(worktree).as_ref() != Some(&self.project_key) { return Err("manual launch belongs to another project".into()); }
        let number = config.linked_issue_number.ok_or("manual launch requires a linked owner")?;
        let owner = crate::cli::execution_state::ExecutionOwnerKey { kind: crate::cli::execution_state::detect_owner_kind(worktree, number), number };
        if crate::cli::execution_state::current_execution_binding(worktree, owner).map_err(|error| error.to_string())?.as_ref() != Some(&expected_binding) {
            return Err("manual launch predecessor binding changed".into());
        }
        let record = crate::cli::execution_state::load(worktree).map_err(|error| error.to_string())?.ok_or("manual launch predecessor is unavailable")?;
        let predecessor_kind = match record.status {
            crate::cli::execution_state::ExecutionControlStatus::Blocked => gwt_agent::ManualLaunchSuccessorPredecessor::Blocked,
            crate::cli::execution_state::ExecutionControlStatus::Completed => gwt_agent::ManualLaunchSuccessorPredecessor::Completed,
            crate::cli::execution_state::ExecutionControlStatus::Active => gwt_agent::ManualLaunchSuccessorPredecessor::ExactTerminalActive,
        };
        if stop_existing {
            let predecessor = expected_predecessor.as_ref().ok_or("stopping a holder requires an exact Session expectation")?;
            let (id, incarnation, pty) = self.panes.iter().find_map(|(id, pane)| {
                (pane.identity.as_ref() == Some(predecessor)).then(|| (id.clone(), pane.incarnation, pane.pane.lock().unwrap_or_else(std::sync::PoisonError::into_inner).shared_pty()))
            }).ok_or("the exact holder runtime is no longer local")?;
            let capability = self.agent_capability_issuer.clone().zip(self.agent_capability_tokens.get(&id).cloned()).ok_or("the exact holder capability is unavailable")?;
            crate::session_finalizer::stop_exact_runtime(&self.sessions_dir, predecessor, incarnation, &pty, &id, Some(capability), true)?;
            if !crate::session_finalizer::kill_and_reap(&pty, &id).map_err(|error| error.to_string())?
                || !crate::session_finalizer::persist_terminal_after_exit(pty, self.sessions_dir.clone(), predecessor.clone(), incarnation, id.clone()) {
                return Err("the exact holder exit could not be proven".into());
            }
            self.stop_window_runtime_without_session_projection(&id);
            self.active_agent_sessions.remove(&id);
        }
        let expected_runtime = expected_predecessor.as_ref().map(|predecessor| -> Result<Option<gwt_agent::ManualLaunchRuntimeEvidence>, String> {
            use crate::cli::execution_state::ExactSessionRuntimeDisposition as Disposition;
            match crate::cli::execution_state::classify_exact_session_runtime(&self.sessions_dir, predecessor).map_err(|error| error.to_string())? {
                Disposition::Terminal(proof) | Disposition::Defunct(proof) => Ok(Some(gwt_agent::ManualLaunchRuntimeEvidence::Proof(proof))),
                Disposition::Absent => Ok(Some(gwt_agent::ManualLaunchRuntimeEvidence::Absent)),
                Disposition::Live => Err("the current holder remains live".into()),
                Disposition::HostDead | Disposition::ChildExited | Disposition::Unknown => Ok(None),
            }
        }).transpose()?.flatten();
        config.execution_intent = gwt_agent::ExecutionLaunchIntent::ManualSuccessor {
            operation_id: operation_id.into(), expected_binding, expected_predecessor: expected_predecessor.map(Box::new), expected_runtime, predecessor_kind,
        };
        self.prepare_manual_successor_before_pane(root, config)
    }
}

impl super::owner::ProjectRuntime {
    pub(super) fn install_shell(&mut self, id: &str, cols: u16, rows: u16, launch: ProcessLaunch) -> Result<super::owner::LaunchReceipt, String> {
        let config = gwt_terminal::pty::SpawnConfig { command: launch.command, args: launch.args, cols, rows, env: launch.env, remove_env: launch.remove_env, cwd: launch.cwd };
        let policy = launch.resource_policy.map(|policy| owner_pty_gate_launch_parts().map(|(program, args)| (policy, program, args))).transpose()?;
        let incarnation = super::owner::next_window_runtime_incarnation();
        let pane = super::spawn_unbound_pane(id, config, policy, incarnation, None)?;
        self.install_owned_pane(id, incarnation, pane, None, None);
        Ok(super::owner::LaunchReceipt { started_at_ms: Some(self.panes[id].started_at_ms), pane_id: id.into(), session_id: None, incarnation, identity: None })
    }
}

#[cfg(test)]
#[path = "launch_authority_tests.rs"]
mod launch_authority_tests;

impl super::owner::ProjectRuntime {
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
        if self.active_agent_sessions.get(window_id).is_none_or(|session| session.session_id != genesis.session_id) {
            return Err("failed genesis runtime registry changed during exact cleanup".into());
        }
        self.active_agent_sessions.remove(window_id);
        self.revoke_agent_capability_for_window(window_id);
        self.publish_workspace_changed(project_root);
        clear_durable_launch_recovery(&self.sessions_dir, &genesis.session_id)
    }

}
