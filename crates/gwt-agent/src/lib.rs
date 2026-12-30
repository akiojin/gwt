//! Agent detection, launch, and session management for gwt.
//!
//! This crate provides a unified interface for discovering, configuring,
//! launching, and tracking coding agent sessions (Claude Code, Codex,
//! OpenCode, Copilot, and custom agents).

pub mod antigravity;
pub mod audit;
pub mod backend;
pub mod backend_store;
pub mod claude_capabilities;
pub mod codex_shared_state;
pub mod custom;
pub mod detect;
pub mod environment;
pub mod kept_version;
pub mod launch;
pub mod model_connection;
pub mod permission_mode;
pub mod prepare;
pub mod presets;
pub mod runtime_gc;
pub mod runtime_sidecars;
pub mod runtime_takeover;
pub mod session;
mod session_bridge;
pub mod session_ledger;
pub mod settled_sessions;
pub use session_bridge::{
    has_unresolved_host_bridge_fault, HostBridgeKind, SessionBridgeObservation,
};
pub mod store;
pub mod types;

#[cfg(test)]
pub(crate) mod test_capture;

pub use antigravity::{
    antigravity_account, antigravity_model, antigravity_models, parse_antigravity_models,
    save_antigravity_account, AntigravityAccount, AntigravityModel,
};
pub use audit::{
    is_secret_env_key, redact_env_value_for_audit, redact_secrets_in_agent, REDACTED_PLACEHOLDER,
};
pub use backend::{AgentBackendProfile, BuiltinAgentId};
pub use backend_store::{
    add_backend, delete_backend, edit_backends_for_agent, load_backends_for_agent,
    save_backends_for_agent, update_backend,
};
pub use claude_capabilities::{
    claude_capability_snapshot, claude_reports_failed_turns, claude_ultracode_supported,
    claude_workflows_enabled, detect_claude_version_raw, parse_claude_semver, supports_ultracode,
    workflows_enabled_from, ClaudeCapabilitySnapshot,
};
pub use codex_shared_state::{
    codex_shared_state_lock_detail, is_codex_shared_state_lock_failure, pace_shared_codex_spawn,
    shares_user_codex_state, CodexSpawnPacer, CODEX_SHARED_STATE_SPAWN_GAP,
};
pub use custom::CustomCodingAgent;
pub use detect::{AgentDetector, DetectedAgent};
pub use environment::{
    ambient_conversation_id, CodexAuthRoot, CodexAuthRootOrigin, LaunchEnvironment,
};
pub use kept_version::{
    kept_directory, kept_route, kept_versions_directory, use_copy, use_kept_version, KeptRoute,
};
pub use launch::{
    canonical_launch_args, codex_reasoning_effort, normalize_launch_args, validate_native_tuning,
    AgentLaunchBuilder, CodexSpeed, ExecutionLaunchIntent, LaunchBoost, LaunchConfig,
    ManualLaunchRuntimeEvidence, ManualLaunchRuntimeProof, ManualLaunchSuccessorPredecessor,
    HERMES_INITIAL_PROMPT_ENV,
};
pub use permission_mode::{
    decide as decide_permission_mode, provider_key, provider_skip_mapping,
    redecide_for_materialized_launch, validate_materialized_launch, PermissionLaunchSource,
    PermissionModeDecision, PermissionModeInputs, PermissionModeOutcome, ProviderEnvOverlay,
    ProviderSkipMapping,
};
pub use prepare::{
    branch_worktree_path, check_codex_config, check_idle_host_runner_health,
    docker_bundle_target_arch, hook_forward_url_for_launch_runtime, install_launch_gwt_bin_env,
    install_launch_gwt_bin_env_with_lookup, is_codex_config_preflight_failure,
    is_transient_launch_failure, missing_launcher_binary_detail,
    pane_websocket_url_for_launch_runtime, prepare_agent_launch,
    resolve_host_runner_health_checked, resolve_host_runner_health_checked_with_probe,
    resolve_launch_worktree, resolve_launch_worktree_request, resolve_public_gwt_bin_with_lookup,
    HookForwardEnv, HostRunnerHealthReport, HostRunnerProbeKind, HostRunnerProbeOutcome,
    PreparedAgentLaunch, PreparedProcessLaunch, CODEX_CONFIG_PREFLIGHT_FAILURE_PREFIX,
    CODEX_CONFIG_PREFLIGHT_TIMEOUT, DIRECT_RUNNER_PROBE_TIMEOUT, TRANSIENT_LAUNCH_RETRY_HINT,
};
pub use presets::{
    claude_code_openai_compat_preset, list_presets, seed_agent, ClaudeCodeOpenaiCompatInput,
    PresetDefinition, PresetError, PresetId,
};
pub use session::{
    acquire_session_path_leases, active_launch_handshake_path,
    begin_session_active_launch_handshake_under_lease, begin_session_manual_handoff_under_lease,
    clear_session_active_launch_handshake_under_lease, clear_session_manual_handoff_under_lease,
    current_thread_holds_session_lease, inspect_session_path, manual_handoff_path,
    mark_session_active_launch_handshake_child_spawned_under_lease, persist_agent_session_id,
    persist_session_completed_stop, persist_session_execution_binding, persist_session_exit,
    persist_session_hook_event, persist_session_hook_metadata_with_wait,
    persist_session_restore_window_on_startup,
    persist_session_restore_window_on_startup_if_execution_identity_matches,
    persist_session_restore_window_on_startup_if_execution_identity_matches_under_lease,
    persist_session_running_state_if_execution_identity_matches, persist_session_status,
    persist_session_terminal_status_for_exact_runtime_under_lease,
    persist_session_terminal_status_if_execution_identity_matches,
    persist_session_terminal_status_if_execution_identity_matches_under_lease,
    read_session_active_launch_handshake_under_lease, read_session_manual_handoff_under_lease,
    remove_session_if_execution_identity_matches,
    remove_session_if_execution_identity_matches_or_missing_with,
    remove_session_if_execution_identity_matches_with, reset_runtime_state_dir,
    reset_runtime_state_dir_for_pid, rotate_session_execution_capability,
    runtime_state_dir_for_pid, runtime_state_path, runtime_state_path_for_pid,
    session_active_launch_handshake_matches_under_lease, session_continues,
    session_manual_handoff_matches_under_lease, sessions_dir_from_runtime_path, update_session,
    update_session_if_changed, update_session_if_matches_with, update_session_if_unchanged_with,
    update_session_with_wait, validate_docker_runtime_worktree_path,
    validate_session_id_path_component, with_session_lease, with_session_lease_wait,
    with_session_path_lease, with_session_path_lease_wait, AccountSwitch, AccountSwitchReason,
    AgentSessionHistoryEntry, DockerRuntimeBinding, ExecutionAccount, ExecutionBindingIdentity,
    ModelSubstitution, PendingDiscussionResume, Session, SessionActiveLaunchHandshake,
    SessionActiveLaunchPhase, SessionExecutionBinding, SessionExecutionIdentity,
    SessionExitReceipt, SessionLaunchOrigin, SessionManualHandoffFence, SessionPathLeases,
    SessionPathState, SessionRuntimeState, SessionSnapshotUpdateOutcome, ToolRuntimeProvenance,
    ToolRuntimeResolutionReason, ToolRuntimeRunnerKind, EXECUTION_BINDING_OWNER_MISMATCH,
    GWT_BIN_PATH_ENV, GWT_CONTINUE_WORK_READY_NONCE_ENV, GWT_HOOK_FORWARD_TOKEN_ENV,
    GWT_HOOK_FORWARD_URL_ENV, GWT_PANE_WS_URL_ENV, GWT_SESSION_ID_ENV,
    GWT_SESSION_RUNTIME_PATH_ENV,
};
pub use store::{
    edit_stored_custom_agents_at_path, load_custom_agents_from_path,
    load_stored_custom_agents_from_path, save_stored_custom_agents_to_path, StoredCustomAgent,
    DISABLE_GLOBAL_CUSTOM_AGENTS_ENV,
};
pub use types::{
    builtin_agent_descriptor_for_command, builtin_agent_descriptors, known_agent_descriptors,
    resolve_agent_id, AgentColor, AgentId, AgentInfo, AgentStatus, BuiltinAgentDescriptor,
    DistributionRoute, DockerLifecycleIntent, LaunchRoute, LaunchRuntimeTarget, SessionMode,
    WindowsShellKind,
};
