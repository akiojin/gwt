//! Workspace / Work projection: the repo-local "current state" model that the
//! GUI, CLI, and hooks all read and update.
//!
//! SPEC-2359 Phase W-14 (US-70 / FR-378): every state transition of
//! [`WorkspaceProjection`] (status category changes, agent merge/assign/retain
//! rules, launch/start composition) is owned by the methods on
//! [`WorkspaceProjection`] in this module. Callers in UI/CLI layers must go
//! through these APIs; assigning transition fields (`status_category`,
//! `status_text`, `next_action`, `agents`) directly from outside this module
//! is not allowed in new code, so the transition rules stay single-source.
//!
//! The module is split into responsibility-focused submodules; every public
//! item is re-exported from this module root so `workspace_projection::X`
//! paths stay stable: `identity` (canonical Work IDs and grouping keys),
//! `lifecycle` (status taxonomies and recompute rules), `work_items` (Work
//! item / Work event model), `agents` (per-agent summaries), `projection`
//! (the [`WorkspaceProjection`] state model and its transitions), and
//! `persistence` (load/save, migration, event recording, rebuild, prune).

mod agents;
mod close_log_fingerprint;
mod identity;
pub mod io_profile;
mod lifecycle;
mod persistence;
mod projection;
pub mod readable_copy;
pub mod store_migration;
mod work_items;

pub(crate) use persistence::{
    machine_local_close_event_matches_projected_lifecycle, resolve_workspace_work_event_container,
};

#[cfg(any(test, feature = "test-support"))]
pub use persistence::ScopedWorkItemsDecodeObserver;
pub use persistence::{
    apply_stored_workspace_work_items_overlay, enable_work_items_overlay_writes,
    enable_work_items_shared_reads, workspace_work_items_overlay_path,
};

pub use agents::{WorkKind, WorkspaceAgentSummary, SHELL_WORK_AGENT_ID};
pub use close_log_fingerprint::{close_log_fingerprint, verified_close_log_fingerprint};
pub(crate) use close_log_fingerprint::{
    read_close_log, record_close_log_validated, recorded_close_log_fingerprint,
    validated_close_log_prefix,
};
pub(crate) use identity::same_work_branch;
pub use identity::{
    can_upgrade_work_owner, canonical_work_id, successor_work_id, work_owner_for_branch,
    workspace_group_key_for_item,
};
pub use lifecycle::{
    decide_work_close, derive_merged_done_equivalent, recompute_lifecycle_stage,
    recompute_work_active_lifecycle, WorkActiveLifecycleState, WorkAgentRuntime, WorkCloseDecision,
    WorkCloseKind, WorkspaceAgentAffiliationStatus, WorkspaceLifecycleStage,
    WorkspaceStatusCategory,
};
pub use persistence::{
    append_workspace_journal_entry_to_path, append_workspace_work_event_to_path, apply_prune_plan,
    canonical_workspace_work_event_bytes, classify_workspace_projections, current_work_id,
    current_work_id_for_launch, decode_workspace_work_event_line,
    decompose_legacy_multi_branch_work_items, decompose_legacy_multi_branch_work_items_paths,
    detach_foreign_container_refs, detach_foreign_container_refs_for_work_event_root,
    emit_workspace_discard_event_for_session, emit_workspace_discard_event_for_session_outcome,
    emit_workspace_discard_event_for_session_outcome_paths,
    emit_workspace_discard_event_for_session_paths, emit_workspace_discard_event_if_absent,
    emit_workspace_discard_event_if_absent_paths, emit_workspace_done_event_for_branch,
    emit_workspace_done_event_for_branch_paths, emit_workspace_done_event_for_session,
    emit_workspace_done_event_for_session_outcome,
    emit_workspace_done_event_for_session_outcome_paths,
    emit_workspace_done_event_for_session_paths, emit_workspace_done_event_if_absent,
    emit_workspace_done_event_if_absent_paths,
    emit_workspace_terminal_event_for_exact_resolved_work_target,
    emit_workspace_terminal_event_for_exact_resolved_work_target_with_provenance,
    emit_workspace_terminal_event_for_resolved_work_target,
    emit_workspace_terminal_event_for_resolved_work_target_with_provenance,
    emit_workspace_terminal_event_for_session_with_provenance,
    external_workspace_operation_lock_path, external_workspace_operation_retry_hint_at,
    find_work_item_for_container,
    heal_same_container_duplicate_claim_attachments_for_work_event_root,
    inspect_workspace_state_external_commit_recovery,
    inspect_workspace_state_external_commit_recovery_for_work_event_root,
    load_or_default_workspace_projection, load_or_default_workspace_projection_from_path,
    load_or_synthesize_shared_workspace_work_items, load_or_synthesize_workspace_work_items,
    load_or_synthesize_workspace_work_items_from_paths, load_recent_workspace_journal_entries,
    load_recent_workspace_journal_entries_from_path, load_shared_workspace_work_items,
    load_workspace_projection, load_workspace_projection_from_path, load_workspace_work_items,
    load_workspace_work_items_from_path, mark_workspace_agent_stopped,
    mark_workspace_agent_stopped_at, mutate_existing_workspace_projection,
    mutate_existing_workspace_projection_for_cleanup, mutate_workspace_projection,
    mutate_workspace_projection_at, preserve_workspace_work_event_log_as_shards,
    prune_interrupted_project_writes, read_machine_local_workspace_work_events_from_path_read_only,
    rebuild_work_items_from_events_for_repo, rebuild_work_items_from_events_paths,
    reconcile_worktree_work_items, reconcile_worktree_work_items_paths,
    record_workspace_backfill_event_paths, record_workspace_pr_metadata_for_execution,
    record_workspace_work_event, record_workspace_work_event_paths,
    record_workspace_work_events_paths, record_workspace_work_paused_event,
    record_workspace_work_paused_event_paths, recover_pending_workspace_state_transaction,
    recover_pending_workspace_state_transaction_for_work_event_root,
    repair_resume_owner_bleed_for_repo, repair_resume_owner_bleed_paths,
    resolve_legacy_workspace_state_external_commit_for_work_event_root,
    resolve_workspace_id_for_mention, resolve_workspace_id_for_session,
    resolve_workspace_state_external_commit, resolve_workspace_state_external_commit_at,
    resolve_workspace_state_external_commit_for_authority,
    resolve_workspace_state_external_commit_recovery,
    resolve_workspace_work_event_from_board_entry, retroactive_auto_done_scan,
    retroactive_auto_done_scan_paths, save_workspace_projection, save_workspace_projection_to_path,
    save_workspace_work_items_projection_to_path,
    transact_workspace_close_state_for_work_event_root, transact_workspace_state,
    transact_workspace_state_at, transact_workspace_state_at_with_commit,
    transact_workspace_state_for_work_event_root,
    transact_workspace_state_for_work_event_root_with_commit,
    transact_workspace_state_for_work_event_root_with_preflight,
    transact_workspace_state_for_work_event_root_with_supersession_commit,
    transact_workspace_state_with_commit, transact_workspace_state_with_preflight,
    transact_workspace_successor_supersession_for_work_event_root,
    try_resolve_workspace_assignment_for_session, try_resolve_workspace_id_for_session,
    update_workspace_projection_with_journal,
    update_workspace_projection_with_journal_for_resolved_work_target,
    update_workspace_projection_with_journal_for_resolved_work_target_with_provenance,
    update_workspace_projection_with_journal_for_work_event_root,
    update_workspace_projection_with_journal_paths,
    update_workspace_projection_with_journal_paths_at, validate_watcher_work_items,
    with_exact_workspace_done_read_only, with_workspace_current_and_work_items_lock,
    workspace_close_projection_needs_rebuild, workspace_projection_stale_reason,
    workspace_state_external_commit_resolution, workspace_state_external_commit_resolution_at,
    workspace_state_transaction_is_pending_at, workspace_work_event_from_board_entry,
    workspace_work_event_shard_matches, worktree_sources_needing_backfill, ClassifiedProjection,
    DecodedWorkspaceWorkEvent, ExactWorkspaceTerminalPolicy, ExternalWorkspaceCommitAuthority,
    ExternalWorkspaceCommitDecision, ExternalWorkspaceCommitRecovery,
    ExternalWorkspaceCommitResolution, PruneAction, PruneSkipReason, PruneSummary,
    ResumeOwnerBleedRepairReport, SessionBoundWorkspaceMutationTarget,
    SessionBoundWorkspaceTerminalTarget, StaleReason, TrackedWorkEventPolicy, WorkItemsCache,
    WorkItemsLoadProfile, WorkItemsRebuildOutcome, WorkspaceRetentionConfig,
    WorkspaceSessionAssignment, WorkspaceTerminalEventOutcome, WorktreeReconcileSource,
    WORKSPACE_WORK_ITEMS_LOCK_OPERATION, WORK_ITEMS_REBUILD_VERSION,
};
pub(crate) use persistence::{
    apply_workspace_container_detachments, save_workspace_work_items_projection_after_rebuild,
    write_atomic, WorkItemsFoldBase, WorkItemsIntakeSnapshot,
};
pub use projection::{
    workspace_projection_default_created_at, GitDetails, WorkspaceCleanupCandidate,
    WorkspaceCleanupReason, WorkspaceJournalEntry, WorkspaceLaunchUpdate, WorkspaceProjection,
    WorkspaceProjectionUpdate, WorkspaceStartUpdate,
};
pub use work_items::workspace_execution_container_same;
pub use work_items::MAX_INLINE_WORK_EVENTS;
pub use work_items::{
    DuplicateWorkEventProvenance, WorkAgentRef, WorkAuthorityClass, WorkEvent,
    WorkEventApplyOutcome, WorkEventKind, WorkItem, WorkItemsProjection, WorkRecoveryLink,
    WorkTerminalDiagnosis, WorkTerminalProvenance, WorkspaceExecutionContainerRef,
    WorkspaceIssueLink, WorkspacePrLink, WorkspaceWorkAgentRef, WorkspaceWorkEvent,
    WorkspaceWorkEventKind, WorkspaceWorkItem, WorkspaceWorkItemsCache,
    WorkspaceWorkItemsProjection, WorkspaceWorkItemsRebuildOutcome,
};
