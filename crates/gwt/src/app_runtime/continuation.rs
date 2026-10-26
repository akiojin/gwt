#[cfg(test)]
pub(super) use gwt::project_runtime::continuation::{
    abort_prepared_execution, canonical_continue_work_owner, configure_provider_continuation,
    configure_provider_continuation_with_grok_home, continuation_launch_config, handoff_context,
    nonlocal_runtime_index_scan_metrics, reset_nonlocal_runtime_index_scan_metrics,
    set_durable_continue_work_post_repair_hook_for_test,
    set_durable_continue_work_pre_work_commit_hook_for_test,
    set_missing_session_cleanup_hook_for_test, strict_projection_owner, ContinueWorkLaunchSeed,
};
pub(super) use gwt::project_runtime::continuation::{
    classify_nonlocal_active_owner_liveness_batch_at, invoke_missing_session_cleanup_hook,
    provider_conversation_availability, provider_conversation_availability_with_grok_home,
    sanitize_handoff_value, session_matches_project_state, ActiveOwnerLiveness,
    ProviderConversationAvailability,
};
#[cfg(test)]
pub(super) use gwt::project_runtime::launch_finalization::compensate_terminalized_genesis_workspace_projection;
pub(super) use gwt::project_runtime::launch_finalization::{
    abort_prepared_execution_and_remove_exact_session, pending_continue_work_session_identity,
    pending_execution_activation_status, pending_fresh_execution_activation_status,
    pending_fresh_execution_attempt_status, reject_continue_work_workspace_commit,
    resolve_split_workspace_state_external_commit,
};
use gwt::project_runtime::launch_finalization::{
    compensate_genesis_workspace_projection, durable_fresh_execution_candidate,
    genesis_initial_execution_binding_matches, path_matches, DurableFreshExecutionCandidate,
    GenesisCompensationAuthority,
};

use std::collections::{HashMap, HashSet};
use std::path::Path;

#[cfg(test)]
pub(super) use gwt::session_launch::recovery::persist_durable_launch_recovery;
#[cfg(all(test, unix))]
pub(super) use gwt::session_launch::recovery::set_durable_launch_recovery_directory_sync_test_hook;
pub(super) use gwt::session_launch::recovery::{
    clear_durable_launch_recovery, durable_launch_recovery_session_identity,
    DurableLaunchRecoveryKind,
};
use gwt::session_launch::recovery::{durable_launch_recovery_records, DurableLaunchRecoveryRecord};

pub(super) use gwt::session_launch::durable_launch_recovery_exists;

#[cfg(test)]
pub(super) fn set_fresh_execution_pre_work_commit_hook_for_test(hook: Box<dyn FnOnce() + 'static>) {
    gwt::project_runtime::continuation::set_fresh_execution_pre_work_commit_hook_for_test(hook);
}

pub(super) use gwt::project_runtime::continuation::invoke_fresh_execution_pre_work_commit_hook;

use super::{
    continue_work_readiness_decision, AppRuntime, BackendEvent, CachedContinueWorkOutcome,
    ContinueWorkReadinessWatch, LaunchPaneDisposition, OutboundEvent, PendingContinueWork,
    PendingFreshExecutionLaunch, ReadinessDeadlineDecision, WindowProcessStatus,
};

#[derive(Debug, Clone)]
pub(crate) struct FreshExecutionFinalization {
    pub(crate) window_id: String,
    pending: PendingFreshExecutionLaunch,
    token: Option<String>,
    active_session: Option<super::ActiveAgentSession>,
    window_generation: Option<u64>,
    outcome: FreshExecutionFinalizationOutcome,
}

use gwt::project_runtime::continuation::FreshExecutionFinalizationOutcome;

pub(crate) type FreshExecutionReadinessResult =
    Result<Option<gwt::AgentExecutionContinuationReceipt>, gwt::AgentWorkspaceUpdateError>;

pub(crate) struct PendingFreshExecutionFinalization {
    binding: gwt_agent::SessionExecutionBinding,
    window_generation: Option<u64>,
    readiness_replies: Vec<(
        String,
        std::sync::mpsc::Sender<FreshExecutionReadinessResult>,
    )>,
}

pub(super) use gwt::project_runtime::continuation::fresh_execution_readiness_receipt;

pub(super) use gwt::project_runtime::continuation::fresh_execution_readiness_conflict;

pub(super) use gwt::project_runtime::continuation::cleanup_fresh_execution_launch_candidate;

pub(super) use gwt::project_runtime::continuation::prepare_fresh_execution_launch_publication;

pub(super) use gwt::project_runtime::continuation::ContinueWorkFailure;

fn continue_work_outcome(
    client_id: &str,
    operation_id: String,
    work_id: String,
    outcome: gwt::ContinueWorkOutcomeKind,
    message: Option<String>,
    error_code: Option<String>,
    retryable: bool,
) -> OutboundEvent {
    OutboundEvent::reply(
        client_id.to_string(),
        BackendEvent::ContinueWorkOutcome {
            operation_id,
            work_id,
            outcome,
            message,
            error_code,
            retryable,
        },
    )
}

fn split_workspace_state_external_commit_resolution(
    project_root: &Path,
    work_event_root: &Path,
    operation_id: &str,
) -> gwt_core::error::Result<gwt_core::workspace_projection::ExternalWorkspaceCommitResolution> {
    let current_path = gwt_core::paths::gwt_workspace_projection_path_for_repo_path(project_root);
    let canonical_work_items_path =
        gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(project_root);
    let legacy_work_items_path =
        gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(work_event_root);
    let canonical = gwt_core::workspace_projection::workspace_state_external_commit_resolution_at(
        &current_path,
        &canonical_work_items_path,
        operation_id,
    )?;
    if canonical != gwt_core::workspace_projection::ExternalWorkspaceCommitResolution::Missing
        || legacy_work_items_path == canonical_work_items_path
    {
        return Ok(canonical);
    }
    gwt_core::workspace_projection::workspace_state_external_commit_resolution_at(
        &current_path,
        &legacy_work_items_path,
        operation_id,
    )
}

pub(super) use gwt::project_runtime::continuation::fresh_execution_commit_readback_matches;

pub(super) use gwt::project_runtime::continuation::resolve_activated_fresh_execution_commit;

impl AppRuntime {
    pub(super) fn reconcile_durable_fresh_execution_launches(&mut self) {
        for (_receipt_path, receipt) in durable_launch_recovery_records(&self.sessions_dir) {
            let owner = match receipt.owner() {
                Ok(owner) => owner,
                Err(error) => {
                    tracing::warn!(session_id = %receipt.session_id, error = %error, "retained invalid launch recovery receipt");
                    continue;
                }
            };
            let operation_id = match &receipt.kind {
                DurableLaunchRecoveryKind::Genesis => {
                    self.reconcile_durable_genesis_launch(&receipt, owner);
                    continue;
                }
                DurableLaunchRecoveryKind::FreshSuccessor { operation_id } => operation_id,
            };
            let path = self
                .sessions_dir
                .join(format!("{}.toml", receipt.session_id));
            let session = match gwt_agent::inspect_session_path(&path) {
                gwt_agent::SessionPathState::Present(session) => session,
                gwt_agent::SessionPathState::Missing => {
                    self.reconcile_fresh_launch_without_session(&receipt, owner, operation_id);
                    continue;
                }
                gwt_agent::SessionPathState::Error(error) => {
                    tracing::warn!(path = %path.display(), error = %error, "retained unreadable pending launch Session");
                    continue;
                }
            };
            let candidate = match durable_fresh_execution_candidate(&session) {
                Ok(Some(candidate)) => candidate,
                Ok(None) => {
                    tracing::warn!(session_id = %session.id, "retained pending launch receipt without a durable candidate");
                    continue;
                }
                Err(error) => {
                    tracing::warn!(
                        session_id = %session.id,
                        error = %error,
                        "retained ambiguous fresh-launch recovery evidence"
                    );
                    continue;
                }
            };
            if candidate.owner != owner
                || candidate.binding.session_id != receipt.session_id
                || receipt.expected_binding.as_ref() != Some(&candidate.binding)
                || receipt.expected_agent_id.as_ref() != Some(&candidate.agent_id)
                || receipt.expected_session_identity.as_ref() != Some(&candidate.session_identity)
                || candidate.attempt.request.operation_id != *operation_id
                || !path_matches(&candidate.worktree_path, &receipt.worktree_path)
                || !path_matches(&candidate.project_root, &receipt.project_root)
            {
                tracing::warn!(session_id = %receipt.session_id, "retained launch recovery receipt after exact identity mismatch");
                continue;
            }

            match candidate.attempt.status {
                gwt::cli::execution_state::ContinuationAttemptStatus::Activated => {
                    let activated_matches = candidate
                        .attempt
                        .activated_generation
                        .as_ref()
                        .is_some_and(|identity| {
                            identity.generation_id == candidate.binding.identity.generation_id
                                && identity.session_binding_id
                                    == candidate.binding.identity.binding_id
                        });
                    if !activated_matches {
                        tracing::warn!(
                            session_id = %candidate.binding.session_id,
                            "retained Activated fresh-launch evidence with a mismatched Session binding"
                        );
                        continue;
                    }
                    invoke_fresh_execution_pre_work_commit_hook();
                    let recovery_owner = gwt::cli::execution_state::recovery_generation_owner(
                        &candidate.worktree_path,
                    )
                    .ok()
                    .flatten();
                    let superseding_authority_is_readable = match recovery_owner {
                        Some(current_owner) if current_owner != candidate.owner => {
                            gwt::cli::execution_state::current_execution_binding(
                                &candidate.worktree_path,
                                current_owner,
                            )
                            .is_ok_and(|binding| binding.is_some())
                        }
                        Some(_) => gwt::cli::execution_state::current_execution_binding(
                            &candidate.worktree_path,
                            candidate.owner,
                        )
                        .is_ok_and(|binding| {
                            binding.is_some_and(|binding| binding != candidate.binding.identity)
                        }),
                        None => false,
                    };
                    if superseding_authority_is_readable {
                        let terminal_resolution = split_workspace_state_external_commit_resolution(
                            &candidate.project_root,
                            &candidate.worktree_path,
                            &candidate.attempt.request.operation_id,
                        );
                        let resolution_is_terminal = terminal_resolution.is_ok_and(|resolution| {
                            matches!(
                                resolution,
                                gwt_core::workspace_projection::
                                    ExternalWorkspaceCommitResolution::Committed
                                    | gwt_core::workspace_projection::
                                        ExternalWorkspaceCommitResolution::Rejected
                            )
                        }) || resolve_split_workspace_state_external_commit(
                                &candidate.project_root,
                                &candidate.worktree_path,
                                &candidate.attempt.request.operation_id,
                                gwt_core::workspace_projection::
                                    ExternalWorkspaceCommitDecision::Reject,
                            )
                            .is_ok_and(|resolution| {
                                resolution
                                    == gwt_core::workspace_projection::
                                        ExternalWorkspaceCommitResolution::Rejected
                            });
                        if resolution_is_terminal {
                            if let Err(error) = clear_durable_launch_recovery(
                                &self.sessions_dir,
                                &candidate.binding.session_id,
                            ) {
                                tracing::warn!(session_id = %candidate.binding.session_id, error = %error, "superseded launch recovery receipt cleanup remains pending");
                            }
                        } else {
                            tracing::warn!(
                                session_id = %candidate.binding.session_id,
                                "superseded fresh-launch Work rejection remains pending"
                            );
                        }
                        continue;
                    }
                    match resolve_activated_fresh_execution_commit(
                        &candidate.project_root,
                        &candidate.worktree_path,
                        candidate.owner,
                        &candidate.attempt.request.operation_id,
                        &candidate.attempt.request,
                        &self.sessions_dir,
                        &candidate.session_identity,
                    ) {
                        Ok(true) => {
                            if let Err(error) = clear_durable_launch_recovery(
                                &self.sessions_dir,
                                &candidate.binding.session_id,
                            ) {
                                tracing::warn!(session_id = %candidate.binding.session_id, error = %error, "settled launch recovery receipt cleanup remains pending");
                                continue;
                            }
                            tracing::info!(
                                session_id = %candidate.binding.session_id,
                                operation_id = %candidate.attempt.request.operation_id,
                                "recovered an Activated fresh launch after Host restart"
                            );
                        }
                        Ok(false) => {
                            let terminal_resolution =
                                split_workspace_state_external_commit_resolution(
                                    &candidate.project_root,
                                    &candidate.worktree_path,
                                    &candidate.attempt.request.operation_id,
                                );
                            if terminal_resolution.is_ok_and(|resolution| {
                                matches!(
                                    resolution,
                                    gwt_core::workspace_projection::
                                        ExternalWorkspaceCommitResolution::Committed
                                        | gwt_core::workspace_projection::
                                            ExternalWorkspaceCommitResolution::Rejected
                                )
                            }) {
                                if let Err(error) = clear_durable_launch_recovery(
                                    &self.sessions_dir,
                                    &candidate.binding.session_id,
                                ) {
                                    tracing::warn!(session_id = %candidate.binding.session_id, error = %error, "settled launch recovery receipt cleanup remains pending");
                                }
                                continue;
                            }
                            tracing::warn!(
                                session_id = %candidate.binding.session_id,
                                "Activated fresh-launch exact Session lease or Work readback remains pending"
                            );
                        }
                        Err(error) => {
                            tracing::warn!(
                                session_id = %candidate.binding.session_id,
                                error = %error,
                                "Activated fresh-launch Workspace commit could not be recovered"
                            );
                        }
                    }
                }
                gwt::cli::execution_state::ContinuationAttemptStatus::Prepared => {
                    let prepared_matches =
                        gwt::cli::execution_state::prepared_execution_binding_matches(
                            &candidate.worktree_path,
                            candidate.owner,
                            &candidate.binding.session_id,
                            &candidate.binding.identity,
                        )
                        .unwrap_or(false);
                    if !prepared_matches {
                        tracing::warn!(
                            session_id = %candidate.binding.session_id,
                            "retained a Prepared fresh launch whose exact binding is unreadable"
                        );
                        continue;
                    }
                    if self.finish_durable_aborted_fresh_execution_cleanup(
                        &candidate,
                        receipt
                            .expected_binding
                            .as_ref()
                            .expect("validated fresh recovery binding"),
                    ) {
                        let _ = clear_durable_launch_recovery(
                            &self.sessions_dir,
                            &candidate.binding.session_id,
                        );
                    }
                }
                gwt::cli::execution_state::ContinuationAttemptStatus::Aborted => {
                    if self.finish_durable_aborted_fresh_execution_cleanup(
                        &candidate,
                        receipt
                            .expected_binding
                            .as_ref()
                            .expect("validated fresh recovery binding"),
                    ) {
                        let _ = clear_durable_launch_recovery(
                            &self.sessions_dir,
                            &candidate.binding.session_id,
                        );
                    }
                }
            }
        }
    }

    fn reconcile_fresh_launch_without_session(
        &mut self,
        receipt: &DurableLaunchRecoveryRecord,
        owner: gwt::cli::execution_state::ExecutionOwnerKey,
        operation_id: &str,
    ) {
        let attempt = match gwt::cli::execution_state::continuation_attempt_for_operation(
            &receipt.worktree_path,
            owner,
            operation_id,
        ) {
            Ok(attempt) => attempt,
            Err(error) => {
                tracing::warn!(session_id = %receipt.session_id, error = %error, "pending launch attempt remains unreadable");
                return;
            }
        };
        let Some(attempt) = attempt else {
            if receipt.expected_binding.is_none() {
                let _ = clear_durable_launch_recovery(&self.sessions_dir, &receipt.session_id);
            } else {
                tracing::warn!(session_id = %receipt.session_id, "retained bound fresh-launch receipt whose owner attempt is missing");
            }
            return;
        };
        if !gwt::cli::execution_state::is_owner_launch_successor_attempt(&attempt)
            || attempt.request.initial_session_id != receipt.session_id
            || attempt.request.operation_id != operation_id
        {
            tracing::warn!(session_id = %receipt.session_id, "retained launch recovery receipt that does not identify an exact fresh successor");
            return;
        }
        if let Some(expected_binding) = receipt.expected_binding.as_ref() {
            let binding_envelope_matches = expected_binding.schema_version
                == gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION
                && expected_binding.session_id == receipt.session_id
                && expected_binding.repo_hash == receipt.repo_hash
                && expected_binding.owner_kind == owner.kind.as_str()
                && expected_binding.owner_number == owner.number
                && expected_binding.capability_generation > 0;
            let exact_attempt_matches = binding_envelope_matches
                && gwt::cli::execution_state::continuation_attempt_execution_binding_matches(
                    &receipt.worktree_path,
                    owner,
                    &attempt,
                    &receipt.session_id,
                    &expected_binding.identity,
                )
                .unwrap_or(false);
            if !exact_attempt_matches {
                tracing::warn!(session_id = %receipt.session_id, "retained missing-Session fresh-launch receipt after exact binding mismatch");
                return;
            }
        }
        invoke_missing_session_cleanup_hook(&receipt.session_id);
        let cleanup = match attempt.status {
            gwt::cli::execution_state::ContinuationAttemptStatus::Prepared => {
                if let Some(expected_session_identity) = receipt.expected_session_identity.as_ref()
                {
                    gwt::cli::execution_state::abort_abandoned_successor_and_remove_exact_session(
                        &receipt.worktree_path,
                        owner,
                        &attempt.request,
                        "Host restarted before fresh launch Session persistence",
                        &self.sessions_dir,
                        expected_session_identity,
                        || {
                            reject_continue_work_workspace_commit(
                                &receipt.project_root,
                                &receipt.worktree_path,
                                operation_id,
                            )
                        },
                    )
                } else {
                    gwt::cli::execution_state::abort_successor_if_session_missing_with(
                        &receipt.worktree_path,
                        owner,
                        &attempt.request,
                        "Host restarted before fresh launch Session persistence",
                        &self.sessions_dir,
                        &receipt.session_id,
                        || {
                            reject_continue_work_workspace_commit(
                                &receipt.project_root,
                                &receipt.worktree_path,
                                operation_id,
                            )
                        },
                    )
                }
            }
            gwt::cli::execution_state::ContinuationAttemptStatus::Aborted => {
                if let Some(expected_session_identity) = receipt.expected_session_identity.as_ref()
                {
                    gwt::cli::execution_state::remove_exact_session_with_owner_lease(
                        &receipt.worktree_path,
                        owner,
                        &self.sessions_dir,
                        expected_session_identity,
                        || {
                            reject_continue_work_workspace_commit(
                                &receipt.project_root,
                                &receipt.worktree_path,
                                operation_id,
                            )
                        },
                    )
                } else {
                    gwt::cli::execution_state::commit_if_session_missing_with_owner_lease(
                        &receipt.worktree_path,
                        owner,
                        &self.sessions_dir,
                        &receipt.session_id,
                        || {
                            reject_continue_work_workspace_commit(
                                &receipt.project_root,
                                &receipt.worktree_path,
                                operation_id,
                            )
                        },
                    )
                }
            }
            gwt::cli::execution_state::ContinuationAttemptStatus::Activated => {
                tracing::warn!(session_id = %receipt.session_id, "retained Activated launch receipt whose exact Session is missing");
                return;
            }
        };
        match cleanup {
            Ok(true) => {
                let _ = clear_durable_launch_recovery(&self.sessions_dir, &receipt.session_id);
            }
            Ok(false) => {
                tracing::warn!(session_id = %receipt.session_id, "retained missing-Session fresh-launch recovery after same-id Session materialization");
            }
            Err(error) => {
                tracing::warn!(session_id = %receipt.session_id, error = %error, "missing-Session fresh-launch atomic cleanup remains pending");
            }
        }
    }

    fn reconcile_durable_genesis_launch(
        &mut self,
        receipt: &DurableLaunchRecoveryRecord,
        owner: gwt::cli::execution_state::ExecutionOwnerKey,
    ) {
        let ledger = match gwt::cli::execution_state::load_owner_generation_ledger(
            &receipt.worktree_path,
            owner,
        ) {
            Ok(Some(ledger)) => ledger,
            Ok(None) => {
                if receipt.expected_binding.is_some() {
                    tracing::warn!(session_id = %receipt.session_id, "retained bound genesis receipt whose owner ledger is missing");
                    return;
                }
                let flat = match gwt::cli::execution_state::load(&receipt.worktree_path) {
                    Ok(flat) => flat,
                    Err(_) => return,
                };
                let Some(flat) = flat else {
                    if receipt.expected_binding.is_none() {
                        let _ =
                            clear_durable_launch_recovery(&self.sessions_dir, &receipt.session_id);
                    } else {
                        tracing::warn!(session_id = %receipt.session_id, "retained bound genesis receipt whose execution authority is missing");
                    }
                    return;
                };
                if flat.owner_kind != owner.kind
                    || flat.owner_number != owner.number
                    || flat.primary_session_id != receipt.session_id
                    || flat.status != gwt::cli::execution_state::ExecutionControlStatus::Active
                {
                    return;
                }
                if gwt::cli::execution_state::ensure_generation_ledger(
                    &receipt.worktree_path,
                    owner,
                    gwt::cli::execution_state::LegacyActiveDisposition::Live,
                )
                .is_err()
                {
                    return;
                }
                match gwt::cli::execution_state::load_owner_generation_ledger(
                    &receipt.worktree_path,
                    owner,
                ) {
                    Ok(Some(ledger)) => ledger,
                    _ => return,
                }
            }
            Err(error) => {
                tracing::warn!(session_id = %receipt.session_id, error = %error, "genesis launch recovery authority remains unreadable");
                return;
            }
        };
        let expected_binding = receipt.expected_binding.as_ref();
        let target = ledger.generations.iter().find(|generation| {
            generation.identity.predecessor_generation_id.is_none()
                && generation.identity.initial_session_id == receipt.session_id
                && expected_binding.is_none_or(|binding| {
                    generation.identity.generation_id == binding.identity.generation_id
                        && generation.identity.session_binding_id == binding.identity.binding_id
                })
        });
        let Some(target) = target.cloned() else {
            tracing::warn!(session_id = %receipt.session_id, "retained genesis receipt after generation identity mismatch");
            return;
        };
        if expected_binding.is_some_and(|binding| {
            !genesis_initial_execution_binding_matches(
                &receipt.worktree_path,
                owner,
                &receipt.session_id,
                binding,
            )
        }) {
            tracing::warn!(session_id = %receipt.session_id, "retained genesis receipt after full initial binding mismatch");
            return;
        }
        let binding = if let Some(binding) = expected_binding {
            binding.identity.clone()
        } else {
            if ledger.current_generation_id != target.identity.generation_id {
                return;
            }
            match gwt::cli::execution_state::current_owner_execution_binding(
                &receipt.worktree_path,
                owner,
            ) {
                Ok(Some(binding)) => binding,
                _ => return,
            }
        };
        let session_path = self
            .sessions_dir
            .join(format!("{}.toml", receipt.session_id));
        let persisted_session = match std::fs::symlink_metadata(&session_path) {
            Ok(_) => match gwt_agent::Session::load(&session_path) {
                Ok(session) => Some(session),
                Err(_) => return,
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return,
        };
        let persisted_binding = persisted_session
            .as_ref()
            .and_then(|session| session.execution_binding.clone());
        if persisted_session.is_some()
            && (expected_binding.is_none() || persisted_binding.as_ref() != expected_binding)
        {
            tracing::warn!(session_id = %receipt.session_id, "retained genesis receipt after full Session binding mismatch");
            return;
        }
        if let Some(session) = persisted_session.as_ref() {
            let actual_identity = match gwt_agent::SessionExecutionIdentity::from_session(session) {
                Ok(Some(identity)) => identity,
                _ => return,
            };
            if receipt.expected_session_identity.as_ref() != Some(&actual_identity) {
                tracing::warn!(session_id = %receipt.session_id, "retained genesis receipt after exact Session anchor mismatch");
                return;
            }
        }
        let superseded_by_different_owner = matches!(
            gwt::cli::execution_state::recovery_generation_owner(&receipt.worktree_path),
            Ok(Some(current_owner)) if current_owner != owner
        );
        let foreign_owner_write_incomplete = !superseded_by_different_owner
            && matches!(
                gwt::cli::execution_state::recovery_projection_owner_hint(&receipt.worktree_path),
                Ok(Some(projection_owner)) if projection_owner != owner
            );
        if foreign_owner_write_incomplete {
            tracing::warn!(
                "genesis launch recovery retained behind an incomplete foreign-owner authority write"
            );
            return;
        }
        let terminal_event = ledger
            .lifecycle_events
            .iter()
            .filter(|event| event.generation_id == target.identity.generation_id)
            .max_by_key(|event| event.sequence);
        let target_status = terminal_event.map_or(target.status, |event| event.to_status);
        let terminal_reason = match target_status {
            gwt::cli::execution_state::ExecutionControlStatus::Active => {
                if ledger.current_generation_id != target.identity.generation_id {
                    return;
                }
                if expected_binding
                    .is_some_and(|session_binding| session_binding.identity != binding)
                {
                    return;
                }
                (!superseded_by_different_owner)
                    .then(|| "Host restarted before genesis launch readiness".to_string())
            }
            gwt::cli::execution_state::ExecutionControlStatus::Blocked => {
                let terminalization_operation_id =
                    gwt::cli::execution_state::genesis_terminalization_operation_id(
                        &target.identity.generation_id,
                        &target.identity.session_binding_id,
                    );
                let terminal_reason = terminal_event.and_then(|event| {
                    (event.from_status == gwt::cli::execution_state::ExecutionControlStatus::Active
                        && event.to_status
                            == gwt::cli::execution_state::ExecutionControlStatus::Blocked
                        && event.session_id == receipt.session_id
                        && event.operation_id.as_deref()
                            == Some(terminalization_operation_id.as_str()))
                    .then(|| event.reason.clone())
                });
                let Some(terminal_reason) = terminal_reason else {
                    return;
                };
                (!superseded_by_different_owner
                    && ledger.current_generation_id == target.identity.generation_id)
                    .then_some(terminal_reason)
            }
            _ => return,
        };
        if persisted_session.is_some() {
            let (Some(session_binding), Some(_expected_session_identity)) =
                (expected_binding, receipt.expected_session_identity.as_ref())
            else {
                return;
            };
            if session_binding.identity.generation_id != target.identity.generation_id
                || session_binding.identity.binding_id != target.identity.session_binding_id
            {
                return;
            }
        }
        let compensation_authority = if superseded_by_different_owner {
            GenesisCompensationAuthority::SupersededByDifferentOwner
        } else {
            GenesisCompensationAuthority::Terminalized
        };
        let persisted_branch = persisted_session
            .as_ref()
            .map(|session| session.branch.clone());
        let compensate = || -> std::io::Result<()> {
            compensate_genesis_workspace_projection(
                &receipt.project_root,
                &receipt.worktree_path,
                owner,
                &receipt.session_id,
                receipt.expected_binding.as_ref(),
                persisted_branch.as_deref(),
                compensation_authority,
            )
            .map_err(std::io::Error::other)
        };
        if persisted_session.is_none() {
            invoke_missing_session_cleanup_hook(&receipt.session_id);
        }
        let cleanup = if expected_binding.is_some() {
            let Some(expected_session_identity) = receipt.expected_session_identity.as_ref() else {
                return;
            };
            if let Some(reason) = terminal_reason.as_deref() {
                gwt::cli::execution_state::block_genesis_and_remove_exact_session(
                    &receipt.worktree_path,
                    owner,
                    &receipt.session_id,
                    &binding,
                    reason,
                    &self.sessions_dir,
                    expected_session_identity,
                    compensate,
                )
            } else {
                gwt::cli::execution_state::remove_exact_session_with_owner_lease(
                    &receipt.worktree_path,
                    owner,
                    &self.sessions_dir,
                    expected_session_identity,
                    compensate,
                )
            }
        } else {
            if let Some(reason) = terminal_reason.as_deref() {
                gwt::cli::execution_state::block_genesis_if_session_missing_with(
                    &receipt.worktree_path,
                    owner,
                    &receipt.session_id,
                    &binding,
                    reason,
                    &self.sessions_dir,
                    compensate,
                )
            } else {
                gwt::cli::execution_state::commit_if_session_missing_with_owner_lease(
                    &receipt.worktree_path,
                    owner,
                    &self.sessions_dir,
                    &receipt.session_id,
                    compensate,
                )
            }
        };
        match cleanup {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!(session_id = %receipt.session_id, "retained genesis recovery after same-id Session materialization");
                return;
            }
            Err(error) => {
                tracing::warn!(session_id = %receipt.session_id, error = %error, "genesis atomic cleanup remains pending");
                return;
            }
        }
        self.launch_wizard_cache.forget_session(&receipt.session_id);
        let _ = clear_durable_launch_recovery(&self.sessions_dir, &receipt.session_id);
    }

    fn finish_durable_aborted_fresh_execution_cleanup(
        &mut self,
        candidate: &DurableFreshExecutionCandidate,
        _expected_binding: &gwt_agent::SessionExecutionBinding,
    ) -> bool {
        let cleanup = if candidate.attempt.status
            == gwt::cli::execution_state::ContinuationAttemptStatus::Prepared
        {
            gwt::cli::execution_state::abort_abandoned_successor_and_remove_exact_session(
                &candidate.worktree_path,
                candidate.owner,
                &candidate.attempt.request,
                "Host restarted before fresh launch activation",
                &self.sessions_dir,
                &candidate.session_identity,
                || {
                    reject_continue_work_workspace_commit(
                        &candidate.project_root,
                        &candidate.worktree_path,
                        &candidate.attempt.request.operation_id,
                    )
                },
            )
        } else {
            gwt::cli::execution_state::remove_exact_session_with_owner_lease(
                &candidate.worktree_path,
                candidate.owner,
                &self.sessions_dir,
                &candidate.session_identity,
                || {
                    reject_continue_work_workspace_commit(
                        &candidate.project_root,
                        &candidate.worktree_path,
                        &candidate.attempt.request.operation_id,
                    )
                },
            )
        };
        match cleanup {
            Ok(true) => {
                self.launch_wizard_cache
                    .forget_session(&candidate.binding.session_id);
                tracing::info!(session_id = %candidate.binding.session_id, "completed durable Aborted fresh-launch Session cleanup");
                true
            }
            Ok(false) => {
                tracing::warn!(session_id = %candidate.binding.session_id, "retained fresh-launch cleanup evidence while the exact Session is live or its binding changed");
                false
            }
            Err(error) => {
                tracing::warn!(session_id = %candidate.binding.session_id, error = %error, "Aborted fresh-launch Session cleanup remains retryable");
                false
            }
        }
    }

    fn cache_continue_work_outcome(
        &mut self,
        context: &super::ProjectContext,
        operation_id: String,
        outcome: CachedContinueWorkOutcome,
    ) {
        if let Some(state) = self.project_state_mut(context) {
            state.continue_work_outcomes.insert(operation_id, outcome);
        }
    }

    fn continue_work_correlated_outcome_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
        operation_id: String,
        outcome: CachedContinueWorkOutcome,
    ) -> Vec<OutboundEvent> {
        let mut clients = vec![client_id.to_string()];
        if let Some(waiters) = self
            .project_state_mut(context)
            .and_then(|state| state.continue_work_waiters.remove(&operation_id))
        {
            clients.extend(waiters);
        }
        clients.sort();
        clients.dedup();
        clients
            .into_iter()
            .map(|client_id| {
                continue_work_outcome(
                    &client_id,
                    operation_id.clone(),
                    outcome.work_id.clone(),
                    outcome.outcome,
                    outcome.message.clone(),
                    outcome.error_code.clone(),
                    outcome.retryable,
                )
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn classify_nonlocal_active_owner_liveness(
        &self,
        session_id: &str,
    ) -> ActiveOwnerLiveness {
        gwt::project_runtime::continuation::classify_nonlocal_active_owner_liveness_at(
            &self.sessions_dir,
            session_id,
        )
    }

    /// Issue #3934: the batch prefilter moved to the free
    /// [`classify_nonlocal_active_owner_liveness_batch_at`] so the Issue
    /// Monitor scan worker can run the reaper without an `AppRuntime`. The
    /// method survives as the test-facing wrapper over the runtime's own
    /// sessions directory.
    #[cfg(test)]
    pub(super) fn classify_nonlocal_active_owner_liveness_batch<'a>(
        &self,
        session_ids: impl IntoIterator<Item = &'a str>,
    ) -> HashMap<String, ActiveOwnerLiveness> {
        gwt::project_runtime::continuation::classify_nonlocal_active_owner_liveness_batch_at(
            &self.sessions_dir,
            session_ids,
        )
    }
}

impl AppRuntime {
    pub(crate) fn stop_pending_continue_work_session_without_projection(
        &mut self,
        window_id: &str,
    ) -> bool {
        if !self.pending_continue_work.contains_key(window_id)
            && !self
                .pending_fresh_execution_launches
                .contains_key(window_id)
        {
            return false;
        }
        if let Some(session) = self.active_agent_sessions.remove(window_id) {
            self.revoke_agent_capability_for_window(window_id);
            let _ = gwt_agent::persist_session_status(
                &self.sessions_dir,
                &session.session_id,
                gwt_agent::AgentStatus::Stopped,
            );
            self.launch_wizard_cache.mark_stopped(&session.session_id);
        } else {
            self.revoke_agent_capability_for_window(window_id);
        }
        true
    }

    fn continue_work_failure_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
        operation_id: String,
        work_id: String,
        failure: ContinueWorkFailure,
    ) -> Vec<OutboundEvent> {
        let outcome = CachedContinueWorkOutcome {
            work_id,
            outcome: failure.outcome,
            message: Some(failure.message),
            error_code: Some(failure.code.to_string()),
            retryable: failure.retryable,
        };
        self.cache_continue_work_outcome(context, operation_id.clone(), outcome.clone());
        self.continue_work_correlated_outcome_events(context, client_id, operation_id, outcome)
    }

    fn continue_work_uncached_failure_events(
        &self,
        client_id: &str,
        operation_id: String,
        work_id: String,
        failure: ContinueWorkFailure,
    ) -> Vec<OutboundEvent> {
        vec![continue_work_outcome(
            client_id,
            operation_id,
            work_id,
            failure.outcome,
            Some(failure.message),
            Some(failure.code.to_string()),
            failure.retryable,
        )]
    }

    fn continue_work_pending_outcome_events(
        &mut self,
        pending: &PendingContinueWork,
        outcome: gwt::ContinueWorkOutcomeKind,
        message: Option<String>,
        error_code: Option<String>,
        retryable: bool,
    ) -> Vec<OutboundEvent> {
        let Some(context) = self.project_context_for_root(&pending.project_root) else {
            return Vec::new();
        };
        self.continue_work_correlated_outcome_events(
            &context,
            &pending.client_id,
            pending.operation_id.clone(),
            CachedContinueWorkOutcome {
                work_id: pending.work_id.clone(),
                outcome,
                message,
                error_code,
                retryable,
            },
        )
    }

    fn continue_work_pending_uncached_failure_events(
        &mut self,
        pending: &PendingContinueWork,
        failure: ContinueWorkFailure,
    ) -> Vec<OutboundEvent> {
        self.continue_work_pending_outcome_events(
            pending,
            failure.outcome,
            Some(failure.message),
            Some(failure.code.to_string()),
            failure.retryable,
        )
    }

    pub(crate) fn continue_work_launch_failed_events(
        &mut self,
        window_id: &str,
        detail: &str,
    ) -> Vec<OutboundEvent> {
        self.continue_work_launch_failed_events_with_pane(
            window_id,
            detail,
            LaunchPaneDisposition::Teardown,
        )
    }

    /// Issue #3482: same rollback, but the caller decides whether the pane in
    /// the window goes down with the launch. A deadline that fires for a window
    /// another Session owns must still release its own durable candidate — and
    /// must not terminate that Session's pane on the way out.
    pub(crate) fn continue_work_launch_failed_events_with_pane(
        &mut self,
        window_id: &str,
        detail: &str,
        pane: LaunchPaneDisposition,
    ) -> Vec<OutboundEvent> {
        let Some(context) = self
            .window_lookup
            .get(window_id)
            .and_then(|address| self.project_context(&address.tab_id))
        else {
            return Vec::new();
        };
        let Some(pending) = self.pending_continue_work.get(window_id).cloned() else {
            return Vec::new();
        };
        // Activated is the irreversible logical commit point. A late PTY
        // error or lost success delivery must be reconciled by operation
        // readback; it must never tear down or report failure for a committed
        // generation.
        let Some(is_activated) = pending_execution_activation_status(&pending) else {
            // Fail closed on an unreadable durable attempt. Teardown or abort
            // could destroy the exact live evidence needed by a retry.
            return Vec::new();
        };
        if is_activated {
            return self
                .reconcile_activated_pending_continue_work(window_id, &pending)
                .unwrap_or_default();
        }
        let session_identity = match pending_continue_work_session_identity(&pending) {
            Ok(identity) => identity,
            Err(error) => {
                tracing::warn!(error = %error, "retained continuation after invalid expected Session identity");
                return Vec::new();
            }
        };
        let cleanup = abort_prepared_execution_and_remove_exact_session(
            &pending.worktree_path,
            pending.owner,
            &pending.execution,
            "continuation launch failed before SessionStart",
            &self.sessions_dir,
            &session_identity,
            || match resolve_split_workspace_state_external_commit(
                &pending.project_root,
                &pending.worktree_path,
                &pending.operation_id,
                gwt_core::workspace_projection::ExternalWorkspaceCommitDecision::Reject,
            ) {
                Ok(
                    gwt_core::workspace_projection::ExternalWorkspaceCommitResolution::Rejected
                    | gwt_core::workspace_projection::ExternalWorkspaceCommitResolution::Missing,
                ) => Ok(()),
                Ok(resolution) => Err(std::io::Error::other(format!(
                    "continuation Work rejection returned {resolution:?}"
                ))),
                Err(error) => Err(std::io::Error::other(error.to_string())),
            },
        );
        match cleanup {
            Ok(true) => {}
            Ok(false) => return self.continue_work_pending_uncached_failure_events(
                &pending,
                ContinueWorkFailure::conflict(
                    "The failed continuation candidate no longer matches its exact Agent identity.",
                ),
            ),
            Err(_) => {
                if pending_execution_activation_status(&pending) == Some(true) {
                    return self
                        .reconcile_activated_pending_continue_work(window_id, &pending)
                        .unwrap_or_default();
                }
                return self.continue_work_pending_uncached_failure_events(
                    &pending,
                    ContinueWorkFailure::failed(
                        "continuation_reconciliation_required",
                        "The failed continuation could not commit its exact cleanup; retry reconciliation.",
                        true,
                    ),
                );
            }
        }
        self.finish_continue_work_launch_failure(
            window_id,
            &detail.into(),
            &context,
            &pending,
            pane,
            false,
        )
    }

    pub(super) fn apply_prepared_continue_work_launch_failure(
        &mut self,
        window_id: &str,
        error: &super::launch::AgentLaunchError,
        pending: &PendingContinueWork,
        cleanup: Result<bool, String>,
        activation_status: Option<bool>,
    ) -> Vec<OutboundEvent> {
        if !self
            .pending_continue_work
            .get(window_id)
            .is_some_and(|current| {
                current.operation_id == pending.operation_id
                    && current.binding == pending.binding
                    && current.owner == pending.owner
                    && current.worktree_path == pending.worktree_path
            })
            || activation_status != Some(false)
        {
            return Vec::new();
        }
        match cleanup {
            Ok(true) => {
                let Some(context) = self.project_context_for_root(&pending.project_root) else {
                    return Vec::new();
                };
                self.finish_continue_work_launch_failure(
                    window_id, error, &context, pending, LaunchPaneDisposition::Teardown, true,
                )
            }
            Ok(false) => Vec::new(),
            Err(error) => self.continue_work_pending_uncached_failure_events(pending,
                if error == "continuation candidate Session changed before exact rollback" {
                    ContinueWorkFailure::conflict(
                        "The failed continuation candidate no longer matches its exact Agent identity.",
                    )
                } else {
                    ContinueWorkFailure::failed("continuation_reconciliation_required",
                        "The failed continuation could not commit its exact cleanup; retry reconciliation.", true)
                }),
        }
    }

    fn finish_continue_work_launch_failure(
        &mut self,
        window_id: &str,
        error: &super::launch::AgentLaunchError,
        context: &super::ProjectContext,
        pending: &PendingContinueWork,
        pane: LaunchPaneDisposition,
        prepared: bool,
    ) -> Vec<OutboundEvent> {
        let mut events = match pane {
            LaunchPaneDisposition::Teardown => {
                if !prepared {
                    self.stop_window_runtime_without_session_projection(window_id);
                }
                self.close_window_events(window_id)
            }
            LaunchPaneDisposition::Retain => Vec::new(),
        };
        self.pending_continue_work.remove(window_id);
        let message = format!("Continue work launch failed before activation: {error}");
        self.cache_continue_work_outcome(
            context,
            pending.operation_id.clone(),
            CachedContinueWorkOutcome {
                work_id: pending.work_id.clone(),
                outcome: gwt::ContinueWorkOutcomeKind::Failed,
                message: Some(message.clone()),
                error_code: Some(error.error_code.to_string()),
                retryable: error.retryable,
            },
        );
        events.extend(self.continue_work_pending_outcome_events(
            pending,
            gwt::ContinueWorkOutcomeKind::Failed,
            Some(message),
            Some(error.error_code.to_string()),
            error.retryable,
        ));
        events
    }

    fn completed_fresh_execution_launch_events(
        &mut self,
        window_id: &str,
        pending: &PendingFreshExecutionLaunch,
    ) -> Vec<OutboundEvent> {
        let Some(active_session) = self.active_agent_sessions.get(window_id) else {
            return Vec::new();
        };
        if !prepare_fresh_execution_launch_publication(
            pending,
            active_session,
            &self.sessions_dir,
            &self.issue_link_cache_dir,
        ) {
            return Vec::new();
        }
        self.apply_completed_fresh_execution_launch_events(window_id, pending)
    }

    fn apply_completed_fresh_execution_launch_events(
        &mut self,
        window_id: &str,
        pending: &PendingFreshExecutionLaunch,
    ) -> Vec<OutboundEvent> {
        let Some(active_session) = self.active_agent_sessions.get(window_id).cloned() else {
            return Vec::new();
        };
        let Some(context) = self.project_context(&active_session.tab_id) else {
            return Vec::new();
        };
        self.pending_fresh_execution_launches.remove(window_id);
        let _ = self.persist();
        self.launch_error_terminal_details.remove(window_id);
        // Issue #3482: a launch that reported SessionStart late still carries
        // the readiness handoff diagnostic. Retire it here so a reconnecting
        // client is not told a started agent is still unready.
        self.window_details.remove(window_id);
        let mut events = vec![self.workspace_state_broadcast(&context)];
        if let Some(projection) =
            self.active_work_projection_broadcast_for_tab(&active_session.tab_id)
        {
            events.push(projection);
        }
        let composed_status = self
            .window_status(window_id)
            .unwrap_or(WindowProcessStatus::Running);
        events.extend(self.status_events(window_id.to_string(), composed_status, None));
        // SPEC #3200 FR-052: the spawn path deliberately defers the Issue
        // Monitor completion for a fresh execution launch until this
        // SessionStart finalizer. It owns the same `launch_feedback_context`,
        // so it must ACK the durable delivery — otherwise the delivery tuple
        // stays pending forever and the daemon keeps redelivering it.
        if let Some(context) = pending.launch_feedback_context.as_ref() {
            if let Some(issue_number) = context.issue_monitor_launch_binding_issue_number() {
                let project_root = context
                    .issue_monitor_project_root
                    .as_deref()
                    .unwrap_or(&pending.project_root);
                events.extend(self.issue_monitor_launch_completed_delivery_events(
                    project_root,
                    issue_number,
                    window_id,
                    context.issue_monitor_delivery_id.as_deref(),
                ));
            }
        }
        events
    }

    pub(super) fn reconcile_activated_issue_monitor_launches(&mut self) -> Vec<OutboundEvent> {
        let pending: Vec<_> = self
            .pending_fresh_execution_launches
            .iter()
            .filter(|(_, launch)| {
                launch
                    .launch_feedback_context
                    .as_ref()
                    .and_then(|context| context.issue_monitor_launch_binding_issue_number())
                    .is_some()
            })
            .map(|(window_id, launch)| (window_id.clone(), launch.clone()))
            .collect();
        if pending.is_empty() {
            return Vec::new();
        }
        let sessions_dir = self.sessions_dir.clone();
        let proxy = self.proxy.clone();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            for (window_id, launch) in pending {
                // Read status and acquire repair leases off the UI thread.
                // Prepared candidates still require authenticated readiness.
                if pending_fresh_execution_attempt_status(&launch)
                    != Some(gwt::cli::execution_state::ContinuationAttemptStatus::Activated)
                    || !resolve_activated_fresh_execution_commit(
                        &launch.project_root,
                        &launch.worktree_path,
                        launch.owner,
                        &launch.operation_id,
                        &launch.request,
                        &sessions_dir,
                        &launch.session_identity,
                    )
                    .unwrap_or(false)
                {
                    continue;
                }
                proxy.send(crate::UserEvent::IssueMonitorFreshLaunchRepaired {
                    window_id,
                    operation_id: launch.operation_id,
                    binding: launch.binding,
                });
            }
        }) {
            tracing::warn!(%error, "could not schedule Issue Monitor launch repair");
        }
        Vec::new()
    }

    pub(crate) fn handle_issue_monitor_fresh_launch_repaired(
        &mut self,
        window_id: &str,
        operation_id: &str,
        binding: &gwt_agent::SessionExecutionBinding,
    ) -> Vec<OutboundEvent> {
        let Some(pending) = self
            .pending_fresh_execution_launches
            .get(window_id)
            .cloned()
        else {
            return Vec::new();
        };
        if pending.operation_id != operation_id || &pending.binding != binding {
            return Vec::new();
        }
        self.finalize_repaired_fresh_execution_launch_events(window_id, &pending)
    }

    fn reconcile_activated_fresh_execution_launch_events(
        &mut self,
        window_id: &str,
        pending: &PendingFreshExecutionLaunch,
    ) -> Vec<OutboundEvent> {
        invoke_fresh_execution_pre_work_commit_hook();
        if !resolve_activated_fresh_execution_commit(
            &pending.project_root,
            &pending.worktree_path,
            pending.owner,
            &pending.operation_id,
            &pending.request,
            &self.sessions_dir,
            &pending.session_identity,
        )
        .unwrap_or(false)
        {
            return Vec::new();
        }
        self.finalize_repaired_fresh_execution_launch_events(window_id, pending)
    }

    fn finalize_repaired_fresh_execution_launch_events(
        &mut self,
        window_id: &str,
        pending: &PendingFreshExecutionLaunch,
    ) -> Vec<OutboundEvent> {
        let exact_current = gwt::cli::execution_state::current_execution_binding(
            &pending.worktree_path,
            pending.owner,
        )
        .ok()
        .flatten()
            == Some(pending.binding.identity.clone());
        let exact_live = self
            .active_agent_sessions
            .get(window_id)
            .is_some_and(|session| {
                session.session_id == pending.binding.session_id
                    && path_matches(&session.worktree_path, &pending.worktree_path)
            });
        let exact_capability = self
            .agent_capability_tokens
            .get(window_id)
            .zip(self.agent_capability_issuer.as_ref())
            .is_some_and(|(token, issuer)| issuer.active_token_is_current(token, &pending.binding));
        let exact_probe = exact_current
            && exact_live
            && exact_capability
            && gwt::probe_authenticated_execution_binding(
                &pending.project_root,
                &pending.binding.session_id,
                &pending.binding,
                "fresh-linked-owner-launch-coordinator",
                gwt::AgentExecutionBindingProbeRequest {
                    schema_version: gwt::AGENT_EXECUTION_BINDING_PROBE_SCHEMA_VERSION,
                    operation_id: pending.operation_id.clone(),
                    nonce: uuid::Uuid::new_v4().to_string(),
                },
            )
            .is_ok_and(|receipt| receipt.execution_binding == pending.binding.identity);
        if exact_probe {
            return self.completed_fresh_execution_launch_events(window_id, pending);
        }
        Vec::new()
    }

    pub(super) fn apply_prepared_fresh_execution_launch_failure(
        &mut self,
        window_id: &str,
        detail: &str,
        pending: &PendingFreshExecutionLaunch,
        cleanup: Result<bool, String>,
        activation_status: Option<bool>,
    ) -> Vec<OutboundEvent> {
        if !self
            .pending_fresh_execution_launches
            .get(window_id)
            .is_some_and(|current| {
                current.operation_id == pending.operation_id
                    && current.binding == pending.binding
                    && current.owner == pending.owner
                    && current.worktree_path == pending.worktree_path
            })
            || activation_status != Some(false)
            || !matches!(cleanup, Ok(true))
        {
            return Vec::new();
        }
        self.launch_wizard_cache
            .forget_session(&pending.binding.session_id);
        self.pending_fresh_execution_launches.remove(window_id);
        let mut events = self.status_events(
            window_id.to_string(),
            WindowProcessStatus::Error,
            Some(detail.to_string()),
        );
        events.extend(self.close_window_events(window_id));
        events
    }

    pub(crate) fn fresh_execution_launch_failed_events(
        &mut self,
        window_id: &str,
        detail: &str,
    ) -> Vec<OutboundEvent> {
        self.fresh_execution_launch_failed_events_with_pane(
            window_id,
            detail,
            LaunchPaneDisposition::Teardown,
        )
    }

    /// Issue #3482: see
    /// [`Self::continue_work_launch_failed_events_with_pane`] — a rollback that
    /// does not own the window rolls back durable state only.
    pub(crate) fn fresh_execution_launch_failed_events_with_pane(
        &mut self,
        window_id: &str,
        detail: &str,
        pane: LaunchPaneDisposition,
    ) -> Vec<OutboundEvent> {
        let Some(pending) = self
            .pending_fresh_execution_launches
            .get(window_id)
            .cloned()
        else {
            return Vec::new();
        };
        let Some(status) = pending_fresh_execution_attempt_status(&pending) else {
            // Preserve the exact candidate evidence when durable authority is
            // unreadable. A later correlated retry can reconcile safely.
            return Vec::new();
        };
        if status == gwt::cli::execution_state::ContinuationAttemptStatus::Activated {
            return self.reconcile_activated_fresh_execution_launch_events(window_id, &pending);
        }

        let cleanup =
            cleanup_fresh_execution_launch_candidate(&pending, &self.sessions_dir, status);
        match cleanup {
            Ok(true) => {
                if pane == LaunchPaneDisposition::Teardown {
                    if let Some(context) =
                        pending.launch_feedback_context.as_ref().filter(|context| {
                            context
                                .issue_monitor_launch_binding_issue_number()
                                .is_some()
                                && context.issue_monitor_delivery_id.is_some()
                                && !context.issue_monitor_review_dispatch
                                && context.issue_monitor_autonomous_handoff.is_none()
                        })
                    {
                        self.stop_window_runtime_without_session_projection(window_id);
                        let (mut events, committed) = self.issue_monitor_launch_failed_delivery_committed_events_with_retryability(
                            context.issue_monitor_project_root.as_deref().or(Some(&pending.project_root)),
                            context.issue_monitor_launch_binding_issue_number().expect("filtered Monitor owner"),
                            detail,
                            context.issue_monitor_delivery_id.as_deref(),
                            context.issue_monitor_session_mode.unwrap_or(gwt_agent::SessionMode::Normal),
                            gwt_agent::is_transient_launch_failure(detail),
                        );
                        if committed {
                            self.launch_wizard_cache
                                .forget_session(&pending.binding.session_id);
                            self.pending_fresh_execution_launches.remove(window_id);
                            let _ = clear_durable_launch_recovery(
                                &self.sessions_dir,
                                &pending.binding.session_id,
                            );
                            events.extend(
                                self.close_window_after_issue_monitor_finalize_events(window_id),
                            );
                        }
                        return events;
                    }
                }
                self.launch_wizard_cache
                    .forget_session(&pending.binding.session_id);
                let events = match pane {
                    LaunchPaneDisposition::Teardown => {
                        self.stop_window_runtime_without_session_projection(window_id);
                        let mut events = self.status_events(
                            window_id.to_string(),
                            WindowProcessStatus::Error,
                            Some(detail.to_string()),
                        );
                        events.extend(self.close_window_events(window_id));
                        events
                    }
                    // Painting or closing a window this launch does not own
                    // would report someone else's pane as failed.
                    LaunchPaneDisposition::Retain => Vec::new(),
                };
                self.pending_fresh_execution_launches.remove(window_id);
                let _ =
                    clear_durable_launch_recovery(&self.sessions_dir, &pending.binding.session_id);
                events
            }
            Ok(false) => {
                tracing::warn!(
                    session_id = %pending.binding.session_id,
                    "retained aborted fresh-launch pending state after binding mismatch"
                );
                Vec::new()
            }
            Err(error) => {
                if pending_fresh_execution_attempt_status(&pending)
                    == Some(gwt::cli::execution_state::ContinuationAttemptStatus::Activated)
                {
                    return self
                        .reconcile_activated_fresh_execution_launch_events(window_id, &pending);
                }
                tracing::warn!(
                session_id = %pending.binding.session_id,
                error = %error,
                    "retained aborted fresh-launch pending state after cleanup failure"
                );
                Vec::new()
            }
        }
    }

    /// Issue #3475: a fired readiness deadline is a checkpoint, not an expiry.
    /// It extends while the pane shows that the agent is still coming up, and
    /// always within a bounded number of extensions. The `operation_id`
    /// correlation is unchanged, so a timer that fires after its launch already
    /// succeeded (or was superseded) is still a no-op.
    ///
    /// Issue #3482: spending that budget is not a licence to destroy a live
    /// Session. The deadline re-proves session identity and process liveness
    /// before it decides anything, and only a dead pane — or a window another
    /// Session owns now — is rolled back. A pane that is still this launch's own
    /// live pane is handed to the user with its process and prepared candidate
    /// intact, and the deadline stays armed purely to reap it later.
    pub(crate) fn handle_continue_work_ready_timeout(
        &mut self,
        window_id: &str,
        watch: &ContinueWorkReadinessWatch,
    ) -> Vec<OutboundEvent> {
        let operation_id = watch.operation_id.as_str();
        let pending_continue_work_session = self
            .pending_continue_work
            .get(window_id)
            .filter(|pending| pending.operation_id == operation_id)
            .map(|pending| pending.binding.session_id.clone());
        let pending_fresh_execution_session = self
            .pending_fresh_execution_launches
            .get(window_id)
            .filter(|pending| pending.operation_id == operation_id)
            .map(|pending| pending.binding.session_id.clone());
        let is_pending_continue_work = pending_continue_work_session.is_some();
        let Some(expected_session_id) =
            pending_continue_work_session.or(pending_fresh_execution_session)
        else {
            return Vec::new();
        };
        let evidence = self.readiness_pane_evidence(window_id, &expected_session_id);
        let output_bytes = self.observed_window_output_bytes(window_id);
        match continue_work_readiness_decision(watch, evidence, output_bytes) {
            ReadinessDeadlineDecision::Extend(next) => {
                tracing::info!(
                    window_id = %window_id,
                    operation_id = %operation_id,
                    extensions = next.extensions,
                    silent_extensions = next.silent_extensions,
                    "extended authenticated SessionStart readiness deadline"
                );
                self.rearm_continue_work_readiness_deadline(window_id, next);
                Vec::new()
            }
            ReadinessDeadlineDecision::HandOff {
                watch: next,
                detail,
            } => {
                self.rearm_continue_work_readiness_deadline(window_id, next);
                let Some(detail) = detail else {
                    return Vec::new();
                };
                tracing::warn!(
                    window_id = %window_id,
                    operation_id = %operation_id,
                    "handed an unready but live launch pane to the user"
                );
                let detail = self.record_readiness_handoff(window_id, &detail);
                self.readiness_handoff_events(window_id, detail)
            }
            ReadinessDeadlineDecision::Abort { detail, pane } => {
                if is_pending_continue_work {
                    self.continue_work_launch_failed_events_with_pane(window_id, &detail, pane)
                } else {
                    let feedback = self
                        .pending_fresh_execution_launches
                        .get(window_id)
                        .and_then(|pending| pending.launch_feedback_context.clone());
                    match pane {
                        LaunchPaneDisposition::Teardown => self
                            .launch_error_events_with_continue_work(
                                window_id.to_string(),
                                detail,
                                feedback,
                            ),
                        // A foreign window must not travel the generic launch
                        // error path: that one paints and tears down whatever
                        // window it is given.
                        LaunchPaneDisposition::Retain => self
                            .fresh_execution_launch_failed_events_with_pane(
                                window_id, &detail, pane,
                            ),
                    }
                }
            }
        }
    }

    /// Issue #5194 AC-2: a handoff leaves the launch without execution
    /// authority, so it is recorded where the PM looks (`errors.list`) together
    /// with the hook configuration the agent should have discovered.
    fn record_readiness_handoff(&self, window_id: &str, detail: &str) -> String {
        let session = self.active_agent_sessions.get(window_id);
        let owner_root = self
            .pending_fresh_execution_launches
            .get(window_id)
            .map(|pending| (pending.owner, &pending.project_root))
            .or_else(|| {
                self.pending_continue_work
                    .get(window_id)
                    .map(|pending| (pending.owner, &pending.project_root))
            });
        gwt::project_runtime::launch_readiness::record_readiness_handoff(
            window_id,
            detail,
            session,
            owner_root.map(|(owner, root)| (owner, root.as_path())),
        )
    }

    /// Issue #3482: publish the handoff so the pane says why it is still
    /// waiting. The window keeps its runtime state — only the detail changes,
    /// and it is stored so a client that reconnects later still sees it.
    fn readiness_handoff_events(&mut self, window_id: &str, detail: String) -> Vec<OutboundEvent> {
        let Some(context) = self
            .window_lookup
            .get(window_id)
            .and_then(|address| self.project_context(&address.tab_id))
        else {
            return Vec::new();
        };
        self.window_details
            .insert(window_id.to_string(), detail.clone());
        let status = self
            .window_status(window_id)
            .unwrap_or(WindowProcessStatus::Running);
        vec![OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::TerminalStatus {
                id: window_id.to_string(),
                status,
                detail: Some(detail),
                error_code: None,
                retryable: None,
            },
        )]
    }

    /// Resend the original authenticated readiness receipt through the fresh
    /// coordinator. Prepared authority is never adopted or activated by the CLI.
    pub(crate) fn resend_fresh_execution_ready(
        &mut self,
        grant: &crate::embedded_server::AgentCapabilityGrant,
        request: &gwt::AgentExecutionContinuationRequest,
        reply: std::sync::mpsc::Sender<FreshExecutionReadinessResult>,
    ) -> Vec<OutboundEvent> {
        let (result, events) = self.prepare_fresh_execution_ready_resend(grant, request, &reply);
        if let Some(result) = result {
            let _ = reply.send(result);
        }
        events
    }

    fn prepare_fresh_execution_ready_resend(
        &mut self,
        grant: &crate::embedded_server::AgentCapabilityGrant,
        request: &gwt::AgentExecutionContinuationRequest,
        reply: &std::sync::mpsc::Sender<FreshExecutionReadinessResult>,
    ) -> (Option<FreshExecutionReadinessResult>, Vec<OutboundEvent>) {
        let refuse = |reason: &str| {
            (
                Some(Err(gwt::AgentWorkspaceUpdateError::new(
                    gwt::AgentWorkspaceUpdateErrorCode::ExecutionBindingMismatch,
                    reason,
                ))),
                Vec::new(),
            )
        };
        if let Err(error) = request.validate() {
            return (Some(Err(error)), Vec::new());
        }
        let principal = grant.principal();
        let prepared = principal.prepared_execution_binding().is_some();
        let Some(binding) = principal.execution_binding() else {
            return refuse("readiness resend requires an exact bound Host capability");
        };
        let Some(issuer) = self.agent_capability_issuer.clone() else {
            return refuse("Host readiness coordinator is unavailable");
        };
        if !issuer.grant_is_current(grant) {
            return refuse("Prepared Host capability changed before readiness resend");
        }
        let Some((window_id, pending)) = self
            .pending_fresh_execution_launches
            .iter()
            .find(|(_, pending)| {
                pending.binding == *binding
                    && pending.binding.session_id == principal.session_id()
                    && path_matches(&pending.project_root, principal.canonical_project_root())
            })
            .map(|(id, pending)| (id.clone(), pending.clone()))
        else {
            // Ordinary Active continuation retains the existing generic path.
            if !prepared {
                return (Some(Ok(None)), Vec::new());
            }
            return refuse(
                "the matching fresh launch coordinator is no longer pending; run execution.status",
            );
        };
        if prepared && request.readiness_nonce.as_deref() != Some(pending.readiness_nonce.as_str())
        {
            return refuse(
                "execution.continue requires the original authenticated launch readiness nonce",
            );
        }
        let Some(token) = self.agent_capability_tokens.get(&window_id).cloned() else {
            return refuse("Prepared Host capability is missing");
        };
        if !grant.matches_token(&token) {
            return refuse("Prepared Host capability changed before readiness resend");
        }
        let preparation_events = if prepared {
            self.finalize_fresh_execution_launch_session_start(
                &window_id,
                request.readiness_nonce.as_deref(),
            )
        } else {
            Vec::new()
        };
        // Promotion precedes GUI apply. An Active resend in that gap joins
        // the same completion instead of synchronously repairing its Work.
        if let Some(inflight) = self
            .pending_fresh_execution_finalizations
            .get_mut(&window_id)
            .filter(|inflight| inflight.binding == pending.binding)
        {
            inflight
                .readiness_replies
                .push((request.operation_id.clone(), reply.clone()));
            return (None, preparation_events);
        }
        if prepared {
            return (
                Some(Err(fresh_execution_readiness_conflict())),
                preparation_events,
            );
        }
        let events = if pending_fresh_execution_activation_status(&pending) == Some(true) {
            // Readiness was authenticated before activation. Repair an interrupted
            // Work publication through the existing exact-Session coordinator.
            self.reconcile_activated_fresh_execution_launch_events(&window_id, &pending)
        } else {
            return refuse(
                "Active capability has no authenticated activation for the pending fresh launch",
            );
        };
        if self
            .pending_fresh_execution_launches
            .contains_key(&window_id)
            || !issuer.active_token_is_current(&token, binding)
            || !fresh_execution_commit_readback_matches(
                &pending.worktree_path,
                pending.owner,
                &pending.session_identity,
            )
        {
            return (Some(Err(fresh_execution_readiness_conflict())), events);
        }
        (
            Some(
                fresh_execution_readiness_receipt(&pending, request.operation_id.clone()).map(Some),
            ),
            events,
        )
    }

    pub(crate) fn finalize_fresh_execution_launch_session_start(
        &mut self,
        window_id: &str,
        readiness_nonce: Option<&str>,
    ) -> Vec<OutboundEvent> {
        let Some(pending) = self
            .pending_fresh_execution_launches
            .get(window_id)
            .cloned()
        else {
            return Vec::new();
        };
        let Some(context) = self
            .window_lookup
            .get(window_id)
            .and_then(|address| self.project_context(&address.tab_id))
        else {
            return Vec::new();
        };
        let window_generation = self
            .window_lifecycle_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(window_id)
            .copied();
        if self
            .pending_fresh_execution_finalizations
            .get(window_id)
            .is_some_and(|inflight| {
                inflight.binding == pending.binding
                    && inflight.window_generation == window_generation
            })
        {
            return Vec::new();
        }
        let window_generations = self.window_lifecycle_generations.clone();
        let token = self.agent_capability_tokens.get(window_id).cloned();
        let issuer = self.agent_capability_issuer.clone();
        let active_session = self.active_agent_sessions.get(window_id).cloned();
        let live_session_ids = self
            .active_agent_sessions
            .values()
            .map(|session| session.session_id.clone())
            .collect();
        let sessions_dir = self.sessions_dir.clone();
        let issue_link_cache_dir = self.issue_link_cache_dir.clone();
        let proxy = self.proxy.clone().for_project(context);
        let readiness_nonce = readiness_nonce.map(str::to_owned);
        let window = window_id.to_owned();
        self.pending_fresh_execution_finalizations.insert(
            window.clone(),
            PendingFreshExecutionFinalization {
                binding: pending.binding.clone(),
                window_generation,
                readiness_replies: Vec::new(),
            },
        );
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let outcome = gwt::project_runtime::continuation::finalize_fresh_execution_launch(
                &pending,
                active_session.as_ref(),
                token.as_deref(),
                issuer.as_ref(),
                readiness_nonce.as_deref(),
                &sessions_dir,
                &issue_link_cache_dir,
                &live_session_ids,
                || {
                    window_generations
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(&window)
                        .copied()
                        == window_generation
                },
            );
            proxy.send(crate::UserEvent::FreshExecutionFinalized(Box::new(
                FreshExecutionFinalization {
                    window_id: window,
                    pending,
                    token,
                    active_session,
                    window_generation,
                    outcome,
                },
            )));
        }) {
            self.pending_fresh_execution_finalizations.remove(window_id);
            tracing::warn!(%error, "fresh SessionStart preparation could not be scheduled; retained exact candidate");
        }
        Vec::new()
    }

    pub(crate) fn handle_fresh_execution_finalized(
        &mut self,
        completion: FreshExecutionFinalization,
    ) -> Vec<OutboundEvent> {
        let window_id = &completion.window_id;
        if !self
            .pending_fresh_execution_finalizations
            .get(window_id)
            .is_some_and(|inflight| {
                inflight.binding == completion.pending.binding
                    && inflight.window_generation == completion.window_generation
            })
        {
            return Vec::new();
        }
        let inflight = self
            .pending_fresh_execution_finalizations
            .remove(window_id)
            .unwrap();
        let pending = completion.pending.clone();
        let (committed, events) = self.apply_fresh_execution_finalized(completion);
        for (operation_id, reply) in inflight.readiness_replies {
            let result = if committed {
                fresh_execution_readiness_receipt(&pending, operation_id).map(Some)
            } else {
                Err(fresh_execution_readiness_conflict())
            };
            let _ = reply.send(result);
        }
        events
    }

    fn apply_fresh_execution_finalized(
        &mut self,
        completion: FreshExecutionFinalization,
    ) -> (bool, Vec<OutboundEvent>) {
        let window_id = &completion.window_id;
        let Some(pending) = self
            .pending_fresh_execution_launches
            .get(window_id)
            .cloned()
        else {
            return (false, Vec::new());
        };
        let same_window = self
            .window_lifecycle_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(window_id)
            .copied()
            == completion.window_generation;
        let same_session = self
            .active_agent_sessions
            .get(window_id)
            .is_some_and(|session| {
                session.session_id == pending.binding.session_id
                    && completion.active_session.as_ref().is_some_and(|expected| {
                        session.worktree_path == expected.worktree_path
                            && session.agent_id == expected.agent_id
                            && session.branch_name == expected.branch_name
                            && session.agent_project_root == expected.agent_project_root
                            && session.tab_id == expected.tab_id
                    })
            });
        if !same_window
            || !same_session
            || pending.operation_id != completion.pending.operation_id
            || pending.binding != completion.pending.binding
            || pending.session_identity != completion.pending.session_identity
            || self.agent_capability_tokens.get(window_id) != completion.token.as_ref()
        {
            return (false, Vec::new());
        }
        match completion.outcome {
            FreshExecutionFinalizationOutcome::Committed => {
                let current = completion
                    .token
                    .as_ref()
                    .zip(self.agent_capability_issuer.as_ref())
                    .is_some_and(|(token, issuer)| {
                        issuer.active_token_is_current(token, &pending.binding)
                    });
                if current {
                    let events =
                        self.apply_completed_fresh_execution_launch_events(window_id, &pending);
                    (
                        !self
                            .pending_fresh_execution_launches
                            .contains_key(window_id),
                        events,
                    )
                } else {
                    (false, Vec::new())
                }
            }
            FreshExecutionFinalizationOutcome::RolledBack(detail) => {
                if pending
                    .launch_feedback_context
                    .as_ref()
                    .is_some_and(|context| {
                        context
                            .issue_monitor_launch_binding_issue_number()
                            .is_some()
                            && context.issue_monitor_delivery_id.is_some()
                            && context.issue_monitor_autonomous_handoff.is_none()
                    })
                {
                    return (
                        false,
                        self.fresh_execution_launch_failed_events(window_id, &detail),
                    );
                }
                self.launch_wizard_cache
                    .forget_session(&pending.binding.session_id);
                // The worker already removed this exact candidate. Let the
                // detached close own PTY teardown without rereading or
                // terminalizing the deleted Session or publishing Work Pause.
                self.active_agent_sessions.remove(window_id);
                let mut events =
                    self.status_events(window_id.clone(), WindowProcessStatus::Error, Some(detail));
                events.extend(self.close_window_events(window_id));
                self.pending_fresh_execution_launches.remove(window_id);
                (false, events)
            }
            FreshExecutionFinalizationOutcome::Retained => (false, Vec::new()),
        }
    }

    pub(crate) fn finalize_continue_work_session_start(
        &mut self,
        window_id: &str,
        readiness_nonce: Option<&str>,
    ) -> Vec<OutboundEvent> {
        use gwt::project_runtime::continuation::ContinueWorkFinalizationOutcome;
        let Some(context) = self
            .window_lookup
            .get(window_id)
            .and_then(|address| self.project_context(&address.tab_id))
        else {
            return Vec::new();
        };
        let Some(pending) = self.pending_continue_work.get(window_id).cloned() else {
            return Vec::new();
        };
        let active_session = self.active_agent_sessions.get(window_id).cloned();
        let token = self.agent_capability_tokens.get(window_id).cloned();
        let issuer = self.agent_capability_issuer.clone();
        let live_session_ids = self
            .active_agent_sessions
            .values()
            .map(|session| session.session_id.clone())
            .collect();
        let window_generation = self
            .window_lifecycle_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(window_id)
            .copied();
        let outcome = gwt::project_runtime::continuation::finalize_continue_work_launch(
            &pending,
            active_session.as_ref(),
            token.as_deref(),
            issuer.as_ref(),
            readiness_nonce,
            &self.sessions_dir,
            &live_session_ids,
            self.window_status(window_id).is_some_and(|status| {
                !matches!(
                    status,
                    WindowProcessStatus::Stopped | WindowProcessStatus::Error
                )
            }),
            || {
                self.window_lifecycle_generations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(window_id)
                    .copied()
                    == window_generation
            },
        );
        match outcome {
            ContinueWorkFinalizationOutcome::Committed => {}
            ContinueWorkFinalizationOutcome::RolledBack { detail } => {
                return self.finish_continue_work_launch_failure(
                    window_id,
                    &detail.into(),
                    &context,
                    &pending,
                    LaunchPaneDisposition::Teardown,
                    false,
                );
            }
            ContinueWorkFinalizationOutcome::Retained {
                failure: Some(failure),
            } => {
                return self.continue_work_pending_uncached_failure_events(&pending, failure);
            }
            ContinueWorkFinalizationOutcome::Retained { failure: None } => return Vec::new(),
        }

        self.pending_continue_work.remove(window_id);
        // Issue #3482: see `completed_fresh_execution_launch_events` — a late
        // SessionStart must retire the readiness handoff diagnostic.
        self.window_details.remove(window_id);
        self.cache_continue_work_outcome(
            &context,
            pending.operation_id.clone(),
            CachedContinueWorkOutcome {
                work_id: pending.work_id.clone(),
                outcome: pending.outcome,
                message: None,
                error_code: None,
                retryable: false,
            },
        );
        let mut events =
            self.continue_work_pending_outcome_events(&pending, pending.outcome, None, None, false);
        events.push(self.workspace_state_broadcast(&context));
        if let Some(projection) = self.active_work_projection_broadcast_for_tab(&context.tab_id) {
            events.push(projection);
        }
        events
    }
}

impl AppRuntime {
    fn continue_work_pane_refs<'a>(
        &'a self,
        context: &super::ProjectContext,
    ) -> Vec<gwt::project_runtime::continuation::ContinueWorkPane<'a>> {
        self.active_agent_sessions
            .iter()
            .filter(|(_, active)| active.tab_id == context.tab_id)
            .map(|(id, active)| {
                let live = self.window_lookup.contains_key(id)
                    && self.window_status(id).is_some_and(|status| {
                        !matches!(
                            status,
                            WindowProcessStatus::Stopped | WindowProcessStatus::Error
                        )
                    });
                gwt::project_runtime::continuation::ContinueWorkPane {
                    id,
                    active,
                    token: self.agent_capability_tokens.get(id).map(String::as_str),
                    live,
                }
            })
            .collect()
    }

    #[cfg(test)]
    fn active_profile_grok_home_for_continuation(
        &self,
        source_session: &gwt_agent::Session,
        launch_cwd: &Path,
    ) -> Option<PathBuf> {
        let profile = self.profile_config_path().ok()?;
        gwt::project_runtime::continuation::active_profile_grok_home_for_continuation(
            &profile, source_session, launch_cwd,
        )
    }

    pub(crate) fn continue_work_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
        operation_id: String,
        work_id: String,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) { return Vec::new(); }
        self.queue_project_owner_continue(context, client_id, operation_id, work_id)
    }

    fn reconcile_activated_pending_continue_work(
        &mut self,
        window_id: &str,
        pending: &PendingContinueWork,
    ) -> Option<Vec<OutboundEvent>> {
        use gwt::project_runtime::continuation::{ContinueWorkInput, ContinueWorkView};
        let context = self.project_context_for_root(&pending.project_root)?;
        let panes = self.continue_work_pane_refs(&context);
        let empty = HashMap::new();
        let action = gwt::project_runtime::continuation::reconcile_activated_pending_continue_work(
            ContinueWorkInput {
                project_root: &pending.project_root,
                sessions_dir: &self.sessions_dir,
                profile_config_path: None,
                is_git: true,
                migration_pending: false,
                client_id: &pending.client_id,
                operation_id: &pending.operation_id,
                work_id: &pending.work_id,
            },
            ContinueWorkView {
                panes: &panes,
                pending: &[],
                outcomes: &empty,
                issuer: self.agent_capability_issuer.as_ref(),
            },
            window_id,
            pending,
        )?;
        Some(self.apply_continue_work_action(
            &context,
            &pending.client_id,
            pending.operation_id.clone(),
            pending.work_id.clone(),
            action,
        ))
    }

    fn apply_continue_work_action(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
        operation_id: String,
        work_id: String,
        action: gwt::project_runtime::continuation::ContinueWorkAction,
    ) -> Vec<OutboundEvent> {
        use gwt::project_runtime::continuation::ContinueWorkAction;
        match action {
            ContinueWorkAction::Failure { failure, cacheable } => {
                if cacheable {
                    self.continue_work_failure_events(
                        context,
                        client_id,
                        operation_id,
                        work_id,
                        failure,
                    )
                } else {
                    self.continue_work_uncached_failure_events(
                        client_id,
                        operation_id,
                        work_id,
                        failure,
                    )
                }
            }
            ContinueWorkAction::Pending { window_id } => {
                if let Some(state) = self.project_state_mut(context) {
                    state
                        .continue_work_waiters
                        .entry(operation_id)
                        .or_default()
                        .insert(client_id.to_string());
                }
                self.focus_existing_live_work_agent_events(&window_id)
            }
            ContinueWorkAction::FocusExisting { window_id, outcome } => {
                let mut events = self.focus_existing_live_work_agent_events(&window_id);
                self.cache_continue_work_outcome(context, operation_id.clone(), outcome.clone());
                events.push(continue_work_outcome(
                    client_id,
                    operation_id,
                    outcome.work_id,
                    outcome.outcome,
                    outcome.message,
                    outcome.error_code,
                    outcome.retryable,
                ));
                events
            }
            ContinueWorkAction::Replay {
                outcome,
                focus,
                completed_window,
                clear_operation,
                refresh_projection,
            } => {
                if let Some(id) = completed_window {
                    self.pending_continue_work.remove(&id);
                    self.window_details.remove(&id);
                }
                let mut events = focus
                    .as_deref()
                    .map(|id| self.focus_existing_live_work_agent_events(id))
                    .unwrap_or_default();
                if clear_operation || refresh_projection {
                    self.cache_continue_work_outcome(
                        context,
                        operation_id.clone(),
                        outcome.clone(),
                    );
                }
                if clear_operation {
                    self.pending_continue_work.retain(|_, pending| {
                        pending.operation_id != operation_id
                            || pending.project_root != context.project_root
                    });
                }
                events.extend(self.continue_work_correlated_outcome_events(
                    context,
                    client_id,
                    operation_id,
                    outcome,
                ));
                if refresh_projection {
                    events.push(self.workspace_state_broadcast(context));
                    if let Some(projection) =
                        self.active_work_projection_broadcast_for_tab(&context.tab_id)
                    {
                        events.push(projection);
                    }
                }
                events
            }
            ContinueWorkAction::PreparedLaunch { config, pending } => {
                let dispatch_pending = pending.clone();
                match self.spawn_continue_work_window(
                    &context.tab_id,
                    config,
                    pending.resume_context.clone(),
                    pending,
                ) {
                    Ok(events) => events,
                    Err(error) => {
                        let failed =
                            gwt::project_runtime::continuation::continue_work_dispatch_failed(
                                &dispatch_pending,
                                error,
                            );
                        self.apply_continue_work_action(
                            context,
                            client_id,
                            operation_id,
                            work_id,
                            failed,
                        )
                    }
                }
            }
        }
    }
}
