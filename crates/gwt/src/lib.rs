pub mod agent_backend_dispatch;
pub mod agent_capability;
pub mod agent_capacity;
pub mod agent_maintenance;
pub mod agent_names;
pub(crate) mod agent_project_state;
pub mod agent_registry;
pub mod agent_registry_import;
pub mod agent_resource_policy;
pub mod agent_update_failures;
pub mod agents_migration;
pub(crate) mod antigravity_cli;
pub mod assignment_scope;
pub mod docker_launch;
pub mod launch_runtime;
pub mod official_install;
pub mod owner_recovery;
pub mod pane_runtime;
pub mod session_finalizer;
pub mod session_launch;
#[cfg(windows)]
pub(crate) mod verification_cap_relief;
#[doc(hidden)]
pub use agent_project_state::validated_project_state_root_for_session_recovery;
pub mod autonomous_handoff;
pub mod backend_service;
pub mod board_audience;
pub mod board_discussion_sync;
pub mod board_discussion_view;
pub mod board_discussions;
pub mod board_provider;
pub mod board_read_receipts;
pub mod board_remote;
pub mod boost_account;
pub mod boost_round;
pub mod branch_cleanup;
pub mod branch_list;
pub mod bypass_notice;
pub mod cli;
pub use cli::issue::validate_monitor_profiles_set;
pub mod account_homes;
mod account_switch;
mod account_turns;
pub mod command_output;
pub mod containers;
pub mod conversation_move;
pub(crate) mod criteria_notice;
pub mod custom_agents_dispatch;
pub mod custom_agents_service;
pub mod daemon_publisher;
pub mod daemon_runtime;
pub mod daemon_subscriber;
pub mod daemon_supervisor;
pub mod daily_tokens;
pub mod decision_premises;
pub mod design_catalog;
pub mod direct_talk;
pub mod discussion_call;
mod discussion_resume;
pub mod disk_space;
pub mod earlier_agents;
mod environment_choice;
pub mod error_report;
pub mod execution_environments;
pub mod first_record;
pub mod first_run_setup;
pub mod follow_up_task;
pub mod github_apps;
pub mod gui_single_instance;
mod gwtctl;
pub mod handlers;
pub mod home_path;
pub mod hook_ledger;
pub mod host_operations;
pub mod idle_seats;
pub mod idle_watch;
pub mod index_resources;
pub mod index_search;
mod index_status_projection;
pub mod index_worker;
pub mod issue_cache;
pub mod issue_edit;
pub mod knowledge_bridge;
pub mod launch_stage;
mod launch_trace;
pub mod launch_wizard;
mod local_control;
pub mod log_export;
pub mod machine_agent_admission;
pub mod machine_agent_settings;
pub mod machine_memory_guard;
pub mod machine_settings;
pub mod managed_assets;
pub mod memory_pressure;
pub mod merged_checks;
pub mod migration;
pub mod mobile_connection;
pub mod mobile_coordinator;
pub mod mobile_host;
#[doc(hidden)]
pub mod mobile_input_permit;
pub mod mobile_project;
pub mod mobile_screen;
pub mod mobile_sure;
pub mod mobile_transport;
pub mod monitor_duplicate_runtime;
pub mod monitor_issue_state;
mod narrative;
pub mod native_app;
pub mod native_notification_permission;
pub mod native_notifications;
pub mod notices;
pub mod overall_pm;
pub mod own_decisions;
#[doc(hidden)]
pub mod perf;
pub mod persistence;
pub mod pm_activity;
pub mod pm_audit;
pub mod pm_conversation;
pub mod pm_current;
pub mod pm_evaluation;
pub(crate) mod pm_held_messages;
pub mod pm_hold;
pub mod pm_limit;
pub mod pm_look;
pub mod pm_pictures;
pub mod pm_planning;
pub mod pm_policy;
pub mod pm_quiet;
pub mod pm_registry;
pub mod pm_skills;
pub mod pm_report_board;
pub mod pm_review;
pub mod pm_words;
pub mod preset;
pub mod process;
pub mod profile_dispatch;
pub mod project_execution_policy;
pub mod project_finder;
pub mod project_inspection;
pub mod project_lanes;
pub mod project_memory;
pub mod project_notifications;
pub mod project_open_control;
pub mod project_pictures;
pub mod project_runtime;
pub mod project_specs;
pub mod project_store_maintenance;
pub mod project_task_list;
pub mod project_transport;
pub mod project_trust;
pub mod project_work_events;
pub mod protocol;
pub mod provider_reset;
pub mod pty_start_gate;
pub mod recovery_delivery;
pub mod repository_screen;
pub mod request_task_sharing;
pub mod runtime_daemon_events;
pub mod runtime_gc;
pub(crate) mod save_request;
pub mod scheduler;
pub mod scheduler_authz;
mod merged_evidence_grant;
pub mod scheduler_ci;
pub mod scheduler_design_phase;
pub mod scheduler_gate;
pub mod scheduler_review;
pub mod scheduler_review_check;
mod scheduler_review_target;
pub mod scheduler_settlement;
pub mod scheduler_worker;
pub mod seat_host;
pub mod session_history;
pub mod session_inventory;
pub mod session_output;
pub mod setup_checks;
pub mod sign_in_losses;
pub mod spec_assignments;
pub mod spec_code;
pub mod spec_tasks;
pub mod spotlight;
pub mod standing_instructions;
pub mod start_by_hand;
pub mod start_note;
pub mod start_work;
pub mod system_settings;
pub mod task_registration;
pub mod task_state;
pub mod task_tokens;
pub mod terminal_gwtd;
pub mod themes;
pub mod update_control;
pub mod update_drain;
pub mod update_settings;
pub mod usage_collection;
mod usage_reading;
pub mod user_hooks;
pub mod web_protocol_enums;
pub mod window_registry;
pub mod window_state;
#[cfg(windows)]
pub(crate) mod windows_private;
pub mod work_notes;
pub mod work_results;
pub mod work_turns;
pub(crate) mod workspace_update_receipt;
pub mod worktree;
pub mod worktree_form;
pub mod worktree_inventory;

#[cfg(any(test, feature = "test-gh-guard"))]
mod test_guard;

#[cfg(test)]
mod recovery_delivery_tests;

#[cfg(test)]
pub(crate) fn env_test_lock() -> &'static gwt_core::test_support::EnvLock {
    gwt_core::test_support::env_lock()
}

#[doc(hidden)]
pub use account_switch::refuses_conversation_account;
#[doc(hidden)]
pub use agent_project_state::{
    adopt_authenticated_execution, apply_authenticated_work_terminalization,
    apply_authenticated_workspace_close_proof_repair, apply_authenticated_workspace_update,
    apply_bound_authenticated_blocked_build_abort_terminalization,
    apply_bound_authenticated_work_terminalization,
    apply_bound_authenticated_workspace_close_proof_repair,
    apply_bound_authenticated_workspace_reopen, apply_bound_authenticated_workspace_update,
    apply_bound_authenticated_workspace_update_with_operation_id,
    continuation_requires_new_session, continue_authenticated_execution,
    describe_authenticated_host_contract, observe_agent_runtime,
    prepare_resume_producing_authority, probe_authenticated_execution_binding,
    probe_authenticated_prepared_execution_binding, probe_bound_authenticated_work_materialization,
    try_prepare_resume_producing_authority, AgentBuildAbortTerminalizationRequest,
    AgentExecutionAdoptionReceipt, AgentExecutionAdoptionRequest,
    AgentExecutionBindingProbeReceipt, AgentExecutionBindingProbeRequest,
    AgentExecutionContinuationOutcome, AgentExecutionContinuationReceipt,
    AgentExecutionContinuationRequest, AgentHostContractReceipt, AgentHostContractRequest,
    AgentRuntimeObservation, AgentWorkMaterializationProbeReceipt,
    AgentWorkMaterializationProbeRequest, AgentWorkTerminalKind, AgentWorkTerminalizationOutcome,
    AgentWorkTerminalizationReceipt, AgentWorkTerminalizationRequest,
    AgentWorkspaceCloseProofRepairReceipt, AgentWorkspaceCloseProofRepairRequest,
    AgentWorkspaceReopenReceipt, AgentWorkspaceReopenRequest, AgentWorkspaceUpdateError,
    AgentWorkspaceUpdateErrorCode, AgentWorkspaceUpdateIntent, AgentWorkspaceUpdateReceipt,
    AgentWorkspaceUpdateRequest, AGENT_BUILD_ABORT_TERMINALIZATION_SCHEMA_VERSION,
    AGENT_EXECUTION_BINDING_PROBE_SCHEMA_VERSION, AGENT_EXECUTION_CONTINUATION_SCHEMA_VERSION,
    AGENT_HOST_CONTRACT_SCHEMA_VERSION, AGENT_WORKSPACE_CLOSE_PROOF_REPAIR_SCHEMA_VERSION,
    AGENT_WORKSPACE_REOPEN_SCHEMA_VERSION, AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
    AGENT_WORK_MATERIALIZATION_PROBE_SCHEMA_VERSION, AGENT_WORK_TERMINALIZATION_SCHEMA_VERSION,
    EXECUTION_GENERATION_CONTRACT_VERSION,
};
pub use branch_cleanup::{
    cleanup_selected_branches, cleanup_selected_branches_with_options,
    cleanup_selected_branches_with_progress, BranchCleanupOperationSnapshot,
    BranchCleanupOperationStore, BranchCleanupOptions, BranchCleanupProgressEntry,
    BranchCleanupProgressPhase, BranchCleanupResultEntry, BranchCleanupResultStatus,
};
pub use branch_list::{
    hydrate_branch_entries_with_active_sessions, list_branch_entries_with_active_sessions,
    BranchCleanupAvailability, BranchCleanupBlockedReason, BranchCleanupInfo, BranchCleanupRisk,
};
pub use branch_list::{
    list_branch_entries, list_branch_inventory, next_branch_load_id, BranchListEntry,
    BranchResumeInfo, BranchScope,
};
pub use custom_agents_service::{
    add_from_preset, delete_custom_agent, list_custom_agents, list_presets, probe_backend,
    update_custom_agent, CustomAgentsServiceError,
};
pub use daemon_runtime::{HookForwardTarget, RuntimeHookEvent, RuntimeHookEventKind};
pub use gwt_agent::{ClaudeCodeOpenaiCompatInput, PresetDefinition, PresetId};
pub use index_search::{search_project_index, work_advisory, IndexSearchError};
pub use index_worker::{
    aggregate_current_worktree_index_status_for_path,
    aggregate_current_worktree_index_status_with_inventory,
    aggregate_project_index_status_for_path, auto_repair_unhealthy_scopes,
    auto_repair_unhealthy_targets, build_aggregated_status_view, collect_unhealthy_rebuild_targets,
    collect_unhealthy_rebuild_targets_for_project_root, default_rebuild_runner,
    global_aggregated_status_cache, list_worktree_probe_inputs, manual_rebuild_runner,
    parse_scope_health, rebuild_index_target, AggregatedStatusCache, IndexRebuildRunnerFn,
    IndexRebuildScope, IndexRebuildSpawner, ProjectIndexRebuildCell, ProjectIndexRebuildState,
    ProjectIndexScopes, ProjectIndexStatusState, ProjectIndexStatusView, RebuildProgress,
    RebuildTarget, ScopeHealthView, WorktreeMeta, WorktreeProbeInput, WorktreeProbeOutcome,
};
pub use knowledge_bridge::{
    load_knowledge_bridge, load_knowledge_bridge_detail, refresh_knowledge_bridge_cache,
    search_knowledge_bridge, search_knowledge_bridge_outcome, KnowledgeBridgeView,
    KnowledgeDetailSection, KnowledgeDetailView, KnowledgeKind, KnowledgeListItem,
    KnowledgeRelatedAgentView, KnowledgeRelatedSessionView, KnowledgeRelatedWorkView,
    KnowledgeSearchOutcome, KnowledgeSemanticRetry, KnowledgeWorkRefView,
};
pub use launch_wizard::{
    agent_setup_affordance, build_agent_options, build_builtin_agent_options,
    knowledge_launch_target_branch_name, load_agent_options, AgentOption, AgentSetupAffordance,
    AgentSetupKind, DockerWizardContext, LaunchTargetKind, LaunchWizardAction,
    LaunchWizardAgentSetupView, LaunchWizardCompletion, LaunchWizardContext,
    LaunchWizardExecutionEnvironmentView, LaunchWizardHolderDecisionView, LaunchWizardHydration,
    LaunchWizardIssuePlanView, LaunchWizardLaunchPath, LaunchWizardLaunchRequest,
    LaunchWizardLiveSessionView, LaunchWizardMode, LaunchWizardOptionView,
    LaunchWizardPreviousProfile, LaunchWizardPreviousProfiles, LaunchWizardProgressStepView,
    LaunchWizardQuickStartView, LaunchWizardSchedulerPoolImpactView,
    LaunchWizardSchedulerPoolSetView, LaunchWizardSchedulerPoolView,
    LaunchWizardSkippedEnvironmentView, LaunchWizardStartMethodKind, LaunchWizardStartMethodView,
    LaunchWizardState, LaunchWizardStep, LaunchWizardSummaryView, LaunchWizardToolCandidate,
    LaunchWizardToolView, LaunchWizardView, LinkedIssueKind, LiveSessionEntry, QuickStartEntry,
    QuickStartLaunchMode, ResumableAgentLifecycleStatus, ResumableAgentResumeKind,
    ResumableAgentView, ShellLaunchConfig,
};
pub use managed_assets::{
    managed_asset_lock_path, refresh_existing_managed_gwt_assets_for_worktree,
    refresh_managed_gwt_assets_for_agent,
    refresh_managed_gwt_assets_for_agent_with_codex_hook_discovery_mode,
    refresh_managed_gwt_assets_for_worktree, ManagedAssetMaterialization,
};
pub use native_app::{
    macos_bundle_identifier, APP_NAME, GUI_FRONT_DOOR_BINARY_NAME, INTERNAL_DAEMON_BINARY_NAME,
    MACOS_APP_BUNDLE_NAME, MACOS_BUNDLE_IDENTIFIER,
};
pub use persistence::{
    collapse_duplicate_session_tabs, default_session_state, default_workspace_state,
    empty_workspace_state, legacy_workspace_state_path, load_restored_workspace_state,
    load_session_state, load_workspace_state, migrate_legacy_workspace_state,
    pause_process_windows_for_restore, project_title_from_path, project_title_from_worktree,
    save_session_state, save_workspace_state, save_workspace_state_durable, workspace_state_path,
    AgentKanbanLane, PersistedSessionState, PersistedSessionTabState, PersistedWindowRegistry,
    PersistedWindowState, ProjectKind, RecentProjectEntry, WindowPlacement, WindowProcessStatus,
    WindowState, WindowSurfaceOwner, WindowWorktreeForm,
};
pub use preset::{
    detect_shell_program, resolve_launch_spec, LaunchSpec, PresetResolveError, ShellProgram,
    WindowPreset, WindowSurface,
};
pub use protocol::{
    ActiveWorkAgentView, ActiveWorkCleanupCandidateView, ActiveWorkItemView,
    ActiveWorkProjectionView, ActiveWorkspaceWorkView, AgentAssignmentHistoryView,
    AgentPastContributorView, AgentRosterMemberView, AgentRosterView, AgentWorkFactsView,
    AppStateView, AskingAgentView, AttachmentProgressPhase, BackendEvent, BranchEntriesPhase,
    CommandOutputLine, CommandOutputPart, ContentLimits, ContinueWorkOutcomeKind,
    CustomAgentErrorCode, DecisionCountView, FileAttachment, FocusCycleDirection, FrontendEvent,
    GitHubRepositorySearchResultView, HomeProjectConversationView, HubProjectView, HubStateView,
    IndexSearchMatchMode, IndexSearchResult, IndexSearchScope, IndexSearchTarget, LayoutRecovery,
    LocalAgentActivityAgentView, LocalAgentActivityView, LogMessageView, LogScopeSelection,
    ManagedHookHealthView, ManagedHookPendingDiscussionView, ManagedHookPendingGoalView,
    ManagedHookSlowHandlerView, OwnChecksView, PausedAgent, PmAgentOption, ProfileEntryView,
    ProfileEnvEntryView, ProfileSnapshotView, ProjectAutonomyView, ProjectFolderState,
    ProjectFolderView, ProjectTabView, RecentProjectView, RunningAgentSummary, SideNextView,
    SidePmState, SideProjectView, SideTaskState, SideTaskView, TaskAnswer, TaskConclusion,
    TaskDisagreement, UiTraceEntry, UiTracePayload, WorkAgentView, WorkEventView, WorkItemView,
    WorkspaceExecutionContainerView, WorkspaceExecutionDiagnosisView, WorkspaceHistoryAgentView,
    WorkspaceHistoryEventView, WorkspaceHistorySessionView, WorkspaceHistoryView,
    WorkspaceJournalEntryView, WorkspaceResumeSource, WorkspaceStateNoticeKind,
    WorkspaceStateNoticeView, WorkspaceView, MACHINE_LOGS_ID,
};
pub use scheduler::{
    acknowledge_autonomous_handoff_user_prompt_submit_from_prefs,
    agreed_first_order_waits_for_the_start, append_scheduler_delivery_notes,
    append_scheduler_requeue_reason, bind_autonomous_handoff_delivery_target_from_prefs,
    claim_alongside_launch, clear_scheduler_authority_fence, clear_wait_on_record,
    decide_merged_issue_settlement, declare_wait_on_record, establish_scheduler_authority_fence,
    fail_launch_reservation, fail_waiting_alongside_launch, first_reasoning,
    hold_until_first_order, invalidate_wait_on_record, is_auto_improve_candidate,
    is_legacy_git_launch_failure_for_project, load_scheduler_authority_fence, load_scheduler_prefs,
    mark_autonomous_handoff_delivered_from_prefs,
    mark_autonomous_handoff_delivery_ambiguous_from_prefs, merge_scheduler_profiles_set,
    mutate_scheduler_prefs, mutate_scheduler_prefs_recovering,
    normalize_project_execution_environments, pending_autonomous_handoff_resumption_from_prefs,
    persist_legacy_scheduler_shutdown_revoke_fence, persist_scheduler_authority_fence,
    prepare_autonomous_handoff_delivery_from_prefs,
    preserve_answered_handoff_resume_strategy_from_prefs,
    record_autonomous_handoff_delivery_failure_from_prefs, record_autonomous_question_handoff,
    refuse_issue_restores, save_scheduler_prefs, scan_scheduler_candidates,
    scan_scheduler_candidates_with_provenance, scheduler_authority_fence_path,
    scheduler_launch_delivery_notes, scheduler_launch_plan, scheduler_launch_profile_pool_summary,
    scheduler_launch_profile_summary, scheduler_launch_prompt, scheduler_launch_prompt_for_base,
    scheduler_planning_prompt,
    scheduler_launch_prompt_with_requeue_reason, scheduler_owner_branch_delivery,
    scheduler_prefs_path_for_repo_path, select_launch_profile, start_after_first_order,
    stop_project_for_person, take_autonomous_resume_prompt_from_prefs, take_start_answers,
    try_acquire_scheduler_local_fallback_lease, try_mutate_scheduler_prefs,
    try_mutate_scheduler_prefs_without_authority_fence, AutonomousHandoffDeliveryAttempt,
    AutonomousHandoffDeliveryFailureOutcome, AutonomousHandoffDeliveryPreparation,
    AutonomousHandoffResumption, AutonomousIssueRecord, AutonomousPendingQuestion, AutonomousPhase,
    AutonomousReviewDispatch, AutonomousSteeringRequest, AutonomousWaitDeclaration,
    AutonomousWaitInvalidation, AutonomousWaitOutcome, BundledReview, DeliveringExit,
    EligibilityDecision, IssueReadinessFailure, IssueStartGate, IssueWorkSettings,
    IssueWorkSettingsChange, IssueWorkSettingsRecord, IssueWorkView, LaunchProfileSelection,
    LaunchProfileSkip, MergedIssueDelivery, MergedIssueSettlement, MergedIssueSettlementAction,
    MonitorInboxState, NeedsHumanKind, PendingSchedulerEffect, ProjectCrew, ProjectCrewMember,
    ProjectEnvironmentChoice, ProjectExecutionEnvironment, SchedulerAgentStatus,
    SchedulerAuthorityFence, SchedulerAuthorityFenceState, SchedulerAuthorityLease,
    SchedulerCandidateSource, SchedulerClaimIdentity, SchedulerConfig, SchedulerControlReceipt,
    SchedulerEffectAttemptKey, SchedulerEffectPayload, SchedulerEffectState,
    SchedulerExecutionSettlement, SchedulerFailedIssue, SchedulerFailoverOutcome, SchedulerFailure,
    SchedulerFailureClass, SchedulerIdleKind, SchedulerIdlePaneClose, SchedulerIdleReconciliation,
    SchedulerIdleReleaseRequest, SchedulerIdleWindow, SchedulerInboxItem, SchedulerIssue,
    SchedulerIssueState, SchedulerLaunchBindingReconciliation, SchedulerLaunchIdentity,
    SchedulerLaunchPlan, SchedulerLaunchProfile, SchedulerLaunchProfileCandidate,
    SchedulerLaunchProfilePatch, SchedulerLaunchProfileSource, SchedulerLaunchProfileSwitchError,
    SchedulerLaunchRequest, SchedulerLaunchSessionStrategy, SchedulerLaunchedIssue,
    SchedulerLaunchingIssue, SchedulerPrefs, SchedulerPrefsReset, SchedulerProfilesSetChange,
    SchedulerProviderQuotaHold, SchedulerProviderQuotaHoldClearOutcome,
    SchedulerProviderQuotaHoldEvidence, SchedulerProviderQuotaHoldRelease,
    SchedulerProviderQuotaPollerWindow, SchedulerProviderUsageLimitOutcome, SchedulerReadiness,
    SchedulerReleasedFailure, SchedulerRequeueOutcome, SchedulerRestoreCandidate,
    SchedulerRestoreWait, SchedulerResumeWriterConflictOutcome, SchedulerScanDriver,
    SchedulerScanDriverKind, SchedulerScanSummary, SchedulerStallReason, SchedulerState,
    SchedulerStatusSource, SchedulerStatusView, SchedulerStopMismatch, SchedulerStopOutcome,
    SchedulerStopTarget, SchedulerTerminalWindowFacts, SchedulerUpdateDrain,
    SchedulerUpdateDrainControl, SchedulerUpdateDrainReason, SchedulerWaitSummary,
    SchedulerWindowObservation, SchedulerWindowSnapshot, WorkSettingsAuthor,
    AUTONOMOUS_WAIT_MAX_SECS, IDLE_WINDOW_SNAPSHOT_MAX_AGE_SECS,
    LEGACY_GIT_LAUNCH_FAILURE_MIGRATION_VERSION, STRANDED_LAUNCHED_ROW_GRACE_SECS,
    UPDATE_DRAIN_RELEASE_OPERATION,
};
pub use window_registry::WindowRegistry;

/// Ends the process on a panic that no lane of the terminal gwtd takes in, as
/// a release always did. Every program of a release calls it first in `main`.
/// A debug build keeps going, so that a test can look at the panic.
pub fn end_on_panic() {
    #[cfg(not(debug_assertions))]
    gwt_lanes::abort_outside_lanes();
}

#[cfg(test)]
mod end_on_panic_tests {
    /// Without the call, a program built to unwind would go on after a panic
    /// with a thread missing.
    #[test]
    fn every_program_of_a_release_ends_on_a_panic() {
        let manifest: toml::Table = include_str!("../Cargo.toml").parse().unwrap();
        for program in manifest["bin"].as_array().unwrap() {
            let path = program["path"].as_str().unwrap();
            let source = std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path),
            )
            .unwrap();
            let (_, main) = source.split_once("\nfn main() ").expect(path);
            let first = main.lines().nth(1).unwrap().trim();
            assert_eq!(first, "gwt::end_on_panic();", "{path}");
        }
    }
}
