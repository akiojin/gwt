use gwt_core::timestamp::UtcTimestamp;

use std::path::{Path, PathBuf};

use gwt_core::error::GwtError;
use gwt_core::paths::{
    gwt_projects_dir, gwt_workspace_projection_path_for_repo_path,
    gwt_workspace_work_items_path_for_repo_path,
};
use gwt_core::workspace_projection::{
    apply_prune_plan, classify_workspace_projections, load_or_default_workspace_projection,
    load_or_synthesize_workspace_work_items, load_workspace_projection_from_path,
    load_workspace_work_items_from_path, transact_workspace_state,
    transact_workspace_state_for_work_event_root_with_preflight, ClassifiedProjection, PruneAction,
    PruneSkipReason, TrackedWorkEventPolicy, WorkEvent, WorkEventKind, WorkItem,
    WorkItemsProjection, WorkspaceAgentSummary, WorkspaceExecutionContainerRef,
    WorkspaceProjection, WorkspaceProjectionUpdate, WorkspaceRetentionConfig, WorkspaceStartUpdate,
    WorkspaceStatusCategory,
};
use gwt_github::{ApiError, SpecOpsError};

use crate::cli::execution_state::{ExecutionOwnerKey, ExecutionOwnerKind};
use crate::cli::{CliEnv, CliParseError};

/// SPEC-2359 command model for `workspace.*` JSON operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceCommand {
    /// Recover an observed Done event under the same active primary identity.
    Reopen {
        reason: String,
        observed_done_event_id: String,
    },
    RepairCloseProof {
        reason: String,
    },
    /// Preserve divergent untracked legacy tombstones before merging a fetched ref.
    EventsReconcile {
        reference: String,
        dry_run: bool,
    },
    /// Ask the authenticated Host to close one eligible Work record.
    Close {
        work_id: String,
        close_kind: String,
    },
    /// Read the outcome of one update without contacting or mutating the Host.
    Receipt {
        operation_id: String,
    },
    /// `workspace.update` — update Workspace current projection and journal.
    Update {
        title: Option<String>,
        status: Option<String>,
        status_text: Option<String>,
        summary: Option<String>,
        progress_summary: Option<String>,
        next_action: Option<String>,
        owner: Option<String>,
        agent_session: Option<String>,
        current_focus: Option<String>,
        title_summary: Option<String>,
    },
    /// `workspace.candidates` — list join candidates.
    Candidates {
        agent_session: String,
    },
    /// `workspace.join`.
    Join {
        agent_session: String,
        workspace_id: String,
        current_focus: Option<String>,
        title_summary: Option<String>,
    },
    /// `workspace.create`.
    Create {
        agent_session: String,
        title_summary: String,
        current_focus: Option<String>,
        spec: Option<u64>,
        issue: Option<u64>,
        split_from: Option<String>,
        boundary: Option<String>,
    },
    /// `workspace.ensure`.
    Ensure {
        agent_session: String,
        title_summary: String,
        current_focus: Option<String>,
        spec: Option<u64>,
        issue: Option<u64>,
        topic: Option<String>,
        boundary: Option<String>,
    },
    /// SPEC-2359 US-41: `workspace.projection_list` —
    /// list saved Workspace projections under `~/.gwt/projects/*/workspace/`
    /// classified by [`gwt_core::workspace_projection::workspace_projection_stale_reason`].
    ProjectionList {
        stale: bool,
        all: bool,
    },
    /// SPEC-2359 US-41: `workspace.projection_prune` —
    /// archive / delete stale Workspace projections (FR-153, FR-154).
    ProjectionPrune {
        dry_run: bool,
        ids: Vec<String>,
    },
    /// Diagnose the shared host endpoint catalog without resolving stale roots.
    ProjectScan,
    /// Quarantine abandoned machine-local project stores; dry-run by default.
    /// `ids` picks some of the listed stores; empty means all of them.
    ProjectPrune {
        dry_run: bool,
        manifest_hash: Option<String>,
        ids: Vec<String>,
    },
    /// Issue #3466 / #3524 (folded into #3606): `workspace.store_consolidate` —
    /// fold project stores that a pre-#3466 build split apart back into the
    /// repository's canonical store.
    ///
    /// The dry run reports the plan and issues its `manifest_hash`; applying
    /// requires that hash back *and* the recorded dry run that issued it, so a
    /// store nobody reviewed can never be moved. `project_root` names the
    /// project explicitly; authority still comes from the ambient Session.
    StoreConsolidate {
        project_root: Option<PathBuf>,
        dry_run: bool,
        manifest_hash: Option<String>,
    },
    /// Issue #3448: settle incomplete Works whose owner Issue is already
    /// closed, and discard orphaned worktree-scan placeholders. `dry_run`
    /// reports the plan without emitting close events. `project_root` targets
    /// a project other than the current one (the GUI opens the layout root,
    /// which resolves to a different store than a linked worktree — #3466).
    WorkPrune {
        dry_run: bool,
        ids: Vec<String>,
        project_root: Option<String>,
    },
    /// Refold one existing Work's portable container aliases from its durable
    /// sources. This never creates lifecycle events or changes ownership.
    WorkRepair {
        work_id: String,
        dry_run: bool,
    },
}

pub fn parse(args: &[String]) -> Result<WorkspaceCommand, CliParseError> {
    let (head, rest) = args.split_first().ok_or(CliParseError::Usage)?;
    match head.as_str() {
        "receipt" if rest.len() == 2 && rest[0] == "--operation-id" => {
            Ok(WorkspaceCommand::Receipt {
                operation_id: rest[1].clone(),
            })
        }
        "update" => parse_update(rest),
        "repair-close-proof" if rest.len() == 2 && rest[0] == "--reason" => {
            let reason = parse_required_value(rest, 0, "reason")?;
            if reason.trim().is_empty() {
                return Err(CliParseError::MissingFlag("reason"));
            }
            Ok(WorkspaceCommand::RepairCloseProof { reason })
        }
        "reopen" => {
            let mut reason = None;
            let mut observed_done_event_id = None;
            let mut i = 0;
            while i < rest.len() {
                let slot = match rest[i].as_str() {
                    "--reason" => &mut reason,
                    "--observed-done-event-id" => &mut observed_done_event_id,
                    other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
                };
                *slot = Some(parse_required_value(rest, i, "reopen value")?);
                i += 2;
            }
            Ok(WorkspaceCommand::Reopen {
                reason: reason
                    .filter(|v: &String| !v.trim().is_empty())
                    .ok_or(CliParseError::MissingFlag("reason"))?,
                observed_done_event_id: observed_done_event_id
                    .filter(|v: &String| !v.trim().is_empty())
                    .ok_or(CliParseError::MissingFlag("observed_done_event_id"))?,
            })
        }
        "candidates" => parse_candidates(rest),
        "join" => parse_join(rest),
        "create" => parse_create(rest),
        "ensure" => parse_ensure(rest),
        "projection-list" => parse_projection_list(rest),
        "projection-prune" => parse_projection_prune(rest),
        other => Err(CliParseError::UnknownSubcommand(other.to_string())),
    }
}

fn parse_projection_list(args: &[String]) -> Result<WorkspaceCommand, CliParseError> {
    let mut stale = false;
    let mut all = false;
    for arg in args {
        match arg.as_str() {
            "--stale" => stale = true,
            "--all" => all = true,
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
    }
    Ok(WorkspaceCommand::ProjectionList { stale, all })
}

fn parse_projection_prune(args: &[String]) -> Result<WorkspaceCommand, CliParseError> {
    let mut dry_run = false;
    let mut ids: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            "--id" => {
                let value = parse_required_value(args, i, "--id")?;
                ids.push(value);
                i += 2;
            }
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
    }
    Ok(WorkspaceCommand::ProjectionPrune { dry_run, ids })
}

fn parse_required_value(
    args: &[String],
    index: usize,
    flag: &'static str,
) -> Result<String, CliParseError> {
    args.get(index + 1)
        .cloned()
        .ok_or(CliParseError::MissingFlag(flag))
}

fn parse_update(args: &[String]) -> Result<WorkspaceCommand, CliParseError> {
    let mut title = None;
    let mut status = None;
    let mut status_text = None;
    let mut summary = None;
    let mut progress_summary = None;
    let mut next_action = None;
    let mut owner = None;
    let mut agent_session = None;
    let mut current_focus = None;
    let mut title_summary = None;
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1).ok_or(CliParseError::Usage)?.clone();
        match args[i].as_str() {
            "--title" => title = Some(value),
            "--status" => status = Some(value),
            "--status-text" => status_text = Some(value),
            "--summary" => summary = Some(value),
            "--progress-summary" => progress_summary = Some(value),
            "--next-action" => next_action = Some(value),
            "--owner" => owner = Some(value),
            "--agent-session" => agent_session = Some(value),
            "--current-focus" => current_focus = Some(value),
            "--title-summary" => title_summary = Some(value),
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
        i += 2;
    }
    if agent_session.is_none() && (current_focus.is_some() || title_summary.is_some()) {
        return Err(CliParseError::MissingFlag("--agent-session"));
    }
    if let Some(value) = title_summary.as_deref() {
        super::validate_title_summary_work_name("--title-summary", value)?;
    }
    Ok(WorkspaceCommand::Update {
        title,
        status,
        status_text,
        summary,
        progress_summary,
        next_action,
        owner,
        agent_session,
        current_focus,
        title_summary,
    })
}

fn parse_candidates(args: &[String]) -> Result<WorkspaceCommand, CliParseError> {
    let mut agent_session = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--agent-session" => {
                agent_session = Some(parse_required_value(args, i, "--agent-session")?)
            }
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
        i += 2;
    }
    Ok(WorkspaceCommand::Candidates {
        agent_session: agent_session.ok_or(CliParseError::MissingFlag("--agent-session"))?,
    })
}

fn parse_join(args: &[String]) -> Result<WorkspaceCommand, CliParseError> {
    let mut agent_session = None;
    let mut workspace_id = None;
    let mut current_focus = None;
    let mut title_summary = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--agent-session" => {
                agent_session = Some(parse_required_value(args, i, "--agent-session")?)
            }
            "--workspace" | "--workspace-id" => {
                workspace_id = Some(parse_required_value(args, i, "--workspace")?)
            }
            "--current-focus" => {
                current_focus = Some(parse_required_value(args, i, "--current-focus")?)
            }
            "--title-summary" => {
                title_summary = Some(parse_required_value(args, i, "--title-summary")?)
            }
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
        i += 2;
    }
    if let Some(value) = title_summary.as_deref() {
        super::validate_title_summary_work_name("--title-summary", value)?;
    }
    Ok(WorkspaceCommand::Join {
        agent_session: agent_session.ok_or(CliParseError::MissingFlag("--agent-session"))?,
        workspace_id: workspace_id.ok_or(CliParseError::MissingFlag("--workspace"))?,
        current_focus,
        title_summary,
    })
}

fn parse_create(args: &[String]) -> Result<WorkspaceCommand, CliParseError> {
    let mut agent_session = None;
    let mut title_summary = None;
    let mut current_focus = None;
    let mut spec = None;
    let mut issue = None;
    let mut split_from = None;
    let mut boundary = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--agent-session" => {
                agent_session = Some(parse_required_value(args, i, "--agent-session")?)
            }
            "--title-summary" => {
                title_summary = Some(parse_required_value(args, i, "--title-summary")?)
            }
            "--current-focus" => {
                current_focus = Some(parse_required_value(args, i, "--current-focus")?)
            }
            "--spec" => {
                spec = Some(
                    parse_required_value(args, i, "--spec")?
                        .parse::<u64>()
                        .map_err(|_| CliParseError::Usage)?,
                );
            }
            "--issue" => {
                issue = Some(
                    parse_required_value(args, i, "--issue")?
                        .parse::<u64>()
                        .map_err(|_| CliParseError::Usage)?,
                );
            }
            "--split-from" => split_from = Some(parse_required_value(args, i, "--split-from")?),
            "--boundary" => boundary = Some(parse_required_value(args, i, "--boundary")?),
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
        i += 2;
    }
    let title_summary = title_summary.ok_or(CliParseError::MissingFlag("--title-summary"))?;
    super::validate_title_summary_work_name("--title-summary", &title_summary)?;
    Ok(WorkspaceCommand::Create {
        agent_session: agent_session.ok_or(CliParseError::MissingFlag("--agent-session"))?,
        title_summary,
        current_focus,
        spec,
        issue,
        split_from,
        boundary,
    })
}

fn parse_ensure(args: &[String]) -> Result<WorkspaceCommand, CliParseError> {
    let mut agent_session = None;
    let mut title_summary = None;
    let mut current_focus = None;
    let mut spec = None;
    let mut issue = None;
    let mut topic = None;
    let mut boundary = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--agent-session" => {
                agent_session = Some(parse_required_value(args, i, "--agent-session")?)
            }
            "--title-summary" => {
                title_summary = Some(parse_required_value(args, i, "--title-summary")?)
            }
            "--current-focus" => {
                current_focus = Some(parse_required_value(args, i, "--current-focus")?)
            }
            "--spec" => {
                spec = Some(
                    parse_required_value(args, i, "--spec")?
                        .parse::<u64>()
                        .map_err(|_| CliParseError::Usage)?,
                );
            }
            "--issue" => {
                issue = Some(
                    parse_required_value(args, i, "--issue")?
                        .parse::<u64>()
                        .map_err(|_| CliParseError::Usage)?,
                );
            }
            "--topic" => topic = Some(parse_required_value(args, i, "--topic")?),
            "--boundary" => boundary = Some(parse_required_value(args, i, "--boundary")?),
            other => return Err(CliParseError::UnknownSubcommand(other.to_string())),
        }
        i += 2;
    }
    let title_summary = title_summary.ok_or(CliParseError::MissingFlag("--title-summary"))?;
    super::validate_title_summary_work_name("--title-summary", &title_summary)?;
    Ok(WorkspaceCommand::Ensure {
        agent_session: agent_session.ok_or(CliParseError::MissingFlag("--agent-session"))?,
        title_summary,
        current_focus,
        spec,
        issue,
        topic,
        boundary,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkspaceEnsureInput {
    pub agent_session: String,
    pub title_summary: String,
    pub current_focus: Option<String>,
    pub spec: Option<u64>,
    pub issue: Option<u64>,
    pub topic: Option<String>,
    pub boundary: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkspaceEnsureDisposition {
    AlreadyAssigned,
    Joined,
    Created,
}

impl WorkspaceEnsureDisposition {
    fn as_str(self) -> &'static str {
        match self {
            WorkspaceEnsureDisposition::AlreadyAssigned => "already-assigned",
            WorkspaceEnsureDisposition::Joined => "joined",
            WorkspaceEnsureDisposition::Created => "created",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkspaceEnsureResult {
    pub workspace_id: String,
    pub disposition: WorkspaceEnsureDisposition,
}

struct WorkspaceUpdateBridgeAuthority {
    identity: gwt_agent::SessionExecutionIdentity,
    project_state_root: std::path::PathBuf,
    work_id: String,
    owner: Option<String>,
    known_journal_entry_ids: Option<Vec<String>>,
    known_work_event_ids: Vec<String>,
    runtime_target: gwt_agent::LaunchRuntimeTarget,
    docker_runtime_binding: Option<gwt_agent::DockerRuntimeBinding>,
    local_continuation_eligible: bool,
}

enum WorkspaceUpdateBridgeAuthoritySnapshot {
    Exact(Box<WorkspaceUpdateBridgeAuthority>),
    NeedsEnsure,
    Unavailable,
}

fn snapshot_workspace_update_bridge_authority(
    repo_path: &std::path::Path,
    session_id: &str,
) -> WorkspaceUpdateBridgeAuthoritySnapshot {
    let recovery = match crate::agent_project_state::validated_workspace_recovery_session(
        repo_path, session_id,
    ) {
        Ok(Some(recovery)) => recovery,
        Ok(None) | Err(_) => return WorkspaceUpdateBridgeAuthoritySnapshot::Unavailable,
    };
    let (recovery, policy, host_recovery) = match recovery {
        crate::agent_project_state::ValidatedWorkspaceEnsureSession::Host(recovery) => {
            (recovery, WorkspaceEnsurePolicy::HostMayBootstrap, true)
        }
        crate::agent_project_state::ValidatedWorkspaceEnsureSession::Docker(recovery) => {
            (recovery, WorkspaceEnsurePolicy::DockerExistingOnly, false)
        }
    };
    let projection = load_workspace_projection_from_path(
        &gwt_workspace_projection_path_for_repo_path(&recovery.project_state_root),
    )
    .ok()
    .flatten();
    let work_items = load_workspace_work_items_from_path(
        &gwt_workspace_work_items_path_for_repo_path(&recovery.project_state_root),
    )
    .ok()
    .flatten();
    let (Some(projection), Some(work_items)) = (projection, work_items) else {
        return WorkspaceUpdateBridgeAuthoritySnapshot::NeedsEnsure;
    };
    let expected_owner = match resolve_workspace_ensure_owner(Some(&recovery.session), None, None) {
        Ok(owner) => owner,
        Err(_) => return WorkspaceUpdateBridgeAuthoritySnapshot::NeedsEnsure,
    };
    let input = WorkspaceEnsureInput {
        agent_session: session_id.to_string(),
        title_summary: String::new(),
        current_focus: None,
        spec: None,
        issue: None,
        topic: None,
        boundary: None,
    };
    let authority = validate_workspace_ensure_recovery_state(
        &recovery,
        &input,
        expected_owner.as_deref(),
        policy,
        &projection,
        &work_items,
    );
    let Ok(WorkspaceEnsureAuthorityState::ExactExisting {
        canonical_id: work_id,
        canonicalize_work_agent_id,
        canonicalize_work_owner,
        materialize_worktree_anchor,
    }) = authority
    else {
        return WorkspaceUpdateBridgeAuthoritySnapshot::NeedsEnsure;
    };
    if canonicalize_work_agent_id
        || canonicalize_work_owner
        || materialize_worktree_anchor
        || !projection
            .latest_agent_for_session(session_id)
            .is_some_and(|agent| {
                agent.is_assigned()
                    && agent.workspace_id.as_deref() == Some(work_id.as_str())
                    && agent.agent_id == recovery.session.agent_id.command()
            })
    {
        return WorkspaceUpdateBridgeAuthoritySnapshot::NeedsEnsure;
    }
    let known_journal_entry_ids =
        match gwt_core::workspace_projection::load_recent_workspace_journal_entries(
            &recovery.project_state_root,
            usize::MAX,
        ) {
            Ok(entries) => Some(entries.into_iter().map(|entry| entry.id).collect()),
            Err(_) => None,
        };
    let known_work_event_ids = work_items
        .work_items
        .iter()
        .find(|item| item.id == work_id)
        .map(|item| item.events.iter().map(|event| event.id.clone()).collect())
        .unwrap_or_default();
    let identity = match gwt_agent::SessionExecutionIdentity::from_session(&recovery.session) {
        Ok(Some(identity)) => identity,
        Ok(None) | Err(_) => return WorkspaceUpdateBridgeAuthoritySnapshot::NeedsEnsure,
    };
    let runtime_target = recovery.session.runtime_target;
    let docker_runtime_binding = recovery.session.docker_runtime_binding.clone();
    let local_continuation_eligible = host_recovery
        && runtime_target == gwt_agent::LaunchRuntimeTarget::Host
        && docker_runtime_binding.is_none();
    WorkspaceUpdateBridgeAuthoritySnapshot::Exact(Box::new(WorkspaceUpdateBridgeAuthority {
        identity,
        project_state_root: recovery.project_state_root,
        work_id,
        owner: expected_owner,
        known_journal_entry_ids,
        known_work_event_ids,
        runtime_target,
        docker_runtime_binding,
        local_continuation_eligible,
    }))
}

fn validate_workspace_update_bridge_receipt(
    session_id: &str,
    authority: &WorkspaceUpdateBridgeAuthority,
    request: &crate::AgentWorkspaceUpdateRequest,
    receipt: &crate::AgentWorkspaceUpdateReceipt,
) -> Result<(), String> {
    if receipt.work_id != authority.work_id {
        return Err(
            "[receipt_mismatch] Host workspace bridge returned a receipt for a different Work; no local fallback was attempted"
                .to_string(),
        );
    }
    if authority
        .known_journal_entry_ids
        .as_ref()
        .is_some_and(|ids| ids.iter().any(|id| id == &receipt.journal_entry_id))
    {
        return Err(
            "[receipt_mismatch] Host workspace bridge returned stale journal receipt evidence; no local fallback was attempted"
                .to_string(),
        );
    }
    if let Some(known_journal_entry_ids) = authority.known_journal_entry_ids.as_ref() {
        if let Ok(entries) = gwt_core::workspace_projection::load_recent_workspace_journal_entries(
            &authority.project_state_root,
            usize::MAX,
        ) {
            let receipt_entries = entries
                .iter()
                .filter(|entry| entry.id == receipt.journal_entry_id)
                .collect::<Vec<_>>();
            match receipt_entries.as_slice() {
                [entry]
                    if !known_journal_entry_ids
                        .iter()
                        .any(|id| id == &entry.id)
                        && workspace_journal_entry_matches_update(
                            session_id, authority, request, entry,
                        ) =>
                {
                    return Ok(());
                }
                [] => {}
                _ => {
                    return Err(
                        "[receipt_mismatch] Host workspace bridge receipt journal does not match the authenticated update; no local fallback was attempted"
                            .to_string(),
                    )
                }
            }
        }
    }
    validate_workspace_update_work_event_readback(
        session_id,
        authority,
        request,
        &receipt.journal_entry_id,
    )
}

fn workspace_journal_entry_matches_update(
    session_id: &str,
    authority: &WorkspaceUpdateBridgeAuthority,
    request: &crate::AgentWorkspaceUpdateRequest,
    entry: &gwt_core::workspace_projection::WorkspaceJournalEntry,
) -> bool {
    let canonical_entry_root = dunce::canonicalize(&entry.project_root).ok();
    let intent = &request.intent;
    canonical_entry_root.as_deref() == Some(authority.project_state_root.as_path())
        && entry.agent_session_id.as_deref() == Some(session_id)
        && entry.owner == authority.owner
        && entry.title == intent.title
        && entry.status_category == intent.status_category
        && entry.status_text == intent.status_text
        && entry.next_action == intent.next_action
        && entry.summary == intent.summary
        && entry.progress_summary == intent.progress_summary
        && entry.agent_current_focus == intent.current_focus
        && entry.agent_title_summary == intent.title_summary
}

fn validate_workspace_update_work_event_readback(
    session_id: &str,
    authority: &WorkspaceUpdateBridgeAuthority,
    request: &crate::AgentWorkspaceUpdateRequest,
    receipt_evidence_id: &str,
) -> Result<(), String> {
    let work_items = load_workspace_work_items_from_path(
        &gwt_workspace_work_items_path_for_repo_path(&authority.project_state_root),
    )
    .map_err(|_| {
        "[receipt_mismatch] Host workspace bridge Work event evidence could not be read; no local fallback was attempted"
            .to_string()
    })?
    .ok_or_else(|| {
        "[receipt_mismatch] Host workspace bridge Work event evidence is missing; no local fallback was attempted"
            .to_string()
    })?;
    let matching_works = work_items
        .work_items
        .iter()
        .filter(|item| item.id == authority.work_id)
        .collect::<Vec<_>>();
    let [work] = matching_works.as_slice() else {
        return Err(
            "[receipt_mismatch] Host workspace bridge Work event evidence is ambiguous; no local fallback was attempted"
                .to_string(),
        );
    };
    let expected_kind = match request.intent.status_category {
        Some(WorkspaceStatusCategory::Done) => WorkEventKind::Done,
        Some(WorkspaceStatusCategory::Blocked) => WorkEventKind::Blocked,
        _ => WorkEventKind::Update,
    };
    let expected_title = request
        .intent
        .title
        .as_ref()
        .or(request.intent.title_summary.as_ref());
    let expected_summary = request
        .intent
        .summary
        .as_ref()
        .or(request.intent.status_text.as_ref());
    let matching_new_events = work
        .events
        .iter()
        .filter(|event| {
            event.id == receipt_evidence_id
                && !authority
                    .known_work_event_ids
                    .iter()
                    .any(|id| id == &event.id)
                && event.kind == expected_kind
                && event.work_item_id == authority.work_id
                && event.agent_session_id.as_deref() == Some(session_id)
                && event.owner == authority.owner
                && event.title.as_ref() == expected_title
                && event.intent == request.intent.current_focus
                && event.summary.as_ref() == expected_summary
                && event.progress_summary == request.intent.progress_summary
                && event.status_category == request.intent.status_category
                && event.next_action == request.intent.next_action
        })
        .count();
    if matching_new_events != 1 {
        return Err(
            "[receipt_mismatch] Host workspace bridge receipt did not identify one exact new Work event; no local fallback was attempted"
                .to_string(),
        );
    }
    Ok(())
}

fn continue_workspace_update_after_typed_ensure_required(
    session_id: &str,
    authority: WorkspaceUpdateBridgeAuthority,
    request: crate::AgentWorkspaceUpdateRequest,
) -> Result<crate::AgentWorkspaceUpdateReceipt, String> {
    if !authority.local_continuation_eligible {
        return Err(
            "typed workspace.ensure compatibility continuation is available only for an exact Host Session authority"
                .to_string(),
        );
    }
    let binding = authority.identity.execution_binding.clone();
    let work_id = authority.work_id.clone();
    let project_state_root = authority.project_state_root.clone();
    let work_event_root = authority.identity.worktree_path.clone();
    let expected_runtime_target = authority.runtime_target;
    let expected_docker_runtime_binding = authority.docker_runtime_binding.clone();
    let terminal_update = request.intent.status_category == Some(WorkspaceStatusCategory::Done);
    let session_path = gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml"));
    let result = crate::cli::execution_state::with_current_active_session_execution_identity_global_lease(
        &gwt_core::paths::gwt_sessions_dir(),
        &authority.identity,
        |settlement_trusted_dir| -> Result<crate::AgentWorkspaceUpdateReceipt, String> {
            let current = gwt_agent::Session::load(&session_path).map_err(|_| {
                "typed workspace.ensure compatibility continuation could not reload the durable Session runtime authority"
                    .to_string()
            })?;
            if current.runtime_target != expected_runtime_target
                || current.docker_runtime_binding != expected_docker_runtime_binding
                || current.runtime_target != gwt_agent::LaunchRuntimeTarget::Host
                || current.docker_runtime_binding.is_some()
            {
                return Err(
                    "typed workspace.ensure compatibility continuation was refused because the Session runtime target or Docker binding changed"
                        .to_string(),
                );
            }
            crate::agent_project_state::apply_bound_authenticated_workspace_update_for_exact_work_with_held_global_lease(
                &project_state_root,
                session_id,
                &binding,
                &work_id,
                settlement_trusted_dir,
                request,
            )
            .map_err(|error| {
                format!("typed workspace.ensure compatibility continuation was refused: {error}")
            })
        },
    )
    .map_err(|_| {
        "typed workspace.ensure compatibility continuation could not validate the durable authority"
            .to_string()
    })?;
    let result = result.ok_or_else(|| {
        "typed workspace.ensure compatibility continuation was refused because the Session or execution binding changed"
            .to_string()
    })?;
    let receipt = result?;
    if terminal_update {
        if let Err(error) = crate::cli::verification_record::save_work_event_settlement_record(
            &work_event_root,
            session_id,
            true,
        ) {
            tracing::warn!(
                ?error,
                "terminal compatibility continuation persisted; retaining the write-ahead settlement receipt after refresh failure"
            );
        }
    }
    publish_workspace_change(&project_state_root);
    Ok(receipt)
}

struct LocalWorkspaceUpdateTransaction<'a> {
    invocation_repo_path: &'a Path,
    session_id: &'a str,
    target: &'a crate::agent_project_state::SessionWorkMutationTarget,
    tracked_event_policy: TrackedWorkEventPolicy,
    opens_work_settlement: bool,
    primary_provider_session_id: Option<&'a str>,
    terminal_provenance: Option<gwt_core::workspace_projection::WorkTerminalProvenance>,
}

fn persist_local_workspace_update(
    transaction: &LocalWorkspaceUpdateTransaction<'_>,
    update: WorkspaceProjectionUpdate,
    settlement_trusted_dir: Option<&Path>,
) -> gwt_core::error::Result<gwt_core::workspace_projection::WorkspaceJournalEntry> {
    let persistence_target = transaction.target.persistence_target();
    gwt_core::workspace_projection::update_workspace_projection_with_journal_for_resolved_work_target_with_provenance(
        &persistence_target,
        update,
        transaction.tracked_event_policy,
        transaction.terminal_provenance.clone(),
        |_, _| {
            if transaction.terminal_provenance.is_some() {
                crate::agent_project_state::validate_primary_provider_session(
                    transaction.session_id,
                    transaction.primary_provider_session_id,
                ).map_err(|error| GwtError::Other(error.to_string()))?;
            }
            let refreshed = crate::agent_project_state::resolve_session_work_mutation_target(
                transaction.invocation_repo_path,
                transaction.session_id,
            )?;
            if refreshed != *transaction.target {
                return Err(GwtError::Other(
                    "Session-bound workspace target changed before commit".to_string(),
                ));
            }
            Ok(())
        },
        |event, journal_entry| {
            if !transaction.opens_work_settlement {
                return Ok(());
            }
            let trusted_dir = settlement_trusted_dir.ok_or_else(|| {
                GwtError::Other(
                    "workspace.update terminal Work event settlement lease is missing".to_string(),
                )
            })?;
            crate::cli::verification_record::prepare_work_event_settlement_record_with_held_lease(
                trusted_dir,
                &transaction.target.work_event_root,
                &transaction.target.session_id,
                event,
                journal_entry,
            )
            .map(|_| ())
            .map_err(|error| {
                GwtError::Other(format!(
                    "workspace.update could not reserve the terminal Work event settlement obligation before mutation: {error}"
                ))
            })
        },
    )
}

/// Provider-native tool identity, never the inherited gwt Session or a durable
/// root read back as caller evidence. Only Codex currently establishes actor identity.
pub(crate) fn native_primary_provider_session_id() -> Option<String> {
    gwt_core::env::var("CODEX_THREAD_ID")
        .ok()
        .filter(|value| !value.trim().is_empty())
}

fn emit_workspace_error(
    out: &mut String,
    error: &crate::AgentWorkspaceUpdateError,
) -> Result<i32, SpecOpsError> {
    out.push_str(&serde_json::to_string(error).map_err(|error| string_error(error.to_string()))?);
    out.push('\n');
    Ok(1)
}

fn emit_workspace_bridge_error(
    out: &mut String,
    error: &crate::daemon_runtime::AgentBridgeFailure,
) -> Result<i32, SpecOpsError> {
    match error.structured_workspace_error() {
        Some(structured) => emit_workspace_error(out, &structured),
        None => Err(string_error(error.to_string())),
    }
}

pub(crate) fn diagnose_current_terminal_work(
    session_id: &str,
    claim: Option<&str>,
) -> Option<crate::AgentWorkspaceUpdateError> {
    let session = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .ok()?;
    let root = crate::validated_project_state_root_for_session_recovery(&session).ok()?;
    crate::agent_project_state::diagnose_terminal_work_for_session(&root, session_id, claim)
        .ok()
        .flatten()
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    cmd: WorkspaceCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    if matches!(
        &cmd,
        WorkspaceCommand::Update { .. }
            | WorkspaceCommand::Ensure { .. }
            | WorkspaceCommand::ProjectionList { .. }
    ) {
        let legacy_stores =
            gwt_core::workspace_projection::store_migration::split_project_store_paths(
                env.repo_path(),
            );
        if !legacy_stores.is_empty() {
            let warning = format!(
                "canonical store {} has legacy Work stores: {}. Inspect with workspace.store_consolidate params.dry_run=true before planning recovery.",
                gwt_core::paths::gwt_project_dir_for_repo_path(env.repo_path()).display(),
                legacy_stores.iter().map(|store| store.display().to_string()).collect::<Vec<_>>().join(", "),
            );
            crate::cli::operation_warnings::push("split_project_store", warning.as_str());
            let _ = writeln!(env.stderr(), "warning[split_project_store]: {warning}");
        }
    }
    match cmd {
        WorkspaceCommand::Close {
            work_id,
            close_kind,
        } => {
            let result = super::pane::close_work(&work_id, &close_kind)?;
            out.push_str(&result.to_string());
            out.push('\n');
            Ok(if result["ok"].as_bool() == Some(true) {
                0
            } else {
                1
            })
        }
        WorkspaceCommand::Receipt { operation_id } => {
            let session_id = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).map_err(|_| {
                string_error("workspace.receipt requires ambient GWT_SESSION_ID".to_string())
            })?;
            let status = crate::workspace_update_receipt::settle(
                env.repo_path(),
                &session_id,
                &operation_id,
                None,
            )
            .map_err(|error| string_error(error.to_string()))?;
            out.push_str(
                &serde_json::to_string(&status).map_err(|error| string_error(error.to_string()))?,
            );
            out.push('\n');
            Ok(0)
        }
        WorkspaceCommand::Update {
            title,
            status,
            status_text,
            summary,
            progress_summary,
            next_action,
            owner,
            agent_session,
            current_focus,
            title_summary,
        } => {
            let status_category = status
                .as_deref()
                .map(parse_status_category)
                .transpose()
                .map_err(string_error)?;
            let session_id = gwt_core::env::var(gwt_agent::session::GWT_SESSION_ID_ENV)
                .ok()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    string_error(
                        "workspace.update requires ambient GWT_SESSION_ID for mutation".to_string(),
                    )
                })?;
            if agent_session
                .as_deref()
                .is_some_and(|explicit| explicit != session_id)
            {
                return Err(string_error(
                    "workspace.update agent Session must exactly match ambient GWT_SESSION_ID"
                        .to_string(),
                ));
            }
            let primary_provider_session_id = native_primary_provider_session_id();
            if let Some(error) =
                diagnose_current_terminal_work(&session_id, primary_provider_session_id.as_deref())
            {
                return emit_workspace_error(out, &error);
            }
            let legacy_repo_path = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
            let intent = crate::AgentWorkspaceUpdateIntent {
                title: public(title)?,
                status_category,
                status_text: public(status_text)?,
                summary: public(summary)?,
                progress_summary: public(progress_summary)?,
                next_action: public(next_action)?,
                owner,
                current_focus: public(current_focus)?,
                title_summary: public(title_summary)?,
            };
            if let Some(target) =
                crate::daemon_runtime::HookForwardTarget::from_env_strict().map_err(string_error)?
            {
                // Snapshot any locally readable exact durable authority before contacting the
                // Host. A readable legacy or invalid canonical state must pass workspace.ensure
                // first. When container isolation makes local authority unavailable, authenticated
                // Host 2xx remains authoritative, but no local continuation is allowed.
                let bridge_authority = match snapshot_workspace_update_bridge_authority(
                    &legacy_repo_path,
                    &session_id,
                ) {
                    WorkspaceUpdateBridgeAuthoritySnapshot::Exact(authority) => Some(*authority),
                    WorkspaceUpdateBridgeAuthoritySnapshot::NeedsEnsure => {
                        return Err(string_error(
                            "[workspace_ensure_required] managed workspace.update requires an exact canonical Work authority; run workspace.ensure before retrying"
                                .to_string(),
                        ));
                    }
                    WorkspaceUpdateBridgeAuthoritySnapshot::Unavailable => None,
                };
                // A complete bridge capability makes Host the authority boundary. Do not read a
                // container-local Session ledger to redirect this observation: it may be absent or
                // deliberately isolated, and Host revalidates the claimed Session against these
                // exact invocation facts before committing anything.
                let observation = crate::observe_agent_runtime(&legacy_repo_path)
                    .map_err(|error| string_error(error.to_string()))?;
                let request = crate::AgentWorkspaceUpdateRequest {
                    schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
                    claimed_session_id: session_id.clone(),
                    observation,
                    intent,
                    primary_provider_session_id: if status_category
                        == Some(WorkspaceStatusCategory::Done)
                    {
                        primary_provider_session_id.clone()
                    } else {
                        None
                    },
                };
                let operation_id = uuid::Uuid::new_v4().to_string();
                let receipt =
                    match crate::daemon_runtime::send_workspace_update_via_agent_bridge_with_operation_id(
                        &target, &request, Some(&operation_id),
                    ) {
                        Ok(receipt) => {
                            if let Some(authority) = bridge_authority.as_ref() {
                                validate_workspace_update_bridge_receipt(
                                    &session_id,
                                    authority,
                                    &request,
                                    &receipt,
                                )
                                .map_err(string_error)?;
                            }
                            receipt
                        }
                        Err(error) if error.is_exact_workspace_ensure_required() => {
                            let authority =
                                bridge_authority.ok_or_else(|| string_error(error.to_string()))?;
                            continue_workspace_update_after_typed_ensure_required(
                                &session_id,
                                authority,
                                request,
                            )
                            .map_err(string_error)?
                        }
                        Err(error) if error.reason() == crate::daemon_runtime::AgentBridgeFailureReason::TransportFailure => {
                            // #7330 / #7816: never resend. Settle the lost response instead: wait
                            // for a reserved update to publish, or claim an unreserved one as
                            // not_applied so the Host refuses it and the outcome is final.
                            let settled = bridge_authority.as_ref()
                                .filter(|authority| authority.local_continuation_eligible && !error.request_never_delivered())
                                .and_then(|authority| crate::workspace_update_receipt::settle(
                                    &legacy_repo_path, &session_id, &operation_id, Some((&request, &authority.identity)),
                                ).ok());
                            match settled {
                                Some(status) if status.receipt.is_some() => status.receipt.expect("applied receipt"),
                                Some(status) if status.is_not_applied() => return Err(SpecOpsError::from(ApiError::Network(format!(
                                    "{error}; operation_id={operation_id}, outcome=not_applied; the Host refuses this operation_id, so the update was not applied and may be sent again"
                                )))),
                                _ => return Err(SpecOpsError::from(ApiError::Network(format!(
                                    "{error}; operation_id={operation_id}, outcome=unconfirmed; inspect JSON operation workspace.receipt with this operation_id; do not resend the update"
                                )))),
                            }
                        }
                        Err(error) => {
                            if let Some(mut structured) = error.structured_workspace_error() {
                                structured.message.push_str(&format!("; operation_id={operation_id}"));
                                return emit_workspace_error(out, &structured);
                            }
                            return Err(string_error(format!("{error}; operation_id={operation_id}")));
                        },
                    };
                out.push_str(&format!(
                    "workspace updated: {}\n",
                    receipt.journal_entry_id
                ));
                return Ok(0);
            }
            if gwt_core::env::var_os(gwt_agent::session::GWT_SESSION_RUNTIME_PATH_ENV).is_some() {
                return Err(string_error(
                    "managed workspace.update is missing its Host bridge capability; relaunch the Session"
                        .to_string(),
                ));
            }
            let operation_repo_path = match crate::agent_project_state::durable_session_runtime_target_if_session_exists(&session_id) {
                Some(Ok(gwt_agent::LaunchRuntimeTarget::Host)) => {
                    match crate::agent_project_state::resolve_execution_recovery_context_if_session_exists(
                        env.repo_path(),
                        &session_id,
                    ) {
                        Some(Ok(context)) => context.worktree().to_path_buf(),
                        Some(Err(error)) => return Err(core_error(error)),
                        None => legacy_repo_path,
                    }
                }
                Some(Ok(gwt_agent::LaunchRuntimeTarget::Docker)) | None => legacy_repo_path,
                Some(Err(error)) => return Err(core_error(error)),
            };
            let target = crate::agent_project_state::resolve_session_work_mutation_target(
                &operation_repo_path,
                &session_id,
            )
            .map_err(core_error)?;
            let terminal_provenance = if intent.status_category
                == Some(WorkspaceStatusCategory::Done)
            {
                let session = match crate::agent_project_state::validate_primary_provider_session(
                    &session_id,
                    primary_provider_session_id.as_deref(),
                ) {
                    Ok(session) => session,
                    Err(error) => return emit_workspace_error(out, &error),
                };
                Some(gwt_core::workspace_projection::WorkTerminalProvenance {
                    source_operation: "workspace.update".to_string(),
                    authority_class: if crate::agent_project_state::primary_provider_guard_applies(
                        &session,
                    ) {
                        gwt_core::workspace_projection::WorkAuthorityClass::PrimaryAgent
                    } else {
                        gwt_core::workspace_projection::WorkAuthorityClass::TrustedHost
                    },
                    execution_generation: session
                        .execution_binding
                        .as_ref()
                        .map(|binding| binding.identity.generation_id.clone()),
                })
            } else {
                None
            };
            let tracked_event_policy =
                if crate::cli::execution_state::is_completed(&target.work_event_root) {
                    TrackedWorkEventPolicy::SkipTracked
                } else {
                    TrackedWorkEventPolicy::Persist
                };
            let opens_work_settlement = tracked_event_policy == TrackedWorkEventPolicy::Persist
                && intent.status_category
                    == Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done);
            tracing::debug!(
                session_id = %target.session_id,
                work_id = %target.work_id,
                branch = %target.branch_identity,
                worktree = %target.worktree_identity.display(),
                project_state_root = %target.project_state_root.display(),
                work_event_root = %target.work_event_root.display(),
                "resolved Session-bound workspace.update target"
            );
            let update = WorkspaceProjectionUpdate {
                title: intent.title,
                status_category: intent.status_category,
                status_text: intent.status_text,
                owner: intent.owner,
                next_action: intent.next_action,
                summary: intent.summary,
                progress_summary: intent.progress_summary,
                agent_session_id: Some(target.session_id.clone()),
                agent_current_focus: intent.current_focus,
                agent_title_summary: intent.title_summary,
            };
            let transaction = LocalWorkspaceUpdateTransaction {
                invocation_repo_path: &operation_repo_path,
                session_id: &session_id,
                target: &target,
                tracked_event_policy,
                opens_work_settlement,
                primary_provider_session_id: primary_provider_session_id.as_deref(),
                terminal_provenance,
            };
            let entry = if !opens_work_settlement {
                persist_local_workspace_update(&transaction, update, None)
                    .map_err(|error| string_error(error.to_string()))?
            } else {
                let trusted_dir = crate::cli::trusted_store::trusted_dir_for_worktree(
                    &target.work_event_root,
                )
                .ok_or_else(|| {
                    string_error(
                        "workspace.update could not resolve the terminal Work event settlement store before mutation"
                            .to_string(),
                    )
                })?;
                let nested = crate::cli::trusted_store::with_write_lease_for_resolved_dir(
                    &trusted_dir,
                    || -> std::io::Result<_> {
                        Ok(persist_local_workspace_update(
                            &transaction,
                            update,
                            Some(&trusted_dir),
                        ))
                    },
                )
                .map_err(|_| {
                    string_error(
                        "workspace.update could not acquire the terminal Work event settlement lease before mutation"
                            .to_string(),
                    )
                })?;
                nested.map_err(|error| string_error(error.to_string()))?
            };
            if opens_work_settlement {
                if let Err(error) =
                    crate::cli::verification_record::save_work_event_settlement_record(
                        &target.work_event_root,
                        &target.session_id,
                        true,
                    )
                {
                    tracing::warn!(
                        ?error,
                        "terminal Work event persisted; retaining the write-ahead settlement receipt after refresh failure"
                    );
                }
            }
            if status_category == Some(WorkspaceStatusCategory::Done) {
                if let Err(error) = crate::scheduler::record_work_done_landing(&target) {
                    tracing::warn!(?error, "Work done persisted; its result could not be saved");
                }
            }
            publish_workspace_change(&target.project_state_root);
            out.push_str(&format!("workspace updated: {}\n", entry.id));
            Ok(0)
        }
        WorkspaceCommand::Candidates { agent_session } => {
            let projection =
                load_or_synthesize_workspace_work_items(env.repo_path()).map_err(core_error)?;
            let current_intent = current_agent_intent(env.repo_path(), &agent_session)?;
            // Issue #3684 AC-1: same-container duplicates of the session's
            // canonical Work are never a valid join target — advertising them
            // is the trap that produced the #3287 double attach.
            let session_agent = load_or_default_workspace_projection(env.repo_path())
                .map_err(core_error)?
                .latest_agent_for_session(&agent_session)
                .cloned();
            let canonical_id = session_agent.as_ref().and_then(|agent| {
                gwt_core::workspace_projection::current_work_id(
                    &projection,
                    env.repo_path(),
                    agent.branch.as_deref(),
                    agent.worktree_path.as_deref(),
                )
            });
            let mut candidates = projection
                .work_items
                .iter()
                .filter(|item| item.is_incomplete())
                .filter(|item| {
                    !item
                        .agents
                        .iter()
                        .any(|agent| agent.session_id == agent_session)
                })
                .filter(
                    |item| match (session_agent.as_ref(), canonical_id.as_deref()) {
                        (Some(agent), Some(canonical_id)) => {
                            item.id == canonical_id
                                || !work_item_shares_agent_container(item, agent)
                        }
                        _ => true,
                    },
                )
                .map(|item| {
                    let score = workspace_similarity_score(
                        current_intent.as_deref().unwrap_or_default(),
                        &workspace_item_text(item),
                    );
                    (score, item)
                })
                .collect::<Vec<_>>();
            candidates.sort_by(|left, right| {
                right
                    .0
                    .cmp(&left.0)
                    .then_with(|| right.1.updated_at.cmp(&left.1.updated_at))
            });
            if candidates.is_empty() {
                out.push_str("workspace candidates: none\n");
            } else {
                for (score, item) in candidates {
                    out.push_str(&format!(
                        "{}\t{}\t{}\tscore={score}\n",
                        item.id,
                        status_category_wire(item.status_category),
                        item.title
                    ));
                }
            }
            Ok(0)
        }
        WorkspaceCommand::Join {
            agent_session,
            workspace_id,
            current_focus,
            title_summary,
        } => {
            require_own_or_pm_session("workspace.join", env.repo_path(), &agent_session)?;
            let (current_focus, title_summary) = (public(current_focus)?, public(title_summary)?);
            transact_workspace_state(env.repo_path(), |projection, work_items, _persisted| {
                reject_discarded_session_attachment(work_items, &agent_session)?;
                let Some(item) = work_items
                    .work_items
                    .iter()
                    .find(|item| item.id == workspace_id)
                else {
                    return Err(GwtError::Other(format!(
                        "workspace not found: {workspace_id}"
                    )));
                };
                if item.is_terminal() {
                    return Err(GwtError::Other(format!(
                        "cannot join terminal Work: {workspace_id}"
                    )));
                }
                let Some(agent) = projection.latest_agent_for_session(&agent_session).cloned()
                else {
                    return Err(GwtError::Other(format!(
                        "agent session not found: {agent_session}"
                    )));
                };
                // Issue #3684 AC-1: never attach a session to a same-container
                // duplicate of its canonical Work — that double attach makes
                // `workspace.ensure` fail closed with no recovery path.
                if let Some(canonical_id) = gwt_core::workspace_projection::current_work_id(
                    work_items,
                    env.repo_path(),
                    agent.branch.as_deref(),
                    agent.worktree_path.as_deref(),
                ) {
                    if workspace_id != canonical_id
                        && work_item_shares_agent_container(item, &agent)
                    {
                        return Err(GwtError::Other(format!(
                            "cannot join Work {workspace_id}: it is a same-container duplicate of the canonical Work {canonical_id} for Session {agent_session}; run workspace.ensure to bind the canonical Work, or workspace.work_prune with params.ids=[\"{workspace_id}\"] to detach the stale container ref (dry-run by default; pass params.dry_run=false to apply)"
                        )));
                    }
                }
                let event = workspace_claim_event(
                    &workspace_id,
                    &agent_session,
                    current_focus.clone(),
                    title_summary.clone().or_else(|| Some(item.title.clone())),
                    item.owner.clone(),
                    None,
                    &agent,
                );
                assign_agent_to_workspace(
                    projection,
                    &agent_session,
                    &workspace_id,
                    current_focus,
                    title_summary,
                )
                .map_err(spec_ops_as_core_error)?;
                apply_workspace_item_to_projection(projection, item);
                Ok(((), vec![event]))
            })
            .map_err(core_error)?;
            publish_workspace_change(env.repo_path());
            out.push_str(&format!("workspace joined: {workspace_id}\n"));
            Ok(0)
        }
        WorkspaceCommand::Create {
            agent_session,
            title_summary,
            current_focus,
            spec,
            issue,
            split_from,
            boundary,
        } => {
            if spec.is_some() && issue.is_some() {
                return Err(core_error(GwtError::Other(
                    "workspace.create accepts only one of spec or issue".to_string(),
                )));
            }
            require_own_or_pm_session("workspace.create", env.repo_path(), &agent_session)?;
            let title_summary = crate::process::public_text(&title_summary).map_err(super::io_as_api_error)?;
            let (current_focus, boundary) = (public(current_focus)?, public(boundary)?);
            let workspace_id =
                transact_workspace_state(env.repo_path(), |projection, existing, _persisted| {
                    reject_discarded_session_attachment(existing, &agent_session)?;
                    let Some(agent) = projection.latest_agent_for_session(&agent_session).cloned()
                    else {
                        return Err(GwtError::Other(format!(
                            "agent session not found: {agent_session}"
                        )));
                    };
                    let canonical_id = gwt_core::workspace_projection::current_work_id(
                        existing,
                        env.repo_path(),
                        agent.branch.as_deref(),
                        agent.worktree_path.as_deref(),
                    );
                    let canonical_joins_existing = canonical_id.as_deref().is_some_and(|id| {
                        existing
                            .work_items
                            .iter()
                            .any(|item| item.is_incomplete() && item.id == id)
                    });
                    if !canonical_joins_existing
                        && split_from.is_none()
                        && boundary
                            .as_deref()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .is_none()
                    {
                        let new_text = [Some(title_summary.as_str()), current_focus.as_deref()]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join("\n");
                        if let Some(item) = existing.work_items.iter().find(|item| {
                            item.is_incomplete()
                                && workspace_similarity_score(&new_text, &workspace_item_text(item))
                                    >= 2
                        }) {
                            return Err(GwtError::Other(format!(
                                "similar Workspace exists: {} ({})",
                                item.title, item.id
                            )));
                        }
                    }
                    let workspace_id = canonical_id.unwrap_or_else(|| {
                        format!("workspace-{}", UtcTimestamp::now().timestamp_millis())
                    });
                    let owner = owner_from_spec_or_issue(spec, issue);
                    let now = UtcTimestamp::now();
                    let next_action = boundary
                        .as_deref()
                        .map(|boundary| format!("Boundary: {boundary}"))
                        .unwrap_or_else(|| "Coordinate on Board before implementation".to_string());
                    let mut event = WorkEvent::new(WorkEventKind::Start, workspace_id.clone(), now);
                    event.title = Some(title_summary.clone());
                    event.intent = current_focus.clone();
                    event.summary = current_focus
                        .clone()
                        .or_else(|| Some(title_summary.clone()));
                    event.status_category = Some(WorkspaceStatusCategory::Active);
                    event.owner = owner.clone();
                    event.next_action = Some(next_action.clone());
                    event.agent_session_id = Some(agent_session.clone());
                    event.agent_id = Some(agent.agent_id.clone());
                    event.display_name = Some(agent.display_name.clone());
                    event.execution_container =
                        Some(workspace_execution_container_from_agent(&agent));
                    if let Some(split_from) = split_from {
                        event.kind = WorkEventKind::Split;
                        event.related_work_item_id = Some(split_from);
                    }
                    projection.start_work(
                        WorkspaceStartUpdate {
                            workspace_id: workspace_id.clone(),
                            title: title_summary.clone(),
                            status_text: current_focus.clone(),
                            summary: current_focus
                                .clone()
                                .or_else(|| Some(title_summary.clone())),
                            owner,
                            next_action,
                        },
                        now,
                    );
                    projection.created_at = now;
                    projection.creator = Some(agent.display_name.clone());
                    projection.lifecycle_stage =
                        gwt_core::workspace_projection::WorkspaceLifecycleStage::Active;
                    assign_agent_to_workspace(
                        projection,
                        &agent_session,
                        &workspace_id,
                        current_focus,
                        Some(title_summary),
                    )
                    .map_err(spec_ops_as_core_error)?;
                    projection.updated_at = now;
                    Ok((workspace_id, vec![event]))
                })
                .map_err(core_error)?;
            publish_workspace_change(env.repo_path());
            out.push_str(&format!("workspace created: {workspace_id}\n"));
            Ok(0)
        }
        WorkspaceCommand::Ensure {
            agent_session,
            title_summary,
            current_focus,
            spec,
            issue,
            topic,
            boundary,
        } => {
            if let Some(error) = diagnose_current_terminal_work(
                &agent_session,
                native_primary_provider_session_id().as_deref(),
            ) {
                return emit_workspace_error(out, &error);
            }
            let result = ensure_workspace_for_agent(
                env.repo_path(),
                WorkspaceEnsureInput {
                    agent_session,
                    title_summary: crate::process::public_text(&title_summary).map_err(super::io_as_api_error)?,
                    current_focus: public(current_focus)?,
                    spec,
                    issue,
                    topic,
                    boundary: public(boundary)?,
                },
            )?;
            out.push_str(&format!(
                "workspace ensured: {} ({})\n",
                result.workspace_id,
                result.disposition.as_str()
            ));
            Ok(0)
        }
        WorkspaceCommand::Reopen {
            reason,
            observed_done_event_id,
        } => {
            let session_id = ambient_session_id().ok_or_else(|| {
                string_error("workspace.reopen requires ambient GWT_SESSION_ID".to_string())
            })?;
            let request = crate::AgentWorkspaceReopenRequest {
                schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
                claimed_session_id: session_id.clone(),
                observation: crate::observe_agent_runtime(env.repo_path())
                    .map_err(|error| string_error(error.to_string()))?,
                primary_provider_session_id: native_primary_provider_session_id(),
                reason: crate::process::public_text(&reason).map_err(super::io_as_api_error)?,
                observed_done_event_id,
            };
            let receipt = if let Some(target) =
                crate::daemon_runtime::HookForwardTarget::from_env_strict().map_err(string_error)?
            {
                match crate::daemon_runtime::send_workspace_reopen_via_agent_bridge(
                    &target, &request,
                ) {
                    Ok(receipt) => receipt,
                    Err(error) => return emit_workspace_bridge_error(out, &error),
                }
            } else {
                if gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV).is_some() {
                    return Err(string_error(
                        "managed workspace.reopen requires its Host bridge capability".to_string(),
                    ));
                }
                let session = gwt_agent::Session::load(
                    &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
                )
                .map_err(|error| string_error(error.to_string()))?;
                let root = crate::validated_project_state_root_for_session_recovery(&session)
                    .map_err(core_error)?;
                match crate::agent_project_state::apply_authenticated_workspace_reopen(
                    &root,
                    &session_id,
                    request,
                ) {
                    Ok(receipt) => receipt,
                    Err(error) => return emit_workspace_error(out, &error),
                }
            };
            out.push_str(
                &serde_json::to_string(&receipt)
                    .map_err(|error| string_error(error.to_string()))?,
            );
            out.push('\n');
            Ok(0)
        }
        WorkspaceCommand::RepairCloseProof { reason } => {
            let session_id = ambient_session_id().ok_or_else(|| {
                string_error(
                    "workspace.repair_close_proof requires ambient GWT_SESSION_ID".to_string(),
                )
            })?;
            let request = crate::AgentWorkspaceCloseProofRepairRequest {
                schema_version: crate::AGENT_WORKSPACE_CLOSE_PROOF_REPAIR_SCHEMA_VERSION,
                claimed_session_id: session_id.clone(),
                observation: crate::observe_agent_runtime(env.repo_path())
                    .map_err(|error| string_error(error.to_string()))?,
                primary_provider_session_id: native_primary_provider_session_id(),
                reason,
            };
            let receipt = if let Some(target) =
                crate::daemon_runtime::HookForwardTarget::from_env_strict().map_err(string_error)?
            {
                match crate::daemon_runtime::send_workspace_close_proof_repair_via_agent_bridge(
                    &target, &request,
                ) {
                    Ok(receipt) => receipt,
                    Err(error) => return emit_workspace_bridge_error(out, &error),
                }
            } else {
                if gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV).is_some() {
                    return Err(string_error(
                        "managed workspace.repair_close_proof requires its Host bridge capability"
                            .to_string(),
                    ));
                }
                let session = gwt_agent::Session::load(
                    &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
                )
                .map_err(|error| string_error(error.to_string()))?;
                let root = crate::validated_project_state_root_for_session_recovery(&session)
                    .map_err(core_error)?;
                match crate::agent_project_state::apply_authenticated_workspace_close_proof_repair(
                    &root,
                    &session_id,
                    request,
                ) {
                    Ok(receipt) => receipt,
                    Err(error) => return emit_workspace_error(out, &error),
                }
            };
            out.push_str(
                &serde_json::to_string(&receipt)
                    .map_err(|error| string_error(error.to_string()))?,
            );
            out.push('\n');
            Ok(0)
        }
        WorkspaceCommand::ProjectionList { stale, all } => {
            let scan_root = gwt_projects_dir();
            run_projection_list_with_scan_root(
                &scan_root,
                &WorkspaceRetentionConfig::default(),
                UtcTimestamp::now(),
                stale,
                all,
                |_| false,
                out,
            )
        }
        WorkspaceCommand::EventsReconcile { reference, dry_run } => {
            super::work_event_reconcile::run(env.repo_path(), &reference, dry_run, out)
        }
        WorkspaceCommand::ProjectionPrune { dry_run, ids } => {
            let scan_root = gwt_projects_dir();
            run_projection_prune_with_scan_root(
                &scan_root,
                &WorkspaceRetentionConfig::default(),
                UtcTimestamp::now(),
                dry_run,
                &ids,
                |_| false,
                out,
            )
        }
        WorkspaceCommand::ProjectScan => {
            let (roots, metrics) =
                crate::project_runtime::installation::owner_host_project_catalog()
                    .map_err(|error| core_error(error.into()))?;
            let mut report = serde_json::to_value(metrics)
                .map_err(|error| core_error(GwtError::Other(error.to_string())))?;
            report["root_count"] = roots.len().into();
            out.push_str(&report.to_string());
            out.push('\n');
            Ok(0)
        }
        WorkspaceCommand::ProjectPrune {
            dry_run,
            manifest_hash,
            ids,
        } => {
            let report = crate::project_store_maintenance::run(
                env.repo_path(),
                dry_run,
                manifest_hash.as_deref(),
                &ids,
            )
            .map_err(|error| core_error(error.into()))?;
            out.push_str(
                &serde_json::to_string(&report)
                    .map_err(|error| core_error(GwtError::Other(error.to_string())))?,
            );
            out.push('\n');
            Ok(0)
        }
        WorkspaceCommand::WorkPrune {
            dry_run,
            ids,
            project_root,
        } => {
            let target = project_root
                .as_deref()
                .map(Path::new)
                .unwrap_or_else(|| env.repo_path());
            if let (false, Some(session)) = (dry_run, ambient_session_id()) {
                session_authorizes_project("workspace.work_prune", Some(&session), target)
                    .map_err(string_error)?;
            }
            run_work_prune(target, dry_run, &ids, out)
        }
        WorkspaceCommand::WorkRepair { work_id, dry_run } => {
            run_work_repair(env.repo_path(), &work_id, dry_run, out)
        }
        WorkspaceCommand::StoreConsolidate {
            project_root,
            dry_run,
            manifest_hash,
        } => {
            let target = project_root.as_deref().unwrap_or_else(|| env.repo_path());
            run_store_consolidate(target, dry_run, manifest_hash.as_deref(), out)
        }
    }
}

/// Recover one accepted projection from immutable sources rooted in its own
/// recorded Git worktree. Reader CWD never supplies a portable event's root.
fn run_work_repair(
    repo_path: &Path,
    work_id: &str,
    dry_run: bool,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let refuse = |reason: &str| {
        core_error(GwtError::Other(format!(
            "Work {work_id} container repair refused: {reason}"
        )))
    };
    if work_id.trim().is_empty() {
        return Err(refuse("work_id is required"));
    }
    let works_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let bytes = std::fs::read(&works_path).map_err(|error| core_error(error.into()))?;
    // Do not run migrations or compaction while identifying a repair target.
    let mut projection: WorkItemsProjection = serde_json::from_slice(&bytes)
        .map_err(|error| refuse(&format!("invalid works projection: {error}")))?;
    // Issue #8121: updates a host appended beside the file are stored Works too.
    gwt_core::workspace_projection::apply_stored_workspace_work_items_overlay(
        &works_path,
        &bytes,
        &mut projection,
    )
    .map_err(|error| refuse(&format!("invalid works projection: {error}")))?;
    let targets: Vec<_> = projection
        .work_items
        .iter()
        .filter(|item| item.id == work_id)
        .collect();
    let [target] = targets.as_slice() else {
        return Err(refuse("exactly one existing target Work is required"));
    };
    let anchors: Vec<_> = target
        .execution_containers
        .iter()
        .filter(|container| {
            container
                .worktree_path
                .as_deref()
                .is_some_and(Path::is_absolute)
        })
        .collect();
    let [anchor] = anchors.as_slice() else {
        let candidates = target
            .execution_containers
            .iter()
            .map(|container| {
                format!(
                    "branch={}, worktree_path={}",
                    container.branch.as_deref().unwrap_or("<missing>"),
                    container
                        .worktree_path
                        .as_deref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| "<missing>".to_string())
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        return Err(refuse(&format!(
            "exactly one absolute worktree anchor is required; candidates: [{candidates}]. For a missing path, the owning bound Host Session can retry workspace.ensure to materialize its validated anchor"
        )));
    };
    let root = anchor.worktree_path.as_deref().unwrap();
    let branch = anchor
        .branch
        .as_deref()
        .filter(|branch| !branch.is_empty())
        .ok_or_else(|| refuse("anchor branch is missing"))?;
    let project = gwt_core::repo_hash::detect_repo_hash(repo_path)
        .ok_or_else(|| refuse("current repository identity is unavailable"))?;
    if gwt_core::repo_hash::detect_repo_hash(root).as_ref() != Some(&project) {
        return Err(refuse("anchor belongs to a different or unknown project"));
    }
    let repository = gwt_git::Repository::open(root).map_err(core_error)?;
    let top = gwt_core::process::run_git_logged(&["rev-parse", "--show-toplevel"], Some(root))
        .map_err(|error| core_error(error.into()))?;
    let physical_root = std::fs::canonicalize(root).map_err(|error| core_error(error.into()))?;
    if !top.status.success()
        || std::fs::canonicalize(String::from_utf8_lossy(&top.stdout).trim()).ok()
            != Some(physical_root)
    {
        return Err(refuse("anchor is not its recorded Git worktree root"));
    }
    if repository.current_branch().map_err(core_error)?.as_deref() != Some(branch) {
        return Err(refuse("anchor no longer has its recorded Git branch"));
    }
    let mut sources = Vec::new();
    for event in &target.events {
        let path = gwt_core::paths::gwt_repo_local_work_event_shard_path(root, &event.id);
        if gwt_core::workspace_projection::workspace_work_event_shard_matches(root, event)
            .map_err(core_error)?
        {
            let content =
                std::fs::read_to_string(path).map_err(|error| core_error(error.into()))?;
            sources.push(gwt_core::work_events_intake::SharedWorkEventsSource::new(
                content,
                Some((*anchor).clone()),
            ));
        } else {
            match std::fs::symlink_metadata(&path) {
                Ok(_) => {
                    return Err(refuse(&format!(
                        "accepted event {} has a mismatched immutable shard",
                        event.id
                    )))
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(core_error(error.into())),
            }
        }
    }
    let legacy = gwt_core::paths::gwt_repo_local_work_events_path(root);
    // Legacy journals are eligible only inside real managed directories, just
    // like shards. A symlink must not introduce another worktree's evidence.
    for path in legacy.ancestors().take(3) {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(refuse("legacy event source is redirected"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(core_error(error.into())),
        }
    }
    match std::fs::read_to_string(&legacy) {
        Ok(content) => sources.push(gwt_core::work_events_intake::SharedWorkEventsSource::new(
            content,
            Some((*anchor).clone()),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(core_error(error.into())),
    }
    let close_path =
        gwt_core::paths::gwt_workspace_work_events_closed_path_for_repo_path(repo_path);
    let report = gwt_core::work_events_intake::repair_work_event_containers(
        &works_path,
        work_id,
        sources,
        Some(&close_path),
        dry_run,
    )
    .map_err(core_error)?;
    out.push_str(
        &serde_json::to_string(&report)
            .map_err(|error| refuse(&format!("repair report: {error}")))?,
    );
    out.push('\n');
    Ok(0)
}

/// Issue #3466 / #3524 (folded into #3606): report or apply project store
/// consolidation.
///
/// The dry run is the review step. It prints the orphaned stores and issues the
/// `manifest_hash` that pins them; applying requires that hash back *and* the
/// recorded dry run that issued it, so a plan nobody read can never authorize a
/// move. Every refusal is a structured `needs_human` payload with a stable
/// reason code, the identity it concerns, and whether retrying can help.
fn run_store_consolidate(
    project_root: &Path,
    dry_run: bool,
    manifest_hash: Option<&str>,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    use gwt_core::workspace_projection::store_migration::{
        apply_store_consolidation, cleanup_abandoned_workspace_transaction_temps,
        issue_store_consolidation_plan, plan_store_consolidation, StoreConsolidationOutcome,
    };

    // This maintenance is safe during a dry run: it only removes empty files
    // from terminated atomic writers, without touching any durable Work data.
    let removed_transaction_temps =
        cleanup_abandoned_workspace_transaction_temps(crate::process::host_process_liveness)
            .map_err(|error| {
                string_error(format!(
                    "could not collect abandoned workspace transaction temps: {error}"
                ))
            })?;
    let session_id = ambient_session_id();
    let plan = match plan_store_consolidation(project_root) {
        Ok(plan) => plan,
        Err(error) => return emit_consolidation_refusal(project_root, &error, out),
    };

    if dry_run {
        if let Err(error) = issue_store_consolidation_plan(&plan, session_id.as_deref()) {
            return emit_consolidation_refusal(project_root, &error, out);
        }
        let payload = serde_json::json!({
            "dry_run": true,
            "project_root": plan.project_root,
            "canonical_hash": plan.canonical_hash.as_str(),
            "canonical_store": plan.canonical_store,
            "manifest_hash": plan.manifest_hash,
            "orphans": plan.orphans,
            "removed_transaction_temps": removed_transaction_temps,
        });
        out.push_str(&serde_json::to_string_pretty(&payload).map_err(|error| {
            string_error(format!("could not encode the consolidation plan: {error}"))
        })?);
        out.push('\n');
        return Ok(0);
    }

    let Some(expected) = manifest_hash else {
        // Deliberately no hash here: quoting the current one is what let a
        // caller apply a plan it never read (#3524).
        return emit_needs_human(
            project_root,
            "manifest_hash_required",
            true,
            "workspace.store_consolidate requires the manifest_hash issued by a dry run; \
             run it with dry_run true and review the plan first",
            out,
        );
    };

    if let Err(reason) = session_authorizes_project(
        "workspace.store_consolidate",
        session_id.as_deref(),
        project_root,
    ) {
        return emit_needs_human(project_root, "unauthorized_session", false, &reason, out);
    }

    let outcome = match apply_store_consolidation(project_root, expected, session_id.as_deref()) {
        Ok(outcome) => outcome,
        Err(error) => return emit_consolidation_refusal(project_root, &error, out),
    };
    let payload = match &outcome {
        StoreConsolidationOutcome::NothingToDo => serde_json::json!({
            "dry_run": false,
            "outcome": "nothing_to_do",
            "removed_transaction_temps": removed_transaction_temps,
        }),
        StoreConsolidationOutcome::Consolidated {
            quarantined,
            work_item_count,
        } => serde_json::json!({
            "dry_run": false,
            "outcome": "consolidated",
            "quarantined": quarantined,
            "work_item_count": work_item_count,
            "removed_transaction_temps": removed_transaction_temps,
        }),
    };
    out.push_str(&serde_json::to_string_pretty(&payload).map_err(|error| {
        string_error(format!(
            "could not encode the consolidation outcome: {error}"
        ))
    })?);
    out.push('\n');
    Ok(0)
}

/// The Session this process is running as, from the ambient environment only.
///
/// Params may name the project, never the subject: a caller must not be able to
/// claim an authority it does not hold by putting a Session id in its request.
fn ambient_session_id() -> Option<String> {
    gwt_core::env::var(gwt_agent::session::GWT_SESSION_ID_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Issue #3524 (folded into #3606): apply authority is the Session's, not the
/// process cwd's.
///
/// Moving durable project state is only ever authorized for the project the
/// calling Session actually belongs to, established from the persisted Session
/// record rather than from environment paths the caller controls. An unmanaged
/// invocation has no authority at all.
fn session_authorizes_project(
    operation: &str,
    session_id: Option<&str>,
    project_root: &Path,
) -> Result<(), String> {
    let Some(session_id) = session_id else {
        return Err(format!(
            "{operation} changes durable project state and requires a gwt-managed Session; \
             relaunch this work from gwt and retry"
        ));
    };
    let path = gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml"));
    let session = match gwt_agent::session::Session::load(&path) {
        Ok(session) => session,
        Err(error) => {
            return Err(format!(
                "Session {session_id} has no readable record, so it cannot authorize \
                 {operation}: {error}"
            ));
        }
    };
    let session_project = gwt_core::paths::project_scope_hash(&session.worktree_path);
    let target_project = gwt_core::paths::project_scope_hash(project_root);
    if session_project != target_project {
        return Err(format!(
            "Session {session_id} belongs to project {session_project}, not to {target_project}; \
             a Session may only run {operation} for its own project"
        ));
    }
    Ok(())
}

/// A Session moves only itself to another Work. The registered PM and a person
/// at a terminal may move any.
fn require_own_or_pm_session(
    operation: &str,
    repo_path: &Path,
    agent_session: &str,
) -> Result<(), SpecOpsError> {
    match ambient_session_id() {
        Some(session)
            if session != agent_session && !super::pm::caller_is_registered_pm(repo_path) =>
        {
            Err(string_error(format!(
                "{operation} agent Session must exactly match ambient GWT_SESSION_ID"
            )))
        }
        _ => Ok(()),
    }
}

/// Render a fail-closed refusal as the structured `needs_human` payload the
/// operator tooling keys on, and exit non-zero.
fn emit_consolidation_refusal(
    project_root: &Path,
    error: &gwt_core::workspace_projection::store_migration::NeedsHuman,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    emit_needs_human(
        project_root,
        error.refusal.as_str(),
        error.refusal.retryable(),
        &error.detail,
        out,
    )
}

fn emit_needs_human(
    project_root: &Path,
    reason_code: &str,
    retryable: bool,
    detail: &str,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let payload = serde_json::json!({
        "needs_human": true,
        "reason_code": reason_code,
        "retryable": retryable,
        "target": {
            "project_root": project_root,
            "project_hash": gwt_core::paths::project_scope_hash(project_root).as_str(),
        },
        "detail": detail,
    });
    out.push_str(&serde_json::to_string_pretty(&payload).map_err(|error| {
        string_error(format!(
            "could not encode the consolidation refusal: {error}"
        ))
    })?);
    out.push('\n');
    Ok(3)
}

/// Issue #3448 AC-1: settle incomplete Works whose owner Issue is already
/// closed. Reads the local Issue cache for owner state, so a cache miss keeps
/// the Work (fail-closed via [`classify_stale_works`]). Closing goes through
/// the canonical `emit_workspace_done_event_if_absent`, which is idempotent
/// and keeps `works.json` a pure fold of the event log.
fn run_work_prune(
    repo_path: &Path,
    dry_run: bool,
    ids: &[String],
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(repo_path);
    let all_works: Vec<WorkItem> = load_workspace_work_items_from_path(&work_items_path)
        .map_err(core_error)?
        .map(|projection| projection.work_items)
        .unwrap_or_default();
    // Issue #4465 AC-4'': `ids` scopes which Works are *repaired*; canonical
    // resolution still sees every Work. Filtering both used to make a scoped
    // call silently find nothing, leaving the whole machine as the only
    // workable scope.
    let works: Vec<WorkItem> = if ids.is_empty() {
        all_works.clone()
    } else {
        all_works
            .iter()
            .filter(|item| ids.iter().any(|id| id == &item.id))
            .cloned()
            .collect()
    };

    let cache =
        crate::issue_cache::issue_cache_root_for_repo_path(repo_path).map(gwt_github::Cache::new);
    let plan = classify_stale_works(&works, |number| {
        let cache = cache.as_ref()?;
        let meta = cache.load_meta(gwt_github::IssueNumber(number))?;
        Some(meta.state != "closed")
    });

    let mode = if dry_run { "DRY-RUN" } else { "APPLIED" };
    let mut closed = 0usize;
    let mut failed = 0usize;
    for candidate in &plan.candidates {
        out.push_str(&format!(
            "  close {} — owner #{} (closed) — {}\n",
            candidate.work_id, candidate.owner_number, candidate.title
        ));
        if dry_run {
            continue;
        }
        match gwt_core::workspace_projection::emit_workspace_done_event_if_absent(
            repo_path,
            &candidate.work_id,
            UtcTimestamp::now(),
        ) {
            Ok(_) => closed += 1,
            Err(error) => {
                failed += 1;
                out.push_str(&format!(
                    "  ! {} could not be closed: {error}\n",
                    candidate.work_id
                ));
            }
        }
    }

    // Second pass: orphaned worktree-scan placeholders. They are discarded
    // rather than completed — they never represented work.
    let orphans = classify_orphaned_backfill_works(&works, |path| path.exists());
    let mut discarded = 0usize;
    for candidate in &orphans.candidates {
        out.push_str(&format!(
            "  discard {} — orphaned worktree placeholder — {}\n",
            candidate.work_id, candidate.title
        ));
        if dry_run {
            continue;
        }
        match gwt_core::workspace_projection::emit_workspace_discard_event_if_absent(
            repo_path,
            &candidate.work_id,
            UtcTimestamp::now(),
        ) {
            Ok(_) => discarded += 1,
            Err(error) => {
                failed += 1;
                out.push_str(&format!(
                    "  ! {} could not be discarded: {error}\n",
                    candidate.work_id
                ));
            }
        }
    }

    // Third pass (Issue #3684 AC-3): stale same-container duplicates of a
    // coexisting canonical Work. They deadlock `workspace.ensure` for every
    // session launched into that container, so surface and discard them here.
    let canonical_id_for = |container: &WorkspaceExecutionContainerRef| {
        gwt_core::workspace_projection::canonical_work_id(
            repo_path,
            container.branch.as_deref(),
            container.worktree_path.as_deref(),
        )
    };
    let duplicates = classify_same_container_duplicate_works(&works, &all_works, canonical_id_for);
    for candidate in &duplicates {
        out.push_str(&format!(
            "  discard {} — same-container duplicate of {} — {}\n",
            candidate.work_id, candidate.canonical_id, candidate.title
        ));
        if dry_run {
            continue;
        }
        match gwt_core::workspace_projection::emit_workspace_discard_event_if_absent(
            repo_path,
            &candidate.work_id,
            UtcTimestamp::now(),
        ) {
            Ok(_) => discarded += 1,
            Err(error) => {
                failed += 1;
                out.push_str(&format!(
                    "  ! {} could not be discarded: {error}\n",
                    candidate.work_id
                ));
            }
        }
    }

    // Fourth pass (Issue #4465 AC-3'): accreted container refs on Works that
    // are otherwise legitimate. Detaching a ref is not a close or a discard,
    // so an open owner Issue does not gate it.
    let discarded_ids = duplicates
        .iter()
        .map(|candidate| candidate.work_id.as_str())
        .collect::<Vec<_>>();
    let foreign_refs = classify_foreign_container_refs(&works, &all_works, canonical_id_for)
        .into_iter()
        .filter(|candidate| !discarded_ids.contains(&candidate.work_id.as_str()))
        .collect::<Vec<_>>();
    let mut detached = 0usize;
    for candidate in &foreign_refs {
        out.push_str(&format!(
            "  detach {} — container ref owned by {} — {}\n",
            candidate.work_id, candidate.canonical_id, candidate.title
        ));
        if dry_run {
            continue;
        }
        match gwt_core::workspace_projection::detach_foreign_container_refs(
            repo_path,
            &candidate.canonical_id,
            std::slice::from_ref(&candidate.work_id),
            |container| {
                gwt_core::workspace_projection::workspace_execution_container_same(
                    container,
                    &candidate.container,
                )
            },
        ) {
            Ok(_) => detached += 1,
            Err(error) => {
                failed += 1;
                out.push_str(&format!(
                    "  ! {} container ref could not be detached: {error}\n",
                    candidate.work_id
                ));
            }
        }
    }

    let mut reasons: std::collections::BTreeMap<&'static str, usize> = Default::default();
    for skip in &plan.skipped {
        *reasons.entry(skip.reason.as_str()).or_default() += 1;
    }
    let skip_detail = reasons
        .iter()
        .map(|(reason, count)| format!("{reason}={count}"))
        .collect::<Vec<_>>()
        .join(" ");
    out.push_str(&format!(
        "{mode}: closed_candidates={} closed={} discard_candidates={} discarded={} detach_candidates={} detached={} failed={} skipped={} [{skip_detail}]\n",
        plan.candidates.len(),
        closed,
        orphans.candidates.len() + duplicates.len(),
        discarded,
        foreign_refs.len(),
        detached,
        failed,
        plan.skipped.len(),
    ));
    if failed > 0 {
        return Ok(1);
    }
    Ok(0)
}

/// SPEC-2359 US-41 (FR-153): implement `workspace.projection_list` over a
/// caller-provided `scan_root` so the production path uses `gwt_projects_dir()`
/// and tests can pass a tempdir. `is_active_session` bridges in the live-window
/// registry from `app_runtime` (default `false` in CLI-only contexts).
fn run_projection_list_with_scan_root<F>(
    scan_root: &Path,
    config: &WorkspaceRetentionConfig,
    now: UtcTimestamp,
    stale: bool,
    all: bool,
    is_active_session: F,
    out: &mut String,
) -> Result<i32, SpecOpsError>
where
    F: Fn(&WorkspaceProjection) -> bool,
{
    let plan = classify_workspace_projections(scan_root, config, now, is_active_session)
        .map_err(core_error)?;
    let filtered = filter_projection_list(&plan, stale, all);
    out.push_str(&format!(
        "# workspace projection list (mode: {}, count: {})\n",
        list_mode_label(stale, all),
        filtered.len()
    ));
    for entry in filtered {
        let reason = entry
            .stale_reason
            .map(|r| r.as_str().to_string())
            .unwrap_or_else(|| "-".to_string());
        let action = format_prune_action(&entry.action);
        out.push_str(&format!(
            "{} | {} | {:?} | {} | {} | {}\n",
            entry.workspace_id,
            entry.project_root.display(),
            entry.lifecycle_stage,
            reason,
            action,
            entry.updated_at.to_rfc3339_seconds(),
        ));
    }
    Ok(0)
}

/// SPEC-2359 US-41 (FR-153, FR-154): implement `workspace.projection_prune`
/// over a caller-provided `scan_root`. `ids` lets the user scope the prune to
/// specific workspace IDs; empty means "every classified entry".
fn run_projection_prune_with_scan_root<F>(
    scan_root: &Path,
    config: &WorkspaceRetentionConfig,
    now: UtcTimestamp,
    dry_run: bool,
    ids: &[String],
    is_active_session: F,
    out: &mut String,
) -> Result<i32, SpecOpsError>
where
    F: Fn(&WorkspaceProjection) -> bool,
{
    let plan = classify_workspace_projections(scan_root, config, now, is_active_session)
        .map_err(core_error)?;
    let filtered: Vec<ClassifiedProjection> = if ids.is_empty() {
        plan
    } else {
        plan.into_iter()
            .filter(|item| ids.iter().any(|id| id == &item.workspace_id))
            .collect()
    };
    let mut summary = apply_prune_plan(&filtered, dry_run).map_err(core_error)?;
    let legacy_summary =
        prune_empty_workspace_state_files(scan_root, dry_run, ids).map_err(core_error)?;
    summary.archived += legacy_summary.archived;
    summary.deleted += legacy_summary.deleted;
    summary.skipped += legacy_summary.skipped;
    let mode = if dry_run { "DRY-RUN" } else { "APPLIED" };
    out.push_str(&format!(
        "{}: archive={} delete={} skip={}\n",
        mode, summary.archived, summary.deleted, summary.skipped,
    ));
    Ok(0)
}

fn prune_empty_workspace_state_files(
    scan_root: &Path,
    dry_run: bool,
    ids: &[String],
) -> gwt_core::Result<gwt_core::workspace_projection::PruneSummary> {
    let mut summary = gwt_core::workspace_projection::PruneSummary::default();
    if !ids.is_empty() {
        return Ok(summary);
    }

    let entries = match std::fs::read_dir(scan_root) {
        Ok(entries) => entries,
        Err(_) => return Ok(summary),
    };

    for entry in entries.flatten() {
        let project_dir = entry.path();
        if !project_dir.is_dir() {
            continue;
        }
        let workspace_path = project_dir.join("workspace.json");
        if !workspace_path.is_file() {
            continue;
        }
        let Ok(state) = crate::load_workspace_state(&workspace_path) else {
            continue;
        };
        if !state.windows.is_empty() {
            continue;
        }
        if !dry_run {
            std::fs::remove_file(&workspace_path).map_err(|err| {
                gwt_core::GwtError::Other(format!(
                    "failed to remove no-window workspace state {}: {}",
                    workspace_path.display(),
                    err
                ))
            })?;
            let _ = std::fs::remove_dir(&project_dir);
        }
        summary.deleted += 1;
    }

    Ok(summary)
}

fn filter_projection_list(
    plan: &[ClassifiedProjection],
    stale: bool,
    all: bool,
) -> Vec<&ClassifiedProjection> {
    if all {
        plan.iter().collect()
    } else if stale {
        plan.iter()
            .filter(|entry| {
                !matches!(
                    entry.action,
                    PruneAction::Skip {
                        reason: PruneSkipReason::NotStale,
                    }
                )
            })
            .collect()
    } else {
        plan.iter()
            .filter(|entry| matches!(entry.action, PruneAction::Archive | PruneAction::Delete))
            .collect()
    }
}

fn list_mode_label(stale: bool, all: bool) -> &'static str {
    match (stale, all) {
        (_, true) => "all",
        (true, _) => "stale-or-archived",
        _ => "actionable",
    }
}

fn format_prune_action(action: &PruneAction) -> String {
    match action {
        PruneAction::Skip { reason } => format!("skip:{:?}", reason),
        PruneAction::Archive => "archive".to_string(),
        PruneAction::Delete => "delete".to_string(),
    }
}

pub(super) fn ensure_workspace_for_agent(
    repo_path: &std::path::Path,
    input: WorkspaceEnsureInput,
) -> Result<WorkspaceEnsureResult, SpecOpsError> {
    let recovery = crate::agent_project_state::validated_workspace_recovery_session(
        repo_path,
        &input.agent_session,
    );
    let probe = probe_workspace_ensure_with_recovery(&input, &recovery);
    if !probe.executable() {
        let reason = probe.reason.as_deref().unwrap_or("unavailable");
        let refusal = crate::cli::execution_state::terminal_recovery_refusal(
            repo_path,
            &input.agent_session,
            reason,
        );
        return Err(core_error(GwtError::Other(format!(
            "workspace.ensure prerequisite probe refused: {refusal}",
        ))));
    }
    let recovery = recovery.map_err(core_error)?;
    let owner = resolve_workspace_ensure_owner(
        recovery.as_ref().map(|recovery| match recovery {
            crate::agent_project_state::ValidatedWorkspaceEnsureSession::Host(recovery) => {
                &recovery.session
            }
            crate::agent_project_state::ValidatedWorkspaceEnsureSession::Docker(recovery) => {
                &recovery.session
            }
        }),
        input.spec,
        input.issue,
    )
    .map_err(core_error)?;
    apply_validated_workspace_ensure(recovery, input, owner)
}

/// Publish one validated `workspace.ensure`. The Session may have changed since
/// `recovery` was read, so each arm revalidates it inside the held lease.
fn apply_validated_workspace_ensure(
    recovery: Option<crate::agent_project_state::ValidatedWorkspaceEnsureSession>,
    input: WorkspaceEnsureInput,
    owner: Option<String>,
) -> Result<WorkspaceEnsureResult, SpecOpsError> {
    let (result, publish_root) = match recovery {
        Some(crate::agent_project_state::ValidatedWorkspaceEnsureSession::Host(recovery)) => {
            let exact_session =
                gwt_agent::SessionExecutionIdentity::from_session(&recovery.session)
                    .map_err(|error| {
                        core_error(GwtError::Other(format!(
                            "invalid durable Host Session execution identity: {error}"
                        )))
                    })?
                    .ok_or_else(|| {
                        core_error(GwtError::Other(format!(
                            "durable Host Session {} has no execution identity",
                            recovery.session.id
                        )))
                    })?;
            let result =
                crate::cli::execution_state::with_current_projection_session_execution_identity_lease(
                    &gwt_core::paths::gwt_sessions_dir(),
                    &exact_session,
                    || {
                        revalidate_workspace_ensure_runtime(&recovery.session)?;
                        // Fence repairs with the same exact owner and Session
                        // identity as the final Work publication.
                        // Issue #3684 AC-2: detach any claim-provenance attach on
                        // same-container duplicates of the canonical Work before the
                        // mutation transaction, so a session poisoned by the pre-guard
                        // `workspace.join` trap recovers instead of staying fail-closed.
                        let work_items = load_workspace_work_items_from_path(
                            &gwt_workspace_work_items_path_for_repo_path(&recovery.project_state_root),
                        )?
                        .unwrap_or_else(|| WorkItemsProjection::empty(UtcTimestamp::now()));
                        if let Some(canonical_id) = gwt_core::workspace_projection::current_work_id(
                            &work_items,
                            &recovery.project_state_root,
                            Some(recovery.branch_identity.as_str()),
                            Some(recovery.worktree_identity.as_path()),
                        ) {
                            let healed = gwt_core::workspace_projection::heal_same_container_duplicate_claim_attachments_for_work_event_root(
                                &recovery.project_state_root,
                                &recovery.work_event_root,
                                &input.agent_session,
                                &canonical_id,
                            )?;
                            if !healed.is_empty() {
                                tracing::info!(
                                    session_id = %input.agent_session,
                                    canonical_id = %canonical_id,
                                    healed = ?healed,
                                    "workspace.ensure detached same-container duplicate claim attachments (Issue #3684)"
                                );
                            }
                            // Issue #4465 AC-2: a container ref held by a Work other than
                            // its canonical owner is accretion from branch/worktree reuse,
                            // not an authority conflict — `canonical_work_id` already
                            // names the single rightful owner. Detach the ref so the
                            // container resolves, instead of refusing the session forever.
                            // #3684's claim heal does not reach this: the stale Work keeps
                            // its own container, so it is never a whole-Work duplicate.
                            // Terminal Works retain their container history, including
                            // the provenance needed to resolve an active successor.
                            let repairable_work_ids = work_items
                                .work_items
                                .iter()
                                .filter(|item| !item.is_terminal())
                                .map(|item| item.id.clone())
                                .collect::<Vec<_>>();
                            let detached = gwt_core::workspace_projection::detach_foreign_container_refs_for_work_event_root(
                                &recovery.project_state_root,
                                &recovery.work_event_root,
                                &canonical_id,
                                &repairable_work_ids,
                                |container| workspace_execution_container_matches_recovery(container, &recovery),
                            )?;
                            if !detached.is_empty() {
                                tracing::info!(
                                    session_id = %input.agent_session,
                                    canonical_id = %canonical_id,
                                    detached = ?detached,
                                    "workspace.ensure detached foreign execution container refs (Issue #4465)"
                                );
                            }
                        }
                        transact_workspace_state_for_work_event_root_with_preflight(
                            &recovery.project_state_root,
                            &recovery.work_event_root,
                            |projection, existing, _| {
                                validate_workspace_ensure_recovery_state(
                                    &recovery,
                                    &input,
                                    owner.as_deref(),
                                    WorkspaceEnsurePolicy::HostMayBootstrap,
                                    projection,
                                    existing,
                                )
                                .map(|_| ())
                            },
                            |projection, existing, persisted| {
                                apply_workspace_ensure_transition(
                                    &recovery.project_state_root,
                                    projection,
                                    existing,
                                    persisted,
                                    &input,
                                    owner.clone(),
                                    Some(&recovery),
                                )
                            },
                        )
                    },
                )
                .map_err(|error| core_error(GwtError::Io(error)))?
                .ok_or_else(|| {
                    core_error(GwtError::Other(format!(
                        "durable Host Session {} changed before workspace.ensure publication",
                        recovery.session.id
                    )))
                })?
                .map_err(core_error)?;
            (result, recovery.project_state_root)
        }
        Some(crate::agent_project_state::ValidatedWorkspaceEnsureSession::Docker(recovery)) => {
            let exact_session =
                gwt_agent::SessionExecutionIdentity::from_session(&recovery.session)
                    .map_err(|error| {
                        core_error(GwtError::Other(format!(
                            "invalid durable Docker Session execution identity: {error}"
                        )))
                    })?
                    .ok_or_else(|| {
                        core_error(GwtError::Other(format!(
                            "durable Docker Session {} has no execution identity",
                            recovery.session.id
                        )))
                    })?;
            let result =
                crate::cli::execution_state::with_current_projection_session_execution_identity_lease(
                    &gwt_core::paths::gwt_sessions_dir(),
                    &exact_session,
                    || {
                        revalidate_workspace_ensure_runtime(&recovery.session)?;
                        transact_workspace_state_for_work_event_root_with_preflight(
                            &recovery.project_state_root,
                            &recovery.work_event_root,
                            |projection, existing, _| {
                                validate_workspace_ensure_recovery_state(
                                    &recovery,
                                    &input,
                                    owner.as_deref(),
                                    WorkspaceEnsurePolicy::DockerExistingOnly,
                                    projection,
                                    existing,
                                )
                                .map(|_| ())
                            },
                            |projection, existing, _| {
                                apply_existing_docker_workspace_ensure_transition(
                                    projection,
                                    existing,
                                    &input,
                                    owner.as_deref(),
                                    &recovery,
                                )
                            },
                        )
                    },
                )
                .map_err(|error| core_error(GwtError::Io(error)))?
                .ok_or_else(|| {
                    core_error(GwtError::Other(format!(
                        "durable Docker Session {} changed before workspace.ensure validation",
                        recovery.session.id
                    )))
                })?
                .map_err(core_error)?;
            (result, recovery.project_state_root)
        }
        None => {
            return Err(core_error(GwtError::Other(
                crate::agent_project_state::missing_session_ledger_message(&input.agent_session),
            )));
        }
    };
    publish_workspace_change(&publish_root);
    Ok(result)
}

/// Refuse a Session whose runtime was replaced after `validated` was read.
///
/// The execution identity fenced by the lease does not carry the runtime target
/// or the Docker binding, so call this while the Session lease is held (Issue
/// #3393 T-614).
fn revalidate_workspace_ensure_runtime(
    validated: &gwt_agent::Session,
) -> gwt_core::error::Result<()> {
    let path = gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", validated.id));
    let current = gwt_agent::Session::load(&path)?;
    if current.runtime_target != validated.runtime_target
        || current.docker_runtime_binding != validated.docker_runtime_binding
    {
        return Err(GwtError::Other(format!(
            "Session {} runtime target or Docker binding changed before workspace.ensure publication; retry workspace.ensure",
            validated.id
        )));
    }
    Ok(())
}

/// Side-effect-free prerequisite evaluator shared by `execution.status` and
/// the `workspace.ensure` mutation preflight.
pub(crate) fn probe_workspace_ensure(
    repo_path: &Path,
    input: &WorkspaceEnsureInput,
) -> crate::cli::governance::RecoveryProbe {
    let recovery = crate::agent_project_state::validated_workspace_recovery_session(
        repo_path,
        &input.agent_session,
    );
    probe_workspace_ensure_with_recovery(input, &recovery)
}

fn probe_workspace_ensure_with_recovery(
    input: &WorkspaceEnsureInput,
    recovery: &gwt_core::error::Result<
        Option<crate::agent_project_state::ValidatedWorkspaceEnsureSession>,
    >,
) -> crate::cli::governance::RecoveryProbe {
    use crate::cli::governance::{
        GovernanceCause, GovernanceEffect, GovernanceMetadata, RecoveryProbe,
    };
    let protected = |cause| GovernanceMetadata {
        effect: Some(GovernanceEffect::Protected),
        cause,
        retryable: Some(false),
        ..GovernanceMetadata::default()
    };
    let recovery = match recovery {
        Ok(Some(recovery)) => recovery,
        Ok(None) => {
            return RecoveryProbe::unavailable(
                "workspace.ensure",
                protected(Some(GovernanceCause::ManagedIdentity)),
                crate::agent_project_state::missing_session_ledger_message(&input.agent_session),
            )
        }
        Err(error) => {
            return RecoveryProbe::unavailable(
                "workspace.ensure",
                protected(Some(GovernanceCause::Authority)),
                error.to_string(),
            )
        }
    };
    let (recovery, policy) = match recovery {
        crate::agent_project_state::ValidatedWorkspaceEnsureSession::Host(recovery) => {
            (recovery, WorkspaceEnsurePolicy::HostMayBootstrap)
        }
        crate::agent_project_state::ValidatedWorkspaceEnsureSession::Docker(recovery) => {
            (recovery, WorkspaceEnsurePolicy::DockerExistingOnly)
        }
    };
    let owner =
        match resolve_workspace_ensure_owner(Some(&recovery.session), input.spec, input.issue) {
            Ok(owner) => owner,
            Err(error) => {
                return RecoveryProbe::unavailable(
                    "workspace.ensure",
                    protected(Some(GovernanceCause::ManagedIdentity)),
                    error.to_string(),
                )
            }
        };
    let projection_path = gwt_workspace_projection_path_for_repo_path(&recovery.project_state_root);
    let work_items_path = gwt_workspace_work_items_path_for_repo_path(&recovery.project_state_root);
    let projection = match load_workspace_projection_from_path(&projection_path) {
        Ok(Some(projection)) => projection,
        Ok(None) => WorkspaceProjection::default_for_project(&recovery.project_state_root),
        Err(error) => {
            return RecoveryProbe::unavailable(
                "workspace.ensure",
                protected(Some(GovernanceCause::StructuralGovernance)),
                error.to_string(),
            )
        }
    };
    let work_items = match load_workspace_work_items_from_path(&work_items_path) {
        Ok(Some(work_items)) => work_items,
        Ok(None) => WorkItemsProjection::empty(UtcTimestamp::now()),
        Err(error) => {
            return RecoveryProbe::unavailable(
                "workspace.ensure",
                protected(Some(GovernanceCause::StructuralGovernance)),
                error.to_string(),
            )
        }
    };
    let generation = recovery
        .session
        .execution_binding
        .as_ref()
        .map(|binding| binding.identity.generation_id.clone());
    let governance = GovernanceMetadata {
        effect: Some(GovernanceEffect::Protected),
        fingerprint: Some(format!(
            "workspace.ensure:{}:{}",
            input.agent_session,
            generation.as_deref().unwrap_or("unbound")
        )),
        retryable: Some(true),
        repository_target: recovery.session.repo_hash.clone(),
        target_state: Some("workspace_assignment".to_string()),
        execution_generation: generation,
        ..GovernanceMetadata::default()
    };
    match validate_workspace_ensure_recovery_state(
        recovery,
        input,
        owner.as_deref(),
        policy,
        &projection,
        &work_items,
    ) {
        Ok(authority) if authority.requires_mutation() => {
            RecoveryProbe::available("workspace.ensure", governance)
        }
        Ok(_) => RecoveryProbe::satisfied("workspace.ensure", governance),
        Err(error) => RecoveryProbe::unavailable(
            "workspace.ensure",
            GovernanceMetadata {
                cause: Some(GovernanceCause::DomainInvalid),
                ..governance
            },
            error.to_string(),
        ),
    }
}

/// Canonical, explicit status candidate used only for read-only diagnosis.
/// Mutation callers must pass their real request to [`probe_workspace_ensure`].
pub(crate) fn workspace_ensure_status_candidate(session_id: &str) -> WorkspaceEnsureInput {
    WorkspaceEnsureInput {
        agent_session: session_id.to_string(),
        title_summary: "Recovered Work".to_string(),
        current_focus: None,
        spec: None,
        issue: None,
        topic: None,
        boundary: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceEnsurePolicy {
    HostMayBootstrap,
    DockerExistingOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WorkspaceEnsureAuthorityState {
    Missing {
        canonical_id: String,
    },
    ExactExisting {
        canonical_id: String,
        canonicalize_work_agent_id: bool,
        canonicalize_work_owner: bool,
        materialize_worktree_anchor: bool,
    },
}

impl WorkspaceEnsureAuthorityState {
    fn canonical_id(&self) -> &str {
        match self {
            Self::Missing { canonical_id } | Self::ExactExisting { canonical_id, .. } => {
                canonical_id
            }
        }
    }

    fn requires_mutation(&self) -> bool {
        match self {
            Self::Missing { .. } => true,
            Self::ExactExisting {
                canonicalize_work_agent_id,
                canonicalize_work_owner,
                materialize_worktree_anchor,
                ..
            } => {
                *canonicalize_work_agent_id
                    || *canonicalize_work_owner
                    || *materialize_worktree_anchor
            }
        }
    }
}

fn workspace_ensure_agent_identity_matches(
    stored: Option<&str>,
    durable: &gwt_agent::AgentId,
) -> bool {
    let Some(stored) = stored.filter(|value| !value.is_empty()) else {
        return false;
    };
    if stored.eq_ignore_ascii_case(gwt_core::workspace_projection::SHELL_WORK_AGENT_ID) {
        return false;
    }
    let resolved_durable = match durable {
        gwt_agent::AgentId::Custom(expected) => gwt_agent::resolve_agent_id(expected)
            .filter(|agent| !matches!(agent, gwt_agent::AgentId::Custom(_))),
        _ => None,
    };
    let durable = resolved_durable.as_ref().unwrap_or(durable);
    match durable {
        gwt_agent::AgentId::Custom(expected) => stored == expected,
        _ => gwt_agent::resolve_agent_id(stored).as_ref() == Some(durable),
    }
}

/// Canonicalize a stored Work owner onto the durable `SPEC-<n>` spelling.
///
/// Two legacy spellings reach the same SPEC owner and are safe to upgrade:
/// `Issue #<n>` (a Work started as a plain Issue that later gained the
/// SPEC label) and `SPEC #<n>` (SPEC #3431 FR-070 — the spelling the
/// knowledge-launch wizard stamped before it was aligned with the binding).
/// Both are one-way: nothing downgrades a durable SPEC owner.
///
/// Issue #4479 AC-2: an unset stored owner is a third case, and it is neither
/// a downgrade nor a spelling conflict — it is missing information. Refusing it
/// left the worktree-scan placeholders of #4477 unusable: `workspace.update`
/// only writes status / purpose / focus, `workspace.join` attaches without
/// writing an owner, and no operation anywhere could set one, so the owning
/// agent and the PM were equally stuck. Adopting the durable owner strictly
/// adds information and is the only write that can close that gap.
fn workspace_ensure_can_upgrade_owner(stored: Option<&str>, durable: Option<&str>) -> bool {
    if durable.is_some() && stored.map(str::trim).unwrap_or_default().is_empty() {
        return true;
    }
    gwt_core::workspace_projection::can_upgrade_work_owner(stored, durable)
}

fn workspace_ensure_shadow_is_historical(item: &WorkItem, current_session: &str) -> bool {
    !item
        .agents
        .iter()
        .any(|agent| agent.session_id == current_session)
        && (item.is_terminal() || item.status_category == WorkspaceStatusCategory::Idle)
}

fn reject_discarded_session_attachment(
    work_items: &WorkItemsProjection,
    session_id: &str,
) -> gwt_core::error::Result<()> {
    if let Some(work) = work_items.work_items.iter().find(|work| {
        work.discarded
            && work
                .agents
                .iter()
                .any(|agent| agent.session_id == session_id)
    }) {
        return Err(GwtError::Other(format!(
            "Session {session_id} belongs to discarded Work {}; start a new Session for the successor",
            work.id
        )));
    }
    Ok(())
}

fn validate_workspace_ensure_recovery_state(
    recovery: &crate::agent_project_state::ValidatedWorkspaceRecoverySession,
    input: &WorkspaceEnsureInput,
    expected_owner: Option<&str>,
    policy: WorkspaceEnsurePolicy,
    projection: &WorkspaceProjection,
    existing: &WorkItemsProjection,
) -> gwt_core::error::Result<WorkspaceEnsureAuthorityState> {
    // Issue #3393 T-614: only a Host Session without a Docker binding may
    // bootstrap or repair. A leftover binding means the runtime is ambiguous.
    if policy == WorkspaceEnsurePolicy::HostMayBootstrap
        && (recovery.session.runtime_target != gwt_agent::LaunchRuntimeTarget::Host
            || recovery.session.docker_runtime_binding.is_some())
    {
        return Err(GwtError::Other(format!(
            "Host Session {} still carries a Docker binding, so workspace.ensure cannot trust its runtime; relaunch the Work to start a Session with one runtime",
            input.agent_session
        )));
    }
    let canonical_id = gwt_core::workspace_projection::current_work_id(
        existing,
        &recovery.project_state_root,
        Some(recovery.branch_identity.as_str()),
        Some(recovery.worktree_identity.as_path()),
    )
    .ok_or_else(|| {
        GwtError::Other(format!(
            "canonical Work identity is unavailable for Session {}",
            input.agent_session
        ))
    })?;
    let durable_agent_id = recovery.session.agent_id.command();
    let session_rows = projection
        .agents
        .iter()
        .filter(|agent| agent.session_id == input.agent_session)
        .collect::<Vec<_>>();
    if session_rows.len() > 1 {
        return Err(GwtError::Other(format!(
            "projection authority for Session {} is ambiguous",
            input.agent_session
        )));
    }
    for agent in session_rows {
        let identity_matches = agent
            .branch
            .as_deref()
            .map(crate::agent_project_state::canonical_branch_identity)
            .as_deref()
            == Some(recovery.branch_identity.as_str())
            && agent
                .worktree_path
                .as_deref()
                .map(crate::agent_project_state::normalize_mutation_path)
                .as_deref()
                == Some(recovery.worktree_identity.as_path());
        if !identity_matches {
            return Err(GwtError::Other(format!(
                "projection identity mismatch for Session {}",
                input.agent_session
            )));
        }
        if !workspace_ensure_agent_identity_matches(
            Some(agent.agent_id.as_str()),
            &recovery.session.agent_id,
        ) {
            return Err(GwtError::Other(format!(
                "projection agent identity mismatch for Session {}: durable={}, projection={}",
                input.agent_session, durable_agent_id, agent.agent_id
            )));
        }
        if agent.is_assigned() && agent.workspace_id.as_deref() != Some(canonical_id.as_str()) {
            return Err(GwtError::Other(format!(
                "Session {} has a noncanonical Workspace assignment",
                input.agent_session
            )));
        }
        if agent.is_unassigned() && agent.workspace_id.is_some() {
            return Err(GwtError::Other(format!(
                "Session {} has an ambiguous Unassigned Workspace id",
                input.agent_session
            )));
        }
    }
    if projection
        .latest_agent_for_session(&input.agent_session)
        .is_none()
        && policy == WorkspaceEnsurePolicy::HostMayBootstrap
        && recovery.session.execution_binding.is_none()
    {
        return Err(GwtError::Other(format!(
            "workspace.ensure bootstrap requires a current durable execution binding for Session {}",
            input.agent_session
        )));
    }
    // Issue #3684 AC-2: a claim-provenance attach on a same-container
    // duplicate of the canonical Work is healable poison (the pre-guard
    // `workspace.join` trap), not an authority conflict. `workspace.ensure`
    // detaches it before its mutation transaction; every other noncanonical
    // attach stays fail-closed.
    let mut healable_duplicate_ids = Vec::new();
    for item in existing.work_items.iter().filter(|item| {
        item.id != canonical_id
            && item
                .agents
                .iter()
                .any(|agent| agent.session_id == input.agent_session)
    }) {
        let healable = policy == WorkspaceEnsurePolicy::HostMayBootstrap
            && item.agents.iter().any(|agent| {
                agent.session_id == input.agent_session
                    && agent.attached_by == Some(WorkEventKind::Claim)
            })
            && !item.execution_containers.is_empty()
            && item.execution_containers.iter().all(|container| {
                workspace_execution_container_matches_recovery(container, recovery)
            });
        if !healable {
            return Err(GwtError::Other(format!(
                "Session {} is already attached to noncanonical Work {}",
                input.agent_session, item.id
            )));
        }
        healable_duplicate_ids.push(item.id.clone());
    }
    let canonical_items = existing
        .work_items
        .iter()
        .filter(|item| item.id == canonical_id)
        .collect::<Vec<_>>();
    if canonical_items.len() > 1 {
        return Err(GwtError::Other(format!(
            "canonical Work {canonical_id} is ambiguous"
        )));
    }
    let Some(item) = canonical_items.first().copied() else {
        if existing.work_items.iter().any(|item| {
            item.execution_containers.iter().any(|container| {
                workspace_execution_container_matches_recovery(container, recovery)
            })
        }) {
            return Err(GwtError::Other(format!(
                "canonical execution container for Session {} is attached to another Work",
                input.agent_session
            )));
        }
        if policy == WorkspaceEnsurePolicy::DockerExistingOnly {
            return Err(GwtError::Other(format!(
                "Docker workspace.ensure for Session {} cannot recover a missing Work; the originating launch must remain failed",
                input.agent_session
            )));
        }
        return Ok(WorkspaceEnsureAuthorityState::Missing { canonical_id });
    };
    if item.is_terminal() {
        return Err(GwtError::Other(format!(
            "canonical Work {canonical_id} is terminal"
        )));
    }
    let canonicalize_work_owner = item.owner.as_deref() != expected_owner;
    if canonicalize_work_owner
        && !workspace_ensure_can_upgrade_owner(item.owner.as_deref(), expected_owner)
    {
        // Issue #4479 AC-3: name the route out. An unset stored owner is
        // adopted above, so what reaches here is a real competing claim: this
        // container's canonical Work already belongs to another owner. Stating
        // only the disagreement is what stranded #4477 — the same dead end
        // #4444 is about — and naming an operation that does not exist is the
        // dead end #4396 / #4465 burned agents on, so every operation below is
        // one `gwtd` already accepts.
        return Err(GwtError::Other(format!(
            "canonical Work {canonical_id} owner mismatch: durable={}, stored={}. \
             The stored owner is another owner's claim on this container, and \
             workspace.ensure never reassigns one. Inspect it with \
             workspace.candidates; if the stored owner's Issue is already \
             closed, release the Work with workspace.work_prune \
             params.ids=[\"{canonical_id}\"] (dry-run by default; pass \
             params.dry_run=false to apply) and retry workspace.ensure. If that \
             Issue is still open, two owners share one branch and the launch \
             itself is wrong: report it on the Board instead of retrying",
            expected_owner.unwrap_or("<none>"),
            item.owner.as_deref().unwrap_or("<none>")
        )));
    }
    let session_refs = item
        .agents
        .iter()
        .filter(|agent| agent.session_id == input.agent_session)
        .collect::<Vec<_>>();
    if session_refs.len() > 1 {
        return Err(GwtError::Other(format!(
            "canonical Work {canonical_id} has ambiguous Session agent refs"
        )));
    }
    let session_ref = session_refs.first().copied();
    // Issue #3393 T-613: Docker only confirms an exact existing assignment.
    // Attaching a missing ref would be a bootstrap, which is Host-only.
    if session_ref.is_none() && policy == WorkspaceEnsurePolicy::DockerExistingOnly {
        return Err(GwtError::Other(format!(
            "Docker workspace.ensure cannot attach the missing Session ref of {} to canonical Work {canonical_id}; the originating launch must remain failed, so relaunch the Work from gwt",
            input.agent_session
        )));
    }
    if let Some(session_ref) = session_ref {
        if !workspace_ensure_agent_identity_matches(
            session_ref.agent_id.as_deref(),
            &recovery.session.agent_id,
        ) {
            return Err(GwtError::Other(format!(
                "Work agent identity mismatch for Session {}: durable={}, stored={}",
                input.agent_session,
                durable_agent_id,
                session_ref.agent_id.as_deref().unwrap_or("<none>")
            )));
        }
    }
    let matching_containers = item
        .execution_containers
        .iter()
        .filter(|container| workspace_execution_container_matches_recovery(container, recovery))
        .count();
    // Shared history can retain only another Host's anchor or a pathless ref.
    // Materialize this Host's anchor from its validated bound Session, never
    // from CWD or a portable/foreign ref. Preserve every existing host path.
    let materialize_worktree_anchor = matching_containers == 0
        && policy == WorkspaceEnsurePolicy::HostMayBootstrap
        && recovery.session.execution_binding.is_some()
        && session_ref.is_some()
        && expected_owner.is_some()
        && item.owner.as_deref() == expected_owner
        && !item.execution_containers.is_empty()
        && item.execution_containers.iter().all(|container| {
            container
                .branch
                .as_deref()
                .map(crate::agent_project_state::canonical_branch_identity)
                .as_deref()
                == Some(recovery.branch_identity.as_str())
        });
    if matching_containers != 1 && !materialize_worktree_anchor {
        let candidates = item
            .execution_containers
            .iter()
            .map(|container| {
                format!(
                    "branch={}, worktree_path={}",
                    container.branch.as_deref().unwrap_or("<missing>"),
                    container
                        .worktree_path
                        .as_deref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| "<missing>".to_string())
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        return Err(GwtError::Other(format!(
            "canonical Work {canonical_id} has ambiguous exact execution containers: found {matching_containers}, expected branch={}, worktree_path={}; candidates: [{candidates}]",
            recovery.branch_identity, recovery.worktree_identity.display()
        )));
    }
    let conflicting_work_ids = existing
        .work_items
        .iter()
        .filter(|other| {
            other.id != canonical_id
                && !healable_duplicate_ids.contains(&other.id)
                && !workspace_ensure_shadow_is_historical(other, &input.agent_session)
                && other.execution_containers.iter().any(|container| {
                    workspace_execution_container_matches_recovery(container, recovery)
                })
        })
        .map(|other| other.id.as_str())
        .collect::<Vec<_>>();
    // Issue #4465 AC-2: on the Host these refs are accretion from branch or
    // worktree reuse, not an authority conflict — the canonical Work above is
    // incomplete and holds this container exactly once, so `canonical_work_id`
    // already names the single rightful owner. The Host arm detaches the
    // foreign refs before its mutation transaction, so the session recovers
    // instead of staying fail-closed forever. Docker never bootstraps and
    // cannot repair state, so it still refuses.
    if !conflicting_work_ids.is_empty() && policy == WorkspaceEnsurePolicy::DockerExistingOnly {
        // AC-5 / AC-6' / AC-9: name the Works to repair, the operation that
        // repairs them, and a route that exists. The previous text named
        // `workspace.prune`, which has never been an operation — #4396 and
        // #4465 both burned agents on that dead end. Issue #3684 and #4465 are
        // this refusal's provenance; they stay here rather than in the message,
        // because #3684 closed on 2026-08-27 and a closed Issue is one more
        // dead end for whoever reads the refusal (#4396).
        return Err(GwtError::Other(format!(
            "canonical execution container for Session {} is ambiguous across Works: {}; these hold a container ref owned by canonical Work {}. Detach the stale refs with workspace.work_prune params.ids=[{}] (dry-run by default; pass params.dry_run=false to apply), then retry workspace.ensure. work_prune reports the repair as detached=N; closed_candidates and skipped count a different pass and do not mean the detach failed. To inspect first, run workspace.candidates; to attach explicitly without repairing, run workspace.join params.workspace_id=\"{}\"",
            input.agent_session,
            conflicting_work_ids.join(", "),
            canonical_id,
            conflicting_work_ids
                .iter()
                .map(|id| format!("\"{id}\""))
                .collect::<Vec<_>>()
                .join(", "),
            canonical_id,
        )));
    }
    if policy == WorkspaceEnsurePolicy::DockerExistingOnly {
        let exact_assigned = projection
            .latest_agent_for_session(&input.agent_session)
            .is_some_and(|agent| {
                agent.is_assigned() && agent.workspace_id.as_deref() == Some(canonical_id.as_str())
            });
        if !exact_assigned {
            return Err(GwtError::Other(format!(
                "Docker workspace.ensure for Session {} requires an exact existing assignment; the originating launch must remain failed",
                input.agent_session
            )));
        }
    }
    Ok(WorkspaceEnsureAuthorityState::ExactExisting {
        canonicalize_work_agent_id: session_ref.and_then(|agent| agent.agent_id.as_deref())
            != Some(durable_agent_id),
        canonicalize_work_owner,
        materialize_worktree_anchor,
        canonical_id,
    })
}

fn workspace_execution_container_matches_recovery(
    container: &WorkspaceExecutionContainerRef,
    recovery: &crate::agent_project_state::ValidatedWorkspaceRecoverySession,
) -> bool {
    // Relative roots need their immutable source context. Resolving them
    // against reader CWD would duplicate the durable absolute anchor.
    if container.worktree_path.as_deref().is_none_or(|path| {
        !gwt_core::paths::normalize_windows_child_process_path(path).is_absolute()
    }) {
        return false;
    }
    let branch_matches = container
        .branch
        .as_deref()
        .map(crate::agent_project_state::canonical_branch_identity)
        .as_deref()
        == Some(recovery.branch_identity.as_str());
    let worktree_matches = container
        .worktree_path
        .as_deref()
        .map(crate::agent_project_state::normalize_mutation_path)
        .as_deref()
        == Some(recovery.worktree_identity.as_path());
    branch_matches && worktree_matches
}

#[allow(clippy::too_many_arguments)]
fn apply_workspace_ensure_transition(
    work_identity_root: &Path,
    projection: &mut WorkspaceProjection,
    existing: &WorkItemsProjection,
    persisted: bool,
    input: &WorkspaceEnsureInput,
    owner: Option<String>,
    recovery: Option<&crate::agent_project_state::ValidatedWorkspaceRecoverySession>,
) -> gwt_core::error::Result<(WorkspaceEnsureResult, Vec<WorkEvent>)> {
    if let Some(recovery) = recovery {
        return apply_session_bound_workspace_ensure_transition(
            projection, existing, input, owner, recovery,
        );
    }
    if projection
        .latest_agent_for_session(&input.agent_session)
        .is_none()
    {
        let Some(recovery) = recovery else {
            return Err(GwtError::Other(format!(
                "agent session not found: {}",
                input.agent_session
            )));
        };
        if recovery.session.execution_binding.is_none() {
            return Err(GwtError::Other(format!(
                "workspace.ensure bootstrap requires a current durable execution binding for Session {}",
                input.agent_session
            )));
        }
        crate::cli::hook::register_session_in_projection(
            projection,
            &recovery.session,
            UtcTimestamp::now(),
        );
    }
    let mut agent = projection
        .latest_agent_for_session(&input.agent_session)
        .cloned()
        .ok_or_else(|| {
            GwtError::Other(format!("agent session not found: {}", input.agent_session))
        })?;
    if let Some(recovery) = recovery {
        let session_rows_match = projection
            .agents
            .iter()
            .filter(|stored| stored.session_id == input.agent_session)
            .all(|stored| {
                stored.branch.as_deref() == Some(recovery.branch_identity.as_str())
                    && stored
                        .worktree_path
                        .as_deref()
                        .and_then(|path| dunce::canonicalize(path).ok())
                        .as_deref()
                        == Some(recovery.worktree_identity.as_path())
            });
        if !session_rows_match {
            return Err(GwtError::Other(format!(
                "projection identity mismatch for Session {}",
                input.agent_session
            )));
        }
        agent.branch = Some(recovery.branch_identity.clone());
        agent.worktree_path = Some(recovery.worktree_identity.clone());
        for stored in projection
            .agents
            .iter_mut()
            .filter(|stored| stored.session_id == input.agent_session)
        {
            stored.branch = agent.branch.clone();
            stored.worktree_path = agent.worktree_path.clone();
        }
    }
    let canonical_id = gwt_core::workspace_projection::current_work_id(
        existing,
        work_identity_root,
        recovery
            .map(|recovery| recovery.branch_identity.as_str())
            .or(agent.branch.as_deref()),
        recovery
            .map(|recovery| recovery.worktree_identity.as_path())
            .or(agent.worktree_path.as_deref()),
    );
    let session_bound_canonical = recovery.is_some() && canonical_id.is_some();
    if session_bound_canonical
        && agent.is_assigned()
        && agent.workspace_id.as_deref() != canonical_id.as_deref()
    {
        return Err(GwtError::Other(format!(
            "Session {} has a noncanonical Workspace assignment",
            input.agent_session
        )));
    }
    let noncanonical_work_ids = if session_bound_canonical {
        existing
            .work_items
            .iter()
            .filter(|item| {
                Some(item.id.as_str()) != canonical_id.as_deref()
                    && item
                        .agents
                        .iter()
                        .any(|agent| agent.session_id == input.agent_session)
            })
            .map(|item| item.id.clone())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    if !noncanonical_work_ids.is_empty() {
        return Err(GwtError::Other(format!(
            "Session {} is already attached to noncanonical Work {}",
            input.agent_session,
            noncanonical_work_ids.join(", ")
        )));
    }

    if agent.is_assigned() {
        if let Some(workspace_id) = agent.workspace_id.as_deref() {
            let assignment_is_canonical =
                !session_bound_canonical || canonical_id.as_deref() == Some(workspace_id);
            if assignment_is_canonical {
                let existing_item = persisted
                    .then(|| {
                        existing
                            .work_items
                            .iter()
                            .find(|item| item.id == workspace_id && item.is_incomplete())
                    })
                    .flatten();
                if let Some(item) = existing_item {
                    apply_workspace_item_to_projection(projection, item);
                }
                assign_agent_to_workspace(
                    projection,
                    &input.agent_session,
                    workspace_id,
                    input.current_focus.clone(),
                    Some(input.title_summary.clone()),
                )
                .map_err(spec_ops_as_core_error)?;
                let events = existing_item
                    .is_none()
                    .then(|| workspace_start_event(workspace_id, input, owner.clone(), &agent))
                    .into_iter()
                    .collect();
                return Ok((
                    WorkspaceEnsureResult {
                        workspace_id: workspace_id.to_string(),
                        disposition: WorkspaceEnsureDisposition::AlreadyAssigned,
                    },
                    events,
                ));
            }
        }
    }

    if let Some(item) = canonical_id.as_deref().and_then(|canonical_id| {
        existing
            .work_items
            .iter()
            .find(|item| item.is_incomplete() && item.id == canonical_id)
    }) {
        let workspace_id = item.id.clone();
        assign_agent_to_workspace(
            projection,
            &input.agent_session,
            &workspace_id,
            input.current_focus.clone(),
            Some(input.title_summary.clone()),
        )
        .map_err(spec_ops_as_core_error)?;
        apply_workspace_item_to_projection(projection, item);
        let events = vec![workspace_join_event(
            &workspace_id,
            input,
            owner.clone(),
            &agent,
        )];
        return Ok((
            WorkspaceEnsureResult {
                workspace_id,
                disposition: WorkspaceEnsureDisposition::Joined,
            },
            events,
        ));
    }

    let ensure_text = workspace_ensure_text(input, owner.as_deref());
    if !session_bound_canonical {
        if let Some(item) =
            best_workspace_candidate(&existing.work_items, &ensure_text, owner.as_deref())
        {
            let workspace_id = item.id.clone();
            assign_agent_to_workspace(
                projection,
                &input.agent_session,
                &workspace_id,
                input.current_focus.clone(),
                Some(input.title_summary.clone()),
            )
            .map_err(spec_ops_as_core_error)?;
            apply_workspace_item_to_projection(projection, item);
            let event = workspace_join_event(&workspace_id, input, owner.clone(), &agent);
            return Ok((
                WorkspaceEnsureResult {
                    workspace_id,
                    disposition: WorkspaceEnsureDisposition::Joined,
                },
                vec![event],
            ));
        }
    }

    let (workspace_id, event) =
        create_workspace_for_agent(work_identity_root, projection, input, owner, &agent)
            .map_err(spec_ops_as_core_error)?;
    Ok((
        WorkspaceEnsureResult {
            workspace_id,
            disposition: WorkspaceEnsureDisposition::Created,
        },
        vec![event],
    ))
}

fn apply_session_bound_workspace_ensure_transition(
    projection: &mut WorkspaceProjection,
    existing: &WorkItemsProjection,
    input: &WorkspaceEnsureInput,
    owner: Option<String>,
    recovery: &crate::agent_project_state::ValidatedWorkspaceRecoverySession,
) -> gwt_core::error::Result<(WorkspaceEnsureResult, Vec<WorkEvent>)> {
    let authority = validate_workspace_ensure_recovery_state(
        recovery,
        input,
        owner.as_deref(),
        WorkspaceEnsurePolicy::HostMayBootstrap,
        projection,
        existing,
    )?;
    let had_exact_assignment = projection
        .latest_agent_for_session(&input.agent_session)
        .is_some_and(|agent| {
            agent.is_assigned() && agent.workspace_id.as_deref() == Some(authority.canonical_id())
        });
    let was_assigned = projection
        .latest_agent_for_session(&input.agent_session)
        .is_some_and(WorkspaceAgentSummary::is_assigned);
    if projection
        .latest_agent_for_session(&input.agent_session)
        .is_none()
    {
        crate::cli::hook::register_session_in_projection(
            projection,
            &recovery.session,
            UtcTimestamp::now(),
        );
    }
    let mut agent = projection
        .latest_agent_for_session(&input.agent_session)
        .cloned()
        .ok_or_else(|| {
            GwtError::Other(format!("agent session not found: {}", input.agent_session))
        })?;
    agent.agent_id = recovery.session.agent_id.command().to_string();
    agent.branch = Some(recovery.branch_identity.clone());
    agent.worktree_path = Some(recovery.worktree_identity.clone());
    if let Some(stored) = projection.latest_agent_for_session_mut(&input.agent_session) {
        stored.agent_id = agent.agent_id.clone();
        stored.branch = agent.branch.clone();
        stored.worktree_path = agent.worktree_path.clone();
    }

    match authority {
        WorkspaceEnsureAuthorityState::ExactExisting {
            canonical_id,
            canonicalize_work_agent_id,
            canonicalize_work_owner,
            materialize_worktree_anchor,
        } => {
            let item = existing
                .work_items
                .iter()
                .find(|item| item.id == canonical_id)
                .ok_or_else(|| {
                    GwtError::Other(format!(
                        "canonical Work {canonical_id} disappeared during workspace.ensure"
                    ))
                })?;
            apply_workspace_item_to_projection(projection, item);
            if canonicalize_work_owner {
                projection.owner = owner.clone();
            }
            assign_agent_to_workspace(
                projection,
                &input.agent_session,
                &canonical_id,
                input.current_focus.clone(),
                Some(input.title_summary.clone()),
            )
            .map_err(spec_ops_as_core_error)?;
            let events = if canonicalize_work_agent_id
                || canonicalize_work_owner
                || materialize_worktree_anchor
            {
                let mut event = workspace_authority_correction_event(
                    item,
                    &input.agent_session,
                    recovery.session.agent_id.command(),
                    !had_exact_assignment,
                    if canonicalize_work_owner {
                        owner.as_deref()
                    } else {
                        None
                    },
                )?;
                if materialize_worktree_anchor {
                    // Carry the verified owner into the locked publication. A
                    // replayed path alone cannot undo a previous detachment.
                    event.owner.clone_from(&item.owner);
                    event.execution_container = Some(WorkspaceExecutionContainerRef {
                        branch: Some(recovery.branch_identity.clone()),
                        worktree_path: Some(recovery.worktree_identity.clone()),
                        pr_number: None,
                        pr_url: None,
                        pr_state: None,
                    });
                }
                vec![event]
            } else {
                Vec::new()
            };
            Ok((
                WorkspaceEnsureResult {
                    workspace_id: canonical_id,
                    disposition: WorkspaceEnsureDisposition::AlreadyAssigned,
                },
                events,
            ))
        }
        WorkspaceEnsureAuthorityState::Missing { canonical_id } => {
            let (workspace_id, event) = create_workspace_for_agent(
                &recovery.project_state_root,
                projection,
                input,
                owner,
                &agent,
            )
            .map_err(spec_ops_as_core_error)?;
            if workspace_id != canonical_id {
                return Err(GwtError::Other(format!(
                    "canonical Work identity changed during workspace.ensure: expected {canonical_id}, got {workspace_id}"
                )));
            }
            Ok((
                WorkspaceEnsureResult {
                    workspace_id,
                    disposition: if was_assigned {
                        WorkspaceEnsureDisposition::AlreadyAssigned
                    } else {
                        WorkspaceEnsureDisposition::Created
                    },
                },
                vec![event],
            ))
        }
    }
}

fn owner_from_spec_or_issue(spec: Option<u64>, issue: Option<u64>) -> Option<String> {
    spec.map(|number| ExecutionOwnerKey {
        kind: ExecutionOwnerKind::Spec,
        number,
    })
    .or_else(|| {
        issue.map(|number| ExecutionOwnerKey {
            kind: ExecutionOwnerKind::Issue,
            number,
        })
    })
    .map(ExecutionOwnerKey::canonical_work_owner_label)
}

fn resolve_workspace_ensure_owner(
    session: Option<&gwt_agent::Session>,
    spec: Option<u64>,
    issue: Option<u64>,
) -> gwt_core::error::Result<Option<String>> {
    if spec.is_some() && issue.is_some() {
        return Err(GwtError::Other(
            "workspace.ensure accepts only one of spec or issue".to_string(),
        ));
    }
    let explicit = owner_from_spec_or_issue(spec, issue);
    let Some(session) = session else {
        return Ok(explicit);
    };
    if let Some(binding) = session.execution_binding.as_ref() {
        let kind = match binding.owner_kind.as_str() {
            "spec" => ExecutionOwnerKind::Spec,
            "issue" => ExecutionOwnerKind::Issue,
            _ => {
                return Err(GwtError::Other(
                    "invalid durable Session owner kind".to_string(),
                ))
            }
        };
        let durable = ExecutionOwnerKey {
            kind,
            number: binding.owner_number,
        }
        .canonical_work_owner_label();
        // Issue #9845: the number names the owner. A SPEC is an Issue too, so
        // the kind that the Session keeps stands.
        if spec
            .or(issue)
            .is_some_and(|number| number != binding.owner_number)
        {
            return Err(GwtError::Other(format!(
                "workspace.ensure owner mismatch: durable={durable}, requested={}. Leave out spec and issue, or pass {}:{}",
                explicit.as_deref().unwrap_or_default(),
                binding.owner_kind,
                binding.owner_number
            )));
        }
        return Ok(Some(durable));
    }
    if let Some(number) = session.linked_issue_number {
        if spec.is_some_and(|requested| requested != number)
            || issue.is_some_and(|requested| requested != number)
        {
            return Err(GwtError::Other(format!(
                "workspace.ensure owner mismatch: durable={number}, requested={}. Leave out spec and issue, or pass issue:{number}",
                spec.or(issue).unwrap_or_default()
            )));
        }
        return Ok(explicit.or_else(|| owner_from_spec_or_issue(None, Some(number))));
    }
    Ok(explicit)
}

fn apply_existing_docker_workspace_ensure_transition(
    projection: &mut WorkspaceProjection,
    existing: &WorkItemsProjection,
    input: &WorkspaceEnsureInput,
    owner: Option<&str>,
    recovery: &crate::agent_project_state::ValidatedWorkspaceRecoverySession,
) -> gwt_core::error::Result<(WorkspaceEnsureResult, Vec<WorkEvent>)> {
    let authority = validate_workspace_ensure_recovery_state(
        recovery,
        input,
        owner,
        WorkspaceEnsurePolicy::DockerExistingOnly,
        projection,
        existing,
    )?;
    let WorkspaceEnsureAuthorityState::ExactExisting {
        canonical_id: workspace_id,
        canonicalize_work_agent_id,
        canonicalize_work_owner,
        materialize_worktree_anchor: false,
    } = authority
    else {
        return Err(GwtError::Other(format!(
            "Docker workspace.ensure for Session {} cannot recover a missing Work",
            input.agent_session
        )));
    };
    if let Some(agent) = projection.latest_agent_for_session_mut(&input.agent_session) {
        agent.agent_id = recovery.session.agent_id.command().to_string();
    }
    if canonicalize_work_owner {
        projection.owner = owner.map(str::to_string);
    }
    let item = existing
        .work_items
        .iter()
        .find(|item| item.id == workspace_id.as_str())
        .ok_or_else(|| {
            GwtError::Other(format!(
                "canonical Work {workspace_id} disappeared during Docker workspace.ensure"
            ))
        })?;
    let events = if canonicalize_work_agent_id || canonicalize_work_owner {
        vec![workspace_authority_correction_event(
            item,
            &input.agent_session,
            recovery.session.agent_id.command(),
            false,
            if canonicalize_work_owner { owner } else { None },
        )?]
    } else {
        Vec::new()
    };
    Ok((
        WorkspaceEnsureResult {
            workspace_id,
            disposition: WorkspaceEnsureDisposition::AlreadyAssigned,
        },
        events,
    ))
}

fn workspace_authority_correction_event(
    item: &WorkItem,
    session_id: &str,
    canonical_agent_id: &str,
    establishes_assignment: bool,
    canonical_owner: Option<&str>,
) -> gwt_core::error::Result<WorkEvent> {
    let kind = if establishes_assignment {
        WorkEventKind::Claim
    } else {
        WorkEventKind::Update
    };
    let latest = item
        .events
        .iter()
        .map(|event| event.updated_at)
        .chain(std::iter::once(item.updated_at))
        .max()
        .unwrap_or(item.updated_at);
    let strictly_after_latest = latest
        .checked_add(time::Duration::nanoseconds(1))
        .ok_or_else(|| {
            GwtError::Other(format!(
                "canonical Work {} has an unrepresentable future event timestamp",
                item.id
            ))
        })?;
    let mut event = WorkEvent::new(
        kind,
        item.id.clone(),
        UtcTimestamp::now().max(strictly_after_latest),
    );
    event.agent_session_id = Some(session_id.to_string());
    event.agent_id = Some(canonical_agent_id.to_string());
    event.owner = canonical_owner.map(str::to_string);
    if establishes_assignment {
        event.status_category = Some(item.status_category);
    }
    Ok(event)
}

/// Issue #3684: true when the Work item executes in the same container as the
/// agent's own branch / worktree — i.e. it is a (possibly stale) duplicate of
/// the agent's canonical Work rather than a foreign collaboration target.
fn work_item_shares_agent_container(item: &WorkItem, agent: &WorkspaceAgentSummary) -> bool {
    let agent_branch = agent
        .branch
        .as_deref()
        .map(crate::agent_project_state::canonical_branch_identity)
        .filter(|branch| !branch.is_empty());
    let agent_worktree = agent
        .worktree_path
        .as_deref()
        .map(crate::agent_project_state::normalize_mutation_path);
    item.execution_containers.iter().any(|container| {
        let branch_matches = matches!(
            (
                container
                    .branch
                    .as_deref()
                    .map(crate::agent_project_state::canonical_branch_identity)
                    .filter(|branch| !branch.is_empty()),
                agent_branch.as_ref(),
            ),
            (Some(left), Some(right)) if &left == right
        );
        let worktree_matches = matches!(
            (
                container
                    .worktree_path
                    .as_deref()
                    .map(crate::agent_project_state::normalize_mutation_path),
                agent_worktree.as_ref(),
            ),
            (Some(left), Some(right)) if &left == right
        );
        branch_matches || worktree_matches
    })
}

fn workspace_ensure_text(input: &WorkspaceEnsureInput, owner: Option<&str>) -> String {
    [
        Some(input.title_summary.as_str()),
        input.current_focus.as_deref(),
        input.topic.as_deref(),
        owner,
        input.boundary.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n")
}

fn best_workspace_candidate<'a>(
    work_items: &'a [WorkItem],
    ensure_text: &str,
    owner: Option<&str>,
) -> Option<&'a WorkItem> {
    work_items
        .iter()
        .filter(|item| {
            item.is_incomplete()
                && owner.is_none_or(|owner| {
                    item.owner
                        .as_deref()
                        .is_none_or(|item_owner| item_owner == owner)
                })
        })
        .map(|item| {
            let score = workspace_similarity_score(ensure_text, &workspace_item_text(item));
            (score, item)
        })
        .filter(|(score, _)| *score >= 2)
        .max_by(|(left_score, left), (right_score, right)| {
            left_score
                .cmp(right_score)
                .then_with(|| left.updated_at.cmp(&right.updated_at))
        })
        .map(|(_, item)| item)
}

fn workspace_join_event(
    workspace_id: &str,
    input: &WorkspaceEnsureInput,
    owner: Option<String>,
    agent: &WorkspaceAgentSummary,
) -> WorkEvent {
    workspace_claim_event(
        workspace_id,
        &input.agent_session,
        input.current_focus.clone(),
        Some(input.title_summary.clone()),
        owner,
        input.boundary.as_deref(),
        agent,
    )
}

/// What an agent says about its Work. The history of the Work is a tracked file
/// of the repository.
fn public(text: Option<String>) -> Result<Option<String>, SpecOpsError> {
    text.as_deref().map(crate::process::public_text).transpose().map_err(super::io_as_api_error)
}

#[allow(clippy::too_many_arguments)]
fn workspace_claim_event(
    workspace_id: &str,
    agent_session: &str,
    current_focus: Option<String>,
    title_summary: Option<String>,
    owner: Option<String>,
    boundary: Option<&str>,
    agent: &WorkspaceAgentSummary,
) -> WorkEvent {
    let now = UtcTimestamp::now();
    let mut event = WorkEvent::new(WorkEventKind::Claim, workspace_id.to_string(), now);
    event.intent = current_focus;
    event.summary = title_summary.map(|title| format!("Joined Workspace: {title}"));
    event.status_category = Some(WorkspaceStatusCategory::Active);
    event.owner = owner;
    event.next_action = boundary.map(|boundary| format!("Boundary: {boundary}"));
    event.agent_session_id = Some(agent_session.to_string());
    event.agent_id = Some(agent.agent_id.clone());
    event.display_name = Some(agent.display_name.clone());
    event.execution_container = Some(workspace_execution_container_from_agent(agent));
    event
}

fn create_workspace_for_agent(
    repo_path: &std::path::Path,
    projection: &mut WorkspaceProjection,
    input: &WorkspaceEnsureInput,
    owner: Option<String>,
    agent: &WorkspaceAgentSummary,
) -> Result<(String, WorkEvent), SpecOpsError> {
    // SPEC-2359 W16-2 (FR-389): canonical, machine-independent Work id when
    // the agent has a branch / worktree; millis fallback for branchless agents.
    let workspace_id = gwt_core::workspace_projection::canonical_work_id(
        repo_path,
        agent.branch.as_deref(),
        agent.worktree_path.as_deref(),
    )
    .unwrap_or_else(|| format!("workspace-{}", UtcTimestamp::now().timestamp_millis()));
    let now = UtcTimestamp::now();
    let event = workspace_start_event(&workspace_id, input, owner.clone(), agent);

    projection.start_work(
        WorkspaceStartUpdate {
            workspace_id: workspace_id.clone(),
            title: input.title_summary.clone(),
            status_text: input.current_focus.clone(),
            summary: input.current_focus.clone(),
            owner,
            next_action: input
                .boundary
                .as_deref()
                .map(|boundary| format!("Boundary: {boundary}"))
                .unwrap_or_else(|| "Coordinate on Board before implementation".to_string()),
        },
        now,
    );
    assign_agent_to_workspace(
        projection,
        &input.agent_session,
        &workspace_id,
        input.current_focus.clone(),
        Some(input.title_summary.clone()),
    )?;
    Ok((workspace_id, event))
}

fn workspace_start_event(
    workspace_id: &str,
    input: &WorkspaceEnsureInput,
    owner: Option<String>,
    agent: &WorkspaceAgentSummary,
) -> WorkEvent {
    let mut event = WorkEvent::new(WorkEventKind::Start, workspace_id, UtcTimestamp::now());
    event.title = Some(input.title_summary.clone());
    event.intent = input
        .current_focus
        .clone()
        .or_else(|| Some(input.title_summary.clone()));
    event.summary = input
        .current_focus
        .clone()
        .or_else(|| Some(input.title_summary.clone()));
    event.status_category = Some(WorkspaceStatusCategory::Active);
    event.owner = owner;
    event.next_action = Some(
        input
            .boundary
            .as_deref()
            .map(|boundary| format!("Boundary: {boundary}"))
            .unwrap_or_else(|| "Coordinate on Board before implementation".to_string()),
    );
    event.agent_session_id = Some(input.agent_session.clone());
    event.agent_id = Some(agent.agent_id.clone());
    event.display_name = Some(agent.display_name.clone());
    event.execution_container = Some(workspace_execution_container_from_agent(agent));
    event
}

fn spec_ops_as_core_error(error: SpecOpsError) -> GwtError {
    GwtError::Other(error.to_string())
}

fn workspace_execution_container_from_agent(
    agent: &WorkspaceAgentSummary,
) -> WorkspaceExecutionContainerRef {
    WorkspaceExecutionContainerRef {
        branch: agent.branch.clone(),
        worktree_path: agent.worktree_path.clone(),
        pr_number: None,
        pr_url: None,
        pr_state: None,
    }
}

fn core_error(error: gwt_core::error::GwtError) -> SpecOpsError {
    string_error(error.to_string())
}

fn status_category_wire(category: WorkspaceStatusCategory) -> &'static str {
    match category {
        WorkspaceStatusCategory::Active => "active",
        WorkspaceStatusCategory::Idle => "idle",
        WorkspaceStatusCategory::Blocked => "blocked",
        WorkspaceStatusCategory::Done => "done",
        WorkspaceStatusCategory::Unknown => "unknown",
    }
}

fn current_agent_intent(
    repo_path: &std::path::Path,
    agent_session: &str,
) -> Result<Option<String>, SpecOpsError> {
    let projection = load_or_default_workspace_projection(repo_path).map_err(core_error)?;
    Ok(projection
        .latest_agent_for_session(agent_session)
        .map(|agent| {
            [
                agent.title_summary.as_deref(),
                agent.current_focus.as_deref(),
                agent.coordination_scope.as_deref(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
        }))
}

fn apply_workspace_item_to_projection(projection: &mut WorkspaceProjection, item: &WorkItem) {
    projection.apply_work_item(item, UtcTimestamp::now());
}

fn assign_agent_to_workspace(
    projection: &mut WorkspaceProjection,
    agent_session: &str,
    workspace_id: &str,
    current_focus: Option<String>,
    title_summary: Option<String>,
) -> Result<(), SpecOpsError> {
    if !projection.assign_agent(
        agent_session,
        workspace_id,
        current_focus,
        title_summary,
        UtcTimestamp::now(),
    ) {
        return Err(string_error(format!(
            "agent session not found: {agent_session}"
        )));
    }
    Ok(())
}

fn workspace_item_text(item: &WorkItem) -> String {
    let mut parts = vec![item.title.as_str()];
    if let Some(intent) = item.intent.as_deref() {
        parts.push(intent);
    }
    if let Some(summary) = item.summary.as_deref() {
        parts.push(summary);
    }
    if let Some(owner) = item.owner.as_deref() {
        parts.push(owner);
    }
    parts.join("\n")
}

fn workspace_similarity_score(left: &str, right: &str) -> usize {
    let left_tokens = workspace_tokens(left);
    if left_tokens.is_empty() {
        return 0;
    }
    let right_tokens = workspace_tokens(right);
    left_tokens
        .iter()
        .filter(|token| right_tokens.contains(*token))
        .count()
}

fn workspace_tokens(value: &str) -> std::collections::BTreeSet<String> {
    value
        .split(|ch: char| !ch.is_alphanumeric())
        .map(str::trim)
        .filter(|token| token.len() >= 3)
        .map(|token| token.to_lowercase())
        .collect()
}

pub(crate) fn publish_workspace_change(project_root: &std::path::Path) {
    let result = crate::daemon_publisher::publish_event(
        project_root,
        "workspace",
        serde_json::json!({"projection": "updated"}),
    );
    if let Err(err) = result {
        tracing::debug!(
            error = %err,
            project_root = %project_root.display(),
            "workspace.update: daemon publish failed (non-fatal)"
        );
    }
}

fn parse_status_category(value: &str) -> Result<WorkspaceStatusCategory, String> {
    match value {
        "active" => Ok(WorkspaceStatusCategory::Active),
        "idle" => Ok(WorkspaceStatusCategory::Idle),
        "blocked" => Ok(WorkspaceStatusCategory::Blocked),
        "done" => Ok(WorkspaceStatusCategory::Done),
        "unknown" => Ok(WorkspaceStatusCategory::Unknown),
        other => Err(format!("unknown workspace status '{other}'")),
    }
}

fn string_error(error: String) -> SpecOpsError {
    SpecOpsError::Operation(error)
}

/// Issue #3448: one incomplete Work whose owner Issue is already closed, plus
/// the evidence that made it a candidate. Reported before anything is written
/// so a dry run can be reviewed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StaleWorkCandidate {
    pub(crate) work_id: String,
    pub(crate) title: String,
    pub(crate) owner: String,
    pub(crate) owner_number: u64,
}

/// A Work that is deliberately left alone, with the reason. Every non-candidate
/// lands here so the operator can audit why nothing happened to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkippedWork {
    pub(crate) work_id: String,
    pub(crate) reason: StaleWorkSkipReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StaleWorkSkipReason {
    /// Already Done or explicitly discarded — nothing to settle.
    AlreadyTerminal,
    /// No owner recorded, so there is no Issue whose state could justify a
    /// close. Fail-closed: an ownerless Work is never auto-closed.
    OwnerMissing,
    /// The owner is recorded but its Issue state is unknown locally (absent
    /// from the Issue cache). Fail-closed for the same reason.
    OwnerStateUnknown,
    /// The owner Issue is still open, so the Work is legitimately active.
    OwnerOpen,
    /// The Work carries real state (owner, attached agent, or non-backfill
    /// history), so the placeholder rule does not apply to it.
    CarriesRealState,
    /// The placeholder still projects an existing worktree.
    WorktreePresent,
}

impl StaleWorkSkipReason {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::AlreadyTerminal => "already_terminal",
            Self::OwnerMissing => "owner_missing",
            Self::OwnerStateUnknown => "owner_state_unknown",
            Self::OwnerOpen => "owner_open",
            Self::CarriesRealState => "carries_real_state",
            Self::WorktreePresent => "worktree_present",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StaleWorkPlan {
    pub(crate) candidates: Vec<StaleWorkCandidate>,
    pub(crate) skipped: Vec<SkippedWork>,
}

/// Issue #3448 AC-2: Work owners are recorded with drifting spellings — the
/// same Issue appears as `3327`, `Issue #3327`, `SPEC-3327`, and `SPEC #3327`.
/// Normalize to the Issue number so one Issue is one owner. Anything without a
/// number resolves to `None` and is treated as ownerless.
pub(crate) fn owner_issue_number(owner: Option<&str>) -> Option<u64> {
    let owner = owner?.trim();
    if owner.is_empty() {
        return None;
    }
    let digits: String = owner
        .chars()
        .skip_while(|ch| !ch.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse::<u64>().ok()
}

/// Issue #3448 AC-1/AC-5: decide which incomplete Works belong to an already
/// closed owner Issue. Pure: `issue_is_open` answers "is Issue N open?" and
/// returns `None` when the state cannot be determined locally.
///
/// Fail-closed by construction — a Work is a candidate only when its owner
/// resolves to an Issue that is *known* to be closed. Missing owner, unknown
/// state, and open owners all skip with a recorded reason, so a cache miss can
/// never close live work.
/// Issue #3684 AC-3: a stale same-container duplicate — an incomplete Work
/// whose containers all resolve to the canonical Work id of another,
/// coexisting incomplete Work. Frozen by construction (every mutation path
/// routes to the canonical id), so proposing a discard is safe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SameContainerDuplicateWork {
    pub(crate) work_id: String,
    pub(crate) canonical_id: String,
    pub(crate) title: String,
}

/// Issue #3684 AC-3: detect same-container duplicates within `works`.
/// Fail-closed: a Work is a candidate only when every one of its containers
/// resolves to one canonical id, that id differs from the Work's own id, and
/// the canonical Work itself exists and is incomplete.
///
/// Issue #4465: the canonical owner is looked up in `universe`, not in
/// `works`. Scoping a prune to the stale Work alone used to remove its
/// canonical owner from the search and silently yield zero candidates, so the
/// operation was only usable against every Work on the machine at once.
pub(crate) fn classify_same_container_duplicate_works<F>(
    works: &[WorkItem],
    universe: &[WorkItem],
    canonical_id_for: F,
) -> Vec<SameContainerDuplicateWork>
where
    F: Fn(&WorkspaceExecutionContainerRef) -> Option<String>,
{
    let mut candidates = Vec::new();
    for work in works {
        if work.is_terminal() || work.execution_containers.is_empty() {
            continue;
        }
        let mut resolved = work.execution_containers.iter().map(&canonical_id_for);
        let Some(Some(canonical_id)) = resolved.next() else {
            continue;
        };
        if !resolved.all(|id| id.as_deref() == Some(canonical_id.as_str())) {
            continue;
        }
        if canonical_id == work.id {
            continue;
        }
        if !universe
            .iter()
            .any(|other| other.id == canonical_id && other.is_incomplete())
        {
            continue;
        }
        candidates.push(SameContainerDuplicateWork {
            work_id: work.id.clone(),
            canonical_id,
            title: work.title.clone(),
        });
    }
    candidates
}

/// One accreted execution container ref: `work_id` holds a container whose
/// canonical owner is a different, still-incomplete Work.
pub(crate) struct ForeignContainerRef {
    pub(crate) work_id: String,
    pub(crate) canonical_id: String,
    pub(crate) container: WorkspaceExecutionContainerRef,
    pub(crate) title: String,
}

/// Issue #4465 AC-3': detect accreted container refs — the shape
/// [`classify_same_container_duplicate_works`] cannot see.
///
/// A Work that keeps its own container and additionally holds one owned by
/// another Work is not a whole-Work duplicate, so the #3684 classifier skips
/// it; but it is exactly what makes `workspace.ensure` ambiguous when a branch
/// or worktree is reused. The repair is per-ref, so the owner Issue's state is
/// irrelevant — nothing is closed or discarded, which is why `owner_open` (170
/// Works when measured on 2026-09-16) is no longer an obstacle.
///
/// Fail-closed: a ref is a candidate only when it resolves to a canonical id
/// that is not the holder's own and names a Work that exists in `universe` and
/// is incomplete.
pub(crate) fn classify_foreign_container_refs<F>(
    works: &[WorkItem],
    universe: &[WorkItem],
    canonical_id_for: F,
) -> Vec<ForeignContainerRef>
where
    F: Fn(&WorkspaceExecutionContainerRef) -> Option<String>,
{
    let mut candidates = Vec::new();
    for work in works {
        if work.is_terminal() {
            continue;
        }
        for container in &work.execution_containers {
            let Some(canonical_id) = canonical_id_for(container) else {
                continue;
            };
            if canonical_id == work.id {
                continue;
            }
            if !universe
                .iter()
                .any(|other| other.id == canonical_id && other.is_incomplete())
            {
                continue;
            }
            candidates.push(ForeignContainerRef {
                work_id: work.id.clone(),
                canonical_id,
                container: container.clone(),
                title: work.title.clone(),
            });
        }
    }
    candidates
}

pub(crate) fn classify_stale_works<F>(works: &[WorkItem], issue_is_open: F) -> StaleWorkPlan
where
    F: Fn(u64) -> Option<bool>,
{
    let mut plan = StaleWorkPlan::default();
    for work in works {
        if work.is_terminal() {
            plan.skipped.push(SkippedWork {
                work_id: work.id.clone(),
                reason: StaleWorkSkipReason::AlreadyTerminal,
            });
            continue;
        }
        // Issue #4479: a worktree-scan placeholder now carries the owner its
        // own branch names (AC-1), but that is derived noise, not a claim. Pass
        // it to the placeholder rule below, which discards it when the worktree
        // is gone and keeps it while the worktree lives — closing it as Done
        // would be the same lie #3448 refused to tell.
        let owner = if work_is_scan_placeholder(work) {
            None
        } else {
            work.owner.as_deref()
        };
        let Some(number) = owner_issue_number(owner) else {
            plan.skipped.push(SkippedWork {
                work_id: work.id.clone(),
                reason: StaleWorkSkipReason::OwnerMissing,
            });
            continue;
        };
        match issue_is_open(number) {
            Some(false) => plan.candidates.push(StaleWorkCandidate {
                work_id: work.id.clone(),
                title: work.title.clone(),
                owner: work.owner.clone().unwrap_or_default(),
                owner_number: number,
            }),
            Some(true) => plan.skipped.push(SkippedWork {
                work_id: work.id.clone(),
                reason: StaleWorkSkipReason::OwnerOpen,
            }),
            None => plan.skipped.push(SkippedWork {
                work_id: work.id.clone(),
                reason: StaleWorkSkipReason::OwnerStateUnknown,
            }),
        }
    }
    plan
}

/// A Work that holds nothing the worktree scan did not put there: no agent, a
/// history of Backfill events only, and at most the owner its own branch names.
///
/// Issue #4479: the scan stamps that branch-derived owner onto its placeholders
/// (AC-1), so "carries an owner" stopped separating real Work from derived
/// noise — only provenance does. An owner the scan itself could have written is
/// not evidence of real state; an owner it could not have written is.
fn work_is_scan_placeholder(work: &WorkItem) -> bool {
    let owner_is_scan_derived = match work
        .owner
        .as_deref()
        .map(str::trim)
        .filter(|owner| !owner.is_empty())
    {
        None => true,
        Some(stored) => work
            .execution_containers
            .iter()
            .filter_map(|container| container.branch.as_deref())
            .any(|branch| {
                gwt_core::workspace_projection::work_owner_for_branch(branch).as_deref()
                    == Some(stored)
            }),
    };
    owner_is_scan_derived
        && work.agents.is_empty()
        && !work.events.is_empty()
        && work
            .events
            .iter()
            .all(|event| event.kind == WorkEventKind::Backfill)
}

/// Issue #3448 / #3447: worktree scanning materializes one placeholder Work per
/// branch (`kind: backfill`, title = branch name, the branch-derived owner, no
/// agents). When the worktree is later removed it survives as pure derived noise —
/// 470 of 788 rows on real data. Such a row is `discarded`, not `done`: it never
/// represented work, so marking it complete would be a lie.
///
/// Pure: `worktree_exists` answers "does this path still exist?". Fail-closed —
/// an owner the scan could not have derived, an attached agent, any non-backfill
/// event, or a still-present worktree each keeps the Work.
pub(crate) fn classify_orphaned_backfill_works<F>(
    works: &[WorkItem],
    worktree_exists: F,
) -> StaleWorkPlan
where
    F: Fn(&Path) -> bool,
{
    let mut plan = StaleWorkPlan::default();
    for work in works {
        if work.is_terminal() {
            plan.skipped.push(SkippedWork {
                work_id: work.id.clone(),
                reason: StaleWorkSkipReason::AlreadyTerminal,
            });
            continue;
        }
        if !work_is_scan_placeholder(work) {
            plan.skipped.push(SkippedWork {
                work_id: work.id.clone(),
                reason: StaleWorkSkipReason::CarriesRealState,
            });
            continue;
        }
        let paths: Vec<&Path> = work
            .execution_containers
            .iter()
            .filter_map(|container| container.worktree_path.as_deref())
            .collect();
        // No recorded path means the placeholder cannot be proven orphaned.
        if paths.is_empty() || paths.iter().any(|path| worktree_exists(path)) {
            plan.skipped.push(SkippedWork {
                work_id: work.id.clone(),
                reason: StaleWorkSkipReason::WorktreePresent,
            });
            continue;
        }
        plan.candidates.push(StaleWorkCandidate {
            work_id: work.id.clone(),
            title: work.title.clone(),
            owner: String::new(),
            owner_number: 0,
        });
    }
    plan
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gwt_core::workspace_projection::WorkAgentRef;

    // Issue #3448 AC-1/AC-2/AC-5: closed-owner Work stagnation. `classify_stale_works`
    // is the pure decision core: it names which incomplete Works belong to an
    // owner Issue that is already closed, and — fail-closed — which ones must be
    // skipped because their owner cannot be resolved or an agent may still hold
    // them. Owner spelling is normalized so `3327` / `Issue #3327` / `SPEC-3327`
    // resolve to the same Issue (AC-2).
    mod stale_work_classification {
        use super::*;

        fn work(id: &str, owner: Option<&str>, status: WorkspaceStatusCategory) -> WorkItem {
            let now = UtcTimestamp::now();
            WorkItem {
                id: id.to_string(),
                title: id.to_string(),
                intent: None,
                summary: None,
                progress_summary: None,
                status_category: status,
                owner: owner.map(str::to_string),
                created_at: now,
                updated_at: now,
                completed_at: None,
                agents: Vec::new(),
                execution_containers: Vec::new(),
                board_refs: Vec::new(),
                related_work_item_ids: Vec::new(),
                events: Vec::new(),
                legacy_metadata_snapshot: None,
                legacy_metadata_authoritative: false,
                legacy_metadata_snapshot_at: None,
                duplicate_event_containers: Default::default(),
                discarded: false,
                discarded_at: None,
            }
        }

        #[test]
        fn owner_spelling_variants_resolve_to_the_same_issue() {
            for spelling in ["3327", "Issue #3327", "SPEC-3327", "SPEC #3327", "#3327"] {
                assert_eq!(
                    super::super::owner_issue_number(Some(spelling)),
                    Some(3327),
                    "owner spelling must normalize: {spelling}"
                );
            }
            assert_eq!(super::super::owner_issue_number(None), None);
            assert_eq!(super::super::owner_issue_number(Some("   ")), None);
        }

        #[test]
        fn closed_owner_work_is_a_candidate_and_open_owner_is_kept() {
            let works = vec![
                work(
                    "w-closed",
                    Some("Issue #3327"),
                    WorkspaceStatusCategory::Active,
                ),
                work("w-open", Some("2359"), WorkspaceStatusCategory::Active),
            ];
            let plan = super::super::classify_stale_works(&works, |number| match number {
                3327 => Some(false),
                2359 => Some(true),
                _ => None,
            });

            let candidates: Vec<&str> = plan
                .candidates
                .iter()
                .map(|item| item.work_id.as_str())
                .collect();
            assert_eq!(candidates, vec!["w-closed"]);
            assert!(
                plan.skipped.iter().any(|item| item.work_id == "w-open"),
                "an open owner keeps its Work active"
            );
        }

        #[test]
        fn unresolvable_owner_fails_closed() {
            let works = vec![
                work("w-no-owner", None, WorkspaceStatusCategory::Active),
                work(
                    "w-unknown",
                    Some("Issue #9999"),
                    WorkspaceStatusCategory::Active,
                ),
            ];
            let plan = super::super::classify_stale_works(&works, |_| None);

            assert!(
                plan.candidates.is_empty(),
                "a Work whose owner cannot be resolved is never closed automatically"
            );
            assert_eq!(plan.skipped.len(), 2);
        }

        // Issue #3448 AC-5: the operation must never widen its own blast radius.
        // A live-looking Work whose owner is closed is still a candidate, but a
        // Work the caller did not name via `ids` must never be touched — the
        // filter is applied before classification, not after.
        // Issue #3448 / #3447: worktree scanning materializes a placeholder Work
        // per branch (`kind: backfill`, title = branch, no owner, no agents).
        // When the worktree is later removed the placeholder is left behind as
        // pure derived noise — 470 of 788 rows on real data. They are discarded,
        // not "done": they never represented work.
        #[test]
        fn orphaned_backfill_placeholder_is_a_discard_candidate() {
            let mut item = work(
                "work-work-issue-3403-bc4a663e",
                None,
                WorkspaceStatusCategory::Idle,
            );
            item.title = "work/issue-3403".to_string();
            item.execution_containers = vec![WorkspaceExecutionContainerRef {
                branch: Some("work/issue-3403".to_string()),
                worktree_path: Some(std::path::PathBuf::from(
                    "/definitely/absent/work/issue-3403",
                )),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            }];
            item.events = vec![WorkEvent::new(
                WorkEventKind::Backfill,
                "work-work-issue-3403-bc4a663e",
                UtcTimestamp::now(),
            )];

            let plan = super::super::classify_orphaned_backfill_works(&[item], |path| {
                let _ = path;
                false
            });

            assert_eq!(plan.candidates.len(), 1);
            assert_eq!(plan.candidates[0].work_id, "work-work-issue-3403-bc4a663e");
        }

        // Fail-closed: while the worktree still exists the placeholder is the
        // legitimate projection of a live worktree and must survive.
        #[test]
        fn backfill_placeholder_with_a_live_worktree_is_kept() {
            let mut item = work(
                "work-work-issue-3245-aaa",
                None,
                WorkspaceStatusCategory::Idle,
            );
            item.title = "work/issue-3245".to_string();
            item.execution_containers = vec![WorkspaceExecutionContainerRef {
                branch: Some("work/issue-3245".to_string()),
                worktree_path: Some(std::path::PathBuf::from("/present/work/issue-3245")),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            }];
            item.events = vec![WorkEvent::new(
                WorkEventKind::Backfill,
                "work-work-issue-3245-aaa",
                UtcTimestamp::now(),
            )];

            let plan = super::super::classify_orphaned_backfill_works(&[item], |_| true);

            assert!(
                plan.candidates.is_empty(),
                "a live worktree keeps its placeholder"
            );
        }

        // Issue #4479 AC-1 downstream: the branch-derived owner must not hand a
        // placeholder to the closed-owner pass. That pass closes a Work as
        // Done, and #3448 is explicit that a row which never represented work
        // is discarded rather than completed — and only once its worktree is
        // actually gone. Before AC-1 these rows were skipped here as
        // `OwnerMissing`; they still are.
        #[test]
        fn a_scan_placeholder_is_never_closed_as_done_by_the_closed_owner_pass() {
            let mut item = work(
                "work-work-issue-3403-bc4a663e",
                Some("Issue #3403"),
                WorkspaceStatusCategory::Idle,
            );
            item.execution_containers = vec![WorkspaceExecutionContainerRef {
                branch: Some("work/issue-3403".to_string()),
                worktree_path: Some(std::path::PathBuf::from("/still/present/work/issue-3403")),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            }];
            item.events = vec![WorkEvent::new(
                WorkEventKind::Backfill,
                "work-work-issue-3403-bc4a663e",
                UtcTimestamp::now(),
            )];

            let plan = super::super::classify_stale_works(&[item], |_| Some(false));

            assert!(
                plan.candidates.is_empty(),
                "a derived placeholder is not a closable Work"
            );
            assert_eq!(plan.skipped.len(), 1);
            assert_eq!(plan.skipped[0].reason, StaleWorkSkipReason::OwnerMissing);
        }

        // Issue #4479 AC-1 downstream: the worktree scan now stamps the
        // branch-derived owner onto its placeholders, so "has an owner" stopped
        // separating real Work from derived noise. What still separates them is
        // provenance — an owner the scan itself could have written is not
        // evidence of real state, and the placeholder must stay sweepable or
        // #3448's cleanup silently stops reclaiming every `work/issue-*` row.
        #[test]
        fn orphaned_backfill_placeholder_with_its_branch_derived_owner_is_still_swept() {
            let mut item = work(
                "work-work-issue-3403-bc4a663e",
                Some("Issue #3403"),
                WorkspaceStatusCategory::Idle,
            );
            item.title = "work/issue-3403".to_string();
            item.execution_containers = vec![WorkspaceExecutionContainerRef {
                branch: Some("work/issue-3403".to_string()),
                worktree_path: Some(std::path::PathBuf::from(
                    "/definitely/absent/work/issue-3403",
                )),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            }];
            item.events = vec![WorkEvent::new(
                WorkEventKind::Backfill,
                "work-work-issue-3403-bc4a663e",
                UtcTimestamp::now(),
            )];

            let plan = super::super::classify_orphaned_backfill_works(&[item], |_| false);

            assert_eq!(plan.candidates.len(), 1);
            assert_eq!(plan.candidates[0].work_id, "work-work-issue-3403-bc4a663e");
        }

        // The converse: an owner the scan could not have derived is real state.
        // A placeholder for `work/issue-3403` owned by a different Issue was
        // stamped by something other than the worktree scan, so it survives.
        #[test]
        fn backfill_placeholder_with_a_foreign_owner_is_kept() {
            let mut item = work("work-foreign-owner", None, WorkspaceStatusCategory::Idle);
            item.owner = Some("Issue #9999".to_string());
            item.execution_containers = vec![WorkspaceExecutionContainerRef {
                branch: Some("work/issue-3403".to_string()),
                worktree_path: Some(std::path::PathBuf::from(
                    "/definitely/absent/work/issue-3403",
                )),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            }];
            item.events = vec![WorkEvent::new(
                WorkEventKind::Backfill,
                "work-foreign-owner",
                UtcTimestamp::now(),
            )];

            let plan = super::super::classify_orphaned_backfill_works(&[item], |_| false);

            assert!(
                plan.candidates.is_empty(),
                "an owner the worktree scan could not have written is real state"
            );
        }

        // Real Work must never be swept by the placeholder rule, even when its
        // worktree is gone: an owner, an agent, or any non-backfill event all
        // prove it carried real state.
        #[test]
        fn real_work_is_never_swept_as_a_placeholder() {
            let mut owned = work(
                "w-owner",
                Some("Issue #3327"),
                WorkspaceStatusCategory::Idle,
            );
            owned.events = vec![WorkEvent::new(
                WorkEventKind::Backfill,
                "w-owner",
                UtcTimestamp::now(),
            )];
            let mut with_agent = work("w-agent", None, WorkspaceStatusCategory::Idle);
            with_agent.events = vec![WorkEvent::new(
                WorkEventKind::Backfill,
                "w-agent",
                UtcTimestamp::now(),
            )];
            with_agent.agents = vec![WorkAgentRef {
                session_id: "s1".to_string(),
                agent_id: Some("codex".to_string()),
                display_name: Some("Codex".to_string()),
                updated_at: UtcTimestamp::now(),
                attached_by: None,
            }];
            let mut started = work("w-started", None, WorkspaceStatusCategory::Idle);
            started.events = vec![
                WorkEvent::new(WorkEventKind::Backfill, "w-started", UtcTimestamp::now()),
                WorkEvent::new(WorkEventKind::Start, "w-started", UtcTimestamp::now()),
            ];

            let plan = super::super::classify_orphaned_backfill_works(
                &[owned, with_agent, started],
                |_| false,
            );

            assert!(
                plan.candidates.is_empty(),
                "owner / agent / non-backfill history each disqualify the placeholder rule"
            );
        }

        #[test]
        fn id_filter_scopes_the_plan_to_named_works() {
            let works = [
                work("w-a", Some("3327"), WorkspaceStatusCategory::Active),
                work("w-b", Some("3327"), WorkspaceStatusCategory::Active),
            ];
            let named: Vec<WorkItem> = works
                .iter()
                .filter(|item| item.id == "w-a")
                .cloned()
                .collect();
            let plan = super::super::classify_stale_works(&named, |_| Some(false));

            assert_eq!(plan.candidates.len(), 1);
            assert_eq!(plan.candidates[0].work_id, "w-a");
            assert!(
                !plan.skipped.iter().any(|item| item.work_id == "w-b"),
                "an unnamed Work must not even appear in the plan"
            );
        }

        // Issue #3448: the skip reasons are the audit trail. A cache miss and a
        // genuinely open owner are different situations and must stay
        // distinguishable in the report.
        #[test]
        fn skip_reasons_distinguish_unknown_state_from_open_owner() {
            let works = vec![
                work("w-unknown", Some("4242"), WorkspaceStatusCategory::Active),
                work("w-open", Some("2359"), WorkspaceStatusCategory::Active),
            ];
            let plan = super::super::classify_stale_works(&works, |number| match number {
                2359 => Some(true),
                _ => None,
            });

            let reason = |id: &str| {
                plan.skipped
                    .iter()
                    .find(|item| item.work_id == id)
                    .map(|item| item.reason.as_str())
            };
            assert_eq!(reason("w-unknown"), Some("owner_state_unknown"));
            assert_eq!(reason("w-open"), Some("owner_open"));
        }

        // Issue #4508 AC-3: inline-history compaction marks a Work item as
        // carrying authoritative legacy metadata. Prune classification reads
        // owner state, not history, so a compacted Work whose owner is still
        // open must stay skipped as `owner_open` rather than become a
        // destruction candidate.
        #[test]
        fn a_compacted_work_with_an_open_owner_is_still_skipped_as_owner_open() {
            let mut compacted = work("w-open", Some("4508"), WorkspaceStatusCategory::Active);
            for index in 0..(gwt_core::workspace_projection::MAX_INLINE_WORK_EVENTS * 3) {
                compacted.events.push(WorkEvent::new(
                    WorkEventKind::Update,
                    "w-open",
                    compacted.created_at + time::Duration::seconds(index as i64),
                ));
            }
            let mut projection = WorkItemsProjection {
                updated_at: compacted.updated_at,
                work_items: vec![
                    compacted,
                    work("w-closed", Some("4234"), WorkspaceStatusCategory::Active),
                ],
            };
            assert!(projection.compact_inline_events() > 0);
            assert!(projection.work_items[0].legacy_metadata_authoritative);

            let plan =
                super::super::classify_stale_works(&projection.work_items, |number| match number {
                    4508 => Some(true),
                    _ => Some(false),
                });

            assert_eq!(
                plan.skipped
                    .iter()
                    .find(|item| item.work_id == "w-open")
                    .map(|item| item.reason.as_str()),
                Some("owner_open"),
                "compaction must not turn an open owner's Work into a prune candidate"
            );
            assert_eq!(
                plan.candidates
                    .iter()
                    .map(|candidate| candidate.work_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["w-closed"]
            );
        }

        #[test]
        fn already_terminal_work_is_not_reclosed() {
            let mut done = work("w-done", Some("3327"), WorkspaceStatusCategory::Done);
            done.completed_at = Some(UtcTimestamp::now());
            let mut discarded = work("w-discarded", Some("3327"), WorkspaceStatusCategory::Active);
            discarded.discarded = true;
            let works = vec![done, discarded];

            let plan = super::super::classify_stale_works(&works, |_| Some(false));

            assert!(
                plan.candidates.is_empty(),
                "terminal Works are already settled; closing them again emits nothing"
            );
        }
    }

    use crate::cli::env::TestEnv;
    use gwt_core::workspace_projection::{
        load_workspace_projection, load_workspace_work_items, record_workspace_work_event,
        save_workspace_projection, GitDetails, WorkspaceAgentAffiliationStatus,
        WorkspaceAgentSummary, WorkspaceProjection,
    };
    use std::{
        io::{Read, Write},
        path::PathBuf,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc,
        },
        time::Duration,
    };
    fn s(value: &str) -> String {
        value.to_string()
    }

    struct WorkspaceTestEnvGuard {
        _forward_url: gwt_core::test_support::ScopedEnvOverride,
        _forward_token: gwt_core::test_support::ScopedEnvOverride,
        _runtime_path: gwt_core::test_support::ScopedEnvOverride,
        // Git subprocesses still inherit the process environment.
        _lock: gwt_core::test_support::EnvLockGuard,
    }

    fn env_guard() -> WorkspaceTestEnvGuard {
        let lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        WorkspaceTestEnvGuard {
            _forward_url: gwt_core::test_support::ScopedEnvOverride::unset(
                gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
            ),
            _forward_token: gwt_core::test_support::ScopedEnvOverride::unset(
                gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            ),
            _runtime_path: gwt_core::test_support::ScopedEnvOverride::unset(
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            ),
            _lock: lock,
        }
    }

    /// True once the buffer holds a full HTTP request: headers terminated and,
    /// when `Content-Length` is declared, the whole body received.
    fn request_is_complete(buffer: &[u8]) -> bool {
        let Some(header_end) = buffer
            .windows(4)
            .position(|window| {
                window
                    == b"

"
            })
            .map(|index| index + 4)
        else {
            return false;
        };
        let headers = String::from_utf8_lossy(&buffer[..header_end]).to_lowercase();
        let content_length = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        buffer.len() - header_end >= content_length
    }

    struct WorkspaceUpdateSuccessProbe {
        forward_url: String,
        requested: mpsc::Receiver<()>,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl WorkspaceUpdateSuccessProbe {
        fn start(work_id: &str) -> Self {
            Self::start_with_response(serde_json::json!({
                "schema_version": crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
                "work_id": work_id,
                "journal_entry_id": "fake-host-journal"
            }))
        }

        fn start_with_response(body: serde_json::Value) -> Self {
            let listener =
                std::net::TcpListener::bind(("127.0.0.1", 0)).expect("update probe listener");
            listener
                .set_nonblocking(true)
                .expect("nonblocking update probe");
            let address = listener.local_addr().expect("update probe address");
            let (requested_tx, requested) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let thread_stop = Arc::clone(&stop);
            let body = body.to_string();
            let thread = std::thread::spawn(move || {
                while !thread_stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            // The listener polls non-blocking, and on Windows
                            // the accepted socket inherits that mode. Reading
                            // non-blocking returns WouldBlock immediately, so
                            // the probe would answer and close before the
                            // client finished writing its request and the
                            // client would see a transport failure instead of
                            // the 200. Read the request to completion first.
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let mut request = Vec::new();
                            let mut chunk = [0_u8; 8192];
                            loop {
                                match stream.read(&mut chunk) {
                                    Ok(0) => break,
                                    Ok(read) => {
                                        request.extend_from_slice(&chunk[..read]);
                                        if request_is_complete(&request) {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            requested_tx.send(()).expect("record update probe request");
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            stream
                                .write_all(response.as_bytes())
                                .expect("write update probe response");
                            return;
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            // test-hygiene: allow-short-duration Polls a fake listener; elapsed time is never an assertion premise.
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("accept update probe request: {error}"),
                    }
                }
            });
            Self {
                forward_url: format!("http://{address}/internal/hook-live"),
                requested,
                stop,
                thread: Some(thread),
            }
        }

        fn assert_no_request(mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(thread) = self.thread.take() {
                thread.join().expect("join update probe");
            }
            assert!(
                matches!(
                    self.requested.try_recv(),
                    Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected)
                ),
                "managed workspace.update must stop before contacting Host"
            );
        }

        fn expect_request(mut self) {
            gwt_core::test_support::recv_event(
                &self.requested,
                "the authenticated Host update request",
            );
            self.stop.store(true, Ordering::Release);
            if let Some(thread) = self.thread.take() {
                thread.join().expect("join update probe");
            }
        }
    }

    impl Drop for WorkspaceUpdateSuccessProbe {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn apply_legacy_workspace_ensure_transition_for_test(
        repo_path: &Path,
        input: WorkspaceEnsureInput,
    ) -> gwt_core::error::Result<WorkspaceEnsureResult> {
        let owner = resolve_workspace_ensure_owner(None, input.spec, input.issue)?;
        transact_workspace_state(repo_path, |projection, existing, persisted| {
            apply_workspace_ensure_transition(
                repo_path, projection, existing, persisted, &input, owner, None,
            )
        })
    }

    struct ScopedHome {
        _home: gwt_core::test_support::ScopedGwtHome,
    }

    impl ScopedHome {
        fn set(path: &std::path::Path) -> Self {
            Self {
                _home: gwt_core::test_support::ScopedGwtHome::set(path),
            }
        }
    }

    fn unassigned_agent(session_id: &str) -> WorkspaceAgentSummary {
        WorkspaceAgentSummary {
            session_id: session_id.to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: Some("Implement Workspace history".to_string()),
            title_summary: Some("Workspace history".to_string()),
            worktree_path: None,
            branch: Some("work/20260511-0100".to_string()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
            workspace_id: None,
            updated_at: UtcTimestamp::now(),
        }
    }

    fn assigned_agent_with_window(
        session_id: &str,
        window_id: &str,
        worktree_path: &Path,
    ) -> WorkspaceAgentSummary {
        let mut agent = unassigned_agent(session_id);
        agent.window_id = Some(window_id.to_string());
        agent.current_focus = None;
        agent.title_summary = None;
        agent.worktree_path = Some(worktree_path.to_path_buf());
        agent.branch = Some("work/20260601-0934".to_string());
        agent.affiliation_status = WorkspaceAgentAffiliationStatus::Assigned;
        agent.workspace_id = Some("work-session".to_string());
        agent
    }

    fn run_git(args: &[&str], cwd: &Path) {
        let output = gwt_core::process::run_git_logged(args, Some(cwd)).expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A distinct `origin` per fixture project.
    ///
    /// #3466 scopes the project store to the repository identity, so every
    /// fixture that shared one hard-coded remote would now share one store —
    /// and, because the fixtures also share `BRANCH`, one canonical Work id.
    /// Deriving the remote from the project root keeps unrelated fixtures
    /// isolated while still exercising the real Nested Bare + Worktree layout.
    fn fixture_origin_url(project_state_root: &Path) -> String {
        let slug = gwt_core::repo_hash::compute_path_hash(project_state_root);
        format!("https://example.invalid/acme/workspace-update-{slug}.git")
    }

    fn initialize_session_git_layout(project_state_root: &Path, worktree_path: &Path) {
        const BRANCH: &str = "work/20260601-0934";
        std::fs::create_dir_all(project_state_root).expect("project root");
        let remote = fixture_origin_url(project_state_root);
        let remote = remote.as_str();
        if project_state_root == worktree_path {
            crate::cli::trusted_store::init_git_repo_with_origin(worktree_path);
            run_git(&["checkout", "-b", BRANCH], worktree_path);
            run_git(&["remote", "set-url", "origin", remote], worktree_path);
            return;
        }

        let bootstrap = project_state_root.join("bootstrap");
        std::fs::create_dir_all(&bootstrap).expect("bootstrap");
        crate::cli::trusted_store::init_git_repo_with_origin(&bootstrap);
        run_git(&["checkout", "-b", BRANCH], &bootstrap);
        let bare = project_state_root.join("gwt.git");
        let bare_arg = bare.to_str().expect("bare path");
        let bootstrap_arg = bootstrap.to_str().expect("bootstrap path");
        run_git(
            &["clone", "--bare", bootstrap_arg, bare_arg],
            project_state_root,
        );
        run_git(&["remote", "set-url", "origin", remote], &bare);
        if worktree_path.exists() {
            std::fs::remove_dir(worktree_path).expect("remove empty worktree placeholder");
        }
        std::fs::create_dir_all(worktree_path.parent().expect("worktree parent"))
            .expect("worktree parent");
        let worktree_arg = worktree_path.to_str().expect("worktree path");
        run_git(&["worktree", "add", worktree_arg, BRANCH], &bare);
    }

    fn write_session_with_project_state_root(
        session_id: &str,
        worktree_path: &Path,
        project_state_root: &Path,
    ) {
        initialize_session_git_layout(project_state_root, worktree_path);
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let mut session = gwt_agent::Session::new(
            worktree_path,
            "work/20260601-0934",
            gwt_agent::AgentId::Codex,
        );
        session.id = session_id.to_string();
        session.project_state_root = Some(project_state_root.to_path_buf());
        session.linked_issue_number = Some(3412);
        session.save(&sessions_dir).expect("write session");

        let mut event = WorkEvent::new(WorkEventKind::Start, "work-session", UtcTimestamp::now());
        event.status_category = Some(WorkspaceStatusCategory::Active);
        event.owner = Some("Issue #3412".to_string());
        event.agent_session_id = Some(session_id.to_string());
        event.agent_id = Some("codex".to_string());
        event.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/20260601-0934".to_string()),
            worktree_path: Some(worktree_path.to_path_buf()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        record_recovery_work_event(project_state_root, worktree_path, event);
    }

    fn write_projectionless_session(
        session_id: &str,
        worktree_path: &Path,
        project_state_root: &Path,
        linked_issue_number: u64,
    ) {
        initialize_session_git_layout(project_state_root, worktree_path);
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let mut session = gwt_agent::Session::new(
            worktree_path,
            "work/20260601-0934",
            gwt_agent::AgentId::Codex,
        );
        session.id = session_id.to_string();
        session.project_state_root = Some(project_state_root.to_path_buf());
        session.linked_issue_number = Some(linked_issue_number);
        session
            .save(&sessions_dir)
            .expect("write projectionless session");
    }

    fn write_bound_projectionless_session(
        session_id: &str,
        worktree_path: &Path,
        project_state_root: &Path,
        linked_issue_number: u64,
    ) -> crate::cli::execution_state::ExecutionOwnerKey {
        write_bound_projectionless_session_for_owner(
            session_id,
            worktree_path,
            project_state_root,
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            linked_issue_number,
        )
    }

    fn write_bound_projectionless_session_for_owner(
        session_id: &str,
        worktree_path: &Path,
        project_state_root: &Path,
        owner_kind: crate::cli::execution_state::ExecutionOwnerKind,
        owner_number: u64,
    ) -> crate::cli::execution_state::ExecutionOwnerKey {
        initialize_session_git_layout(project_state_root, worktree_path);
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: owner_kind,
            number: owner_number,
        };
        crate::cli::execution_state::materialize_at_launch(
            worktree_path,
            owner.kind,
            owner.number,
            session_id,
            &format!("$gwt-execute #{}", owner.number),
            false,
        )
        .expect("materialize bound execution");
        crate::cli::execution_state::ensure_generation_ledger(
            worktree_path,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .expect("materialize bound generation ledger");
        let identity = crate::cli::execution_state::current_execution_binding(worktree_path, owner)
            .expect("read current execution binding")
            .expect("current execution binding");
        let mut session = gwt_agent::Session::new(
            worktree_path,
            "work/20260601-0934",
            gwt_agent::AgentId::Codex,
        );
        session.id = session_id.to_string();
        session.project_state_root = Some(project_state_root.to_path_buf());
        session.linked_issue_number = Some(owner.number);
        session
            .set_execution_binding(Some(gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: session_id.to_string(),
                repo_hash: gwt_core::repo_hash::detect_repo_hash(worktree_path)
                    .expect("repo hash")
                    .to_string(),
                owner_kind: owner.kind.as_str().to_string(),
                owner_number: owner.number,
                identity,
                capability_generation: 1,
            }))
            .expect("bind projectionless Session");
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("write bound projectionless Session");
        owner
    }

    fn write_unbound_docker_session(session_id: &str, repo: &Path) {
        initialize_session_git_layout(repo, repo);
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let mut session =
            gwt_agent::Session::new(repo, "work/20260601-0934", gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.project_state_root = Some(repo.to_path_buf());
        session.linked_issue_number = Some(3412);
        session.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
        session.save(&sessions_dir).expect("write Docker session");
    }

    fn write_docker_session(session_id: &str, repo: &Path) {
        write_docker_session_for_owner(
            session_id,
            repo,
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            3412,
        );
    }

    fn write_docker_session_for_owner(
        session_id: &str,
        repo: &Path,
        owner_kind: crate::cli::execution_state::ExecutionOwnerKind,
        owner_number: u64,
    ) {
        write_unbound_docker_session(session_id, repo);
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: owner_kind,
            number: owner_number,
        };
        crate::cli::execution_state::materialize_at_launch(
            repo,
            owner.kind,
            owner.number,
            session_id,
            "$gwt-execute #3412",
            false,
        )
        .expect("materialize Docker execution");
        crate::cli::execution_state::ensure_generation_ledger(
            repo,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .expect("materialize Docker generation ledger");
        let identity = crate::cli::execution_state::current_execution_binding(repo, owner)
            .expect("read Docker binding")
            .expect("Docker binding");
        let path = gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml"));
        let mut session =
            gwt_agent::Session::load_and_migrate(&path).expect("load Docker session for binding");
        session
            .set_execution_binding(Some(gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: session_id.to_string(),
                repo_hash: gwt_core::repo_hash::detect_repo_hash(repo)
                    .expect("Docker repo hash")
                    .to_string(),
                owner_kind: owner.kind.as_str().to_string(),
                owner_number: owner.number,
                identity,
                capability_generation: 1,
            }))
            .expect("bind Docker Session");
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("save bound Docker Session");
    }

    fn workspace_recovery_state_paths(project_state_root: &Path, worktree: &Path) -> Vec<PathBuf> {
        let project_legacy =
            gwt_core::paths::gwt_project_dir_for_repo_path(project_state_root).join("workspace");
        let worktree_legacy =
            gwt_core::paths::gwt_project_dir_for_repo_path(worktree).join("workspace");
        vec![
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(project_state_root),
            project_legacy.join("current.json"),
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(project_state_root),
            project_legacy.join("works.json"),
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(worktree),
            worktree_legacy.join("works.json"),
            gwt_core::paths::gwt_repo_local_work_events_path(project_state_root),
            gwt_core::paths::gwt_repo_local_work_events_path(worktree),
            gwt_core::paths::gwt_workspace_work_events_path_for_repo_path(project_state_root),
            gwt_core::paths::gwt_workspace_work_events_path_for_repo_path(worktree),
            project_state_root.join(".gitattributes"),
            worktree.join(".gitattributes"),
        ]
    }

    fn workspace_recovery_state_bytes(paths: &[PathBuf]) -> Vec<Option<Vec<u8>>> {
        paths.iter().map(|path| std::fs::read(path).ok()).collect()
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct TrackedWorkEventStoreSnapshot {
        legacy: Option<Vec<u8>>,
        shards: std::collections::BTreeMap<String, Vec<u8>>,
    }

    fn tracked_work_event_store_snapshot(repo: &Path) -> TrackedWorkEventStoreSnapshot {
        let legacy = std::fs::read(gwt_core::paths::gwt_repo_local_work_events_path(repo)).ok();
        let events_dir = gwt_core::paths::gwt_repo_local_work_events_dir(repo);
        let mut shards = std::collections::BTreeMap::new();
        match std::fs::read_dir(&events_dir) {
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
                            std::fs::read(entry.path()).expect("read tracked Work event shard"),
                        );
                    } else if file_type.is_dir() {
                        for bucket_entry in
                            std::fs::read_dir(entry.path()).expect("read Work event shard bucket")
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
                                std::fs::read(bucket_entry.path())
                                    .expect("read bucketed Work event shard"),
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

    fn load_tracked_work_events(repo: &Path) -> Vec<WorkEvent> {
        let snapshot = tracked_work_event_store_snapshot(repo);
        let mut by_id = std::collections::BTreeMap::<String, WorkEvent>::new();
        let sources = snapshot
            .legacy
            .iter()
            .chain(snapshot.shards.values())
            .flat_map(|bytes| bytes.split(|byte| *byte == b'\n'))
            .filter(|line| !line.iter().all(u8::is_ascii_whitespace));
        for line in sources {
            let event = serde_json::from_slice::<WorkEvent>(line).expect("tracked Work event JSON");
            if let Some(existing) = by_id.insert(event.id.clone(), event.clone()) {
                assert_eq!(
                    existing, event,
                    "duplicate tracked Work event identity must be byte-semantic equivalent"
                );
            }
        }
        let mut events = by_id.into_values().collect::<Vec<_>>();
        events.sort_by(|left, right| {
            left.updated_at
                .cmp(&right.updated_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        events
    }

    fn newly_persisted_work_events<'a>(
        before: &[WorkEvent],
        after: &'a [WorkEvent],
    ) -> Vec<&'a WorkEvent> {
        let before_ids = before
            .iter()
            .map(|event| event.id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        after
            .iter()
            .filter(|event| !before_ids.contains(event.id.as_str()))
            .collect()
    }

    fn tracked_work_event_contents(events: &[WorkEvent]) -> String {
        let mut content = events
            .iter()
            .map(|event| serde_json::to_string(event).expect("serialize tracked Work event"))
            .collect::<Vec<_>>()
            .join("\n");
        if !content.is_empty() {
            content.push('\n');
        }
        content
    }

    /// Every `project-state/<name>` file that exists under the scoped `~/.gwt`
    /// home. #3466 unified the layout root and worktree stores, so "no second
    /// store" is asserted by enumerating what was actually written rather than
    /// by comparing two paths that can no longer differ.
    fn materialized_project_state_files(name: &str) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(gwt_core::paths::gwt_projects_dir()) else {
            return Vec::new();
        };
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path().join("project-state").join(name))
            .filter(|path| path.is_file())
            .collect();
        found.sort();
        found
    }

    fn seed_exact_workspace_work(
        project_state_root: &Path,
        worktree: &Path,
        session_id: &str,
        owner: Option<&str>,
        agent_id: &str,
    ) -> String {
        let canonical_worktree = dunce::canonicalize(worktree).expect("canonical worktree");
        let work_id = gwt_core::workspace_projection::canonical_work_id(
            project_state_root,
            Some("work/20260601-0934"),
            Some(canonical_worktree.as_path()),
        )
        .expect("canonical Work id");
        let mut start = WorkEvent::new(WorkEventKind::Start, work_id.clone(), UtcTimestamp::now());
        start.title = Some("Exact recovery Work".to_string());
        start.status_category = Some(WorkspaceStatusCategory::Active);
        start.owner = owner.map(str::to_string);
        start.agent_session_id = Some(session_id.to_string());
        start.agent_id = Some(agent_id.to_string());
        start.display_name = Some("Codex".to_string());
        start.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/20260601-0934".to_string()),
            worktree_path: Some(canonical_worktree),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        record_recovery_work_event(project_state_root, worktree, start);
        work_id
    }

    fn seed_workspace_container_shadow(
        project_state_root: &Path,
        worktree: &Path,
        work_id: &str,
        session_id: &str,
        status: WorkspaceStatusCategory,
    ) {
        let canonical_worktree = dunce::canonicalize(worktree).expect("canonical worktree");
        let mut start = WorkEvent::new(WorkEventKind::Start, work_id, UtcTimestamp::now());
        start.status_category = Some(WorkspaceStatusCategory::Active);
        start.owner = Some("Issue #9999".to_string());
        start.agent_session_id = Some(session_id.to_string());
        start.agent_id = Some("codex".to_string());
        start.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/20260601-0934".to_string()),
            worktree_path: Some(canonical_worktree),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        record_recovery_work_event(project_state_root, worktree, start);
        if status == WorkspaceStatusCategory::Active {
            return;
        }
        let kind = match status {
            WorkspaceStatusCategory::Idle => WorkEventKind::Pause,
            WorkspaceStatusCategory::Blocked => WorkEventKind::Blocked,
            WorkspaceStatusCategory::Done => WorkEventKind::Done,
            WorkspaceStatusCategory::Unknown => WorkEventKind::Update,
            WorkspaceStatusCategory::Active => unreachable!(),
        };
        let mut transition = WorkEvent::new(kind, work_id, UtcTimestamp::now());
        transition.status_category = Some(status);
        transition.agent_session_id = Some(session_id.to_string());
        record_recovery_work_event(project_state_root, worktree, transition);
    }

    fn record_recovery_work_event(project_state_root: &Path, worktree: &Path, event: WorkEvent) {
        let work_items_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(project_state_root);
        let mut work_items =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&work_items_path)
                .expect("load repo-global WorkItems fixture")
                .unwrap_or_else(|| WorkItemsProjection::empty(event.updated_at));
        work_items.apply_event(event.clone());
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &work_items_path,
            &work_items,
        )
        .expect("seed repo-global WorkItems");
        let events_path = gwt_core::paths::gwt_repo_local_work_events_path(worktree);
        gwt_core::workspace_projection::append_workspace_work_event_to_path(&events_path, &event)
            .expect("seed worktree-local tracked event");
    }

    pub(crate) fn seed_valid_update_target(repo: &Path, session_id: &str) {
        write_session_with_project_state_root(session_id, repo, repo);
        let mut projection = WorkspaceProjection::default_for_project(repo);
        projection.id = "work-session".to_string();
        projection.agents.push(assigned_agent_with_window(
            session_id,
            "project::agent-1",
            repo,
        ));
        save_workspace_projection(repo, &projection).expect("save assigned Session fixture");
    }

    fn save_completed_execution_record(worktree: &Path, session_id: &str, owner: u64) {
        use crate::cli::execution_state::{
            ExecutionControlRecord, ExecutionControlStatus, ExecutionOwnerKind,
        };
        let now = UtcTimestamp::now();
        let record = ExecutionControlRecord {
            owner_kind: ExecutionOwnerKind::Issue,
            owner_number: owner,
            primary_session_id: session_id.to_string(),
            entrypoint: "launch".to_string(),
            bundled_required_owners: Vec::new(),
            status: ExecutionControlStatus::Completed,
            blocked_reason: None,
            missing_verification: None,
            launched_at: now,
            settled_at: Some(now),
            completion_evidence: None,
            transfers: Vec::new(),
            recoveries: Vec::new(),
            content_hash: String::new(),
            permission_decision: None,
        };
        crate::cli::execution_state::save(worktree, &record).expect("save execution record");
    }

    #[test]
    fn parse_workspace_update_accepts_summary_fields() {
        let parsed = parse(&[
            s("update"),
            s("--title"),
            s("Fix Active Work"),
            s("--status"),
            s("active"),
            s("--summary"),
            s("Workspace state is current"),
        ])
        .expect("parse");

        assert_eq!(
            parsed,
            WorkspaceCommand::Update {
                title: Some("Fix Active Work".to_string()),
                status: Some("active".to_string()),
                status_text: None,
                summary: Some("Workspace state is current".to_string()),
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: None,
                current_focus: None,
                title_summary: None,
            }
        );
    }

    #[test]
    fn parse_workspace_update_accepts_agent_title_summary() {
        let parsed = parse(&[
            s("update"),
            s("--agent-session"),
            s("session-1"),
            s("--current-focus"),
            s("Implementing the title-summary contract across Board and Workspace"),
            s("--title-summary"),
            s("Title summary contract"),
        ])
        .expect("parse");

        assert_eq!(
            parsed,
            WorkspaceCommand::Update {
                title: None,
                status: None,
                status_text: None,
                summary: None,
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: Some("session-1".to_string()),
                current_focus: Some(
                    "Implementing the title-summary contract across Board and Workspace"
                        .to_string()
                ),
                title_summary: Some("Title summary contract".to_string()),
            }
        );
    }

    #[test]
    fn parse_workspace_update_requires_agent_session_for_agent_title_summary() {
        let err = parse(&[
            s("update"),
            s("--title-summary"),
            s("Title summary contract"),
        ])
        .expect_err("agent title summary requires agent session");

        assert!(matches!(err, CliParseError::MissingFlag("--agent-session")));
    }

    #[test]
    fn parse_workspace_update_rejects_status_like_agent_title_summary() {
        let err = parse(&[
            s("update"),
            s("--agent-session"),
            s("session-1"),
            s("--current-focus"),
            s("Finished implementing the Agent title improvement"),
            s("--title-summary"),
            s("エージェントタイトル改善完了"),
        ])
        .expect_err("title-summary must describe the work, not its status");

        let message = err.to_string();
        assert!(message.contains("--title-summary"), "{message}");
        assert!(message.contains("work name"), "{message}");
        assert!(message.contains("status"), "{message}");
    }

    /// Issue #3184: transient helper-workflow phases (browser-check,
    /// verification, merging, server startup) must never become the Agent
    /// title, even via the legacy `--title-summary` flag path.
    #[test]
    fn parse_workspace_update_rejects_transient_activity_title_summary() {
        for label in [
            "browser check",
            "Browser-Check",
            "Headless browser check",
            "Browser check (fresh instance)",
            "verification",
            "merging",
            "server startup",
            "ブラウザチェック",
            "ヘッドレスブラウザチェック",
            "動作確認",
        ] {
            let err = parse(&[
                s("update"),
                s("--agent-session"),
                s("session-1"),
                s("--title-summary"),
                s(label),
            ])
            .expect_err("title-summary must stay the work purpose, not a transient activity");

            let message = err.to_string();
            assert!(message.contains("--title-summary"), "{label}: {message}");
            assert!(message.contains("transient activity"), "{label}: {message}");
            assert!(message.contains("current_focus"), "{label}: {message}");
        }
    }

    /// Issue #3184: work names that merely mention the activity domain stay
    /// valid — only bare activity labels are rejected.
    #[test]
    fn parse_workspace_update_accepts_work_name_mentioning_activity_domain() {
        for label in [
            "browser-check purpose overwrite guard",
            "Fix browser check",
            "Issue #3184 title guard",
            "release verification pipeline",
            "E2E testing harness",
        ] {
            parse(&[
                s("update"),
                s("--agent-session"),
                s("session-1"),
                s("--title-summary"),
                s(label),
            ])
            .unwrap_or_else(|err| panic!("{label} should stay a valid work name: {err}"));
        }
    }

    #[test]
    fn parse_workspace_create_accepts_assignment_fields() {
        let parsed = parse(&[
            s("create"),
            s("--agent-session"),
            s("session-1"),
            s("--title-summary"),
            s("Workspace history"),
            s("--current-focus"),
            s("Implementing Workspace history"),
            s("--spec"),
            s("2359"),
            s("--split-from"),
            s("workspace-existing"),
            s("--boundary"),
            s("UI only"),
        ])
        .expect("parse");

        assert_eq!(
            parsed,
            WorkspaceCommand::Create {
                agent_session: "session-1".to_string(),
                title_summary: "Workspace history".to_string(),
                current_focus: Some("Implementing Workspace history".to_string()),
                spec: Some(2359),
                issue: None,
                split_from: Some("workspace-existing".to_string()),
                boundary: Some("UI only".to_string()),
            }
        );
    }

    #[test]
    fn parse_workspace_candidates_and_join_commands() {
        let candidates = parse(&[s("candidates"), s("--agent-session"), s("session-1")])
            .expect("parse candidates");
        assert_eq!(
            candidates,
            WorkspaceCommand::Candidates {
                agent_session: "session-1".to_string()
            }
        );

        let join = parse(&[
            s("join"),
            s("--agent-session"),
            s("session-1"),
            s("--workspace"),
            s("workspace-existing"),
            s("--current-focus"),
            s("Continue Workspace history"),
            s("--title-summary"),
            s("Workspace history"),
        ])
        .expect("parse join");
        assert_eq!(
            join,
            WorkspaceCommand::Join {
                agent_session: "session-1".to_string(),
                workspace_id: "workspace-existing".to_string(),
                current_focus: Some("Continue Workspace history".to_string()),
                title_summary: Some("Workspace history".to_string()),
            }
        );
    }

    #[test]
    fn parse_workspace_ensure_accepts_materialization_fields() {
        let parsed = parse(&[
            s("ensure"),
            s("--agent-session"),
            s("session-1"),
            s("--title-summary"),
            s("Workspace materialization"),
            s("--current-focus"),
            s("Ensure actionable Unassigned Agents join a Workspace"),
            s("--spec"),
            s("2359"),
            s("--topic"),
            s("workspace-materialization"),
            s("--boundary"),
            s("CLI and Board write path"),
        ])
        .expect("parse ensure");

        assert_eq!(
            parsed,
            WorkspaceCommand::Ensure {
                agent_session: "session-1".to_string(),
                title_summary: "Workspace materialization".to_string(),
                current_focus: Some(
                    "Ensure actionable Unassigned Agents join a Workspace".to_string()
                ),
                spec: Some(2359),
                issue: None,
                topic: Some("workspace-materialization".to_string()),
                boundary: Some("CLI and Board write path".to_string()),
            }
        );
    }

    #[test]
    fn workspace_update_persists_workspace_status() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut env = TestEnv::new(repo.clone());
        seed_valid_update_target(&repo, "session-status");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::session::GWT_SESSION_ID_ENV,
            "session-status",
        );

        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Update {
                title: Some("Workspace coordination".to_string()),
                status: Some("blocked".to_string()),
                status_text: Some("Waiting on Board alignment".to_string()),
                summary: Some("Align Workspace ownership before edits".to_string()),
                progress_summary: None,
                next_action: Some("Post Board request".to_string()),
                owner: None,
                agent_session: None,
                current_focus: None,
                title_summary: None,
            },
            &mut out,
        )
        .expect("update workspace");

        assert_eq!(code, 0);
        assert!(out.contains("workspace updated:"));
        let saved = load_workspace_projection(&repo)
            .expect("load projection")
            .expect("projection");
        assert_eq!(saved.title, "Work coordination");
        assert_eq!(saved.status_category, WorkspaceStatusCategory::Blocked);
        assert_eq!(saved.owner.as_deref(), Some("Issue #3412"));
    }

    #[test]
    fn workspace_update_copies_pr_metadata_onto_work_event() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut env = TestEnv::new(repo.clone());
        seed_valid_update_target(&repo, "session-pr-metadata");
        let mut projection = load_workspace_projection(&repo)
            .expect("load projection")
            .expect("projection");
        projection.git_details = Some(GitDetails {
            branch: Some("work/20260601-0934".to_string()),
            worktree_path: Some(repo.clone()),
            base_branch: Some("origin/develop".to_string()),
            pr_number: Some(3672),
            pr_state: Some("OPEN".to_string()),
            pr_url: Some("https://github.com/akiojin/gwt/pull/3672".to_string()),
            pr_created_at: None,
            created_by_start_work: true,
            created_at: UtcTimestamp::now(),
        });
        save_workspace_projection(&repo, &projection).expect("save git details");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::session::GWT_SESSION_ID_ENV,
            "session-pr-metadata",
        );

        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Update {
                title: Some("Work event PR metadata".to_string()),
                status: Some("active".to_string()),
                status_text: None,
                summary: Some("Opened PR #3672".to_string()),
                progress_summary: Some("PR #3672 opened for review".to_string()),
                next_action: None,
                owner: None,
                agent_session: None,
                current_focus: Some("Waiting on review".to_string()),
                title_summary: None,
            },
            &mut out,
        )
        .expect("update workspace");

        assert_eq!(code, 0, "{out}");
        let work_items = load_workspace_work_items(&repo)
            .expect("load work items")
            .expect("work items");
        let item = work_items
            .work_items
            .iter()
            .find(|item| item.id == "work-session")
            .expect("work item");
        let latest = item
            .events
            .iter()
            .rev()
            .find(|event| event.kind == WorkEventKind::Update)
            .expect("update event");
        let container = latest
            .execution_container
            .as_ref()
            .expect("execution container");
        assert_eq!(container.pr_number, Some(3672));
        assert_eq!(
            container.pr_url.as_deref(),
            Some("https://github.com/akiojin/gwt/pull/3672")
        );
        assert_eq!(container.pr_state.as_deref(), Some("OPEN"));
        assert_eq!(
            latest.progress_summary.as_deref(),
            Some("PR #3672 opened for review")
        );
    }

    #[test]
    fn terminal_workspace_update_opens_work_event_settlement_obligation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        seed_valid_update_target(&repo, "session-terminal");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::session::GWT_SESSION_ID_ENV,
            "session-terminal",
        );
        let mut env = TestEnv::new(repo.clone());

        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Update {
                title: None,
                status: Some("done".to_string()),
                status_text: Some("Final Work summary recorded".to_string()),
                summary: Some("Implementation and focused verification complete".to_string()),
                progress_summary: Some("Final cumulative delivery summary".to_string()),
                next_action: Some("Commit and push the tracked Work event".to_string()),
                owner: None,
                agent_session: None,
                current_focus: Some("Settling tracked Work delivery".to_string()),
                title_summary: None,
            },
            &mut out,
        )
        .expect("terminal workspace update");

        assert_eq!(code, 0, "{out}");
        let record = crate::cli::verification_record::load_work_event_settlement_record(&repo)
            .expect("load settlement obligation")
            .expect("terminal update must create a settlement obligation");
        assert!(record.obligation_open);
        assert_eq!(record.session_id, "session-terminal");
        assert!(matches!(
            record.status,
            crate::cli::verification_record::WorkEventSettlementStatus::Blocked(
                crate::cli::verification_record::WorkEventSettlementBlocker::PathDirtyInUnreachableEnvironment {
                    environment: crate::cli::verification_record::WorkEventSettlementEnvironment::MissingUpstream,
                    ..
                }
            )
        ));
        assert_eq!(
            record.status.severity(),
            crate::cli::verification_record::WorkEventSettlementSeverity::Warning
        );
    }

    #[test]
    fn foreign_active_exact_unbound_recovery_reaches_ensure_and_update() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        initialize_session_git_layout(&repo, &repo);
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 3393,
        };
        let foreign_session_id = "foreign-predecessor-session";
        crate::cli::execution_state::materialize_at_launch(
            &repo,
            owner.kind,
            owner.number,
            foreign_session_id,
            "$gwt-execute #3393",
            false,
        )
        .expect("materialize foreign Active predecessor");
        crate::cli::execution_state::ensure_generation_ledger(
            &repo,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .expect("materialize predecessor ledger");
        let predecessor = crate::cli::execution_state::current_execution_binding(&repo, owner)
            .expect("read predecessor binding")
            .expect("predecessor binding");
        let repo_hash = gwt_core::repo_hash::detect_repo_hash(&repo)
            .expect("repo hash")
            .to_string();
        crate::cli::execution_state::record_rebound_continuation_validation(
            &repo,
            owner,
            "foreign-predecessor-rebound-audit",
            foreign_session_id,
            &gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: foreign_session_id.to_string(),
                repo_hash: repo_hash.clone(),
                owner_kind: owner.kind.as_str().to_string(),
                owner_number: owner.number,
                identity: predecessor,
                capability_generation: 1,
            },
        )
        .expect("record valid foreign rebound audit");

        let session_id = "exact-unbound-successor-session";
        let mut session =
            gwt_agent::Session::new(&repo, "work/20260601-0934", gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.project_state_root = Some(repo.clone());
        session.linked_issue_number = None;
        session.execution_binding = None;
        session.runtime_target = gwt_agent::LaunchRuntimeTarget::Host;
        session.docker_runtime_binding = None;
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("write exact unbound Host Session");

        let before = crate::cli::execution_state::diagnose(&repo, Some(session_id));
        assert!(before
            .available_recoveries
            .contains(&"execution.continue".to_string()));
        assert!(!before
            .available_recoveries
            .contains(&"workspace.ensure".to_string()));
        assert!(!before
            .available_recoveries
            .contains(&"execution.repair".to_string()));

        let (continuation, binding) = crate::agent_project_state::continue_authenticated_execution(
            &repo,
            session_id,
            crate::AgentExecutionContinuationRequest {
                readiness_nonce: None,
                schema_version: crate::AGENT_EXECUTION_CONTINUATION_SCHEMA_VERSION,
                operation_id: "foreign-active-exact-unbound-e2e".to_string(),
            },
        )
        .expect("create exact successor");
        assert_eq!(
            continuation.outcome,
            crate::AgentExecutionContinuationOutcome::SuccessorCreated
        );

        let after_continue = crate::cli::execution_state::diagnose(&repo, Some(session_id));
        assert!(after_continue
            .available_recoveries
            .contains(&"workspace.ensure".to_string()));
        assert!(!after_continue
            .available_recoveries
            .contains(&"execution.repair".to_string()));

        let _session_env = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let mut env = crate::cli::TestEnv::new(repo.clone());
        let (repair_code, repair_out) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Execution(
                crate::cli::execution_state::ExecutionCommand::Repair {
                    reason: "prove non-corrupt authority".to_string(),
                },
            ),
        )
        .expect("run actual repair operation");
        assert_eq!(repair_code, 2, "{repair_out}");
        assert!(
            repair_out.contains("execution_repair_not_corrupt"),
            "{repair_out}"
        );

        let ensure_input = WorkspaceEnsureInput {
            agent_session: session_id.to_string(),
            title_summary: "P6-A exact recovery".to_string(),
            current_focus: Some("Exercise continuation recovery end to end".to_string()),
            spec: None,
            issue: Some(owner.number),
            topic: Some("recovery".to_string()),
            boundary: Some("continuation and Workspace".to_string()),
        };
        let ensured = ensure_workspace_for_agent(&repo, ensure_input)
            .expect("execute advertised workspace.ensure");
        let after_ensure = crate::cli::execution_state::diagnose(&repo, Some(session_id));
        assert!(after_ensure
            .available_recoveries
            .contains(&"workspace.update".to_string()));
        assert!(!after_ensure
            .available_recoveries
            .contains(&"workspace.ensure".to_string()));
        let update = crate::agent_project_state::apply_bound_authenticated_workspace_update(
            &repo,
            session_id,
            &binding,
            crate::AgentWorkspaceUpdateRequest {
                primary_provider_session_id: None,
                schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
                claimed_session_id: session_id.to_string(),
                observation: crate::observe_agent_runtime(&repo)
                    .expect("observe exact successor worktree"),
                intent: crate::AgentWorkspaceUpdateIntent {
                    summary: Some("Recovery reached authenticated Workspace update".to_string()),
                    ..Default::default()
                },
            },
        )
        .expect("execute workspace.update after ensure");
        assert_eq!(update.work_id, ensured.workspace_id);
    }

    #[test]
    fn typed_ensure_required_continuation_keeps_split_roots_and_settlement_evidence_aligned() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_state_root = temp.path().join("workspace-home");
        let worktree = project_state_root.join("work").join("issue-3412");
        let session_id = "session-typed-split-root";
        write_bound_projectionless_session(session_id, &worktree, &project_state_root, 3412);

        let ensured = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Typed split-root continuation".to_string(),
                current_focus: Some("Ensure the exact durable assignment".to_string()),
                spec: None,
                issue: Some(3412),
                topic: None,
                boundary: None,
            },
        )
        .expect("ensure exact split-root Host authority");
        assert_eq!(ensured.disposition, WorkspaceEnsureDisposition::Created);

        let project_state_root =
            dunce::canonicalize(&project_state_root).expect("canonical Project State root");
        let worktree = dunce::canonicalize(&worktree).expect("canonical linked worktree");
        assert_ne!(project_state_root, worktree);

        let legacy_worktree_dir =
            gwt_core::paths::gwt_project_dir_for_repo_path(&worktree).join("workspace");
        std::fs::create_dir_all(&legacy_worktree_dir).expect("create legacy worktree state");
        let legacy_worktree_current = legacy_worktree_dir.join("current.json");
        let legacy_worktree_works = legacy_worktree_dir.join("works.json");
        std::fs::write(&legacy_worktree_current, b"legacy worktree current")
            .expect("seed legacy worktree current");
        std::fs::write(&legacy_worktree_works, b"legacy worktree works")
            .expect("seed legacy worktree Works");
        let legacy_before = [
            std::fs::read(&legacy_worktree_current).expect("read legacy current before"),
            std::fs::read(&legacy_worktree_works).expect("read legacy Works before"),
        ];

        let WorkspaceUpdateBridgeAuthoritySnapshot::Exact(authority) =
            snapshot_workspace_update_bridge_authority(&worktree, session_id)
        else {
            panic!("exact ensured Host authority snapshot");
        };
        assert_eq!(authority.project_state_root, project_state_root);
        let expected_work_id = authority.work_id.clone();
        let expected_execution_identity = authority.identity.execution_binding.identity.clone();
        let receipt = continue_workspace_update_after_typed_ensure_required(
            session_id,
            *authority,
            crate::AgentWorkspaceUpdateRequest {
                primary_provider_session_id: None,
                schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
                claimed_session_id: session_id.to_string(),
                observation: crate::observe_agent_runtime(&worktree)
                    .expect("observe exact linked worktree"),
                intent: crate::AgentWorkspaceUpdateIntent {
                    status_category: Some(WorkspaceStatusCategory::Done),
                    summary: Some("Typed split-root continuation completed".to_string()),
                    ..Default::default()
                },
            },
        )
        .expect("apply the bounded typed continuation");
        assert_eq!(receipt.work_id, expected_work_id);

        let current = load_workspace_projection(&project_state_root)
            .expect("load repo-global current")
            .expect("repo-global current exists");
        assert_eq!(current.status_category, WorkspaceStatusCategory::Done);
        let works = load_workspace_work_items(&project_state_root)
            .expect("load repo-global Works")
            .expect("repo-global Works exist");
        assert_eq!(
            works
                .work_items
                .iter()
                .find(|work| work.id == expected_work_id)
                .expect("exact Work exists")
                .status_category,
            WorkspaceStatusCategory::Done
        );

        let tracked_events = load_tracked_work_events(&worktree);
        let done_events = tracked_events
            .iter()
            .filter(|event| {
                event.kind == WorkEventKind::Done && event.work_item_id == expected_work_id
            })
            .collect::<Vec<_>>();
        assert_eq!(
            done_events.len(),
            1,
            "typed continuation emits exactly one Done event across both tracked stores"
        );
        let done_event = done_events[0];
        assert_eq!(done_event.work_item_id, expected_work_id);
        assert!(
            load_tracked_work_events(&project_state_root).is_empty(),
            "Project State root must not receive a tracked Work event"
        );
        assert_eq!(
            [
                std::fs::read(&legacy_worktree_current).expect("read legacy current after"),
                std::fs::read(&legacy_worktree_works).expect("read legacy Works after"),
            ],
            legacy_before,
            "typed continuation must not write legacy linked-worktree projections"
        );

        let journal = gwt_core::workspace_projection::load_recent_workspace_journal_entries(
            &project_state_root,
            1,
        )
        .expect("load repo-global journal")
        .into_iter()
        .next()
        .expect("typed continuation journal entry");
        assert_eq!(journal.id, receipt.journal_entry_id);
        let settlement =
            crate::cli::verification_record::load_work_event_settlement_record(&worktree)
                .expect("load typed continuation settlement")
                .expect("typed continuation settlement exists");
        assert!(settlement.obligation_open);
        assert_eq!(settlement.session_id, session_id);
        assert_eq!(
            settlement.execution_binding.as_ref(),
            Some(&expected_execution_identity)
        );
        assert!(matches!(
            settlement.status,
            crate::cli::verification_record::WorkEventSettlementStatus::Blocked(
                crate::cli::verification_record::WorkEventSettlementBlocker::PathDirtyInUnreachableEnvironment {
                    environment: crate::cli::verification_record::WorkEventSettlementEnvironment::MissingUpstream,
                    ..
                }
            )
        ));
    }

    #[test]
    fn terminal_workspace_update_refuses_before_mutation_when_settlement_store_is_unwritable() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        seed_valid_update_target(&repo, "session-terminal-store-failure");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::session::GWT_SESSION_ID_ENV,
            "session-terminal-store-failure",
        );
        let surface_paths = [
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&repo),
            gwt_core::paths::gwt_workspace_journal_path_for_repo_path(&repo),
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&repo),
            gwt_core::paths::gwt_repo_local_work_events_path(&repo),
        ];
        let before = surface_paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();
        let trusted_dir = crate::cli::trusted_store::trusted_dir_for_worktree(&repo)
            .expect("fixture has a trusted-store path");
        std::fs::create_dir_all(trusted_dir.parent().expect("trusted-store parent"))
            .expect("create trusted-store parent");
        std::fs::write(&trusted_dir, b"block trusted-store directory creation")
            .expect("make trusted-store path unwritable");
        let mut env = TestEnv::new(repo.clone());
        let mut out = String::new();

        let error = run(
            &mut env,
            WorkspaceCommand::Update {
                title: None,
                status: Some("done".to_string()),
                status_text: Some("must not persist".to_string()),
                summary: Some("settlement authority is unavailable".to_string()),
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: None,
                current_focus: None,
                title_summary: None,
            },
            &mut out,
        )
        .expect_err("unwritable settlement store must reject the terminal update");

        assert!(error.to_string().contains("settlement"), "{error}");
        let after = surface_paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();
        assert_eq!(
            after, before,
            "settlement authority must be reserved before any terminal Work surface mutates"
        );
    }

    #[test]
    fn workspace_update_json_envelope_persists_progress_summary() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        seed_valid_update_target(&repo, "session-progress");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::session::GWT_SESSION_ID_ENV,
            "session-progress",
        );
        let mut env = TestEnv::new(repo.clone());
        env.stdin = serde_json::json!({
            "schema_version": 1,
            "operation": "workspace.update",
            "params": {
                "agent_session": "session-progress",
                "purpose": "Workspace detail progress summary",
                "current_focus": "Adding progress summary persistence",
                "summary": "Latest update should stay separate.",
                "progress_summary": "Implemented resume normalization and identified the split WorkEvent root. Now adding a cumulative progress summary field."
            }
        })
        .to_string();

        let code = crate::cli::env::dispatch(&mut env, &["gwtd".to_string()]);

        assert_eq!(
            code,
            0,
            "workspace.update JSON envelope failed: {}",
            String::from_utf8_lossy(&env.stderr)
        );
        let raw = std::fs::read_to_string(
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&repo),
        )
        .expect("workspace current json");
        let current: serde_json::Value = serde_json::from_str(&raw).expect("current json");
        assert_eq!(
            current["progress_summary"],
            "Implemented resume normalization and identified the split WorkEvent root. Now adding a cumulative progress summary field."
        );
        assert_eq!(
            current["summary"], "Latest update should stay separate.",
            "progress summary must not replace latest-update summary"
        );
    }

    #[test]
    fn workspace_update_agent_session_uses_stored_project_state_root() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("20260601-0934");
        std::fs::create_dir_all(&worktree).expect("worktree");
        write_session_with_project_state_root("session-1", &worktree, &project_root);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::session::GWT_SESSION_ID_ENV,
            "session-1",
        );

        let mut canonical = WorkspaceProjection::default_for_project(&project_root);
        canonical.agents.push(assigned_agent_with_window(
            "session-1",
            "project::agent-1",
            &worktree,
        ));
        save_workspace_projection(&project_root, &canonical).expect("save canonical projection");

        let mut env = TestEnv::new(worktree.clone());
        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Update {
                title: None,
                status: None,
                status_text: None,
                summary: None,
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: Some("session-1".to_string()),
                current_focus: Some("Implement canonical Project State identity".to_string()),
                title_summary: Some("Project State identity".to_string()),
            },
            &mut out,
        )
        .expect("update workspace");

        assert_eq!(code, 0);
        let saved = load_workspace_projection(&project_root)
            .expect("load canonical projection")
            .expect("canonical projection");
        let agent = saved
            .agents
            .iter()
            .find(|agent| agent.session_id == "session-1")
            .expect("canonical agent");
        assert_eq!(
            agent.title_summary.as_deref(),
            Some("Project State identity")
        );
        assert_eq!(
            agent.current_focus.as_deref(),
            Some("Implement canonical Project State identity")
        );
        // #3466: the worktree resolves to the repository's single project
        // store, so "no split Project State" means the worktree view *is* the
        // canonical one rather than an absent second file.
        assert_eq!(
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&worktree),
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root),
            "agent workspace update must not create a split Project State under the worktree root"
        );
        assert!(
            gwt_core::paths::gwt_repo_local_work_events_path(&worktree).is_file(),
            "agent workspace update must record the Work event in the session worktree"
        );
        assert!(
            !gwt_core::paths::gwt_repo_local_work_events_path(&project_root).exists(),
            "agent workspace update must not write the repo-local Work event to the Project State root"
        );
    }

    /// Issue #3278 regression: when the agent session referenced by
    /// `GWT_SESSION_ID` records a worktree that disagrees with the worktree the
    /// process actually runs in, `workspace.update` must refuse to write — the
    /// tracked Work event and its identity would be attributed to a foreign
    /// Work. The refusal is actionable (names the session, the expected
    /// worktree, and the actual worktree) and leaves tracked logs untouched.
    #[test]
    fn workspace_update_rejects_session_cwd_worktree_mismatch() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let session_worktree = temp.path().join("work").join("issue-session");
        let actual_worktree = temp.path().join("work").join("issue-actual");
        std::fs::create_dir_all(&session_worktree).expect("session worktree");
        std::fs::create_dir_all(&actual_worktree).expect("actual worktree");
        // The session (stale GWT_SESSION_ID) points at a different worktree
        // than the one this process runs in.
        write_session_with_project_state_root("session-1", &session_worktree, &session_worktree);
        let session_events_path =
            gwt_core::paths::gwt_repo_local_work_events_path(&session_worktree);
        let session_events_before =
            std::fs::read(&session_events_path).expect("seeded session Work event log");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::session::GWT_SESSION_ID_ENV,
            "session-1",
        );

        let mut env = TestEnv::new(actual_worktree.clone());
        let mut out = String::new();
        let error = run(
            &mut env,
            WorkspaceCommand::Update {
                title: None,
                status: None,
                status_text: None,
                summary: None,
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: Some("session-1".to_string()),
                current_focus: Some("Late coordination update".to_string()),
                title_summary: None,
            },
            &mut out,
        )
        .expect_err("session/cwd worktree mismatch must fail closed");

        let message = error.to_string();
        assert!(
            message.contains("session-1"),
            "error must name the conflicting session: {message}"
        );
        assert!(
            message.contains("issue-session") && message.contains("issue-actual"),
            "error must name both the expected and actual worktree: {message}"
        );
        assert!(
            !gwt_core::paths::gwt_repo_local_work_events_path(&actual_worktree).exists(),
            "refused update must not append a tracked Work event in the actual worktree"
        );
        assert_eq!(
            std::fs::read(&session_events_path).expect("session Work event log after refusal"),
            session_events_before,
            "refused update must leave the session worktree event log byte-equivalent"
        );
    }

    /// Issue #3278 regression: once the Execution Control Record for the
    /// worktree has settled as Completed, a coordination-only
    /// `workspace.update` (the kind a post-merge stale reminder triggers) must
    /// not append to the git-tracked `events.jsonl` — otherwise it re-dirties an
    /// already committed/merged worktree. The machine-local projection still
    /// updates so the Board / titlebar stay live.
    #[test]
    fn workspace_update_skips_tracked_event_after_execution_completed() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("20260601-0934");
        std::fs::create_dir_all(&worktree).expect("worktree");
        write_session_with_project_state_root("session-1", &worktree, &project_root);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::session::GWT_SESSION_ID_ENV,
            "session-1",
        );

        let mut canonical = WorkspaceProjection::default_for_project(&project_root);
        canonical.agents.push(assigned_agent_with_window(
            "session-1",
            "project::agent-1",
            &worktree,
        ));
        save_workspace_projection(&project_root, &canonical).expect("save canonical projection");
        let events_path = gwt_core::paths::gwt_repo_local_work_events_path(&worktree);
        let events_before = std::fs::read(&events_path).expect("seeded tracked Work event log");

        // The execution for this worktree already completed (final commit +
        // push + PR merge happened before this coordination update).
        save_completed_execution_record(&worktree, "session-1", 3412);

        let mut env = TestEnv::new(worktree.clone());
        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Update {
                title: None,
                status: None,
                status_text: None,
                summary: None,
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: Some("session-1".to_string()),
                current_focus: Some("Post-merge coordination focus".to_string()),
                title_summary: None,
            },
            &mut out,
        )
        .expect("update workspace");

        assert_eq!(code, 0);
        assert_eq!(
            std::fs::read(&events_path).expect("tracked Work event log after update"),
            events_before,
            "completed-execution coordination update must leave tracked events.jsonl byte-equivalent"
        );
        let saved = load_workspace_projection(&project_root)
            .expect("load canonical projection")
            .expect("canonical projection");
        let agent = saved
            .agents
            .iter()
            .find(|agent| agent.session_id == "session-1")
            .expect("canonical agent");
        assert_eq!(
            agent.current_focus.as_deref(),
            Some("Post-merge coordination focus"),
            "the machine-local projection must still reflect the coordination update"
        );
    }

    /// Issue #3184 regression: when a stable purpose is already set, a
    /// `workspace.update` that tries to replace it with a transient activity
    /// label (`browser check` etc.) must be rejected end-to-end and the
    /// projection — the source of the Agent titlebar `dynamic_title` — must
    /// keep the original purpose.
    #[test]
    fn workspace_update_keeps_existing_purpose_when_transient_activity_rejected() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let _session = gwt_core::test_support::ScopedEnvOverride::unset(
            gwt_agent::session::GWT_SESSION_ID_ENV,
        );
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("20260629-0915");
        std::fs::create_dir_all(&worktree).expect("worktree");
        write_session_with_project_state_root("session-1", &worktree, &project_root);

        let mut canonical = WorkspaceProjection::default_for_project(&project_root);
        let mut agent = assigned_agent_with_window("session-1", "project::agent-1", &worktree);
        agent.title_summary = Some("UI surface audit".to_string());
        canonical.agents.push(agent);
        save_workspace_projection(&project_root, &canonical).expect("save canonical projection");

        let mut env = TestEnv::new(worktree.clone());
        env.stdin = serde_json::json!({
            "schema_version": 1,
            "operation": "workspace.update",
            "params": {
                "agent_session": "session-1",
                "purpose": "Headless browser check",
                "current_focus": "Headless server open for user browser check",
            }
        })
        .to_string();

        let code = crate::cli::env::dispatch(&mut env, &["gwtd".to_string()]);

        assert_ne!(
            code,
            0,
            "transient activity purpose must be rejected: {}",
            String::from_utf8_lossy(&env.stderr)
        );
        let stderr = String::from_utf8_lossy(&env.stderr);
        assert!(stderr.contains("transient activity"), "{stderr}");

        let saved = load_workspace_projection(&project_root)
            .expect("load canonical projection")
            .expect("canonical projection");
        let agent = saved
            .agents
            .iter()
            .find(|agent| agent.session_id == "session-1")
            .expect("canonical agent");
        assert_eq!(
            agent.title_summary.as_deref(),
            Some("UI surface audit"),
            "existing purpose must be preserved when a transient activity write is rejected"
        );
    }

    /// #3466 removed the condition this test used to guard: a worktree and its
    /// project root resolve to one project store, so an "obsolete split
    /// projection" is no longer constructible. The test now pins that
    /// structural guarantee — one projection file, reached identically from
    /// either root — instead of the repair behaviour it made necessary.
    #[test]
    fn workspace_update_does_not_run_split_state_repair() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("20260601-0934");
        std::fs::create_dir_all(&worktree).expect("worktree");
        write_session_with_project_state_root("session-1", &worktree, &project_root);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::session::GWT_SESSION_ID_ENV,
            "session-1",
        );

        let mut canonical = WorkspaceProjection::default_for_project(&project_root);
        canonical.agents.push(assigned_agent_with_window(
            "session-1",
            "project::agent-1",
            &worktree,
        ));
        save_workspace_projection(&project_root, &canonical).expect("save canonical projection");

        assert_eq!(
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&worktree),
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root),
            "a worktree must not be able to address a second Project State"
        );

        let mut env = TestEnv::new(worktree.clone());
        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Update {
                title: None,
                status: None,
                status_text: None,
                summary: None,
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: Some("session-1".to_string()),
                current_focus: Some("Continue from canonical Project State".to_string()),
                title_summary: None,
            },
            &mut out,
        )
        .expect("update workspace");

        assert_eq!(code, 0);
        let saved = load_workspace_projection(&project_root)
            .expect("load canonical projection")
            .expect("canonical projection");
        let agent = saved
            .agents
            .iter()
            .find(|agent| agent.session_id == "session-1")
            .expect("canonical agent");
        assert_eq!(
            agent.title_summary.as_deref(),
            None,
            "mutation must not invent identity the caller did not supply"
        );
        assert_eq!(
            agent.current_focus.as_deref(),
            Some("Continue from canonical Project State")
        );
        assert_eq!(
            materialized_project_state_files("current.json"),
            vec![gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root)],
            "workspace.update must leave exactly one Project State behind"
        );
    }

    #[test]
    fn workspace_update_rejects_invalid_status_before_strict_transaction_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("20260601-0934");
        std::fs::create_dir_all(&worktree).expect("worktree");
        write_session_with_project_state_root("session-1", &worktree, &project_root);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::session::GWT_SESSION_ID_ENV,
            "session-1",
        );

        let mut canonical = WorkspaceProjection::default_for_project(&project_root);
        let canonical_agent =
            assigned_agent_with_window("session-1", "project::agent-1", &worktree);
        let canonical_updated_at = canonical_agent.updated_at;
        canonical.agents.push(canonical_agent);
        save_workspace_projection(&project_root, &canonical).expect("save canonical projection");

        let mut split = WorkspaceProjection::default_for_project(&worktree);
        let mut split_agent =
            assigned_agent_with_window("session-1", "project::agent-1", &worktree);
        split_agent.title_summary = Some("must not be repaired".to_string());
        split_agent.updated_at = canonical_updated_at + time::Duration::seconds(1);
        split.agents.push(split_agent);
        save_workspace_projection(&worktree, &split).expect("save split projection");

        let paths = [
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&worktree),
            gwt_core::paths::gwt_workspace_journal_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_repo_local_work_events_path(&worktree),
        ];
        let before = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();

        let mut env = TestEnv::new(worktree);
        let mut out = String::new();
        let error = run(
            &mut env,
            WorkspaceCommand::Update {
                title: None,
                status: Some("invalid-status".to_string()),
                status_text: None,
                summary: None,
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: None,
                current_focus: None,
                title_summary: None,
            },
            &mut out,
        )
        .expect_err("invalid status must fail before the strict transaction");

        assert_eq!(
            error.to_string(),
            "unknown workspace status 'invalid-status'"
        );
        let after = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();
        assert_eq!(after, before, "invalid status must not mutate Work state");
    }

    #[test]
    fn workspace_join_assigns_agent_with_durable_claim_provenance() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut env = TestEnv::new(repo.clone());
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.agents.push(unassigned_agent("session-1"));
        save_workspace_projection(&repo, &projection).expect("save projection");
        let mut event = WorkEvent::new(
            WorkEventKind::Start,
            "workspace-existing",
            UtcTimestamp::now(),
        );
        event.title = Some("Workspace history".to_string());
        event.summary = Some("Existing Workspace".to_string());
        event.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event(&repo, event).expect("record workspace");

        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Join {
                agent_session: "session-1".to_string(),
                workspace_id: "workspace-existing".to_string(),
                current_focus: Some("Continue Workspace history".to_string()),
                title_summary: Some("Workspace history".to_string()),
            },
            &mut out,
        )
        .expect("join workspace");

        assert_eq!(code, 0);
        assert!(out.contains("workspace joined: workspace-existing"));
        let saved = load_workspace_projection(&repo)
            .expect("load projection")
            .expect("projection");
        let agent = saved
            .agents
            .iter()
            .find(|agent| agent.session_id == "session-1")
            .expect("agent");
        assert_eq!(
            agent.affiliation_status,
            WorkspaceAgentAffiliationStatus::Assigned
        );
        assert_eq!(agent.workspace_id.as_deref(), Some("workspace-existing"));
        assert_eq!(saved.id, "workspace-existing");

        let attached_by_after_join = load_workspace_work_items(&repo)
            .expect("load Work items after Join")
            .expect("Work items after Join")
            .work_items
            .into_iter()
            .find(|item| item.id == "workspace-existing")
            .and_then(|item| {
                item.agents
                    .into_iter()
                    .find(|agent| agent.session_id == "session-1")
            })
            .and_then(|agent| agent.attached_by);

        gwt_core::workspace_projection::rebuild_work_items_from_events_for_repo(&repo)
            .expect("refold Work items from events");
        let attached_by_after_refold = load_workspace_work_items(&repo)
            .expect("load refolded Work items")
            .expect("refolded Work items")
            .work_items
            .into_iter()
            .find(|item| item.id == "workspace-existing")
            .and_then(|item| {
                item.agents
                    .into_iter()
                    .find(|agent| agent.session_id == "session-1")
            })
            .and_then(|agent| agent.attached_by);

        assert_eq!(
            (attached_by_after_join, attached_by_after_refold),
            (Some(WorkEventKind::Claim), Some(WorkEventKind::Claim)),
            "direct Join must persist Claim provenance in the hot projection and event refold"
        );
    }

    #[test]
    fn workspace_join_rejects_terminal_work_without_persisting_claim_or_assignment() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");

        for (label, close_kind) in [
            ("done", WorkEventKind::Done),
            ("discarded", WorkEventKind::Discard),
        ] {
            let repo = temp.path().join(label);
            std::fs::create_dir_all(&repo).expect("repo");
            let mut env = TestEnv::new(repo.clone());
            let mut current = WorkspaceProjection::default_for_project(&repo);
            current.agents.push(unassigned_agent("session-1"));
            save_workspace_projection(&repo, &current).expect("save projection");
            let work_id = format!("work-{label}");
            let mut start = WorkEvent::new(WorkEventKind::Start, &work_id, UtcTimestamp::now());
            start.title = Some(format!("{label} Work"));
            start.status_category = Some(WorkspaceStatusCategory::Active);
            record_workspace_work_event(&repo, start).expect("record workspace");
            match close_kind {
                WorkEventKind::Done => {
                    gwt_core::workspace_projection::emit_workspace_done_event_if_absent(
                        &repo,
                        &work_id,
                        UtcTimestamp::now(),
                    )
                    .expect("complete Work");
                }
                WorkEventKind::Discard => {
                    gwt_core::workspace_projection::emit_workspace_discard_event_if_absent(
                        &repo,
                        &work_id,
                        UtcTimestamp::now(),
                    )
                    .expect("discard Work");
                }
                _ => unreachable!(),
            }
            let current_before = load_workspace_projection(&repo).unwrap().unwrap();
            let works_before = load_workspace_work_items(&repo).unwrap().unwrap();
            let mut out = String::new();

            let result = run(
                &mut env,
                WorkspaceCommand::Join {
                    agent_session: "session-1".to_string(),
                    workspace_id: work_id,
                    current_focus: Some("Must not join terminal Work".to_string()),
                    title_summary: Some("Terminal Work".to_string()),
                },
                &mut out,
            );

            assert!(result.is_err(), "joining {label} Work must fail");
            assert!(out.is_empty());
            assert_eq!(
                load_workspace_projection(&repo).unwrap().unwrap(),
                current_before,
                "joining {label} Work must not assign the Agent"
            );
            assert_eq!(
                load_workspace_work_items(&repo).unwrap().unwrap(),
                works_before,
                "joining {label} Work must not append Claim"
            );
        }
    }

    #[test]
    fn workspace_join_recovers_durable_unprojected_terminal_event_before_claim() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");

        for (label, close_kind) in [
            ("done", WorkEventKind::Done),
            ("discarded", WorkEventKind::Discard),
        ] {
            let repo = temp.path().join(format!("partial-{label}"));
            std::fs::create_dir_all(&repo).expect("repo");
            let mut env = TestEnv::new(repo.clone());
            let mut current = WorkspaceProjection::default_for_project(&repo);
            current.agents.push(unassigned_agent("session-1"));
            save_workspace_projection(&repo, &current).expect("save projection");
            let work_id = format!("work-partial-{label}");
            let mut start = WorkEvent::new(WorkEventKind::Start, &work_id, UtcTimestamp::now());
            start.title = Some(format!("Partial {label} Work"));
            start.status_category = Some(WorkspaceStatusCategory::Active);
            record_workspace_work_event(&repo, start).expect("record workspace");

            let mut close = WorkEvent::new(close_kind, &work_id, UtcTimestamp::now());
            if close_kind == WorkEventKind::Done {
                close.status_category = Some(WorkspaceStatusCategory::Done);
            }
            let closed_events_path =
                gwt_core::paths::gwt_workspace_work_events_closed_path_for_repo_path(&repo);
            gwt_core::workspace_projection::append_workspace_work_event_to_path(
                &closed_events_path,
                &close,
            )
            .expect("append durable close without projecting it");
            let current_before = load_workspace_projection(&repo).unwrap().unwrap();
            let works_before = load_workspace_work_items(&repo).unwrap().unwrap();
            assert!(
                !works_before
                    .work_items
                    .iter()
                    .find(|item| item.id == work_id)
                    .unwrap()
                    .is_terminal(),
                "fixture must leave works.json stale"
            );
            let shared_before = tracked_work_event_store_snapshot(&repo);
            let mut out = String::new();

            let result = run(
                &mut env,
                WorkspaceCommand::Join {
                    agent_session: "session-1".to_string(),
                    workspace_id: work_id,
                    current_focus: Some("Must observe durable close".to_string()),
                    title_summary: Some("Partial terminal Work".to_string()),
                },
                &mut out,
            );

            assert!(result.is_err(), "partial {label} close must block Join");
            assert!(out.is_empty());
            assert_eq!(
                load_workspace_projection(&repo).unwrap().unwrap(),
                current_before
            );
            assert_eq!(
                load_workspace_work_items(&repo).unwrap().unwrap(),
                works_before
            );
            assert_eq!(
                tracked_work_event_store_snapshot(&repo),
                shared_before,
                "Join refusal must preserve both the legacy log and immutable shards"
            );
            assert_eq!(
                std::fs::read_to_string(&closed_events_path)
                    .unwrap()
                    .lines()
                    .count(),
                1,
                "Join must not duplicate or remove the durable close event"
            );
        }
    }

    #[test]
    fn workspace_create_records_workspace_and_assigns_agent() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut env = TestEnv::new(repo.clone());
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.agents.push(unassigned_agent("session-1"));
        save_workspace_projection(&repo, &projection).expect("save projection");

        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Create {
                agent_session: "session-1".to_string(),
                title_summary: "Workspace history".to_string(),
                current_focus: Some("Implement Workspace history".to_string()),
                spec: Some(2359),
                issue: None,
                split_from: None,
                boundary: Some("history slice".to_string()),
            },
            &mut out,
        )
        .expect("create workspace");

        assert_eq!(code, 0);
        assert!(out.contains("workspace created: work-"), "{out}");
        let saved = load_workspace_projection(&repo)
            .expect("load projection")
            .expect("projection");
        let workspace_id = saved.id.clone();
        let agent = saved
            .agents
            .iter()
            .find(|agent| agent.session_id == "session-1")
            .expect("agent");
        assert_eq!(
            agent.affiliation_status,
            WorkspaceAgentAffiliationStatus::Assigned
        );
        assert_eq!(agent.workspace_id.as_deref(), Some(workspace_id.as_str()));
        let items = load_workspace_work_items(&repo)
            .expect("load workspace history")
            .expect("workspace history");
        assert_eq!(items.work_items.len(), 1);
        assert_eq!(items.work_items[0].id, workspace_id);
        assert_eq!(items.work_items[0].title, "Work history");
    }

    #[test]
    fn workspace_create_refuses_two_owners() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let repo = tempfile::tempdir().expect("repo");
        let mut env = TestEnv::new(repo.path().to_path_buf());
        let mut projection = WorkspaceProjection::default_for_project(repo.path());
        projection.agents.push(unassigned_agent("session-1"));
        save_workspace_projection(repo.path(), &projection).expect("save projection");

        let error = run(
            &mut env,
            WorkspaceCommand::Create {
                agent_session: "session-1".to_string(),
                title_summary: "Two owners".to_string(),
                current_focus: None,
                spec: Some(2359),
                issue: Some(42),
                split_from: None,
                boundary: None,
            },
            &mut String::new(),
        )
        .expect_err("one Work has one owner");

        assert!(
            error.to_string().contains("only one of spec or issue"),
            "{error}"
        );
        assert!(load_workspace_work_items(repo.path())
            .expect("load works")
            .is_none_or(|works| works.work_items.is_empty()));
    }

    /// SPEC-2359 Phase U-6 (FR-131, FR-134, FR-135, FR-136): a workspace
    /// created without `--current-focus` must still have a non-empty
    /// `summary` (auto-filled from `title_summary`), a real `created_at`
    /// timestamp, the originating Agent's `display_name` as `creator`, and
    /// an initial `WorkEvent { kind: Start }` so the Workspace
    /// Overview Lifecycle section is never empty on Day-0.
    #[test]
    fn workspace_create_autofills_summary_and_metadata_when_current_focus_missing() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut env = TestEnv::new(repo.clone());
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.agents.push(unassigned_agent("session-1"));
        save_workspace_projection(&repo, &projection).expect("save projection");

        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Create {
                agent_session: "session-1".to_string(),
                title_summary: "Workspace U-6 autofill".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                split_from: None,
                boundary: None,
            },
            &mut out,
        )
        .expect("create workspace");

        assert_eq!(code, 0);
        let saved = load_workspace_projection(&repo)
            .expect("load projection")
            .expect("projection");
        assert_eq!(
            saved.summary.as_deref(),
            Some("Workspace U-6 autofill"),
            "summary must fall back to title_summary when --current-focus is omitted"
        );
        assert_eq!(
            saved.lifecycle_stage,
            gwt_core::workspace_projection::WorkspaceLifecycleStage::Active,
            "lifecycle_stage must initialize to Active on workspace create"
        );
        assert_ne!(
            saved.created_at,
            gwt_core::workspace_projection::workspace_projection_default_created_at(),
            "created_at must be a real timestamp, not the migration sentinel"
        );
        assert!(
            saved.creator.is_some(),
            "creator must capture the originating Agent's display_name"
        );

        let items = load_workspace_work_items(&repo)
            .expect("load workspace history")
            .expect("workspace history");
        assert_eq!(
            items.work_items.len(),
            1,
            "Workspace Overview Lifecycle requires at least one Day-0 event"
        );
    }

    #[test]
    fn workspace_candidates_lists_similar_incomplete_workspaces() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut env = TestEnv::new(repo.clone());
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.agents.push(unassigned_agent("session-1"));
        save_workspace_projection(&repo, &projection).expect("save projection");
        let mut event = WorkEvent::new(
            WorkEventKind::Start,
            "workspace-existing",
            UtcTimestamp::now(),
        );
        event.title = Some("Workspace history".to_string());
        event.intent = Some("Implement Workspace history with affiliation state".to_string());
        event.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event(&repo, event).expect("record workspace");

        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Candidates {
                agent_session: "session-1".to_string(),
            },
            &mut out,
        )
        .expect("list candidates");

        assert_eq!(code, 0);
        assert!(out.contains("workspace-existing"), "{out}");
        assert!(out.contains("Work history"), "{out}");
        assert!(out.contains("score="), "{out}");
    }

    #[test]
    fn workspace_create_rejects_similar_workspace_without_split_boundary() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut env = TestEnv::new(repo.clone());
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.agents.push(unassigned_agent("session-1"));
        save_workspace_projection(&repo, &projection).expect("save projection");
        let mut event = WorkEvent::new(
            WorkEventKind::Start,
            "workspace-existing",
            UtcTimestamp::now(),
        );
        event.title = Some("Workspace history".to_string());
        event.intent = Some("Implement Workspace history with affiliation state".to_string());
        event.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event(&repo, event).expect("record workspace");

        let mut out = String::new();
        let err = run(
            &mut env,
            WorkspaceCommand::Create {
                agent_session: "session-1".to_string(),
                title_summary: "Workspace history".to_string(),
                current_focus: Some("Implement Workspace history affiliation".to_string()),
                spec: None,
                issue: Some(2359),
                split_from: None,
                boundary: None,
            },
            &mut out,
        )
        .expect_err("similar Workspace should be rejected");

        assert!(err.to_string().contains("similar Workspace exists"));
    }

    #[test]
    fn workspace_create_allows_explicit_split_boundary_for_similar_workspace() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut env = TestEnv::new(repo.clone());
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.agents.push(unassigned_agent("session-1"));
        save_workspace_projection(&repo, &projection).expect("save projection");
        let mut event = WorkEvent::new(
            WorkEventKind::Start,
            "workspace-existing",
            UtcTimestamp::now(),
        );
        event.title = Some("Workspace history".to_string());
        event.intent = Some("Implement Workspace history with affiliation state".to_string());
        event.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event(&repo, event).expect("record workspace");

        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Create {
                agent_session: "session-1".to_string(),
                title_summary: "Workspace history".to_string(),
                current_focus: Some("Implement Workspace history affiliation".to_string()),
                spec: None,
                issue: Some(2359),
                split_from: Some("workspace-existing".to_string()),
                boundary: Some("new affiliation state tests only".to_string()),
            },
            &mut out,
        )
        .expect("explicit split boundary should create a new Workspace");

        assert_eq!(code, 0);
        // SPEC-2359 W16-2: branch-bearing agents mint the canonical work- id.
        assert!(out.contains("workspace created: work-"), "{out}");
        let saved = load_workspace_projection(&repo)
            .expect("load projection")
            .expect("projection");
        assert_ne!(saved.id, "workspace-existing");
        let agent = saved
            .agents
            .iter()
            .find(|agent| agent.session_id == "session-1")
            .expect("agent");
        assert_eq!(agent.workspace_id.as_deref(), Some(saved.id.as_str()));
        let items = load_workspace_work_items(&repo)
            .expect("load workspace history")
            .expect("workspace history");
        assert!(items
            .work_items
            .iter()
            .any(|item| item.id == "workspace-existing"));
        assert!(items.work_items.iter().any(|item| item.id == saved.id));
    }

    #[test]
    fn workspace_ensure_joins_existing_canonical_branch_workspace_bypassing_similarity() {
        let _guard = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let _home = ScopedHome::set(home.path());
        let repo = tempfile::tempdir().expect("repo");

        // Existing incomplete Work keyed by the canonical branch id.
        let canonical_id = gwt_core::workspace_projection::canonical_work_id(
            repo.path(),
            Some("work/canonical"),
            None,
        )
        .expect("canonical id");
        let now = UtcTimestamp::now();
        let mut start = WorkEvent::new(WorkEventKind::Start, canonical_id.clone(), now);
        start.title = Some("totally different wording".to_string());
        start.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event(repo.path(), start).expect("seed canonical work");

        // Live agent on the same branch with entirely dissimilar text.
        let mut projection = load_or_default_workspace_projection(repo.path()).expect("projection");
        let mut canonical_agent = unassigned_agent("session-canonical");
        canonical_agent.branch = Some("work/canonical".to_string());
        projection.agents.push(canonical_agent);
        save_workspace_projection(repo.path(), &projection).expect("save projection");

        let result = apply_legacy_workspace_ensure_transition_for_test(
            repo.path(),
            WorkspaceEnsureInput {
                agent_session: "session-canonical".to_string(),
                title_summary: "no lexical overlap at all".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("ensure");
        assert_eq!(result.workspace_id, canonical_id);
        assert!(matches!(
            result.disposition,
            WorkspaceEnsureDisposition::Joined
        ));
    }

    #[test]
    fn workspace_create_for_agent_mints_canonical_id_for_branch() {
        let _guard = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let _home = ScopedHome::set(home.path());
        let repo = tempfile::tempdir().expect("repo");

        let mut projection = load_or_default_workspace_projection(repo.path()).expect("projection");
        let mut agent = unassigned_agent("session-mint");
        agent.branch = Some("work/minted".to_string());
        agent.worktree_path = None;
        projection.agents.push(agent.clone());
        let (workspace_id, event) = create_workspace_for_agent(
            repo.path(),
            &mut projection,
            &WorkspaceEnsureInput {
                agent_session: "session-mint".to_string(),
                title_summary: "mint".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
            None,
            &agent,
        )
        .expect("create");
        let expected = gwt_core::workspace_projection::canonical_work_id(
            repo.path(),
            Some("work/minted"),
            None,
        )
        .expect("canonical id");
        assert_eq!(workspace_id, expected);
        assert_eq!(event.work_item_id, expected);
    }

    #[test]
    fn workspace_ensure_joins_similar_incomplete_workspace() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.agents.push(unassigned_agent("session-1"));
        save_workspace_projection(&repo, &projection).expect("save projection");
        let mut event = WorkEvent::new(
            WorkEventKind::Start,
            "workspace-existing",
            UtcTimestamp::now(),
        );
        event.title = Some("Workspace materialization".to_string());
        event.intent = Some("Ensure actionable Unassigned Agents join Workspace".to_string());
        event.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event(&repo, event).expect("record workspace");

        let result = apply_legacy_workspace_ensure_transition_for_test(
            &repo,
            WorkspaceEnsureInput {
                agent_session: "session-1".to_string(),
                title_summary: "Workspace materialization".to_string(),
                current_focus: Some(
                    "Ensure actionable Unassigned Agents join Workspace".to_string(),
                ),
                spec: Some(2359),
                issue: None,
                topic: Some("workspace-materialization".to_string()),
                boundary: None,
            },
        )
        .expect("ensure workspace");

        assert_eq!(result.workspace_id, "workspace-existing");
        assert_eq!(result.disposition, WorkspaceEnsureDisposition::Joined);
        let saved = load_workspace_projection(&repo)
            .expect("load projection")
            .expect("projection");
        let agent = saved
            .agents
            .iter()
            .find(|agent| agent.session_id == "session-1")
            .expect("agent");
        assert_eq!(
            agent.affiliation_status,
            WorkspaceAgentAffiliationStatus::Assigned
        );
        assert_eq!(agent.workspace_id.as_deref(), Some("workspace-existing"));
        let items = load_workspace_work_items(&repo)
            .expect("load workspace history")
            .expect("workspace history");
        assert!(items.work_items[0]
            .agents
            .iter()
            .any(|agent| agent.session_id == "session-1"));
    }

    #[test]
    fn workspace_ensure_creates_workspace_when_no_candidate_matches() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.agents.push(unassigned_agent("session-1"));
        save_workspace_projection(&repo, &projection).expect("save projection");

        let result = apply_legacy_workspace_ensure_transition_for_test(
            &repo,
            WorkspaceEnsureInput {
                agent_session: "session-1".to_string(),
                title_summary: "Workspace materialization".to_string(),
                current_focus: Some("Create Workspace from actionable intent".to_string()),
                spec: Some(2359),
                issue: None,
                topic: Some("workspace-materialization".to_string()),
                boundary: None,
            },
        )
        .expect("ensure workspace");

        assert_eq!(result.disposition, WorkspaceEnsureDisposition::Created);
        assert!(result.workspace_id.starts_with("work-"));
        let saved = load_workspace_projection(&repo)
            .expect("load projection")
            .expect("projection");
        let workspace_id = saved.id.clone();
        let agent = saved
            .agents
            .iter()
            .find(|agent| agent.session_id == "session-1")
            .expect("agent");
        assert_eq!(agent.workspace_id.as_deref(), Some(workspace_id.as_str()));
        let items = load_workspace_work_items(&repo)
            .expect("load workspace history")
            .expect("workspace history");
        assert_eq!(items.work_items.len(), 1);
        assert_eq!(items.work_items[0].title, "Work materialization");
        assert_eq!(items.work_items[0].owner.as_deref(), Some("SPEC-2359"));
    }

    #[test]
    fn workspace_ensure_probe_and_execute_share_actual_input_facts() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let session_id = "session-ensure-input-parity";
        write_bound_projectionless_session(session_id, &repo, &repo, 3412);
        let paths = workspace_recovery_state_paths(&repo, &repo);
        let before = workspace_recovery_state_bytes(&paths);
        let input = WorkspaceEnsureInput {
            agent_session: session_id.to_string(),
            title_summary: "Input parity must reject foreign ownership".to_string(),
            current_focus: Some("Evaluate the exact ensure request".to_string()),
            spec: None,
            issue: Some(9999),
            topic: Some("input-parity".to_string()),
            boundary: Some("No synthesized ownership facts".to_string()),
        };

        let probe = probe_workspace_ensure(&repo, &input);
        assert_eq!(
            probe.state,
            crate::cli::governance::RecoveryProbeState::Unavailable
        );
        let error = ensure_workspace_for_agent(&repo, input)
            .expect_err("the same input must be refused by execution");
        let message = error.to_string();
        assert!(
            probe
                .reason
                .as_deref()
                .is_some_and(|reason| message.contains(reason)),
            "probe and execution must preserve the same refusal fact: probe={probe:?}, error={message}"
        );
        assert_eq!(
            workspace_recovery_state_bytes(&paths),
            before,
            "probe and refused execution must preserve Workspace bytes"
        );
    }

    #[test]
    fn workspace_ensure_bootstraps_missing_projection_agent_from_durable_session() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session(
            "session-projectionless",
            &worktree,
            &project_root,
            3412,
        );
        let mut foreign = WorkEvent::new(
            WorkEventKind::Start,
            "work-foreign-similar",
            UtcTimestamp::now(),
        );
        foreign.title = Some("Launch Work projection bootstrap".to_string());
        foreign.intent = Some("Recover the missing launch projection".to_string());
        foreign.status_category = Some(WorkspaceStatusCategory::Active);
        foreign.owner = Some("Issue #3327".to_string());
        record_recovery_work_event(&project_root, &worktree, foreign);

        let result = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-projectionless".to_string(),
                title_summary: "Work projection bootstrap".to_string(),
                current_focus: Some("Recover the missing launch projection".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("durable Session should bootstrap the missing projection agent");

        assert_eq!(result.disposition, WorkspaceEnsureDisposition::Created);
        let expected_work_id = gwt_core::workspace_projection::canonical_work_id(
            &project_root,
            Some("work/20260601-0934"),
            Some(worktree.as_path()),
        )
        .expect("canonical Work id");
        let expected_worktree = dunce::canonicalize(&worktree).expect("canonical worktree");
        assert_eq!(result.workspace_id, expected_work_id);

        let projection = load_workspace_projection(&project_root)
            .expect("load canonical projection")
            .expect("canonical projection");
        let agent = projection
            .latest_agent_for_session("session-projectionless")
            .expect("bootstrapped projection agent");
        assert!(agent.is_assigned());
        assert_eq!(
            agent.workspace_id.as_deref(),
            Some(expected_work_id.as_str())
        );
        assert_eq!(agent.branch.as_deref(), Some("work/20260601-0934"));
        assert_eq!(
            agent.worktree_path.as_deref(),
            Some(expected_worktree.as_path())
        );
        assert_eq!(
            agent.title_summary.as_deref(),
            Some("Work projection bootstrap")
        );

        let work_items = load_workspace_work_items(&project_root)
            .expect("load WorkItems projection")
            .expect("WorkItems projection");
        let work = work_items
            .work_items
            .iter()
            .find(|item| item.id == expected_work_id)
            .expect("materialized Work");
        assert_eq!(work.owner.as_deref(), Some("Issue #3412"));
        assert!(work
            .agents
            .iter()
            .any(|agent| agent.session_id == "session-projectionless"));
        assert!(work.execution_containers.iter().any(|container| {
            container.branch.as_deref() == Some("work/20260601-0934")
                && container.worktree_path.as_deref() == Some(expected_worktree.as_path())
        }));
        // #3466: the worktree shares the project root's store, so a split
        // current projection can only show up as a *second* current.json.
        assert_eq!(
            materialized_project_state_files("current.json"),
            vec![gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root)],
            "recovery must not create a split current projection"
        );
        assert!(
            !gwt_core::paths::gwt_repo_local_work_events_path(&project_root).exists(),
            "recovery must keep tracked Work events in the linked worktree"
        );
        let events_path = gwt_core::paths::gwt_repo_local_work_events_path(&worktree);
        let before_retry = std::fs::read(&events_path).expect("recovery event log");
        let retry = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-projectionless".to_string(),
                title_summary: "Work projection bootstrap".to_string(),
                current_focus: Some("Recover the missing launch projection".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("recovery retry");
        assert_eq!(
            retry.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(retry.workspace_id, expected_work_id);
        assert_eq!(
            std::fs::read(events_path).expect("event log after retry"),
            before_retry,
            "response-loss retry must not duplicate recovery events"
        );
    }

    #[test]
    fn workspace_ensure_rebinds_continued_session_to_existing_canonical_work_once() {
        let _guard = env_guard();
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let current_session = "session-continued-current";
        write_bound_projectionless_session(current_session, &worktree, &project_root, 3412);
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-continued-predecessor",
            Some("Issue #3412"),
            "codex",
        );

        let input = WorkspaceEnsureInput {
            agent_session: current_session.to_string(),
            title_summary: "Continue exact canonical Work".to_string(),
            current_focus: Some("Rebind the continued Session".to_string()),
            spec: None,
            issue: None,
            topic: None,
            boundary: None,
        };
        let result = ensure_workspace_for_agent(&worktree, input.clone())
            .expect("continued Session should rebind to the exact canonical Work");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(result.workspace_id, work_id);
        let projection = load_workspace_projection(&project_root)
            .expect("load canonical projection")
            .expect("canonical projection");
        let agent = projection
            .latest_agent_for_session(current_session)
            .expect("continued Session projection agent");
        assert!(agent.is_assigned());
        assert_eq!(agent.workspace_id.as_deref(), Some(work_id.as_str()));

        let work_items = load_workspace_work_items(&project_root)
            .expect("load WorkItems projection")
            .expect("WorkItems projection");
        let work = work_items
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .expect("existing canonical Work");
        assert_eq!(
            work.agents
                .iter()
                .filter(|agent| agent.session_id == current_session)
                .count(),
            1,
            "continued Session must be attached exactly once"
        );
        assert!(work
            .agents
            .iter()
            .any(|agent| agent.session_id == "session-continued-predecessor"));

        let events_path = gwt_core::paths::gwt_repo_local_work_events_path(&worktree);
        let before_retry = std::fs::read(&events_path).expect("event log after rebind");
        let retry = ensure_workspace_for_agent(&worktree, input).expect("idempotent rebind retry");
        assert_eq!(
            retry.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(retry.workspace_id, work_id);
        assert_eq!(
            std::fs::read(events_path).expect("event log after retry"),
            before_retry,
            "continued Session retry must not duplicate the Claim event"
        );

        // Restart/intake reloads a repository-wide projection whose selected
        // Work may belong to another pane. It must retain this Session's
        // strict authority through update and canonical verification.
        let current_path = gwt_workspace_projection_path_for_repo_path(&project_root);
        let mut reloaded = load_workspace_projection_from_path(&current_path)
            .expect("reload shared projection")
            .expect("shared projection");
        reloaded.id = "work-selected-in-another-pane".to_string();
        gwt_core::workspace_projection::save_workspace_projection_to_path(&current_path, &reloaded)
            .expect("persist another selected Work");
        drop(reloaded);
        gwt_core::workspace_projection::repair_resume_owner_bleed_paths(
            &gwt_workspace_work_items_path_for_repo_path(&project_root),
            &current_path,
            UtcTimestamp::now(),
        )
        .expect("restart intake repair");
        let session = gwt_agent::Session::load_and_migrate(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{current_session}.toml")),
        )
        .expect("reload durable Session");
        let update = crate::agent_project_state::apply_bound_authenticated_workspace_update(
            &project_root,
            current_session,
            session
                .execution_binding
                .as_ref()
                .expect("execution binding"),
            crate::AgentWorkspaceUpdateRequest {
                primary_provider_session_id: None,
                schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
                claimed_session_id: current_session.to_string(),
                observation: crate::observe_agent_runtime(&worktree).expect("runtime observation"),
                intent: crate::AgentWorkspaceUpdateIntent {
                    summary: Some("Continued Session survives restart intake".to_string()),
                    ..Default::default()
                },
            },
        )
        .expect("workspace.update after reload");
        assert_eq!(update.work_id, work_id);
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            current_session,
        );
        let mut env = crate::cli::TestEnv::new(worktree.clone());
        let (code, output) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(crate::cli::verification_record::VerifyCommand::Plan {
                commands: Vec::new(),
                derive: true,
            }),
        )
        .expect("verify.plan after reload");
        assert_eq!(code, 0, "{output}");
        let plan = crate::cli::verification_record::load_plan(&worktree)
            .expect("load verification plan")
            .expect("verification plan");
        let (code, output) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(crate::cli::verification_record::VerifyCommand::Run {
                commands: plan.commands.clone(),
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            }),
        )
        .expect("verify.run after reload");
        assert_eq!(code, 0, "{output}");
    }

    #[test]
    fn workspace_ensure_bound_host_retry_accepts_powershell_worktree_aliases() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let session_id = "session-powershell-worktree-alias";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 3412);
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("Issue #3412"),
            "codex",
        );
        let canonical_worktree = dunce::canonicalize(&worktree).expect("canonical worktree");
        let powershell_alias = PathBuf::from(format!(
            r"Microsoft.PowerShell.Core\FileSystem::{}",
            canonical_worktree.display()
        ));

        let mut projection = WorkspaceProjection::default_for_project(&project_root);
        let mut agent = assigned_agent_with_window(session_id, "window-host", &worktree);
        agent.workspace_id = Some(work_id.clone());
        agent.worktree_path = Some(powershell_alias.clone());
        projection.agents.push(agent);
        save_workspace_projection(&project_root, &projection)
            .expect("save aliased Host assignment");

        let works_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root);
        let mut work_items =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works_path)
                .expect("load exact WorkItems")
                .expect("exact WorkItems");
        let item = work_items
            .work_items
            .iter_mut()
            .find(|item| item.id == work_id)
            .expect("exact Work");
        item.execution_containers[0].worktree_path = Some(powershell_alias);
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &works_path,
            &work_items,
        )
        .expect("save aliased WorkItems");

        let events_path = gwt_core::paths::gwt_repo_local_work_events_path(&worktree);
        let before_events = std::fs::read(&events_path).expect("seeded Host event log");
        let retry = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Existing aliased Host Work".to_string(),
                current_focus: Some("Keep the existing assignment".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("equivalent PowerShell worktree aliases must retain durable authority");

        assert_eq!(
            retry.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(retry.workspace_id, work_id);
        assert_eq!(
            std::fs::read(events_path).expect("Host event log after retry"),
            before_events,
            "AlreadyAssigned retry must not append a Work event"
        );
    }

    #[test]
    fn workspace_ensure_canonicalizes_legacy_work_agent_identity_once() {
        let _guard = env_guard();
        for durable_agent_id in [
            gwt_agent::AgentId::Codex,
            gwt_agent::AgentId::Custom("codex".to_string()),
        ] {
            assert!(workspace_ensure_agent_identity_matches(
                Some("Codex"),
                &durable_agent_id,
            ));
            assert_workspace_ensure_canonicalizes_legacy_work_agent_identity_once(durable_agent_id);
        }
    }

    fn assert_workspace_ensure_canonicalizes_legacy_work_agent_identity_once(
        durable_agent_id: gwt_agent::AgentId,
    ) {
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let session_id = "session-legacy-codex";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 3412);
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let mut session =
            gwt_agent::Session::load_and_migrate(&sessions_dir.join(format!("{session_id}.toml")))
                .expect("load durable Agent fixture");
        session.agent_id = durable_agent_id;
        session
            .save(&sessions_dir)
            .expect("save durable Agent fixture");
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("Issue #3412"),
            "Codex",
        );
        let future_alias_at = UtcTimestamp::now() + time::Duration::days(7);
        let mut future_alias =
            WorkEvent::new(WorkEventKind::Update, work_id.clone(), future_alias_at);
        future_alias.agent_session_id = Some(session_id.to_string());
        future_alias.agent_id = Some("Codex".to_string());
        record_recovery_work_event(&project_root, &worktree, future_alias);
        let mut projection = WorkspaceProjection::default_for_project(&project_root);
        let mut agent = assigned_agent_with_window(session_id, "window-host", &worktree);
        agent.agent_id = "codex".to_string();
        agent.workspace_id = Some(work_id.clone());
        projection.agents.push(agent);
        save_workspace_projection(&project_root, &projection)
            .expect("save canonical Current with a legacy WorkAgentRef");
        let before_events = load_tracked_work_events(&worktree);
        let store_before_bridge = tracked_work_event_store_snapshot(&worktree);
        assert!(
            matches!(
                snapshot_workspace_update_bridge_authority(&worktree, session_id),
                WorkspaceUpdateBridgeAuthoritySnapshot::NeedsEnsure
            ),
            "legacy identity must be canonicalized only by workspace.ensure"
        );
        let state_paths = workspace_recovery_state_paths(&project_root, &worktree);
        let state_before_bridge = workspace_recovery_state_bytes(&state_paths);
        let probe = WorkspaceUpdateSuccessProbe::start(&work_id);
        {
            let _session = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                session_id,
            );
            let _forward_url = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
                &probe.forward_url,
            );
            let _forward_token = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
                "fake-host-token",
            );
            let _runtime = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
                worktree.join("managed-runtime.json"),
            );
            let mut env = TestEnv::new(worktree.clone());
            let mut output = String::new();
            let error = run(
                &mut env,
                WorkspaceCommand::Update {
                    title: None,
                    status: None,
                    status_text: None,
                    summary: Some("Must not bypass workspace.ensure".to_string()),
                    progress_summary: None,
                    next_action: None,
                    owner: None,
                    agent_session: None,
                    current_focus: None,
                    title_summary: None,
                },
                &mut output,
            )
            .expect_err("legacy identity must block managed update before Host contact");
            assert!(
                error.to_string().contains("workspace_ensure_required"),
                "{error}"
            );
            assert!(output.is_empty());
        }
        probe.assert_no_request();
        assert_eq!(
            workspace_recovery_state_bytes(&state_paths),
            state_before_bridge,
            "managed update preflight must preserve every legacy recovery surface"
        );
        assert_eq!(
            tracked_work_event_store_snapshot(&worktree),
            store_before_bridge,
            "managed update preflight must preserve legacy and shard event bytes"
        );

        let result = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Canonicalize legacy Agent identity".to_string(),
                current_focus: Some("Retain exact durable authority".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("legacy builtin display name must resolve to the durable AgentId");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(result.workspace_id, work_id);
        let saved = load_workspace_projection(&project_root)
            .expect("load canonical Current")
            .expect("canonical Current");
        assert_eq!(
            saved
                .latest_agent_for_session(session_id)
                .expect("canonical Session row")
                .agent_id,
            "codex"
        );
        let works = load_workspace_work_items(&project_root)
            .expect("load canonical WorkItems")
            .expect("canonical WorkItems");
        let work = works
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .expect("canonical Work");
        assert_eq!(
            work.agents
                .iter()
                .find(|agent| agent.session_id == session_id)
                .and_then(|agent| agent.agent_id.as_deref()),
            Some("codex")
        );
        let after_events = load_tracked_work_events(&worktree);
        assert_eq!(after_events.len(), before_events.len() + 1);
        let additions = newly_persisted_work_events(&before_events, &after_events);
        assert_eq!(additions.len(), 1, "one corrective Work event is durable");
        let correction = additions[0];
        assert_eq!(correction.kind, WorkEventKind::Update);
        assert_eq!(correction.agent_session_id.as_deref(), Some(session_id));
        assert_eq!(correction.agent_id.as_deref(), Some("codex"));
        assert_eq!(correction.title, None);
        assert_eq!(correction.intent, None);
        assert_eq!(correction.summary, None);
        assert_eq!(correction.owner, None);
        assert_eq!(correction.execution_container, None);
        assert!(
            correction.updated_at > future_alias_at,
            "canonical correction must sort after every accepted legacy alias event"
        );
        let after_first_store = tracked_work_event_store_snapshot(&worktree);
        let target =
            crate::agent_project_state::resolve_session_work_mutation_target(&worktree, session_id)
                .expect("canonicalized legacy authority must satisfy downstream strict resolution");
        assert_eq!(target.work_id, work_id);
        assert!(
            matches!(
                snapshot_workspace_update_bridge_authority(&worktree, session_id),
                WorkspaceUpdateBridgeAuthoritySnapshot::Exact(_)
            ),
            "canonical authority may be consumed after workspace.ensure"
        );

        let retry = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Canonicalize legacy Agent identity".to_string(),
                current_focus: Some("Retain exact durable authority".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("canonical recovery retry");
        assert_eq!(
            retry.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(
            tracked_work_event_store_snapshot(&worktree),
            after_first_store,
            "canonical recovery retry must leave both tracked stores byte-identical"
        );

        let work_items_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root);
        let after_contents = tracked_work_event_contents(&after_events);
        gwt_core::work_events_intake::rebuild_work_events_contents(
            &work_items_path,
            [after_contents.as_str()],
            None,
        )
        .expect("deterministically refold the corrected legacy history");
        let refolded = load_workspace_work_items(&project_root)
            .expect("load refolded WorkItems")
            .expect("refolded WorkItems");
        assert_eq!(
            refolded
                .work_items
                .iter()
                .find(|item| item.id == work_id)
                .and_then(|item| {
                    item.agents
                        .iter()
                        .find(|agent| agent.session_id == session_id)
                })
                .and_then(|agent| agent.agent_id.as_deref()),
            Some("codex"),
            "deterministic refold must not restore the future-dated legacy alias"
        );

        let session_path = gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml"));
        let session = gwt_agent::Session::load_and_migrate(&session_path)
            .expect("load canonicalized bound Session");
        let binding = session
            .execution_binding
            .clone()
            .expect("bound Session execution authority");
        let observation = crate::observe_agent_runtime(&worktree).expect("runtime observation");
        let update = crate::agent_project_state::apply_bound_authenticated_workspace_update(
            &project_root,
            session_id,
            &binding,
            crate::AgentWorkspaceUpdateRequest {
                primary_provider_session_id: None,
                schema_version: crate::AGENT_WORKSPACE_UPDATE_SCHEMA_VERSION,
                claimed_session_id: session_id.to_string(),
                observation: observation.clone(),
                intent: crate::AgentWorkspaceUpdateIntent {
                    summary: Some("Canonical Agent identity accepted downstream".to_string()),
                    ..Default::default()
                },
            },
        )
        .expect("bound update must retain strict canonical authority");
        assert_eq!(update.work_id, work_id);
        let terminal = crate::agent_project_state::apply_bound_authenticated_work_terminalization(
            &project_root,
            session_id,
            &binding,
            crate::AgentWorkTerminalizationRequest {
                primary_provider_session_id: None,
                schema_version: crate::AGENT_WORK_TERMINALIZATION_SCHEMA_VERSION,
                claimed_session_id: session_id.to_string(),
                observation,
                terminal_kind: crate::AgentWorkTerminalKind::Done,
            },
        )
        .expect("bound terminalization must retain strict canonical authority");
        assert_eq!(
            terminal.outcome,
            crate::AgentWorkTerminalizationOutcome::Emitted
        );
    }

    #[test]
    fn managed_workspace_update_accepts_host_2xx_when_local_authority_is_unavailable() {
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("container-worktree");
        std::fs::create_dir_all(&repo).expect("container worktree");
        crate::cli::trusted_store::init_git_repo_with_origin(&repo);
        let session_id = "container-only-update-session";
        assert!(matches!(
            snapshot_workspace_update_bridge_authority(&repo, session_id),
            WorkspaceUpdateBridgeAuthoritySnapshot::Unavailable
        ));
        let probe = WorkspaceUpdateSuccessProbe::start("host-authoritative-work");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let _forward_url = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
            &probe.forward_url,
        );
        let _forward_token = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "container-host-token",
        );
        let _runtime = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            repo.join("managed-runtime.json"),
        );
        let mut env = TestEnv::new(repo.clone());
        let mut output = String::new();

        let code = run(
            &mut env,
            WorkspaceCommand::Update {
                title: None,
                status: Some("done".to_string()),
                status_text: None,
                summary: Some("Authenticated Host owns container mutation".to_string()),
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: None,
                current_focus: None,
                title_summary: None,
            },
            &mut output,
        )
        .expect("container-local unavailable authority must retain Host 2xx compatibility");

        assert_eq!(code, 0);
        assert!(output.contains("workspace updated: fake-host-journal"));
        assert!(
            !gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&repo).exists(),
            "container client must not invent local Work authority after Host 2xx"
        );
        probe.expect_request();
    }

    #[test]
    fn managed_docker_workspace_update_keeps_host_bridge_authoritative_for_runtime_path() {
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let host_repo = temp.path().join("host-worktree");
        let runtime_repo = temp.path().join("container-worktree");
        let session_id = "docker-runtime-update-session";
        write_docker_session(session_id, &host_repo);
        std::fs::create_dir_all(&runtime_repo).expect("container worktree");
        crate::cli::trusted_store::init_git_repo_with_origin(&runtime_repo);

        let probe = WorkspaceUpdateSuccessProbe::start("host-authoritative-docker-work");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let _forward_url = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
            &probe.forward_url,
        );
        let _forward_token = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "docker-host-token",
        );
        let _runtime = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_repo.join("managed-runtime.json"),
        );
        let mut env = TestEnv::new(runtime_repo.clone());
        let mut output = String::new();

        let command = WorkspaceCommand::Update {
            title: None,
            status: None,
            status_text: None,
            summary: Some("Authenticated Host owns Docker mutation".to_string()),
            progress_summary: None,
            next_action: None,
            owner: None,
            agent_session: None,
            current_focus: None,
            title_summary: None,
        };
        let code = run(&mut env, command.clone(), &mut output)
            .expect("Docker runtime path must retain authenticated Host 2xx compatibility");

        assert_eq!(code, 0, "{output}");
        assert!(output.contains("workspace updated: fake-host-journal"));
        assert!(
            !gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&runtime_repo).exists(),
            "container client must not materialize local Work authority"
        );
        probe.expect_request();

        let _no_forward_url =
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
        let _no_forward_token =
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
        let error = run(&mut env, command, &mut String::new())
            .expect_err("the managed runtime must reject a missing Host bridge");
        assert!(
            error
                .to_string()
                .contains("managed workspace.update is missing its Host bridge capability"),
            "{error}"
        );
    }

    #[test]
    fn workspace_ensure_canonicalizes_legacy_current_without_corrective_work_event() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let session_id = "session-legacy-current-only";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 3412);
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("Issue #3412"),
            "codex",
        );
        let mut projection = WorkspaceProjection::default_for_project(&project_root);
        let mut agent = assigned_agent_with_window(session_id, "window-host", &worktree);
        agent.agent_id = "Codex".to_string();
        agent.workspace_id = Some(work_id.clone());
        projection.agents.push(agent);
        save_workspace_projection(&project_root, &projection).expect("save legacy Current");
        let events_path = gwt_core::paths::gwt_repo_local_work_events_path(&worktree);
        let before_events = std::fs::read(&events_path).expect("seeded event log");

        let result = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Canonicalize legacy Current".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("typed legacy Current identity must be canonicalized");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(result.workspace_id, work_id);
        let current = load_workspace_projection(&project_root)
            .expect("load canonical Current")
            .expect("canonical Current");
        assert_eq!(
            current
                .latest_agent_for_session(session_id)
                .expect("canonical Session row")
                .agent_id,
            "codex"
        );
        assert_eq!(
            std::fs::read(events_path).expect("event log after Current-only correction"),
            before_events,
            "a canonical WorkAgentRef must not receive a corrective Work event"
        );
    }

    #[test]
    fn workspace_ensure_canonicalizes_legacy_work_agent_while_bootstrapping_current() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let session_id = "session-legacy-work-only";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 3412);
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("Issue #3412"),
            "Codex",
        );
        let before_events = load_tracked_work_events(&worktree);

        let result = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Bootstrap canonical Current".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("durable Session must authorize legacy builtin canonicalization");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(result.workspace_id, work_id);
        let saved = load_workspace_projection(&project_root)
            .expect("load bootstrapped Current")
            .expect("bootstrapped Current");
        let agent = saved
            .latest_agent_for_session(session_id)
            .expect("bootstrapped Session row");
        assert!(agent.is_assigned());
        assert_eq!(agent.workspace_id.as_deref(), Some(work_id.as_str()));
        assert_eq!(agent.agent_id, "codex");
        let works = load_workspace_work_items(&project_root)
            .expect("load corrected WorkItems")
            .expect("corrected WorkItems");
        let work = works
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .expect("corrected Work");
        assert_eq!(
            work.agents
                .iter()
                .find(|agent| agent.session_id == session_id)
                .and_then(|agent| agent.agent_id.as_deref()),
            Some("codex")
        );
        let after_events = load_tracked_work_events(&worktree);
        assert_eq!(after_events.len(), before_events.len() + 1);
        let additions = newly_persisted_work_events(&before_events, &after_events);
        assert_eq!(additions.len(), 1, "one corrective attachment is durable");
        let correction = additions[0];
        assert_eq!(correction.kind, WorkEventKind::Claim);
        assert_eq!(correction.agent_session_id.as_deref(), Some(session_id));
        assert_eq!(correction.agent_id.as_deref(), Some("codex"));
        assert_eq!(
            correction.status_category,
            Some(WorkspaceStatusCategory::Active)
        );
    }

    #[test]
    fn workspace_ensure_rejects_existing_canonical_work_owner_mismatch_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session(
            "session-foreign-canonical-owner",
            &worktree,
            &project_root,
            3412,
        );
        seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-foreign-canonical-owner",
            Some("Issue #9999"),
            "codex",
        );
        let paths = workspace_recovery_state_paths(&project_root, &worktree);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-foreign-canonical-owner".to_string(),
                title_summary: "Reject foreign canonical owner".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("a canonical Work id must not authorize owner reassignment");

        assert!(error.to_string().contains("owner mismatch"), "{error}");
        assert_eq!(
            workspace_recovery_state_bytes(&paths),
            before,
            "foreign canonical owner refusal must be zero-mutation"
        );

        // Issue #4479 AC-3: the refusal has to name what to run next. Stating
        // the disagreement alone left #4477's agent with nothing to do — the
        // same dead end #4444 and #4465 are about. Every operation named here
        // must exist, or the message is one more dead end (#4396).
        let message = error.to_string();
        for operation in [
            "workspace.candidates",
            "workspace.work_prune",
            "workspace.ensure",
        ] {
            assert!(
                message.contains(operation),
                "owner mismatch must name {operation}: {message}"
            );
            assert!(
                crate::cli::operation_catalog::names().any(|known| known == operation),
                "{operation} must be a real operation"
            );
        }
        assert!(
            message.contains("work-"),
            "the refusal must name the Work to repair: {message}"
        );
    }

    /// Issue #4479 AC-2/AC-4: the reported #4477 record end to end — a Work
    /// whose container already names the Issue branch but whose `owner` was
    /// never written. `workspace.ensure` must adopt the durable owner and make
    /// the Session usable again, not refuse with `stored=<none>`.
    #[test]
    fn workspace_ensure_writes_the_durable_owner_onto_an_ownerless_canonical_work() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let session_id = "session-ownerless-canonical-work";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 3412);
        let work_id =
            seed_exact_workspace_work(&project_root, &worktree, session_id, None, "codex");
        let before_events = load_tracked_work_events(&worktree);

        let result = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Adopt the durable owner".to_string(),
                current_focus: Some("Recover from owner: null".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("an ownerless canonical Work must adopt the durable owner");

        assert_eq!(result.workspace_id, work_id);
        let items = load_workspace_work_items(&project_root)
            .expect("load corrected WorkItems")
            .expect("corrected WorkItems");
        let item = items
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .expect("corrected Work");
        assert_eq!(item.owner.as_deref(), Some("Issue #3412"));
        let after_events = load_tracked_work_events(&worktree);
        let additions = newly_persisted_work_events(&before_events, &after_events);
        assert_eq!(additions.len(), 1, "one owner adoption is durable");
        assert_eq!(additions[0].owner.as_deref(), Some("Issue #3412"));
    }

    #[test]
    fn workspace_ensure_rejects_spec_owner_downgrade_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let session_id = "session-spec-owner-downgrade";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 3412);
        seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("SPEC-3412"),
            "codex",
        );
        let paths = workspace_recovery_state_paths(&project_root, &worktree);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Reject SPEC owner downgrade".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("an Issue execution must not downgrade an existing SPEC owner");

        assert!(error.to_string().contains("owner mismatch"), "{error}");
        assert_eq!(
            workspace_recovery_state_bytes(&paths),
            before,
            "SPEC owner downgrade refusal must be zero-mutation"
        );
    }

    #[test]
    fn workspace_ensure_owner_upgrade_requires_canonical_one_way_spelling() {
        assert!(workspace_ensure_can_upgrade_owner(
            Some("Issue #3412"),
            Some("SPEC-3412")
        ));
        for (stored, durable) in [
            (Some(" Issue #3412"), Some("SPEC-3412")),
            (Some("Issue #03412"), Some("SPEC-3412")),
            (Some("Issue #3412 "), Some("SPEC-3412")),
            (Some("Issue #3412"), Some(" SPEC-3412")),
            (Some("Issue #3412"), Some("SPEC-3412 ")),
            (Some("Issue #3412"), Some("SPEC-03412")),
            (Some("Issue #3412"), Some("SPEC-9999")),
            (Some("SPEC-3412"), Some("Issue #3412")),
            (Some("Issue #3412"), None),
        ] {
            assert!(
                !workspace_ensure_can_upgrade_owner(stored, durable),
                "unexpected owner upgrade: stored={stored:?}, durable={durable:?}"
            );
        }
    }

    /// Issue #4479 AC-2: an unset stored owner is missing information, not a
    /// competing claim, so the durable launch owner is adopted instead of
    /// refused. Without this there is no operation anywhere — agent or PM —
    /// that can write an owner onto an ownerless Work, and `workspace.ensure`
    /// stays wedged at `stored=<none>` forever.
    #[test]
    fn workspace_ensure_adopts_the_durable_owner_onto_an_ownerless_work() {
        for stored in [None, Some(""), Some("   ")] {
            for durable in [Some("Issue #4477"), Some("SPEC-4477")] {
                assert!(
                    workspace_ensure_can_upgrade_owner(stored, durable),
                    "an ownerless Work must adopt the durable owner: \
                     stored={stored:?}, durable={durable:?}"
                );
            }
            assert!(
                !workspace_ensure_can_upgrade_owner(stored, None),
                "with no durable owner there is nothing to adopt: stored={stored:?}"
            );
        }
    }

    /// SPEC #3431 FR-070: heal Work items the knowledge-launch wizard stamped
    /// with the non-canonical `SPEC #<n>` spelling. No resolver emits that
    /// form, so without this bridge every such Work is permanently wedged at
    /// `workspace.ensure` and its agent can never persist a title-summary.
    #[test]
    fn workspace_ensure_owner_upgrade_heals_legacy_spec_hash_spelling() {
        assert!(workspace_ensure_can_upgrade_owner(
            Some("SPEC #3412"),
            Some("SPEC-3412")
        ));
        for (stored, durable) in [
            (Some(" SPEC #3412"), Some("SPEC-3412")),
            (Some("SPEC #03412"), Some("SPEC-3412")),
            (Some("SPEC #3412 "), Some("SPEC-3412")),
            (Some("SPEC#3412"), Some("SPEC-3412")),
            (Some("SPEC #3412"), Some(" SPEC-3412")),
            (Some("SPEC #3412"), Some("SPEC-3412 ")),
            (Some("SPEC #3412"), Some("SPEC-9999")),
            (Some("SPEC #3412"), Some("Issue #3412")),
            (Some("SPEC-3412"), Some("SPEC #3412")),
            (Some("SPEC #3412"), None),
        ] {
            assert!(
                !workspace_ensure_can_upgrade_owner(stored, durable),
                "unexpected owner upgrade: stored={stored:?}, durable={durable:?}"
            );
        }
    }

    #[test]
    fn workspace_ensure_probe_advertises_owner_canonicalization_until_applied() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let session_id = "session-probe-legacy-issue-owner";
        write_bound_projectionless_session_for_owner(
            session_id,
            &worktree,
            &project_root,
            crate::cli::execution_state::ExecutionOwnerKind::Spec,
            3412,
        );
        seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("Issue #3412"),
            "codex",
        );
        let input = WorkspaceEnsureInput {
            agent_session: session_id.to_string(),
            title_summary: "Canonicalize legacy Issue owner".to_string(),
            current_focus: Some("Use the durable SPEC owner".to_string()),
            spec: None,
            issue: None,
            topic: None,
            boundary: None,
        };

        assert_eq!(
            probe_workspace_ensure(&worktree, &input).state,
            crate::cli::governance::RecoveryProbeState::Available,
            "a required owner correction must be advertised as executable recovery"
        );

        ensure_workspace_for_agent(&worktree, input.clone())
            .expect("apply the advertised owner canonicalization");

        assert_eq!(
            probe_workspace_ensure(&worktree, &input).state,
            crate::cli::governance::RecoveryProbeState::Satisfied,
            "fully canonical authority must no longer advertise recovery"
        );
    }

    fn assert_workspace_ensure_canonicalizes_legacy_owner_to_durable_spec_once(
        stored_owner: &str,
        session_id: &str,
    ) {
        use gwt_core::test_support::ScopedEnvOverride;

        // SPEC #4740: the subject is what the Host's probe reply means, not
        // how fast it arrives.
        let _probe_budget = gwt_core::deadline_budget::ScopedDeadlineBudget::hang_guard(
            &crate::daemon_runtime::WORK_MATERIALIZATION_PROBE_BUDGET,
        );
        // Other tests replace Git through the process PATH under this lock.
        let _git_env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
        let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
        let _runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session_for_owner(
            session_id,
            &worktree,
            &project_root,
            crate::cli::execution_state::ExecutionOwnerKind::Spec,
            3412,
        );
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some(stored_owner),
            "codex",
        );
        let before_events = load_tracked_work_events(&worktree);

        let result = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Canonicalize legacy Work owner".to_string(),
                current_focus: Some("Use the durable SPEC owner".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("exact durable SPEC authority should upgrade the legacy Work owner");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(result.workspace_id, work_id);
        let current = load_workspace_projection(&project_root)
            .expect("load corrected Current")
            .expect("corrected Current");
        assert_eq!(current.owner.as_deref(), Some("SPEC-3412"));
        let items = load_workspace_work_items(&project_root)
            .expect("load corrected WorkItems")
            .expect("corrected WorkItems");
        let item = items
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .expect("corrected Work");
        assert_eq!(item.owner.as_deref(), Some("SPEC-3412"));
        let after_events = load_tracked_work_events(&worktree);
        assert_eq!(after_events.len(), before_events.len() + 1);
        let additions = newly_persisted_work_events(&before_events, &after_events);
        assert_eq!(additions.len(), 1, "one owner correction is durable");
        let correction = additions[0];
        assert_eq!(correction.kind, WorkEventKind::Claim);
        assert_eq!(correction.owner.as_deref(), Some("SPEC-3412"));
        assert_eq!(correction.agent_session_id.as_deref(), Some(session_id));
        assert_eq!(
            correction.status_category,
            Some(WorkspaceStatusCategory::Active)
        );
        let after_store = tracked_work_event_store_snapshot(&worktree);

        let retry = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Canonicalize legacy Work owner".to_string(),
                current_focus: Some("Use the durable SPEC owner".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("canonical owner retry");
        assert_eq!(
            retry.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(
            tracked_work_event_store_snapshot(&worktree),
            after_store,
            "owner canonicalization must be byte-idempotent across both tracked stores"
        );

        let _session = ScopedEnvOverride::set(gwt_agent::session::GWT_SESSION_ID_ENV, session_id);
        let mut env = TestEnv::new(worktree.clone());
        let mut update_out = String::new();
        let update_code = run(
            &mut env,
            WorkspaceCommand::Update {
                title: None,
                status: None,
                status_text: None,
                summary: None,
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: None,
                current_focus: Some("Continue after canonical owner repair".to_string()),
                title_summary: None,
            },
            &mut update_out,
        )
        .expect("workspace.update after owner canonicalization");
        assert_eq!(update_code, 0, "{update_out}");
        assert!(update_out.contains("workspace updated:"));

        let probe = WorkspaceUpdateSuccessProbe::start_with_response(
            serde_json::to_value(crate::AgentWorkMaterializationProbeReceipt {
                schema_version: crate::AGENT_WORK_MATERIALIZATION_PROBE_SCHEMA_VERSION,
                owner_number: 3412,
                work_id,
            })
            .expect("serialize Host Work materialization receipt"),
        );
        let _forward_url =
            ScopedEnvOverride::set(gwt_agent::GWT_HOOK_FORWARD_URL_ENV, &probe.forward_url);
        let _forward_token = ScopedEnvOverride::set(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
            "legacy-owner-build-token",
        );
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            worktree.join("managed-runtime.json"),
        );
        let mut build_out = String::new();
        let start_code = crate::cli::build::run(
            &mut env,
            crate::cli::SkillStateAction::Start { spec: 3412 },
            &mut build_out,
        )
        .expect("build.start after owner canonicalization");
        assert_eq!(start_code, 0, "{build_out}");
        let phase_code = crate::cli::build::run(
            &mut env,
            crate::cli::SkillStateAction::Phase {
                spec: 3412,
                label: "green".to_string(),
            },
            &mut build_out,
        )
        .expect("build.phase after owner canonicalization");
        assert_eq!(phase_code, 0, "{build_out}");
        probe.expect_request();
    }

    #[test]
    fn workspace_ensure_canonicalizes_legacy_issue_owner_to_durable_spec_once() {
        assert_workspace_ensure_canonicalizes_legacy_owner_to_durable_spec_once(
            "Issue #3412",
            "session-legacy-issue-owner",
        );
    }

    /// Issue #3441 AC-2: repair the historical knowledge-launch spelling in
    /// Current, WorkItems, and the tracked claim before continuing execution.
    #[test]
    fn workspace_ensure_canonicalizes_legacy_spec_hash_owner_to_durable_spec_once() {
        assert_workspace_ensure_canonicalizes_legacy_owner_to_durable_spec_once(
            "SPEC #3412",
            "session-legacy-spec-hash-owner",
        );
    }

    #[test]
    fn workspace_ensure_rejects_projection_agent_id_mismatch_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session(
            "session-projection-agent-mismatch",
            &worktree,
            &project_root,
            3412,
        );
        let mut projection = WorkspaceProjection::default_for_project(&project_root);
        let mut foreign = unassigned_agent("session-projection-agent-mismatch");
        foreign.agent_id = "claude".to_string();
        foreign.branch = Some("work/20260601-0934".to_string());
        foreign.worktree_path =
            Some(dunce::canonicalize(&worktree).expect("canonical projection worktree"));
        projection.agents.push(foreign);
        save_workspace_projection(&project_root, &projection).expect("save foreign agent row");
        let paths = workspace_recovery_state_paths(&project_root, &worktree);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-projection-agent-mismatch".to_string(),
                title_summary: "Reject projection agent mismatch".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("durable agent identity must own recovery");

        assert!(
            error.to_string().contains("agent identity mismatch"),
            "{error}"
        );
        assert_eq!(workspace_recovery_state_bytes(&paths), before);
    }

    #[test]
    fn workspace_ensure_rejects_work_agent_id_mismatch_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session(
            "session-work-agent-mismatch",
            &worktree,
            &project_root,
            3412,
        );
        seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-work-agent-mismatch",
            Some("Issue #3412"),
            "claude",
        );
        let paths = workspace_recovery_state_paths(&project_root, &worktree);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-work-agent-mismatch".to_string(),
                title_summary: "Reject Work agent mismatch".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("a foreign Work agent ref must not authorize recovery");

        assert!(
            error.to_string().contains("agent identity mismatch"),
            "{error}"
        );
        assert_eq!(workspace_recovery_state_bytes(&paths), before);
    }

    #[test]
    fn workspace_ensure_rejects_unsafe_legacy_agent_identity_without_mutation() {
        let _guard = env_guard();
        for (label, durable_agent_id, stored_agent_id) in [
            (
                "custom-case",
                gwt_agent::AgentId::Custom("ReviewBot".to_string()),
                "reviewbot",
            ),
            ("foreign", gwt_agent::AgentId::Codex, "claude"),
            ("empty", gwt_agent::AgentId::Codex, ""),
            (
                "shell",
                gwt_agent::AgentId::Codex,
                gwt_core::workspace_projection::SHELL_WORK_AGENT_ID,
            ),
        ] {
            let gwt_home = tempfile::tempdir().expect("gwt home");
            let _home = ScopedHome::set(gwt_home.path());
            let temp = tempfile::tempdir().expect("tempdir");
            let project_root = temp.path().join(format!("workspace-home-{label}"));
            let worktree = project_root.join("work").join("issue-3412");
            let session_id = format!("session-unsafe-agent-{label}");
            write_bound_projectionless_session(&session_id, &worktree, &project_root, 3412);
            if durable_agent_id != gwt_agent::AgentId::Codex {
                let sessions_dir = gwt_core::paths::gwt_sessions_dir();
                let path = sessions_dir.join(format!("{session_id}.toml"));
                let mut session = gwt_agent::Session::load_and_migrate(&path)
                    .expect("load bound Session for custom Agent fixture");
                session.agent_id = durable_agent_id;
                session
                    .save(&sessions_dir)
                    .expect("save custom Agent Session fixture");
            }
            seed_exact_workspace_work(
                &project_root,
                &worktree,
                &session_id,
                Some("Issue #3412"),
                stored_agent_id,
            );
            let paths = workspace_recovery_state_paths(&project_root, &worktree);
            let before = workspace_recovery_state_bytes(&paths);

            let error = ensure_workspace_for_agent(
                &worktree,
                WorkspaceEnsureInput {
                    agent_session: session_id,
                    title_summary: "Reject unsafe legacy Agent identity".to_string(),
                    current_focus: None,
                    spec: None,
                    issue: None,
                    topic: None,
                    boundary: None,
                },
            )
            .expect_err("only a typed-equivalent builtin Agent identity may be canonicalized");

            assert!(
                error.to_string().contains("agent identity mismatch"),
                "{label}: {error}"
            );
            assert_eq!(
                workspace_recovery_state_bytes(&paths),
                before,
                "{label} refusal must preserve every Workspace recovery surface"
            );
        }
    }

    #[test]
    fn workspace_ensure_portable_alias_cannot_acquire_reader_cwd_authority() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("project");
        let worktree = project_root.join("work/issue-7033");
        let session_id = "session-portable-alias";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 7033);
        let validated =
            crate::agent_project_state::validated_workspace_recovery_session(&worktree, session_id)
                .unwrap()
                .unwrap();
        let crate::agent_project_state::ValidatedWorkspaceEnsureSession::Host(mut recovery) =
            validated
        else {
            panic!("expected host recovery");
        };
        // Model a reader running in its bound root without changing process CWD.
        recovery.worktree_identity = dunce::canonicalize(".").unwrap();
        let mut local = WorkspaceExecutionContainerRef {
            branch: Some(recovery.branch_identity.clone()),
            worktree_path: Some(recovery.worktree_identity.clone()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        };
        assert!(workspace_execution_container_matches_recovery(
            &local, &recovery
        ));
        local.worktree_path = Some(PathBuf::from("."));
        assert!(
            !workspace_execution_container_matches_recovery(&local, &recovery),
            "portable aliases require source evidence and cannot use reader CWD"
        );
        local.worktree_path = Some(temp.path().join("other-host/work/issue-7033"));
        assert!(!workspace_execution_container_matches_recovery(
            &local, &recovery
        ));
    }

    #[test]
    fn workspace_ensure_selects_local_anchor_with_portable_and_foreign_refs() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("project");
        let worktree = project_root.join("work/issue-7033");
        let session_id = "session-local-anchor";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 7033);
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("Issue #7033"),
            "codex",
        );
        let works_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root);
        let mut projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works_path)
                .unwrap()
                .unwrap();
        let target = projection
            .work_items
            .iter_mut()
            .find(|item| item.id == work_id)
            .unwrap();
        let mut portable = target.execution_containers[0].clone();
        portable.worktree_path = Some(PathBuf::from("."));
        let mut foreign = portable.clone();
        foreign.worktree_path = Some(temp.path().join("other-host/work/issue-7033"));
        foreign.pr_number = Some(7000);
        foreign.pr_url = Some("https://github.com/akiojin/gwt/pull/7000".to_string());
        foreign.pr_state = Some("MERGED".to_string());
        target.execution_containers.extend([foreign, portable]);
        let refs = target.execution_containers.clone();
        target.execution_containers.remove(0);
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &works_path,
            &projection,
        )
        .unwrap();
        let input = WorkspaceEnsureInput {
            agent_session: session_id.to_string(),
            title_summary: "Recover second Host anchor".to_string(),
            current_focus: None,
            spec: None,
            issue: None,
            topic: None,
            boundary: None,
        };
        ensure_workspace_for_agent(&worktree, input.clone())
            .expect("bound Host must append its missing anchor beside foreign and portable refs");
        let repaired =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works_path)
                .unwrap()
                .unwrap();
        let item = repaired
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .unwrap();
        assert_eq!(item.execution_containers.len(), refs.len());
        for container in &refs {
            assert!(item.execution_containers.contains(container));
        }
        let events = item.events.len();
        ensure_workspace_for_agent(&worktree, input).unwrap();
        let repeated =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works_path)
                .unwrap()
                .unwrap();
        assert_eq!(
            repeated
                .work_items
                .iter()
                .find(|item| item.id == work_id)
                .unwrap()
                .events
                .len(),
            events
        );
    }

    #[test]
    fn work_repair_names_competing_absolute_anchors() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("project");
        let worktree = project_root.join("work/issue-7033");
        let session_id = "session-repair-anchors";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 7033);
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("Issue #7033"),
            "codex",
        );
        let works_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root);
        let mut projection =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works_path)
                .unwrap()
                .unwrap();
        let target = projection
            .work_items
            .iter_mut()
            .find(|item| item.id == work_id)
            .unwrap();
        let mut foreign = target.execution_containers[0].clone();
        foreign.worktree_path = Some(temp.path().join("other-host/work/issue-7033"));
        let paths: Vec<_> = [
            target.execution_containers[0]
                .worktree_path
                .clone()
                .unwrap(),
            foreign.worktree_path.clone().unwrap(),
        ]
        .into();
        target.execution_containers.push(foreign);
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &works_path,
            &projection,
        )
        .unwrap();
        let before = std::fs::read(&works_path).unwrap();
        let error = run_work_repair(&project_root, &work_id, false, &mut String::new())
            .unwrap_err()
            .to_string();
        for path in paths {
            assert!(error.contains(&path.display().to_string()), "{error}");
        }
        assert!(error.contains("work/20260601-0934"), "{error}");
        assert_eq!(std::fs::read(&works_path).unwrap(), before);
        let target = projection
            .work_items
            .iter_mut()
            .find(|item| item.id == work_id)
            .unwrap();
        target.execution_containers.truncate(1);
        target.execution_containers[0].worktree_path = None;
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &works_path,
            &projection,
        )
        .unwrap();
        let before = std::fs::read(&works_path).unwrap();
        let error = run_work_repair(&project_root, &work_id, false, &mut String::new())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("branch=work/20260601-0934, worktree_path=<missing>"),
            "{error}"
        );
        assert!(error.contains("workspace.ensure"), "{error}");
        assert_eq!(std::fs::read(&works_path).unwrap(), before);
    }

    #[test]
    fn workspace_ensure_rejects_ambiguous_exact_work_refs_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session(
            "session-ambiguous-exact",
            &worktree,
            &project_root,
            3412,
        );
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-ambiguous-exact",
            Some("Issue #3412"),
            "codex",
        );
        let works_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root);
        let mut work_items =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works_path)
                .expect("load exact WorkItems")
                .expect("exact WorkItems");
        let item = work_items
            .work_items
            .iter_mut()
            .find(|item| item.id == work_id)
            .expect("exact Work");
        item.agents.push(item.agents[0].clone());
        item.execution_containers
            .push(item.execution_containers[0].clone());
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &works_path,
            &work_items,
        )
        .expect("save ambiguous exact WorkItems");
        let paths = workspace_recovery_state_paths(&project_root, &worktree);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-ambiguous-exact".to_string(),
                title_summary: "Reject ambiguous exact Work".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("duplicate agent/container authority must fail closed");

        assert!(error.to_string().contains("ambiguous"), "{error}");
        assert_eq!(workspace_recovery_state_bytes(&paths), before);
    }

    #[test]
    fn workspace_ensure_rejects_duplicate_current_session_rows_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session(
            "session-duplicate-current",
            &worktree,
            &project_root,
            3412,
        );
        seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-duplicate-current",
            Some("Issue #3412"),
            "codex",
        );
        let mut projection = WorkspaceProjection::default_for_project(&project_root);
        let mut agent = unassigned_agent("session-duplicate-current");
        agent.branch = Some("work/20260601-0934".to_string());
        agent.worktree_path = Some(dunce::canonicalize(&worktree).expect("canonical worktree"));
        projection.agents.push(agent.clone());
        projection.agents.push(agent);
        save_workspace_projection(&project_root, &projection).expect("save duplicate current rows");
        let paths = workspace_recovery_state_paths(&project_root, &worktree);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-duplicate-current".to_string(),
                title_summary: "Reject duplicate current authority".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("duplicate current Session rows must fail closed");

        assert!(error.to_string().contains("ambiguous"), "{error}");
        assert_eq!(workspace_recovery_state_bytes(&paths), before);
    }

    #[test]
    fn workspace_ensure_and_update_use_successor_of_discarded_work() {
        verify_successor_anchor(false);
    }

    #[test]
    fn issue_8121_bound_successor_reclaims_its_previously_detached_anchor() {
        verify_successor_anchor(true);
    }

    fn verify_successor_anchor(detached: bool) {
        use sha2::Digest;
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let session_id = "session-successor-work";
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        write_bound_projectionless_session(session_id, &worktree, &project_root, 3412);
        let predecessor_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-discarded-work",
            Some("Issue #3412"),
            "codex",
        );
        record_recovery_work_event(
            &project_root,
            &worktree,
            WorkEvent::new(WorkEventKind::Discard, &predecessor_id, UtcTimestamp::now()),
        );
        let predecessor = load_workspace_work_items(&project_root)
            .unwrap()
            .unwrap()
            .work_items
            .into_iter()
            .find(|work| work.id == predecessor_id)
            .unwrap();
        let successor_id = format!(
            "work-successor-{}",
            hex::encode(sha2::Sha256::digest(predecessor_id.as_bytes()))
        );
        let mut start = WorkEvent::new(WorkEventKind::Start, &successor_id, UtcTimestamp::now());
        start.owner = predecessor.owner.clone();
        start.execution_container = predecessor.execution_containers.first().cloned();
        // Cross-host legacy snapshots may retain only the branch identity.
        let original = start.execution_container.clone().unwrap();
        start.execution_container.as_mut().unwrap().worktree_path =
            detached.then(|| project_root.join(".intake-271"));
        start.related_work_item_id = Some(predecessor_id.clone());
        start.agent_session_id = Some(session_id.to_string());
        start.agent_id = Some("codex".to_string());
        record_recovery_work_event(&project_root, &worktree, start);
        if detached {
            let path = gwt_workspace_work_items_path_for_repo_path(&project_root)
                .with_extension("detachments.json");
            std::fs::write(
                path,
                serde_json::to_vec(&serde_json::json!({
                    (successor_id.clone()): [original],
                    "other": [original]
                }))
                .unwrap(),
            )
            .unwrap();
        }
        let input = WorkspaceEnsureInput {
            agent_session: session_id.to_string(),
            title_summary: "Resume successor Work".to_string(),
            current_focus: None,
            spec: None,
            issue: None,
            topic: None,
            boundary: None,
        };
        let crate::agent_project_state::ValidatedWorkspaceEnsureSession::Host(recovery) =
            crate::agent_project_state::validated_workspace_recovery_session(&worktree, session_id)
                .unwrap()
                .unwrap()
        else {
            panic!("expected Host Session");
        };
        let existing = load_workspace_work_items(&project_root).unwrap().unwrap();
        let projection = WorkspaceProjection::default_for_project(&project_root);
        assert!(validate_workspace_ensure_recovery_state(
            &recovery,
            &input,
            Some("Issue #3412"),
            WorkspaceEnsurePolicy::DockerExistingOnly,
            &projection,
            &existing
        )
        .is_err());
        let mut foreign_branch = existing.clone();
        foreign_branch
            .work_items
            .iter_mut()
            .find(|work| work.id == successor_id)
            .unwrap()
            .execution_containers[0]
            .branch = Some("work/another-owner".to_string());
        assert!(validate_workspace_ensure_recovery_state(
            &recovery,
            &input,
            Some("Issue #3412"),
            WorkspaceEnsurePolicy::HostMayBootstrap,
            &projection,
            &foreign_branch,
        )
        .is_err());
        for _ in 0..2 {
            assert_eq!(
                ensure_workspace_for_agent(&worktree, input.clone())
                    .expect("ensure must reuse the active successor")
                    .workspace_id,
                successor_id
            );
        }
        let recovered = load_workspace_work_items(&project_root).unwrap().unwrap();
        let successor = recovered
            .work_items
            .iter()
            .find(|work| work.id == successor_id)
            .unwrap();
        if detached {
            let path = gwt_workspace_work_items_path_for_repo_path(&project_root)
                .with_extension("detachments.json");
            let records: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert!(
                records.get(&successor_id).is_none(),
                "stale detachment masked a validated assignment"
            );
            assert_eq!(records["other"].as_array().unwrap().len(), 1);
            assert!(successor.execution_containers.contains(&original));
        }
        let mut container = successor
            .execution_containers
            .iter()
            .find(|candidate| candidate.worktree_path == original.worktree_path)
            .expect("the assigned checkout must survive reload")
            .clone();
        assert_eq!(
            container.worktree_path.as_deref(),
            Some(dunce::canonicalize(&worktree).unwrap().as_path())
        );
        let event_count = successor.events.len();
        ensure_workspace_for_agent(&worktree, input.clone()).unwrap();
        let repeated = load_workspace_work_items(&project_root).unwrap().unwrap();
        assert_eq!(
            repeated
                .work_items
                .iter()
                .find(|work| work.id == successor_id)
                .unwrap()
                .events
                .len(),
            event_count
        );
        container.pr_number = Some(7033);
        container.pr_url = Some("https://github.com/akiojin/gwt/pull/7033".to_string());
        container.pr_state = Some("MERGED".to_string());
        gwt_core::workspace_projection::record_workspace_pr_metadata_for_execution(
            &worktree,
            "Issue #3412",
            session_id,
            &container,
        )
        .expect("recovered absolute anchor must support PR obligation recording");
        seed_workspace_container_shadow(
            &project_root,
            &worktree,
            "work-legacy-dup",
            "session-old",
            WorkspaceStatusCategory::Idle,
        );
        let work_items_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root);
        let mut items = load_workspace_work_items_from_path(&work_items_path)
            .unwrap()
            .unwrap();
        let mut duplicate_agent = items
            .work_items
            .iter()
            .find(|work| work.id == successor_id)
            .unwrap()
            .agents[0]
            .clone();
        duplicate_agent.attached_by = Some(WorkEventKind::Claim);
        items
            .work_items
            .iter_mut()
            .find(|work| work.id == "work-legacy-dup")
            .unwrap()
            .agents
            .push(duplicate_agent);
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &work_items_path,
            &items,
        )
        .unwrap();
        assert_eq!(
            ensure_workspace_for_agent(&worktree, input)
                .expect("successor must retain duplicate Claim self-healing")
                .workspace_id,
            successor_id
        );
        let mut env = TestEnv::new(worktree.clone());
        run(
            &mut env,
            WorkspaceCommand::Update {
                title: None,
                status: Some("active".to_string()),
                status_text: None,
                summary: Some("Successor update".to_string()),
                progress_summary: None,
                next_action: None,
                owner: None,
                agent_session: Some(session_id.to_string()),
                current_focus: None,
                title_summary: None,
            },
            &mut String::new(),
        )
        .expect("update must resolve the successor authority");
        let works = load_workspace_work_items(&project_root).unwrap().unwrap();
        assert_eq!(
            works
                .work_items
                .iter()
                .find(|work| work.id == predecessor_id),
            Some(&predecessor)
        );
        assert_eq!(works.work_items.len(), 3);
        assert!(!works
            .work_items
            .iter()
            .find(|work| work.id == "work-legacy-dup")
            .unwrap()
            .agents
            .iter()
            .any(|agent| agent.session_id == session_id));
        assert_eq!(
            works
                .work_items
                .iter()
                .find(|work| work.id == successor_id)
                .unwrap()
                .summary
                .as_deref(),
            Some("Successor update")
        );
        let mut projection = load_workspace_projection(&project_root).unwrap().unwrap();
        let mut old_agent = projection
            .latest_agent_for_session(session_id)
            .unwrap()
            .clone();
        old_agent.session_id = "session-discarded-work".to_string();
        old_agent.workspace_id = Some(predecessor_id.clone());
        projection.agents.push(old_agent);
        save_workspace_projection(&project_root, &projection).unwrap();
        let before = workspace_recovery_state_bytes(&workspace_recovery_state_paths(
            &project_root,
            &worktree,
        ));
        let mut env = TestEnv::new(project_root.clone());
        for command in [
            WorkspaceCommand::Join {
                agent_session: "session-discarded-work".to_string(),
                workspace_id: successor_id.clone(),
                current_focus: None,
                title_summary: None,
            },
            WorkspaceCommand::Create {
                agent_session: "session-discarded-work".to_string(),
                title_summary: "Invalid old Session join".to_string(),
                current_focus: None,
                spec: None,
                issue: Some(3412),
                split_from: None,
                boundary: None,
            },
        ] {
            // A person asks, since a Session may not move another one.
            let _person =
                gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
            let error = run(&mut env, command, &mut String::new())
                .expect_err("old Session must stay on discarded predecessor");
            assert!(error.to_string().contains("discarded Work"), "{error}");
            assert_eq!(
                workspace_recovery_state_bytes(&workspace_recovery_state_paths(
                    &project_root,
                    &worktree
                )),
                before
            );
        }
    }

    #[test]
    fn workspace_ensure_rejects_terminal_canonical_work_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session(
            "session-terminal-canonical",
            &worktree,
            &project_root,
            3412,
        );
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-terminal-canonical",
            Some("Issue #3412"),
            "codex",
        );
        let works_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root);
        let mut work_items =
            gwt_core::workspace_projection::load_workspace_work_items_from_path(&works_path)
                .expect("load exact WorkItems")
                .expect("exact WorkItems");
        let mut done = WorkEvent::new(WorkEventKind::Done, work_id, UtcTimestamp::now());
        done.status_category = Some(WorkspaceStatusCategory::Done);
        work_items.apply_event(done.clone());
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &works_path,
            &work_items,
        )
        .expect("terminalize canonical WorkItems");
        gwt_core::workspace_projection::append_workspace_work_event_to_path(
            &gwt_core::paths::gwt_repo_local_work_events_path(&worktree),
            &done,
        )
        .expect("append terminal event");
        let paths = workspace_recovery_state_paths(&project_root, &worktree);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-terminal-canonical".to_string(),
                title_summary: "Reject terminal canonical Work".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("terminal canonical Work must not be resurrected");

        assert!(error.to_string().contains("terminal"), "{error}");
        assert_eq!(workspace_recovery_state_bytes(&paths), before);

        // AC-3: a legacy-store warning must not hide the outer JSON diagnosis.
        let session_id = "session-terminal-canonical";
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let mut session = gwt_agent::Session::load(&sessions.join(format!("{session_id}.toml")))
            .expect("bound Session");
        let primary = "private-terminal-canonical-thread";
        session.agent_session_id = Some(primary.to_string());
        session.save(&sessions).expect("record primary identity");
        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let _native = gwt_core::test_support::ScopedEnvOverride::set("CODEX_THREAD_ID", primary);
        let mut current = WorkspaceProjection::default_for_project(&project_root);
        current.id = done.work_item_id.clone();
        let mut agent = assigned_agent_with_window(session_id, "project::agent-1", &worktree);
        agent.workspace_id = Some(done.work_item_id.clone());
        agent.title_summary = Some("Terminal Work diagnosis".to_string());
        current.agents.push(agent);
        save_workspace_projection(&project_root, &current).expect("current Session assignment");
        let legacy =
            gwt_core::paths::gwt_project_dir(&gwt_core::repo_hash::compute_path_hash(&worktree));
        std::fs::create_dir_all(legacy.join("project-state")).expect("legacy store");
        assert!(
            gwt_core::workspace_projection::store_migration::split_project_store_paths(&worktree)
                .contains(&legacy)
        );
        let expected =
            diagnose_current_terminal_work(session_id, Some(primary)).expect("terminal diagnosis");
        assert!(expected.details.as_ref().unwrap().recoverable);

        for operation in ["workspace.ensure", "workspace.update"] {
            let mut env = TestEnv::new(worktree.clone());
            env.stdin = serde_json::json!({
                "schema_version": 1,
                "operation": operation,
                "params": {
                    "agent_session": session_id,
                    "purpose": "Terminal Work diagnosis",
                    "current_focus": "Inspect terminal Work"
                }
            })
            .to_string();
            let code = crate::cli::env::dispatch(&mut env, &["gwtd".to_string()]);
            let payload: serde_json::Value =
                serde_json::from_slice(&env.stdout).expect("outer JSON response");
            assert_eq!(code, 1, "{operation}: {payload}");
            assert_eq!(
                payload["error_code"], "terminal_work",
                "{operation}: {payload}"
            );
            assert_eq!(
                payload["details"],
                serde_json::to_value(&expected.details).unwrap()
            );
            assert_eq!(
                payload["recovery_operations"],
                serde_json::json!(["workspace.reopen"])
            );
            assert_eq!(payload["warnings"][0]["code"], "split_project_store");
            assert!(payload["warnings"][0]["message"]
                .as_str()
                .unwrap()
                .contains("workspace.store_consolidate"));
            serde_json::from_str::<crate::AgentWorkspaceUpdateError>(
                payload["output"].as_str().unwrap(),
            )
            .expect("warning must stay outside the structured diagnostic");
            assert!(!String::from_utf8_lossy(&env.stdout).contains(primary));
            assert!(!String::from_utf8_lossy(&env.stderr).contains(primary));
            // Issue #7339 (#6419): a retried Done update must not be steered to
            // workspace.ensure, and must say an own earlier Done already succeeded.
            let message = payload["error"].as_str().unwrap();
            assert!(
                !message.contains("workspace_ensure_required"),
                "{operation}: {message}"
            );
            assert!(
                message.contains("already succeeded"),
                "{operation}: {message}"
            );
        }
        // Issue #7339 (#6419): Done Work is a completed record, not a blocker.
        // Neither refusal may auto-file a fresh-launch escalation.
        for root in [&project_root, &worktree] {
            assert!(
                gwt_core::coordination::load_open_escalations(root)
                    .unwrap()
                    .is_empty(),
                "Done Work refusal must not escalate to the PM"
            );
        }

        // AC-4: the eligible primary can safely retry proof repair when the
        // existing exact Done proof already passes, without reopening Work.
        let before_repair = workspace_recovery_state_bytes(&paths);
        let mut env = TestEnv::new(worktree);
        env.stdin = serde_json::json!({
            "schema_version": 1,
            "operation": "workspace.repair_close_proof",
            "params": { "reason": "Confirm accepted terminal proof" }
        })
        .to_string();
        let code = crate::cli::env::dispatch(&mut env, &["gwtd".to_string()]);
        assert_eq!(
            code,
            0,
            "eligible primary proof repair: {} {}",
            String::from_utf8_lossy(&env.stdout),
            String::from_utf8_lossy(&env.stderr)
        );
        assert_eq!(workspace_recovery_state_bytes(&paths), before_repair);
        assert!(!String::from_utf8_lossy(&env.stdout).contains(primary));
        assert!(!String::from_utf8_lossy(&env.stderr).contains(primary));
    }

    #[test]
    fn workspace_ensure_discarded_issue_3165_names_successor_work_requirement() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3165");
        let session_id = "session-3165-fresh";
        write_bound_projectionless_session_for_owner(
            session_id,
            &worktree,
            &project_root,
            crate::cli::execution_state::ExecutionOwnerKind::Spec,
            3165,
        );
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-3165-predecessor",
            Some("SPEC-3165"),
            "codex",
        );
        // Real #3165 Work work-work-issue-3165-72a0e454 remains Discarded/Idle
        // despite Resume events from a fresh Session with an Active ECR.
        let discarded_at = "2026-09-10T05:01:26.337050Z"
            .parse::<UtcTimestamp>()
            .expect("real discard timestamp");
        let mut discard = WorkEvent::new(WorkEventKind::Discard, &work_id, discarded_at);
        discard.id = "a46c1a5f-abc8-48cd-81d6-bfba65caa4d7".to_string();
        discard.agent_session_id = Some("session-3165-predecessor".to_string());
        record_recovery_work_event(&project_root, &worktree, discard);
        let mut resume = WorkEvent::new(WorkEventKind::Resume, &work_id, UtcTimestamp::now());
        resume.agent_session_id = Some(session_id.to_string());
        resume.status_category = Some(WorkspaceStatusCategory::Active);
        record_recovery_work_event(&project_root, &worktree, resume);
        let works = load_workspace_work_items(&project_root)
            .expect("load Work fixture")
            .expect("Work fixture");
        let work = works
            .work_items
            .iter()
            .find(|work| work.id == work_id)
            .unwrap();
        assert!(work.discarded);
        assert_eq!(work.status_category, WorkspaceStatusCategory::Idle);
        assert_eq!(work.discarded_at, Some(discarded_at));
        let paths = workspace_recovery_state_paths(&project_root, &worktree);
        let before = workspace_recovery_state_bytes(&paths);

        let diagnosis = crate::cli::execution_state::diagnose(&worktree, Some(session_id));
        assert_eq!(
            diagnosis.ecr_status,
            crate::cli::execution_state::ExecutionDiagnosisState::Active
        );
        assert_eq!(diagnosis.available_recoveries, ["gwt-execute"]);
        let guidance = diagnosis.warnings.join("\n");
        for required in [
            &work_id,
            "Discarded",
            "materializes the successor Work",
            "Start Work",
        ] {
            assert!(
                guidance.contains(required),
                "missing {required}: {guidance}"
            );
        }
        // Issue #7630 AC-3: #4074 has shipped; the guidance names the current
        // launch route instead of pointing at that closed Issue.
        assert!(!guidance.contains("#4074"), "{guidance}");
        let error =
            ensure_workspace_for_agent(&worktree, workspace_ensure_status_candidate(session_id))
                .expect_err("Discarded Work requires a successor launch")
                .to_string();
        for required in ["materializes the successor Work", "Start Work"] {
            assert!(error.contains(required), "missing {required}: {error}");
        }
        assert!(!error.contains("#4074"), "{error}");
        assert!(!error.contains("run workspace.ensure"), "{error}");
        assert!(!error.contains("retry workspace.ensure"), "{error}");
        assert_eq!(workspace_recovery_state_bytes(&paths), before);
    }

    #[test]
    fn workspace_ensure_blocked_binding_restores_identity_before_verified_reopen() {
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3587");
        let session_id = "session-terminal-binding-guidance";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 3587);
        gwt_core::skill_state::save(
            &worktree,
            crate::cli::build::SKILL_NAME,
            &gwt_core::skill_state::SkillState {
                conversation_id: None,
                start_evidence: None,
                active: true,
                owner_spec: Some(3587),
                started_at: UtcTimestamp::now(),
                phase: Some("verify".to_string()),
                session_id: session_id.to_string(),
            },
        )
        .expect("save stranded build lifecycle");
        assert!(matches!(
            crate::cli::execution_state::settle(
                &worktree,
                session_id,
                crate::cli::execution_state::ExecutionSettlement::Blocked {
                    reason: "canonical verification is externally blocked".to_string(),
                    missing_verification: Some("full matrix".to_string()),
                },
            )
            .expect("settle execution Blocked"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        let ensure_input = WorkspaceEnsureInput {
            agent_session: session_id.to_string(),
            title_summary: "Recover terminal binding".to_string(),
            current_focus: None,
            spec: None,
            issue: Some(3587),
            topic: None,
            boundary: None,
        };
        ensure_workspace_for_agent(&worktree, ensure_input.clone())
            .expect("current Blocked binding must permit identity recovery");
        assert_eq!(
            crate::cli::execution_state::diagnose(&worktree, Some(session_id)).ecr_status,
            crate::cli::execution_state::ExecutionDiagnosisState::Blocked,
            "identity recovery must not reopen execution"
        );

        let _session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            session_id,
        );
        let mut env = crate::cli::TestEnv::new(worktree.clone());
        let (plan_code, plan_out) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(crate::cli::verification_record::VerifyCommand::Plan {
                commands: Vec::new(),
                derive: true,
            }),
        )
        .expect("derive the status-advertised verification plan");
        assert_eq!(plan_code, 0, "{plan_out}");
        let plan = crate::cli::verification_record::load_plan(&worktree)
            .expect("load derived plan")
            .expect("derived plan");
        let mut env = crate::cli::TestEnv::new(worktree.clone());
        let (run_code, run_out) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(crate::cli::verification_record::VerifyCommand::Run {
                commands: plan.commands.clone(),
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            }),
        )
        .expect("run the status-advertised verification plan");
        assert_eq!(run_code, 0, "{run_out}");
        let mut env = crate::cli::TestEnv::new(worktree.clone());
        let (reopen_code, reopen_out) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Execution(
                crate::cli::execution_state::ExecutionCommand::Reopen {
                    reason: "status-derived verification is fresh".to_string(),
                },
            ),
        )
        .expect("run the status-advertised execution.reopen");
        assert_eq!(reopen_code, 0, "{reopen_out}");

        ensure_workspace_for_agent(&worktree, ensure_input)
            .expect("workspace.ensure must become reachable after verified reopen");
        let recovered = crate::cli::execution_state::diagnose(&worktree, Some(session_id));
        assert_eq!(
            recovered.binding_state,
            crate::cli::execution_state::ExecutionBindingState::Bound
        );
        assert!(
            recovered
                .available_recoveries
                .contains(&"workspace.update".to_string()),
            "the finite recovery chain must reach the normal workspace path: {recovered:?}"
        );
    }

    #[test]
    fn workspace_ensure_rejects_noncanonical_durable_assignment_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session("session-wrong-work", &worktree, &project_root, 3412);

        let mut foreign = WorkEvent::new(WorkEventKind::Start, "work-foreign", UtcTimestamp::now());
        foreign.title = Some("Launch Work projection recovery".to_string());
        foreign.status_category = Some(WorkspaceStatusCategory::Active);
        foreign.owner = Some("Issue #3412".to_string());
        foreign.agent_session_id = Some("session-wrong-work".to_string());
        record_recovery_work_event(&project_root, &worktree, foreign);

        let mut projection = WorkspaceProjection::default_for_project(&project_root);
        let mut agent = unassigned_agent("session-wrong-work");
        agent.worktree_path = Some(worktree.clone());
        agent.branch = Some("work/20260601-0934".to_string());
        agent.affiliation_status = WorkspaceAgentAffiliationStatus::Assigned;
        agent.workspace_id = Some("work-foreign".to_string());
        projection.agents.push(agent);
        save_workspace_projection(&project_root, &projection).expect("save wrong assignment");
        let paths = [
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_repo_local_work_events_path(&worktree),
            worktree.join(".gitattributes"),
        ];
        let before = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-wrong-work".to_string(),
                title_summary: "Launch Work projection recovery".to_string(),
                current_focus: Some("Reject the noncanonical Work assignment".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("noncanonical assignment requires explicit operator repair");

        assert!(error
            .to_string()
            .contains("noncanonical Workspace assignment"));
        let after = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();
        assert_eq!(after, before, "noncanonical refusal must be zero-mutation");
    }

    #[test]
    fn workspace_ensure_rejects_completed_execution_binding_before_workspace_write() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let owner = write_bound_projectionless_session(
            "session-stale-binding",
            &worktree,
            &project_root,
            3412,
        );
        assert!(matches!(
            crate::cli::execution_state::settle(
                &worktree,
                "session-stale-binding",
                crate::cli::execution_state::ExecutionSettlement::Completed,
            )
            .expect("terminalize bound execution"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        assert_eq!(owner.number, 3412);
        let paths = [
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_repo_local_work_events_path(&worktree),
            worktree.join(".gitattributes"),
        ];
        let before = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-stale-binding".to_string(),
                title_summary: "Stale projection recovery".to_string(),
                current_focus: Some("Reject terminal execution authority".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("terminal execution binding must not bootstrap a Work");

        assert!(
            error.to_string().contains("not current"),
            "unexpected error: {error}"
        );
        let after = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();
        assert_eq!(after, before, "authority refusal must be zero-mutation");
    }

    #[test]
    fn workspace_ensure_rejects_terminal_noncanonical_work_attachment() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session(
            "session-terminal-foreign",
            &worktree,
            &project_root,
            3412,
        );
        let mut start = WorkEvent::new(
            WorkEventKind::Start,
            "work-terminal-foreign",
            UtcTimestamp::now(),
        );
        start.agent_session_id = Some("session-terminal-foreign".to_string());
        start.owner = Some("Issue #3412".to_string());
        record_recovery_work_event(&project_root, &worktree, start);
        let mut done = WorkEvent::new(
            WorkEventKind::Done,
            "work-terminal-foreign",
            UtcTimestamp::now(),
        );
        done.status_category = Some(WorkspaceStatusCategory::Done);
        record_recovery_work_event(&project_root, &worktree, done);
        let paths = [
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_repo_local_work_events_path(&worktree),
        ];
        let before = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-terminal-foreign".to_string(),
                title_summary: "Reject historical reassignment".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("terminal foreign attachment must remain authoritative");

        assert!(error.to_string().contains("noncanonical Work"));
        let after = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();
        assert_eq!(after, before, "terminal attachment refusal must be exact");
    }

    #[test]
    fn workspace_ensure_rejects_terminal_foreign_container_shadow_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session(
            "session-terminal-container-shadow",
            &worktree,
            &project_root,
            3412,
        );
        let mut start = WorkEvent::new(
            WorkEventKind::Start,
            "work-terminal-container-shadow",
            UtcTimestamp::now(),
        );
        start.agent_session_id = Some("foreign-session".to_string());
        start.agent_id = Some("codex".to_string());
        start.owner = Some("Issue #9999".to_string());
        start.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/20260601-0934".to_string()),
            worktree_path: Some(dunce::canonicalize(&worktree).expect("canonical shadow worktree")),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        record_recovery_work_event(&project_root, &worktree, start);
        let mut done = WorkEvent::new(
            WorkEventKind::Done,
            "work-terminal-container-shadow",
            UtcTimestamp::now(),
        );
        done.status_category = Some(WorkspaceStatusCategory::Done);
        record_recovery_work_event(&project_root, &worktree, done);
        let paths = workspace_recovery_state_paths(&project_root, &worktree);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-terminal-container-shadow".to_string(),
                title_summary: "Reject terminal container shadow".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("terminal container shadow must remain authoritative");

        assert!(error.to_string().contains("container"), "{error}");
        assert_eq!(workspace_recovery_state_bytes(&paths), before);
    }

    #[test]
    fn workspace_ensure_ignores_terminal_foreign_shadow_when_canonical_work_exists() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let session_id = "session-canonical-with-terminal-shadow";
        write_bound_projectionless_session_for_owner(
            session_id,
            &worktree,
            &project_root,
            crate::cli::execution_state::ExecutionOwnerKind::Spec,
            3412,
        );
        let canonical_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("Issue #3412"),
            "codex",
        );
        let canonical_worktree = dunce::canonicalize(&worktree).expect("canonical worktree");
        let mut shadow = WorkEvent::new(
            WorkEventKind::Start,
            "work-terminal-foreign-shadow",
            UtcTimestamp::now(),
        );
        shadow.agent_session_id = Some("historical-session".to_string());
        shadow.agent_id = Some("codex".to_string());
        shadow.owner = Some("Issue #9999".to_string());
        shadow.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/20260601-0934".to_string()),
            worktree_path: Some(canonical_worktree),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        record_recovery_work_event(&project_root, &worktree, shadow);
        let mut done = WorkEvent::new(
            WorkEventKind::Done,
            "work-terminal-foreign-shadow",
            UtcTimestamp::now(),
        );
        done.status_category = Some(WorkspaceStatusCategory::Done);
        record_recovery_work_event(&project_root, &worktree, done);

        let result = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Retain canonical Work authority".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("a terminal foreign shadow must not block an existing canonical Work");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(result.workspace_id, canonical_id);
        let items = load_workspace_work_items(&project_root)
            .expect("load WorkItems")
            .expect("WorkItems");
        let canonical = items
            .work_items
            .iter()
            .find(|item| item.id == canonical_id)
            .expect("canonical Work");
        assert_eq!(canonical.owner.as_deref(), Some("SPEC-3412"));
        assert!(
            items
                .work_items
                .iter()
                .find(|item| item.id == "work-terminal-foreign-shadow")
                .is_some_and(WorkItem::is_terminal),
            "historical shadow must remain terminal audit history"
        );
    }

    #[test]
    fn workspace_ensure_ignores_paused_foreign_shadow_when_canonical_work_exists() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        let session_id = "session-canonical-with-paused-shadow";
        write_bound_projectionless_session_for_owner(
            session_id,
            &worktree,
            &project_root,
            crate::cli::execution_state::ExecutionOwnerKind::Spec,
            3412,
        );
        let canonical_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("Issue #3412"),
            "codex",
        );
        let canonical_worktree = dunce::canonicalize(&worktree).expect("canonical worktree");
        let mut shadow = WorkEvent::new(
            WorkEventKind::Start,
            "work-paused-foreign-shadow",
            UtcTimestamp::now(),
        );
        shadow.agent_session_id = Some("historical-session".to_string());
        shadow.agent_id = Some("codex".to_string());
        shadow.owner = Some("Issue #9999".to_string());
        shadow.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/20260601-0934".to_string()),
            worktree_path: Some(canonical_worktree),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        record_recovery_work_event(&project_root, &worktree, shadow);
        let mut pause = WorkEvent::new(
            WorkEventKind::Pause,
            "work-paused-foreign-shadow",
            UtcTimestamp::now(),
        );
        pause.agent_session_id = Some("historical-session".to_string());
        record_recovery_work_event(&project_root, &worktree, pause);

        let result = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Retain canonical Work authority".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("a paused foreign shadow must not block an existing canonical Work");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(result.workspace_id, canonical_id);
        let items = load_workspace_work_items(&project_root)
            .expect("load WorkItems")
            .expect("WorkItems");
        let paused = items
            .work_items
            .iter()
            .find(|item| item.id == "work-paused-foreign-shadow")
            .expect("paused historical Work");
        assert_eq!(paused.status_category, WorkspaceStatusCategory::Idle);
        assert!(!paused.is_terminal(), "Pause remains resumable history");
    }

    /// Issue #4465 narrowed this boundary: a shadow that holds the *current*
    /// Session is still a double attach and stays fail-closed, but a shadow
    /// left behind by a historical Session only holds an accreted container
    /// ref, and the Host detaches it instead of blocking the Session forever.
    #[test]
    fn workspace_ensure_rejects_live_or_current_session_shadow_when_canonical_work_exists() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");

        for (label, session_id, shadow_session, terminal, owner_number) in [
            (
                "live-foreign",
                "session-live-foreign",
                "historical-session",
                false,
                3412,
            ),
            (
                "terminal-current",
                "session-terminal-current",
                "session-terminal-current",
                true,
                3413,
            ),
        ] {
            let project_root = temp.path().join(label).join("workspace-home");
            let worktree = project_root
                .join("work")
                .join(format!("issue-{owner_number}"));
            write_bound_projectionless_session_for_owner(
                session_id,
                &worktree,
                &project_root,
                crate::cli::execution_state::ExecutionOwnerKind::Spec,
                owner_number,
            );
            seed_exact_workspace_work(
                &project_root,
                &worktree,
                session_id,
                Some(&format!("Issue #{owner_number}")),
                "codex",
            );
            let mut shadow = WorkEvent::new(
                WorkEventKind::Start,
                format!("work-{label}-shadow"),
                UtcTimestamp::now(),
            );
            shadow.agent_session_id = Some(shadow_session.to_string());
            shadow.agent_id = Some("codex".to_string());
            shadow.owner = Some("Issue #9999".to_string());
            shadow.execution_container = Some(WorkspaceExecutionContainerRef {
                branch: Some("work/20260601-0934".to_string()),
                worktree_path: Some(
                    dunce::canonicalize(&worktree).expect("canonical shadow worktree"),
                ),
                pr_number: None,
                pr_url: None,
                pr_state: None,
            });
            let shadow_id = shadow.work_item_id.clone();
            record_recovery_work_event(&project_root, &worktree, shadow);
            if terminal {
                let mut done = WorkEvent::new(WorkEventKind::Done, shadow_id, UtcTimestamp::now());
                done.status_category = Some(WorkspaceStatusCategory::Done);
                record_recovery_work_event(&project_root, &worktree, done);
            }
            let paths = workspace_recovery_state_paths(&project_root, &worktree);
            let before = workspace_recovery_state_bytes(&paths);

            let result = ensure_workspace_for_agent(
                &worktree,
                WorkspaceEnsureInput {
                    agent_session: session_id.to_string(),
                    title_summary: "Reject ambiguous Work shadow".to_string(),
                    current_focus: None,
                    spec: None,
                    issue: None,
                    topic: None,
                    boundary: None,
                },
            );

            if shadow_session == session_id {
                let error = result.expect_err("a current-Session shadow must remain fail-closed");
                let message = error.to_string();
                assert!(
                    message.contains("ambiguous") || message.contains("noncanonical Work"),
                    "{label}: {error}"
                );
                assert!(
                    message.contains(&format!("work-{label}-shadow")),
                    "{label}: refusal must identify the conflicting Work: {error}"
                );
                assert_eq!(
                    workspace_recovery_state_bytes(&paths),
                    before,
                    "{label} refusal must be zero-mutation"
                );
                continue;
            }

            // Issue #4465 AC-2: a historical Session's shadow is accretion.
            result.unwrap_or_else(|error| {
                panic!("{label}: a foreign shadow must not block workspace.ensure: {error}")
            });
            let shadow = load_workspace_work_items(&project_root)
                .expect("load WorkItems")
                .expect("WorkItems")
                .work_items
                .into_iter()
                .find(|item| item.id == format!("work-{label}-shadow"))
                .expect("shadow item");
            assert!(
                shadow.execution_containers.is_empty(),
                "{label}: the accreted container ref must be detached: {:?}",
                shadow.execution_containers
            );
            assert!(
                shadow
                    .agents
                    .iter()
                    .any(|agent| agent.session_id == shadow_session),
                "{label}: the historical Session's own attach must be preserved"
            );
        }
    }

    #[test]
    fn workspace_ensure_rejects_blocked_unknown_or_current_paused_shadow() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");

        for (label, status, shadow_is_current, owner_number) in [
            (
                "blocked-foreign",
                WorkspaceStatusCategory::Blocked,
                false,
                3412,
            ),
            (
                "unknown-foreign",
                WorkspaceStatusCategory::Unknown,
                false,
                3413,
            ),
            ("paused-current", WorkspaceStatusCategory::Idle, true, 3414),
        ] {
            let project_root = temp.path().join(label).join("workspace-home");
            let worktree = project_root
                .join("work")
                .join(format!("issue-{owner_number}"));
            let session_id = format!("session-{label}");
            write_bound_projectionless_session_for_owner(
                &session_id,
                &worktree,
                &project_root,
                crate::cli::execution_state::ExecutionOwnerKind::Spec,
                owner_number,
            );
            seed_exact_workspace_work(
                &project_root,
                &worktree,
                &session_id,
                Some(&format!("Issue #{owner_number}")),
                "codex",
            );
            let shadow_session = if shadow_is_current {
                session_id.as_str()
            } else {
                "historical-session"
            };
            seed_workspace_container_shadow(
                &project_root,
                &worktree,
                &format!("work-{label}-shadow"),
                shadow_session,
                status,
            );
            let paths = workspace_recovery_state_paths(&project_root, &worktree);
            let before = workspace_recovery_state_bytes(&paths);

            let result = ensure_workspace_for_agent(
                &worktree,
                WorkspaceEnsureInput {
                    agent_session: session_id,
                    title_summary: "Reject unsafe Work shadow".to_string(),
                    current_focus: None,
                    spec: None,
                    issue: None,
                    topic: None,
                    boundary: None,
                },
            );

            if !shadow_is_current {
                // Issue #4465 AC-2: a historical Session's live shadow holds
                // an accreted container ref, not competing authority.
                result.unwrap_or_else(|error| {
                    panic!("{label}: a foreign shadow must not block workspace.ensure: {error}")
                });
                let shadow = load_workspace_work_items(&project_root)
                    .expect("load WorkItems")
                    .expect("WorkItems")
                    .work_items
                    .into_iter()
                    .find(|item| item.id == format!("work-{label}-shadow"))
                    .expect("shadow item");
                assert!(
                    shadow.execution_containers.is_empty(),
                    "{label}: the accreted container ref must be detached: {:?}",
                    shadow.execution_containers
                );
                assert!(
                    shadow.is_incomplete() && !shadow.discarded,
                    "{label}: detaching a ref must not terminalize the shadow"
                );
                continue;
            }

            let error = result.expect_err("a current-Session shadow must fail closed");
            assert!(
                error.to_string().contains(&format!("work-{label}-shadow")),
                "{label}: {error}"
            );
            assert_eq!(
                workspace_recovery_state_bytes(&paths),
                before,
                "{label}: refusal must be zero-mutation"
            );
        }
    }

    #[test]
    fn workspace_ensure_rejects_projection_identity_mismatch_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session("session-stale-row", &worktree, &project_root, 3412);

        let mut projection = WorkspaceProjection::default_for_project(&project_root);
        let mut stale = unassigned_agent("session-stale-row");
        stale.branch = Some("work/foreign".to_string());
        stale.worktree_path = Some(project_root.join("work").join("foreign"));
        projection.agents.push(stale);
        let canonical_current =
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root);
        std::fs::create_dir_all(
            canonical_current
                .parent()
                .expect("canonical current parent"),
        )
        .expect("create canonical current parent");
        std::fs::write(
            &canonical_current,
            serde_json::to_vec_pretty(&projection).expect("serialize stale projection row"),
        )
        .expect("save canonical stale projection row");

        let paths = [
            canonical_current,
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_repo_local_work_events_path(&worktree),
            worktree.join(".gitattributes"),
        ];
        let before = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-stale-row".to_string(),
                title_summary: "Reject stale projection identity".to_string(),
                current_focus: Some("Preserve durable Session authority".to_string()),
                spec: None,
                issue: Some(3412),
                topic: None,
                boundary: None,
            },
        )
        .expect_err("a stale projection row must not override durable Session identity");

        assert!(error.to_string().contains("projection identity mismatch"));
        let after = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();
        assert_eq!(after, before, "identity refusal must be zero-mutation");
    }

    #[test]
    fn workspace_ensure_does_not_bootstrap_without_durable_session() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let repo = tempfile::tempdir().expect("repo");
        let current_path =
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(repo.path());
        let work_items_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(repo.path());
        let events_path = gwt_core::paths::gwt_repo_local_work_events_path(repo.path());

        let error = ensure_workspace_for_agent(
            repo.path(),
            WorkspaceEnsureInput {
                agent_session: "session-missing".to_string(),
                title_summary: "Work projection bootstrap".to_string(),
                current_focus: Some("Reject an unauthenticated bootstrap".to_string()),
                spec: None,
                issue: Some(3412),
                topic: None,
                boundary: None,
            },
        )
        .expect_err("a missing durable Session must fail closed");

        assert!(error.to_string().contains("Session ledger is missing"));
        let message = error.to_string();
        assert!(
            message.contains("cannot be recovered in this Session"),
            "{message}"
        );
        assert!(
            message.contains("changing agent input or order cannot restore"),
            "{message}"
        );
        assert!(message.contains("issue.monitor.stop"), "{message}");
        assert!(message.contains("generation_release"), "{message}");
        assert!(message.contains("issue.monitor.requeue"), "{message}");
        assert!(message.contains("pane.close"), "{message}");
        let probe = probe_workspace_ensure(
            repo.path(),
            &workspace_ensure_status_candidate("session-missing"),
        );
        assert_eq!(probe.governance.retryable, Some(false));
        assert!(message.contains(probe.reason.as_deref().expect("missing-ledger reason")));
        assert!(
            !current_path.exists(),
            "current projection must stay absent"
        );
        assert!(!work_items_path.exists(), "WorkItems must stay absent");
        assert!(
            !events_path.exists(),
            "tracked Work events must stay absent"
        );
    }

    #[test]
    fn workspace_ensure_rejects_stale_projection_row_without_durable_session() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let repo = tempfile::tempdir().expect("repo");
        let mut projection = WorkspaceProjection::default_for_project(repo.path());
        projection
            .agents
            .push(unassigned_agent("session-stale-without-ledger"));
        save_workspace_projection(repo.path(), &projection).expect("save stale projection row");
        let current_path =
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(repo.path());
        let work_items_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(repo.path());
        let events_path = gwt_core::paths::gwt_repo_local_work_events_path(repo.path());
        let before_current = std::fs::read(&current_path).expect("stale current projection");

        let error = ensure_workspace_for_agent(
            repo.path(),
            WorkspaceEnsureInput {
                agent_session: "session-stale-without-ledger".to_string(),
                title_summary: "Reject stale projection authority".to_string(),
                current_focus: None,
                spec: None,
                issue: Some(3412),
                topic: None,
                boundary: None,
            },
        )
        .expect_err("a projection row must not substitute for a durable Session");

        assert!(error.to_string().contains("Session ledger is missing"));
        assert_eq!(
            std::fs::read(&current_path).expect("current projection after refusal"),
            before_current,
            "stale projection refusal must not rewrite current state"
        );
        assert!(!work_items_path.exists(), "WorkItems must stay absent");
        assert!(
            !events_path.exists(),
            "tracked Work events must stay absent"
        );
    }

    #[test]
    fn workspace_ensure_preserves_docker_already_assigned_without_new_event() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        write_docker_session("session-docker-existing", &repo);

        let work_id = seed_exact_workspace_work(
            &repo,
            &repo,
            "session-docker-existing",
            Some("Issue #3412"),
            "codex",
        );
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        let mut agent =
            assigned_agent_with_window("session-docker-existing", "window-docker", &repo);
        agent.workspace_id = Some(work_id.clone());
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save Docker assignment");
        let events_path = gwt_core::paths::gwt_repo_local_work_events_path(&repo);
        let before_events = std::fs::read(&events_path).expect("Docker event log");

        let result = ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: "session-docker-existing".to_string(),
                title_summary: "Existing Docker Work".to_string(),
                current_focus: Some("Keep the existing assignment".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("exact existing Docker assignment remains supported");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(result.workspace_id, work_id);
        assert_eq!(
            std::fs::read(events_path).expect("Docker event log after ensure"),
            before_events,
            "Docker AlreadyAssigned must not append a recovery event"
        );
    }

    #[test]
    fn workspace_ensure_docker_ignores_terminal_and_paused_foreign_history() {
        let _guard = env_guard();
        let temp = tempfile::tempdir().expect("tempdir");

        for (label, status, owner_number) in [
            ("terminal", WorkspaceStatusCategory::Done, 3412),
            ("paused", WorkspaceStatusCategory::Idle, 3412),
        ] {
            let gwt_home = tempfile::tempdir().expect("gwt home");
            let _home = ScopedHome::set(gwt_home.path());
            let repo = temp.path().join(label).join("repo");
            let session_id = format!("session-docker-{label}");
            write_docker_session_for_owner(
                &session_id,
                &repo,
                crate::cli::execution_state::ExecutionOwnerKind::Spec,
                owner_number,
            );
            let work_id = seed_exact_workspace_work(
                &repo,
                &repo,
                &session_id,
                Some(&format!("Issue #{owner_number}")),
                "codex",
            );
            let mut projection = WorkspaceProjection::default_for_project(&repo);
            projection.owner = Some(format!("Issue #{owner_number}"));
            let mut agent = assigned_agent_with_window(&session_id, "window-docker", &repo);
            agent.workspace_id = Some(work_id.clone());
            projection.agents.push(agent);
            save_workspace_projection(&repo, &projection).expect("save Docker assignment");
            let shadow_id = format!("work-docker-{label}-history");
            seed_workspace_container_shadow(&repo, &repo, &shadow_id, "historical-session", status);

            let result = ensure_workspace_for_agent(
                &repo,
                WorkspaceEnsureInput {
                    agent_session: session_id,
                    title_summary: "Retain exact Docker authority".to_string(),
                    current_focus: None,
                    spec: None,
                    issue: None,
                    topic: None,
                    boundary: None,
                },
            )
            .expect("historical shadow must not block exact Docker authority");

            assert_eq!(
                result.disposition,
                WorkspaceEnsureDisposition::AlreadyAssigned
            );
            assert_eq!(result.workspace_id, work_id);
            let items = load_workspace_work_items(&repo)
                .expect("load Docker WorkItems")
                .expect("Docker WorkItems");
            assert_eq!(
                items
                    .work_items
                    .iter()
                    .find(|item| item.id == shadow_id)
                    .expect("historical Docker shadow")
                    .status_category,
                status
            );
        }
    }

    #[test]
    fn workspace_ensure_docker_rejects_nonhistorical_or_current_paused_shadow() {
        let _guard = env_guard();
        let temp = tempfile::tempdir().expect("tempdir");

        for (label, status, shadow_is_current, owner_number) in [
            ("active", WorkspaceStatusCategory::Active, false, 3412),
            ("blocked", WorkspaceStatusCategory::Blocked, false, 3412),
            ("unknown", WorkspaceStatusCategory::Unknown, false, 3412),
            ("paused-current", WorkspaceStatusCategory::Idle, true, 3412),
        ] {
            let gwt_home = tempfile::tempdir().expect("gwt home");
            let _home = ScopedHome::set(gwt_home.path());
            let repo = temp.path().join(label).join("repo");
            let session_id = format!("session-docker-{label}");
            write_docker_session_for_owner(
                &session_id,
                &repo,
                crate::cli::execution_state::ExecutionOwnerKind::Spec,
                owner_number,
            );
            let work_id = seed_exact_workspace_work(
                &repo,
                &repo,
                &session_id,
                Some(&format!("Issue #{owner_number}")),
                "codex",
            );
            let mut projection = WorkspaceProjection::default_for_project(&repo);
            projection.owner = Some(format!("Issue #{owner_number}"));
            let mut agent = assigned_agent_with_window(&session_id, "window-docker", &repo);
            agent.workspace_id = Some(work_id);
            projection.agents.push(agent);
            save_workspace_projection(&repo, &projection).expect("save Docker assignment");
            let shadow_id = format!("work-docker-{label}-shadow");
            let shadow_session = if shadow_is_current {
                session_id.as_str()
            } else {
                "historical-session"
            };
            seed_workspace_container_shadow(&repo, &repo, &shadow_id, shadow_session, status);
            let paths = workspace_recovery_state_paths(&repo, &repo);
            let before = workspace_recovery_state_bytes(&paths);

            let error = ensure_workspace_for_agent(
                &repo,
                WorkspaceEnsureInput {
                    agent_session: session_id,
                    title_summary: "Reject unsafe Docker shadow".to_string(),
                    current_focus: None,
                    spec: None,
                    issue: None,
                    topic: None,
                    boundary: None,
                },
            )
            .expect_err("unsafe Docker shadow must fail closed");

            assert!(error.to_string().contains(&shadow_id), "{label}: {error}");
            assert_eq!(
                workspace_recovery_state_bytes(&paths),
                before,
                "{label}: Docker refusal must be zero-mutation"
            );
        }
    }

    #[test]
    fn workspace_ensure_canonicalizes_legacy_docker_agent_identity_once() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let session_id = "session-docker-legacy-codex";
        write_docker_session(session_id, &repo);
        let work_id =
            seed_exact_workspace_work(&repo, &repo, session_id, Some("Issue #3412"), "Codex");
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        let mut agent = assigned_agent_with_window(session_id, "window-docker", &repo);
        agent.agent_id = "Codex".to_string();
        agent.workspace_id = Some(work_id.clone());
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save legacy Docker assignment");
        let before_events = load_tracked_work_events(&repo);

        let result = ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Canonicalize Docker Agent identity".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("exact Docker authority may canonicalize a legacy builtin Agent identity");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(result.workspace_id, work_id);
        let current = load_workspace_projection(&repo)
            .expect("load Docker Current")
            .expect("Docker Current");
        assert_eq!(
            current
                .latest_agent_for_session(session_id)
                .expect("Docker Session row")
                .agent_id,
            "codex"
        );
        let works = load_workspace_work_items(&repo)
            .expect("load Docker WorkItems")
            .expect("Docker WorkItems");
        let work = works
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .expect("Docker Work");
        assert_eq!(
            work.agents
                .iter()
                .find(|agent| agent.session_id == session_id)
                .and_then(|agent| agent.agent_id.as_deref()),
            Some("codex")
        );
        let after_events = load_tracked_work_events(&repo);
        assert_eq!(after_events.len(), before_events.len() + 1);
        let additions = newly_persisted_work_events(&before_events, &after_events);
        assert_eq!(additions.len(), 1, "one Docker Agent correction is durable");
        let correction = additions[0];
        assert_eq!(correction.kind, WorkEventKind::Update);
        assert_eq!(correction.agent_session_id.as_deref(), Some(session_id));
        assert_eq!(correction.agent_id.as_deref(), Some("codex"));
        let after_first_store = tracked_work_event_store_snapshot(&repo);

        ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Canonicalize Docker Agent identity".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("canonical Docker retry");
        assert_eq!(
            tracked_work_event_store_snapshot(&repo),
            after_first_store,
            "canonical Docker retry must leave both tracked stores byte-identical"
        );
    }

    #[test]
    fn workspace_ensure_canonicalizes_legacy_docker_issue_owner_once() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let session_id = "session-docker-legacy-issue-owner";
        write_docker_session_for_owner(
            session_id,
            &repo,
            crate::cli::execution_state::ExecutionOwnerKind::Spec,
            3412,
        );
        let work_id =
            seed_exact_workspace_work(&repo, &repo, session_id, Some("Issue #3412"), "codex");
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.owner = Some("Issue #3412".to_string());
        let mut agent = assigned_agent_with_window(session_id, "window-docker", &repo);
        agent.workspace_id = Some(work_id.clone());
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save legacy Docker owner");
        let before_events = load_tracked_work_events(&repo);

        let result = ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Canonicalize Docker Issue owner".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("exact durable Docker SPEC authority should upgrade the legacy Issue owner");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        assert_eq!(result.workspace_id, work_id);
        let current = load_workspace_projection(&repo)
            .expect("load corrected Docker Current")
            .expect("corrected Docker Current");
        assert_eq!(current.owner.as_deref(), Some("SPEC-3412"));
        let works = load_workspace_work_items(&repo)
            .expect("load corrected Docker WorkItems")
            .expect("corrected Docker WorkItems");
        assert_eq!(
            works
                .work_items
                .iter()
                .find(|item| item.id == work_id)
                .and_then(|item| item.owner.as_deref()),
            Some("SPEC-3412")
        );
        let after_events = load_tracked_work_events(&repo);
        assert_eq!(after_events.len(), before_events.len() + 1);
        let additions = newly_persisted_work_events(&before_events, &after_events);
        assert_eq!(additions.len(), 1, "one Docker owner correction is durable");
        let correction = additions[0];
        assert_eq!(correction.kind, WorkEventKind::Update);
        assert_eq!(correction.owner.as_deref(), Some("SPEC-3412"));
        let paths = workspace_recovery_state_paths(&repo, &repo);
        let after_first = workspace_recovery_state_bytes(&paths);
        let after_first_store = tracked_work_event_store_snapshot(&repo);

        ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Canonicalize Docker Issue owner".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("canonical Docker owner retry");
        assert_eq!(
            workspace_recovery_state_bytes(&paths),
            after_first,
            "Docker owner canonicalization must be byte-idempotent"
        );
        assert_eq!(
            tracked_work_event_store_snapshot(&repo),
            after_first_store,
            "Docker owner retry must leave both tracked stores byte-identical"
        );
    }

    #[test]
    fn workspace_ensure_rejects_unbound_docker_session_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        write_unbound_docker_session("session-docker-unbound", &repo);
        let work_id = seed_exact_workspace_work(
            &repo,
            &repo,
            "session-docker-unbound",
            Some("Issue #3412"),
            "codex",
        );
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        let mut agent =
            assigned_agent_with_window("session-docker-unbound", "window-docker", &repo);
        agent.workspace_id = Some(work_id);
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save unbound Docker assignment");
        let paths = workspace_recovery_state_paths(&repo, &repo);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: "session-docker-unbound".to_string(),
                title_summary: "Reject unbound Docker authority".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("Docker recovery requires a durable execution binding");

        assert!(error.to_string().contains("execution binding"), "{error}");
        assert_eq!(workspace_recovery_state_bytes(&paths), before);
    }

    #[test]
    fn workspace_ensure_rejects_completed_docker_binding_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        write_docker_session("session-docker-stale-binding", &repo);
        let work_id = seed_exact_workspace_work(
            &repo,
            &repo,
            "session-docker-stale-binding",
            Some("Issue #3412"),
            "codex",
        );
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        let mut agent =
            assigned_agent_with_window("session-docker-stale-binding", "window-docker", &repo);
        agent.workspace_id = Some(work_id);
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save stale Docker assignment");
        assert!(matches!(
            crate::cli::execution_state::settle(
                &repo,
                "session-docker-stale-binding",
                crate::cli::execution_state::ExecutionSettlement::Completed,
            )
            .expect("terminalize Docker execution"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        let paths = workspace_recovery_state_paths(&repo, &repo);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: "session-docker-stale-binding".to_string(),
                title_summary: "Reject stale Docker authority".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("Docker recovery requires a current execution binding");

        assert!(error.to_string().contains("not current"), "{error}");
        assert_eq!(workspace_recovery_state_bytes(&paths), before);
    }

    fn docker_binding_fixture() -> gwt_agent::DockerRuntimeBinding {
        gwt_agent::DockerRuntimeBinding {
            runtime_worktree_path: PathBuf::from("/workspace/repo"),
            project_state_scope_hash: "0123456789abcdef".to_string(),
        }
    }

    fn rewrite_session(session_id: &str, change: impl FnOnce(&mut gwt_agent::Session)) {
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let mut session =
            gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml")))
                .expect("load Session");
        change(&mut session);
        session.save(&sessions_dir).expect("save Session");
    }

    fn ensure_input(session_id: &str) -> WorkspaceEnsureInput {
        WorkspaceEnsureInput {
            agent_session: session_id.to_string(),
            title_summary: "Runtime authority".to_string(),
            current_focus: None,
            spec: None,
            issue: None,
            topic: None,
            boundary: None,
        }
    }

    /// Seed the canonical Work through another Session of the same owner, so
    /// `session_id` has an exact container but no Work ref of its own.
    fn seed_work_without_session_ref(project_root: &Path, worktree: &Path) -> String {
        seed_exact_workspace_work(
            project_root,
            worktree,
            "session-predecessor",
            Some("Issue #3412"),
            "codex",
        )
    }

    // Issue #3393 T-613: a Host Session that still carries a Docker binding has
    // no trustworthy runtime, so ensure must not bootstrap or repair for it.
    #[test]
    fn workspace_ensure_refuses_host_session_with_stale_docker_binding_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        for seeded in [false, true] {
            let project_root = temp.path().join(format!("workspace-home-{seeded}"));
            let worktree = project_root.join("work").join("issue-3412");
            let session_id = format!("session-host-stale-docker-{seeded}");
            write_bound_projectionless_session(&session_id, &worktree, &project_root, 3412);
            rewrite_session(&session_id, |session| {
                session.docker_runtime_binding = Some(docker_binding_fixture());
            });
            if seeded {
                seed_work_without_session_ref(&project_root, &worktree);
            }
            let paths = workspace_recovery_state_paths(&project_root, &worktree);
            let before = workspace_recovery_state_bytes(&paths);

            assert!(
                !probe_workspace_ensure(&worktree, &ensure_input(&session_id)).executable(),
                "status must not advertise an ensure that is refused"
            );
            let error = ensure_workspace_for_agent(&worktree, ensure_input(&session_id))
                .expect_err("a Host Session with a Docker binding is not Host authority");

            assert!(error.to_string().contains("Docker binding"), "{error}");
            assert_eq!(workspace_recovery_state_bytes(&paths), before);
        }
    }

    // Issue #3393 T-613 / T-614: the runtime is not part of the execution
    // identity, so the held lease has to compare it separately.
    #[test]
    fn workspace_ensure_refuses_runtime_change_after_validation_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        type Change = fn(&mut gwt_agent::Session);
        let cases: [(&str, bool, Change); 4] = [
            ("host-target", false, |session| {
                session.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
                session.docker_runtime_binding = Some(docker_binding_fixture());
            }),
            ("host-binding", false, |session| {
                session.docker_runtime_binding = Some(docker_binding_fixture());
            }),
            ("docker-target", true, |session| {
                session.runtime_target = gwt_agent::LaunchRuntimeTarget::Host;
            }),
            ("docker-binding", true, |session| {
                session.docker_runtime_binding = Some(docker_binding_fixture());
            }),
        ];
        for (label, docker, change) in cases {
            let root = temp.path().join(label);
            let session_id = format!("session-runtime-change-{label}");
            if docker {
                write_docker_session(&session_id, &root);
                let work_id = seed_exact_workspace_work(
                    &root,
                    &root,
                    &session_id,
                    Some("Issue #3412"),
                    "Codex",
                );
                let mut projection = WorkspaceProjection::default_for_project(&root);
                let mut agent = assigned_agent_with_window(&session_id, "window-docker", &root);
                agent.workspace_id = Some(work_id);
                projection.agents.push(agent);
                save_workspace_projection(&root, &projection).expect("save Docker assignment");
            } else {
                write_bound_projectionless_session(&session_id, &root, &root, 3412);
                seed_work_without_session_ref(&root, &root);
            }
            let recovery = crate::agent_project_state::validated_workspace_recovery_session(
                &root,
                &session_id,
            )
            .expect("valid recovery Session");
            let paths = workspace_recovery_state_paths(&root, &root);
            let before = workspace_recovery_state_bytes(&paths);

            rewrite_session(&session_id, change);
            let error = apply_validated_workspace_ensure(
                recovery,
                ensure_input(&session_id),
                Some("Issue #3412".to_string()),
            )
            .expect_err(label);

            assert!(error.to_string().contains("runtime"), "{label}: {error}");
            assert_eq!(workspace_recovery_state_bytes(&paths), before, "{label}");
        }
    }

    // Issue #3393 T-613: Docker recovery only confirms an exact existing
    // assignment; it never writes the missing Session ref of a Work.
    #[test]
    fn workspace_ensure_refuses_docker_work_without_session_ref_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let session_id = "session-docker-zero-ref";
        write_docker_session(session_id, &repo);
        let work_id = seed_work_without_session_ref(&repo, &repo);
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        let mut agent = assigned_agent_with_window(session_id, "window-docker", &repo);
        agent.workspace_id = Some(work_id);
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save Docker assignment");
        let paths = workspace_recovery_state_paths(&repo, &repo);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(&repo, ensure_input(session_id))
            .expect_err("Docker ensure must not attach a missing Session ref");

        assert!(error.to_string().contains("Session ref"), "{error}");
        assert_eq!(workspace_recovery_state_bytes(&paths), before);
    }

    #[test]
    fn workspace_ensure_rejects_docker_foreign_owner_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        write_docker_session("session-docker-owner-mismatch", &repo);
        let work_id = seed_exact_workspace_work(
            &repo,
            &repo,
            "session-docker-owner-mismatch",
            Some("Issue #9999"),
            "codex",
        );
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        let mut agent =
            assigned_agent_with_window("session-docker-owner-mismatch", "window-docker", &repo);
        agent.workspace_id = Some(work_id);
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save Docker assignment");
        let paths = workspace_recovery_state_paths(&repo, &repo);
        let before = workspace_recovery_state_bytes(&paths);

        let error = ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: "session-docker-owner-mismatch".to_string(),
                title_summary: "Reject Docker foreign owner".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("Docker validation must enforce durable owner");

        assert!(error.to_string().contains("owner mismatch"), "{error}");
        assert_eq!(workspace_recovery_state_bytes(&paths), before);
    }

    #[test]
    fn workspace_ensure_rejects_docker_missing_work_without_recovery() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        write_docker_session("session-docker-missing", &repo);

        let mut projection = WorkspaceProjection::default_for_project(&repo);
        let mut agent =
            assigned_agent_with_window("session-docker-missing", "window-docker", &repo);
        agent.workspace_id = gwt_core::workspace_projection::canonical_work_id(
            &repo,
            Some("work/20260601-0934"),
            Some(repo.as_path()),
        );
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save Docker assignment");
        let events_path = gwt_core::paths::gwt_repo_local_work_events_path(&repo);

        let error = ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: "session-docker-missing".to_string(),
                title_summary: "Missing Docker Work".to_string(),
                current_focus: Some("Reject local recovery".to_string()),
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("Docker recovery requires the Host bridge");

        assert!(error.to_string().contains("cannot recover a missing Work"));
        assert!(
            !events_path.exists(),
            "Docker refusal must not append Start"
        );
    }

    #[test]
    fn workspace_ensure_rejects_docker_legacy_layout_without_mutation() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        write_docker_session("session-docker-legacy-missing", &repo);
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        let mut agent =
            assigned_agent_with_window("session-docker-legacy-missing", "window-docker", &repo);
        agent.workspace_id = gwt_core::workspace_projection::canonical_work_id(
            &repo,
            Some("work/20260601-0934"),
            Some(repo.as_path()),
        );
        projection.agents.push(agent);
        let legacy_current =
            gwt_core::paths::gwt_project_dir_for_repo_path(&repo).join("workspace/current.json");
        std::fs::create_dir_all(legacy_current.parent().expect("legacy current parent"))
            .expect("legacy current parent");
        let legacy_bytes =
            serde_json::to_vec_pretty(&projection).expect("serialize legacy current");
        std::fs::write(&legacy_current, &legacy_bytes).expect("write legacy current");
        let canonical_current = gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&repo);
        let canonical_works = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&repo);
        let canonical_events = gwt_core::paths::gwt_repo_local_work_events_path(&repo);

        let error = ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: "session-docker-legacy-missing".to_string(),
                title_summary: "Missing legacy Docker Work".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("Docker legacy layout must require an intermediate upgrade");

        assert!(error.to_string().contains("v9.106.0"));
        assert_eq!(
            std::fs::read(&legacy_current).expect("legacy current after refusal"),
            legacy_bytes
        );
        assert!(!canonical_current.exists());
        assert!(!canonical_works.exists());
        assert!(!canonical_events.exists());
    }

    #[test]
    fn workspace_ensure_rejects_owner_mismatch_before_workspace_write() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_bound_projectionless_session(
            "session-owner-mismatch",
            &worktree,
            &project_root,
            3412,
        );
        let paths = [
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root),
            worktree.join(".gitattributes"),
        ];
        let before = workspace_recovery_state_bytes(&paths);
        let events_dir = gwt_core::paths::gwt_repo_local_work_events_dir(&worktree);
        let events_dir_before = events_dir
            .try_exists()
            .expect("inspect tracked Work event directory");
        let events_before = tracked_work_event_store_snapshot(&worktree);

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-owner-mismatch".to_string(),
                title_summary: "Reject owner mismatch".to_string(),
                current_focus: None,
                spec: None,
                issue: Some(9999),
                topic: None,
                boundary: None,
            },
        )
        .expect_err("explicit owner must match the durable Session");

        let message = error.to_string();
        assert!(message.contains("owner mismatch"), "{message}");
        assert!(
            message.contains("Leave out spec and issue, or pass issue:3412"),
            "{message}"
        );
        assert_eq!(
            workspace_recovery_state_bytes(&paths),
            before,
            "owner refusal must precede every workspace state write"
        );
        assert_eq!(
            events_dir
                .try_exists()
                .expect("inspect tracked Work event directory"),
            events_dir_before,
            "owner refusal must preserve the Work event directory's existence"
        );
        assert_eq!(
            tracked_work_event_store_snapshot(&worktree),
            events_before,
            "owner refusal must preserve all tracked Work event paths and bytes"
        );
    }

    /// Issue #9845: the number names the owner, and a refusal says what to pass.
    #[test]
    fn workspace_ensure_owner_takes_the_kind_that_the_session_keeps() {
        let mut session =
            gwt_agent::Session::new("/repo", "work/spec-7", gwt_agent::AgentId::ClaudeCode);
        for (kind, label) in [("spec", "SPEC-7"), ("issue", "Issue #7")] {
            session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
                schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
                session_id: session.id.clone(),
                repo_hash: "repository".to_string(),
                owner_kind: kind.to_string(),
                owner_number: 7,
                identity: gwt_agent::ExecutionBindingIdentity {
                    generation_id: "generation".to_string(),
                    binding_id: "binding".to_string(),
                    ledger_head_hash: "head".to_string(),
                },
                capability_generation: 1,
            });
            for (spec, issue) in [(None, None), (Some(7), None), (None, Some(7))] {
                let owner = resolve_workspace_ensure_owner(Some(&session), spec, issue);
                assert_eq!(owner.unwrap().as_deref(), Some(label), "{spec:?} {issue:?}");
            }
            let refused = resolve_workspace_ensure_owner(Some(&session), None, Some(8))
                .unwrap_err()
                .to_string();
            assert!(refused.contains(&format!("durable={label}")), "{refused}");
            assert!(
                refused.ends_with(&format!("Leave out spec and issue, or pass {kind}:7")),
                "{refused}"
            );
        }

        session.execution_binding = None;
        session.linked_issue_number = Some(7);
        let refused = resolve_workspace_ensure_owner(Some(&session), Some(8), None)
            .unwrap_err()
            .to_string();
        assert!(
            refused.ends_with("Leave out spec and issue, or pass issue:7"),
            "{refused}"
        );
    }

    #[test]
    fn workspace_ensure_keeps_existing_work_owner_when_only_the_requested_kind_differs() {
        use crate::cli::execution_state::ExecutionOwnerKind;

        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        for (kind, label, spec, issue) in [
            (ExecutionOwnerKind::Spec, "SPEC-3412", None, Some(3412)),
            (ExecutionOwnerKind::Issue, "Issue #3412", Some(3412), None),
        ] {
            let temp = tempfile::tempdir().expect("tempdir");
            let project_root = temp.path().join("workspace-home");
            let worktree = project_root.join("work").join("issue-3412");
            let session_id = format!("session-owner-{}", kind.as_str());
            write_bound_projectionless_session_for_owner(
                &session_id,
                &worktree,
                &project_root,
                kind,
                3412,
            );
            let work_id = seed_exact_workspace_work(
                &project_root,
                &worktree,
                &session_id,
                Some(label),
                "codex",
            );
            let before = load_tracked_work_events(&worktree);
            let result = ensure_workspace_for_agent(
                &worktree,
                WorkspaceEnsureInput {
                    spec,
                    issue,
                    ..ensure_input(&session_id)
                },
            )
            .expect("same number must reuse the bound Work");

            assert_eq!(result.workspace_id, work_id);
            let current = load_workspace_projection(&project_root).unwrap().unwrap();
            assert_eq!(current.owner.as_deref(), Some(label));
            let items = load_workspace_work_items(&project_root).unwrap().unwrap();
            let work = items
                .work_items
                .iter()
                .find(|item| item.id == work_id)
                .expect("bound Work");
            assert_eq!(work.owner.as_deref(), Some(label));
            let after = load_tracked_work_events(&worktree);
            assert!(newly_persisted_work_events(&before, &after)
                .iter()
                .all(|event| event.owner.as_deref().is_none_or(|owner| owner == label)));
        }
    }

    #[test]
    fn workspace_ensure_rejects_invalid_execution_binding_before_workspace_write() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3412");
        write_projectionless_session("session-invalid-binding", &worktree, &project_root, 3412);
        let session_path = gwt_core::paths::gwt_sessions_dir().join("session-invalid-binding.toml");
        let mut session = gwt_agent::Session::load(&session_path).expect("load Session fixture");
        session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: "wrong-repository".to_string(),
            owner_kind: "issue".to_string(),
            owner_number: 3412,
            identity: gwt_agent::ExecutionBindingIdentity {
                generation_id: "generation-invalid".to_string(),
                binding_id: "binding-invalid".to_string(),
                ledger_head_hash: "head-invalid".to_string(),
            },
            capability_generation: 1,
        });
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("save invalid binding fixture");
        let paths = [
            gwt_core::paths::gwt_workspace_projection_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root),
            gwt_core::paths::gwt_repo_local_work_events_path(&worktree),
            worktree.join(".gitattributes"),
        ];
        let before = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();

        let error = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-invalid-binding".to_string(),
                title_summary: "Reject invalid binding".to_string(),
                current_focus: None,
                spec: None,
                issue: Some(3412),
                topic: None,
                boundary: None,
            },
        )
        .expect_err("invalid binding must fail before Work mutation");

        assert!(error
            .to_string()
            .contains("invalid durable Session execution binding"));
        let after = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();
        assert_eq!(after, before, "binding refusal must precede every write");
    }

    #[test]
    fn workspace_ensure_preserves_bound_session_invocation_scope() {
        let _guard = env_guard();
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = ScopedHome::set(&temp.path().join("home"));
        let project_root = temp.path().join("project");
        let worktree = project_root.join("work/issue-4854");
        let session_id = "session-bound-recovery-scope";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 4854);
        let nested = worktree.join("nested");
        let sibling = project_root.join("sibling");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        let nested_repo = worktree.join("nested-repository");
        initialize_session_git_layout(&nested_repo, &nested_repo);

        for invocation in [&project_root, &worktree, &nested] {
            assert!(
                crate::agent_project_state::validated_workspace_recovery_session(
                    invocation, session_id,
                )
                .expect("the exact bound Session permits its project root and worktree scope")
                .is_some(),
                "{}",
                invocation.display(),
            );
        }
        for invocation in [&sibling, &nested_repo] {
            let error = crate::agent_project_state::validated_workspace_recovery_session(
                invocation, session_id,
            )
            .err()
            .expect("a bound Session must not authorize another worktree or repository");
            assert!(error.to_string().contains("mismatch"), "{error}");
        }
        assert!(!gwt_workspace_projection_path_for_repo_path(&project_root).exists());
        assert!(!gwt_workspace_work_items_path_for_repo_path(&project_root).exists());
    }

    #[test]
    fn workspace_ensure_returns_with_828_work_items_and_five_pending_transactions() {
        let _guard = env_guard();
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = ScopedHome::set(&temp.path().join("home"));
        let project_root = temp.path().join("project");
        let worktree = project_root.join("work/issue-4854");
        let session_id = "session-large-workspace";
        write_bound_projectionless_session(session_id, &worktree, &project_root, 4854);
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            session_id,
            Some("Issue #4854"),
            "codex",
        );
        let works_path = gwt_workspace_work_items_path_for_repo_path(&project_root);
        let mut items = load_workspace_work_items_from_path(&works_path)
            .unwrap()
            .unwrap();
        for index in 1..828 {
            items.apply_event(WorkEvent::new(
                WorkEventKind::Start,
                format!("historical-work-{index}"),
                items.updated_at,
            ));
        }
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &works_path,
            &items,
        )
        .expect("large Work projection");
        let coordinator =
            gwt_core::paths::gwt_home().join(".gwt-pending-workspace-state-transactions");
        std::fs::create_dir_all(&coordinator).unwrap();
        let current_path = gwt_workspace_projection_path_for_repo_path(&project_root);
        let marker = current_path.with_file_name("pending-state-transaction.json");
        for index in 0..5 {
            let transaction_id = uuid::Uuid::new_v4().to_string();
            let foreign = temp.path().join(format!("foreign-{index}"));
            // One matching transaction and its marker copy exercise the full
            // 828-Work comparison; the other four exercise coordinator routing.
            let (pending_current, pending_works) = if index == 0 {
                (current_path.clone(), works_path.clone())
            } else {
                (foreign.join("current.json"), foreign.join("works.json"))
            };
            let transaction = serde_json::json!({
                "version": 2,
                "transaction_id": transaction_id,
                "current_path": pending_current,
                "work_items_path": pending_works,
                "current_precondition": "missing",
                "work_items_precondition": "missing",
                "projection": WorkspaceProjection::default_for_project(&foreign),
                "work_items": items,
                "events": [],
                "journal_entries": [],
            });
            let bytes = serde_json::to_vec(&transaction).unwrap();
            if index == 0 {
                // The existing snapshots supersede the marker's missing-file
                // preconditions, so recovery compares and removes both copies
                // without replacing the live Session/Work snapshots.
                std::fs::write(&marker, &bytes).unwrap();
            }
            std::fs::write(coordinator.join(format!("{transaction_id}.json")), bytes).unwrap();
        }

        let started = std::time::Instant::now();
        let result =
            ensure_workspace_for_agent(&worktree, workspace_ensure_status_candidate(session_id))
                .expect("ensure with large Work history and pending transactions");

        let elapsed = started.elapsed();
        println!("workspace.ensure completed in {elapsed:?}");
        assert_eq!(result.workspace_id, work_id);
        assert!(
            // test-hygiene: allow-wall-clock-deadline AC-3 requires the real workspace.ensure call to return within five seconds without sleeps.
            elapsed < Duration::from_secs(5),
            "workspace.ensure took {elapsed:?}"
        );
        let saved = load_workspace_work_items_from_path(&works_path)
            .unwrap()
            .unwrap();
        assert_eq!(saved.work_items.len(), 828);
        assert!(saved.work_items.iter().any(|item| item.id == work_id));
        assert!(
            !marker.exists(),
            "the matching transaction must be recovered"
        );
        assert_eq!(std::fs::read_dir(&coordinator).unwrap().count(), 4);
    }

    #[test]
    fn workspace_ensure_is_idempotent_for_already_assigned_agent() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut agent = unassigned_agent("session-1");
        agent.affiliation_status = WorkspaceAgentAffiliationStatus::Assigned;
        agent.workspace_id = Some("workspace-existing".to_string());
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.id = "workspace-existing".to_string();
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save projection");
        let mut event = WorkEvent::new(
            WorkEventKind::Start,
            "workspace-existing",
            UtcTimestamp::now(),
        );
        event.title = Some("Workspace materialization".to_string());
        event.status_category = Some(WorkspaceStatusCategory::Active);
        record_workspace_work_event(&repo, event).expect("record workspace");

        let result = apply_legacy_workspace_ensure_transition_for_test(
            &repo,
            WorkspaceEnsureInput {
                agent_session: "session-1".to_string(),
                title_summary: "Workspace materialization".to_string(),
                current_focus: Some("Continue current Workspace".to_string()),
                spec: Some(2359),
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("ensure workspace");

        assert_eq!(result.workspace_id, "workspace-existing");
        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        let items = load_workspace_work_items(&repo)
            .expect("load workspace history")
            .expect("workspace history");
        assert_eq!(items.work_items.len(), 1);
    }

    #[test]
    fn workspace_ensure_repairs_assigned_agent_when_work_creation_was_interrupted() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut agent = unassigned_agent("session-interrupted");
        agent.affiliation_status = WorkspaceAgentAffiliationStatus::Assigned;
        agent.workspace_id = Some("workspace-interrupted".to_string());
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.id = "workspace-interrupted".to_string();
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save projection");

        let result = apply_legacy_workspace_ensure_transition_for_test(
            &repo,
            WorkspaceEnsureInput {
                agent_session: "session-interrupted".to_string(),
                title_summary: "Interrupted materialization".to_string(),
                current_focus: Some("Repair Work creation".to_string()),
                spec: Some(2359),
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("repair ensure");

        assert_eq!(
            result.disposition,
            WorkspaceEnsureDisposition::AlreadyAssigned
        );
        let items = load_workspace_work_items(&repo)
            .expect("load workspace history")
            .expect("workspace history");
        let repaired = items
            .work_items
            .iter()
            .find(|item| item.id == "workspace-interrupted")
            .expect("missing Work is recreated");
        assert_eq!(repaired.title, "Interrupted materialization");
        assert!(repaired
            .agents
            .iter()
            .any(|agent| agent.session_id == "session-interrupted"));
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    fn split_store_test_repo(root: &Path) -> std::path::PathBuf {
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("git directory");
        std::fs::write(
            repo.join(".git/config"),
            "[remote \"origin\"]\nurl = https://github.com/example/split-store.git\n",
        )
        .expect("origin config");
        repo
    }

    #[test]
    fn workspace_reports_split_store_without_reading_legacy_projection() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = ScopedHome::set(&temp.path().join("home"));
        let repo = split_store_test_repo(temp.path());
        let legacy =
            gwt_core::paths::gwt_project_dir(&gwt_core::repo_hash::compute_path_hash(&repo));
        std::fs::create_dir_all(legacy.join("project-state")).expect("legacy store");
        let works = legacy.join("project-state/works.json");
        std::fs::write(&works, "unreadable legacy projection").expect("legacy projection");
        let mut env = TestEnv::new(repo.clone());
        let mut out = String::new();
        crate::cli::operation_warnings::take();

        let code = run(
            &mut env,
            WorkspaceCommand::ProjectionList {
                stale: false,
                all: false,
            },
            &mut out,
        )
        .expect("normal workspace operation");

        assert_eq!(code, 0, "{out}");
        assert!(!out.contains("split_project_store"), "{out}");
        let warnings = crate::cli::operation_warnings::take();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, "split_project_store");
        assert!(warnings[0].message.contains(&legacy.display().to_string()));
        assert!(warnings[0].message.contains("workspace.store_consolidate"));
        let stderr = String::from_utf8(env.stderr).expect("stderr text");
        assert!(stderr.contains("warning[split_project_store]"), "{stderr}");
        assert!(stderr.contains(&legacy.display().to_string()), "{stderr}");
        assert_eq!(
            std::fs::read_to_string(&works).unwrap(),
            "unreadable legacy projection",
        );
        assert!(!gwt_core::paths::gwt_project_dir_for_repo_path(&repo).exists());
    }

    #[test]
    fn store_consolidate_collects_abandoned_transaction_temps() {
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = ScopedHome::set(&temp.path().join("home"));
        let repo = split_store_test_repo(temp.path());
        #[cfg(windows)]
        let mut child = gwt_core::process::hidden_command("cmd.exe")
            .args(["/c", "exit", "0"])
            .spawn()
            .expect("exiting writer");
        #[cfg(unix)]
        let mut child = gwt_core::process::hidden_command("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("exiting writer");
        let writer_pid = child.id();
        assert!(child.wait().expect("writer exit").success());
        let coordinator =
            gwt_core::paths::gwt_home().join(".gwt-pending-workspace-state-transactions");
        std::fs::create_dir_all(&coordinator).expect("coordinator directory");
        let residue = coordinator.join(format!(
            ".{}.json.tmp-{writer_pid}-{}",
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
        ));
        std::fs::write(&residue, []).expect("abandoned empty temp");
        let mut out = String::new();

        assert_eq!(
            run_store_consolidate(&repo, true, None, &mut out).unwrap(),
            0,
            "{out}"
        );

        assert!(
            !residue.exists(),
            "a finished writer's empty temp must be collected"
        );
        let payload: serde_json::Value = serde_json::from_str(&out).expect("structured plan");
        assert_eq!(payload["removed_transaction_temps"], 1);
    }

    #[test]
    fn parse_workspace_projection_list_defaults_to_no_flags() {
        let cmd = parse(&args(&["projection-list"])).expect("parse projection-list");
        assert_eq!(
            cmd,
            WorkspaceCommand::ProjectionList {
                stale: false,
                all: false,
            }
        );
    }

    #[test]
    fn parse_workspace_projection_list_accepts_stale_and_all_flags() {
        let cmd = parse(&args(&["projection-list", "--stale", "--all"]))
            .expect("parse projection-list --stale --all");
        assert_eq!(
            cmd,
            WorkspaceCommand::ProjectionList {
                stale: true,
                all: true,
            }
        );
    }

    #[test]
    fn parse_workspace_projection_prune_defaults_to_apply_mode() {
        let cmd = parse(&args(&["projection-prune"])).expect("parse projection-prune");
        assert_eq!(
            cmd,
            WorkspaceCommand::ProjectionPrune {
                dry_run: false,
                ids: Vec::new(),
            }
        );
    }

    #[test]
    fn parse_workspace_projection_prune_accepts_dry_run() {
        let cmd = parse(&args(&["projection-prune", "--dry-run"]))
            .expect("parse projection-prune --dry-run");
        assert_eq!(
            cmd,
            WorkspaceCommand::ProjectionPrune {
                dry_run: true,
                ids: Vec::new(),
            }
        );
    }

    #[test]
    fn parse_workspace_projection_prune_accepts_repeated_ids() {
        let cmd = parse(&args(&[
            "projection-prune",
            "--id",
            "abc-123",
            "--id",
            "def-456",
        ]))
        .expect("parse projection-prune --id ... --id ...");
        assert_eq!(
            cmd,
            WorkspaceCommand::ProjectionPrune {
                dry_run: false,
                ids: vec!["abc-123".to_string(), "def-456".to_string()],
            }
        );
    }

    #[test]
    fn parse_workspace_projection_prune_rejects_unknown_flag() {
        let err =
            parse(&args(&["projection-prune", "--bogus"])).expect_err("unknown flag should fail");
        assert!(matches!(err, CliParseError::UnknownSubcommand(_)));
    }

    use gwt_core::workspace_projection::{
        save_workspace_projection_to_path, WorkspaceLifecycleStage,
    };

    fn seed_stale_workspace(
        scan_root: &std::path::Path,
        id: &str,
        hash: &str,
        updated_at: UtcTimestamp,
        lifecycle: WorkspaceLifecycleStage,
    ) {
        let project_dir = scan_root.join(hash);
        let workspace_dir = project_dir.join("project-state");
        std::fs::create_dir_all(&workspace_dir).expect("create workspace dir");
        let mut projection = WorkspaceProjection::default_for_project(&project_dir);
        projection.id = id.to_string();
        projection.updated_at = updated_at;
        projection.lifecycle_stage = lifecycle;
        save_workspace_projection_to_path(&workspace_dir.join("current.json"), &projection)
            .expect("save");
    }

    #[test]
    fn run_projection_list_with_scan_root_emits_actionable_only_by_default() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let now = UtcTimestamp::now();
        seed_stale_workspace(
            tmp.path(),
            "ws-stale",
            "stale-hash",
            now - time::Duration::days(40),
            WorkspaceLifecycleStage::Active,
        );
        seed_stale_workspace(
            tmp.path(),
            "ws-fresh",
            "fresh-hash",
            now,
            WorkspaceLifecycleStage::Active,
        );

        let mut out = String::new();
        let code = run_projection_list_with_scan_root(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            now,
            false,
            false,
            |_| false,
            &mut out,
        )
        .expect("list");
        assert_eq!(code, 0);
        assert!(out.contains("ws-stale"), "stale workspace must be listed");
        assert!(
            !out.contains("ws-fresh"),
            "fresh workspace must be filtered out in default (actionable) mode",
        );
        assert!(out.contains("mode: actionable"));
    }

    #[test]
    fn run_projection_list_with_scan_root_includes_fresh_when_all_flag_set() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let now = UtcTimestamp::now();
        seed_stale_workspace(
            tmp.path(),
            "ws-fresh",
            "fresh-hash",
            now,
            WorkspaceLifecycleStage::Active,
        );

        let mut out = String::new();
        let code = run_projection_list_with_scan_root(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            now,
            false,
            true,
            |_| false,
            &mut out,
        )
        .expect("list");
        assert_eq!(code, 0);
        assert!(out.contains("ws-fresh"));
        assert!(out.contains("mode: all"));
    }

    #[test]
    fn run_projection_prune_with_scan_root_dry_run_reports_plan_without_changes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let now = UtcTimestamp::now();
        seed_stale_workspace(
            tmp.path(),
            "ws-archive-me",
            "stale-hash",
            now - time::Duration::days(40),
            WorkspaceLifecycleStage::Active,
        );

        let mut out = String::new();
        let code = run_projection_prune_with_scan_root(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            now,
            true,
            &[],
            |_| false,
            &mut out,
        )
        .expect("prune dry-run");
        assert_eq!(code, 0);
        assert!(out.contains("DRY-RUN: archive=1 delete=0 skip=0"));
        // dry-run should not mutate lifecycle_stage
        let projection_path = tmp.path().join("stale-hash/project-state/current.json");
        let loaded =
            gwt_core::workspace_projection::load_workspace_projection_from_path(&projection_path)
                .expect("load")
                .expect("present");
        assert_eq!(loaded.lifecycle_stage, WorkspaceLifecycleStage::Active);
    }

    #[test]
    fn run_projection_prune_with_scan_root_apply_persists_archive() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let now = UtcTimestamp::now();
        seed_stale_workspace(
            tmp.path(),
            "ws-archive-me",
            "stale-hash",
            now - time::Duration::days(40),
            WorkspaceLifecycleStage::Active,
        );

        let mut out = String::new();
        let code = run_projection_prune_with_scan_root(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            now,
            false,
            &[],
            |_| false,
            &mut out,
        )
        .expect("prune apply");
        assert_eq!(code, 0);
        assert!(out.contains("APPLIED: archive=1"));

        let projection_path = tmp.path().join("stale-hash/project-state/current.json");
        let loaded =
            gwt_core::workspace_projection::load_workspace_projection_from_path(&projection_path)
                .expect("load")
                .expect("present");
        assert_eq!(loaded.lifecycle_stage, WorkspaceLifecycleStage::Archived);
    }

    #[test]
    fn run_projection_prune_with_scan_root_filters_by_id() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let now = UtcTimestamp::now();
        seed_stale_workspace(
            tmp.path(),
            "ws-keep",
            "keep-hash",
            now - time::Duration::days(40),
            WorkspaceLifecycleStage::Active,
        );
        seed_stale_workspace(
            tmp.path(),
            "ws-take",
            "take-hash",
            now - time::Duration::days(40),
            WorkspaceLifecycleStage::Active,
        );

        let mut out = String::new();
        let _ = run_projection_prune_with_scan_root(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            now,
            false,
            &["ws-take".to_string()],
            |_| false,
            &mut out,
        )
        .expect("prune by id");
        assert!(out.contains("APPLIED: archive=1"));

        let keep = gwt_core::workspace_projection::load_workspace_projection_from_path(
            &tmp.path().join("keep-hash/project-state/current.json"),
        )
        .expect("load keep")
        .expect("present");
        assert_eq!(
            keep.lifecycle_stage,
            WorkspaceLifecycleStage::Active,
            "id filter must leave non-matching workspaces untouched",
        );
        let take = gwt_core::workspace_projection::load_workspace_projection_from_path(
            &tmp.path().join("take-hash/project-state/current.json"),
        )
        .expect("load take")
        .expect("present");
        assert_eq!(take.lifecycle_stage, WorkspaceLifecycleStage::Archived);
    }

    #[test]
    fn run_projection_prune_with_scan_root_dry_run_counts_empty_workspace_state_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let project_dir = tmp.path().join("canvas-state-only");
        std::fs::create_dir_all(&project_dir).expect("project dir");
        crate::save_workspace_state(
            &project_dir.join("workspace.json"),
            &crate::empty_workspace_state(),
        )
        .expect("save empty workspace state");

        let mut out = String::new();
        let code = run_projection_prune_with_scan_root(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            UtcTimestamp::now(),
            true,
            &[],
            |_| false,
            &mut out,
        )
        .expect("prune dry-run");

        assert_eq!(code, 0);
        assert!(out.contains("DRY-RUN: archive=0 delete=1 skip=0"));
        assert!(
            project_dir.join("workspace.json").is_file(),
            "dry-run must not remove the legacy canvas state file"
        );
    }

    #[test]
    fn run_projection_prune_with_scan_root_counts_no_window_workspace_state_with_custom_viewport() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let project_dir = tmp.path().join("viewport-only-canvas-state");
        std::fs::create_dir_all(&project_dir).expect("project dir");
        // Preserve the legacy on-disk fixture even though new registries have no viewport.
        let mut state = serde_json::to_value(crate::empty_workspace_state()).unwrap();
        state["viewport"] = serde_json::json!({"x": 24.0, "y": 36.0, "zoom": 1.5});
        state["next_z_index"] = serde_json::json!(8);
        std::fs::write(
            project_dir.join("workspace.json"),
            serde_json::to_vec(&state).unwrap(),
        )
        .expect("save viewport-only legacy workspace state");

        let mut out = String::new();
        let code = run_projection_prune_with_scan_root(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            UtcTimestamp::now(),
            true,
            &[],
            |_| false,
            &mut out,
        )
        .expect("prune dry-run");

        assert_eq!(code, 0);
        assert!(out.contains("DRY-RUN: archive=0 delete=1 skip=0"));
    }

    #[test]
    fn run_projection_prune_with_scan_root_removes_empty_workspace_state_project_dir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let project_dir = tmp.path().join("canvas-state-only");
        std::fs::create_dir_all(&project_dir).expect("project dir");
        crate::save_workspace_state(
            &project_dir.join("workspace.json"),
            &crate::empty_workspace_state(),
        )
        .expect("save empty workspace state");

        let mut out = String::new();
        let code = run_projection_prune_with_scan_root(
            tmp.path(),
            &WorkspaceRetentionConfig::default(),
            UtcTimestamp::now(),
            false,
            &[],
            |_| false,
            &mut out,
        )
        .expect("prune apply");

        assert_eq!(code, 0);
        assert!(out.contains("APPLIED: archive=0 delete=1 skip=0"));
        assert!(
            !project_dir.exists(),
            "empty project dir should be removed after deleting its only legacy canvas state"
        );
    }

    /// Issue #3684 fixture: agent on `work/canonical`, a canonical Work for
    /// that container, and a stale same-container duplicate under a legacy id.
    fn seed_same_container_duplicate_fixture(repo: &Path, session_id: &str) -> String {
        std::fs::create_dir_all(repo).expect("repo");
        let mut projection = WorkspaceProjection::default_for_project(repo);
        let mut agent = unassigned_agent(session_id);
        agent.branch = Some("work/canonical".to_string());
        projection.agents.push(agent);
        save_workspace_projection(repo, &projection).expect("save projection");

        let canonical_id =
            gwt_core::workspace_projection::canonical_work_id(repo, Some("work/canonical"), None)
                .expect("canonical id");
        let container = WorkspaceExecutionContainerRef {
            branch: Some("work/canonical".to_string()),
            worktree_path: None,
            pr_number: None,
            pr_url: None,
            pr_state: None,
        };
        let mut start = WorkEvent::new(
            WorkEventKind::Start,
            canonical_id.clone(),
            UtcTimestamp::now(),
        );
        start.title = Some("Canonical Work".to_string());
        start.status_category = Some(WorkspaceStatusCategory::Active);
        start.execution_container = Some(container.clone());
        record_workspace_work_event(repo, start).expect("seed canonical work");

        let mut duplicate =
            WorkEvent::new(WorkEventKind::Start, "work-legacy-dup", UtcTimestamp::now());
        duplicate.title = Some("Legacy duplicate Work".to_string());
        duplicate.status_category = Some(WorkspaceStatusCategory::Active);
        duplicate.agent_session_id = Some("session-old".to_string());
        duplicate.execution_container = Some(container);
        record_workspace_work_event(repo, duplicate).expect("seed duplicate work");
        canonical_id
    }

    /// Issue #3684 AC-1: `workspace.join` must refuse a same-container
    /// duplicate of the Session's canonical Work — this is the exact trap the
    /// #3287 victim fell into (candidates offered the stale duplicate, join
    /// attached without any canonical guard, ensure then failed closed
    /// forever).
    #[test]
    fn workspace_join_refuses_same_container_duplicate_of_canonical() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let canonical_id = seed_same_container_duplicate_fixture(&repo, "session-join");

        let mut env = TestEnv::new(repo.clone());
        let mut out = String::new();
        let error = run(
            &mut env,
            WorkspaceCommand::Join {
                agent_session: s("session-join"),
                workspace_id: s("work-legacy-dup"),
                current_focus: None,
                title_summary: None,
            },
            &mut out,
        )
        .expect_err("joining a same-container duplicate must be refused");
        let message = error.to_string();
        assert!(message.contains("work-legacy-dup"), "{message}");
        assert!(message.contains(&canonical_id), "{message}");

        let items = load_workspace_work_items(&repo)
            .expect("load work items")
            .expect("work items");
        let duplicate = items
            .work_items
            .iter()
            .find(|item| item.id == "work-legacy-dup")
            .expect("duplicate item");
        assert!(
            !duplicate
                .agents
                .iter()
                .any(|agent| agent.session_id == "session-join"),
            "refused join must not attach the session"
        );
    }

    /// Issue #3684 AC-1: `workspace.candidates` must not advertise
    /// same-container duplicates — they are never a valid join target for
    /// this session.
    #[test]
    fn workspace_candidates_exclude_same_container_duplicates() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let canonical_id = seed_same_container_duplicate_fixture(&repo, "session-cand");

        let mut foreign = WorkEvent::new(WorkEventKind::Start, "work-foreign", UtcTimestamp::now());
        foreign.title = Some("Foreign collaboration Work".to_string());
        foreign.status_category = Some(WorkspaceStatusCategory::Active);
        foreign.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/other".to_string()),
            worktree_path: None,
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        record_workspace_work_event(&repo, foreign).expect("seed foreign work");

        let mut env = TestEnv::new(repo.clone());
        let mut out = String::new();
        let code = run(
            &mut env,
            WorkspaceCommand::Candidates {
                agent_session: s("session-cand"),
            },
            &mut out,
        )
        .expect("candidates");
        assert_eq!(code, 0);
        assert!(out.contains(&canonical_id), "{out}");
        assert!(out.contains("work-foreign"), "{out}");
        assert!(
            !out.contains("work-legacy-dup"),
            "same-container duplicate must not be advertised: {out}"
        );
    }

    /// Issue #3684 AC-2 / AC-4: reproduce the poisoned store observed on
    /// work/issue-3287 — the session holds a canonical `start` attach plus a
    /// claim-provenance attach on a same-container duplicate. `workspace.ensure`
    /// must self-heal (detach the poisoned claim) instead of refusing with
    /// "already attached to noncanonical Work" forever.
    #[test]
    fn workspace_ensure_self_heals_same_container_duplicate_claim_attach() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3684");
        write_bound_projectionless_session("session-victim", &worktree, &project_root, 3684);
        let work_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-victim",
            Some("Issue #3684"),
            "codex",
        );
        // Stale duplicate: same container, historical foreign session, idle.
        seed_workspace_container_shadow(
            &project_root,
            &worktree,
            "work-legacy-dup",
            "session-old",
            WorkspaceStatusCategory::Idle,
        );
        // Poison the store the way the pre-fix join did: a claim-provenance
        // attach of the current session on the duplicate.
        let work_items_path =
            gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&project_root);
        let mut items = load_workspace_work_items_from_path(&work_items_path)
            .expect("load work items")
            .expect("work items");
        items
            .work_items
            .iter_mut()
            .find(|item| item.id == "work-legacy-dup")
            .expect("duplicate item")
            .agents
            .push(gwt_core::workspace_projection::WorkAgentRef {
                session_id: "session-victim".to_string(),
                agent_id: Some("codex".to_string()),
                display_name: Some("Codex".to_string()),
                updated_at: UtcTimestamp::now(),
                attached_by: Some(WorkEventKind::Claim),
            });
        gwt_core::workspace_projection::save_workspace_work_items_projection_to_path(
            &work_items_path,
            &items,
        )
        .expect("save poisoned work items");

        let result = ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-victim".to_string(),
                title_summary: "Heal the poisoned duplicate attach".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("ensure must self-heal the duplicate claim attach instead of failing closed");
        assert_eq!(result.workspace_id, work_id);

        let items = load_workspace_work_items_from_path(&work_items_path)
            .expect("load healed work items")
            .expect("healed work items");
        let duplicate = items
            .work_items
            .iter()
            .find(|item| item.id == "work-legacy-dup")
            .expect("duplicate item");
        assert!(
            !duplicate
                .agents
                .iter()
                .any(|agent| agent.session_id == "session-victim"),
            "poisoned claim attach must be detached"
        );
        assert!(
            duplicate
                .agents
                .iter()
                .any(|agent| agent.session_id == "session-old"),
            "historical foreign refs must be kept"
        );
        let canonical = items
            .work_items
            .iter()
            .find(|item| item.id == work_id)
            .expect("canonical item");
        assert!(
            canonical
                .agents
                .iter()
                .any(|agent| agent.session_id == "session-victim"),
            "canonical attach must be kept"
        );
    }

    /// Issue #3684 AC-3: the active same-container duplicate stays fail-closed
    /// (the Docker shadow contract), but the refusal must now name the
    /// consolidation path so a blocked agent can recover without guessing.
    #[test]
    fn workspace_ensure_heals_an_active_same_container_duplicate_on_the_host() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-3684");
        write_bound_projectionless_session("session-blocked", &worktree, &project_root, 3684);
        seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-blocked",
            Some("Issue #3684"),
            "codex",
        );
        seed_workspace_container_shadow(
            &project_root,
            &worktree,
            "work-legacy-dup",
            "session-old",
            WorkspaceStatusCategory::Active,
        );

        ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-blocked".to_string(),
                title_summary: "Active duplicate must self-heal".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("Issue #4465: an active same-container shadow must not block the host path");

        let items = load_workspace_work_items(&project_root)
            .expect("load work items")
            .expect("work items");
        let shadow = items
            .work_items
            .iter()
            .find(|item| item.id == "work-legacy-dup")
            .expect("shadow item");
        assert!(
            shadow.execution_containers.is_empty(),
            "the shadow's only container belonged to the canonical Work: {:?}",
            shadow.execution_containers
        );
        assert!(
            shadow.is_incomplete() && !shadow.discarded,
            "detaching a ref never terminalizes the shadow Work"
        );
    }

    /// Issue #3684 AC-3: `workspace.prune` detects same-container duplicates
    /// of an existing canonical Work and proposes discarding the stale one.
    #[test]
    fn run_work_prune_discards_same_container_duplicate_of_canonical() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let canonical_id = seed_same_container_duplicate_fixture(&repo, "session-prune");

        let mut out = String::new();
        let code = run_work_prune(&repo, true, &[], &mut out).expect("prune dry-run");
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("discard work-legacy-dup"),
            "dry-run must propose discarding the duplicate: {out}"
        );
        assert!(out.contains(&canonical_id), "{out}");

        let mut out = String::new();
        let code = run_work_prune(&repo, false, &[], &mut out).expect("prune apply");
        assert_eq!(code, 0, "{out}");
        let items = load_workspace_work_items(&repo)
            .expect("load work items")
            .expect("work items");
        let duplicate = items
            .work_items
            .iter()
            .find(|item| item.id == "work-legacy-dup")
            .expect("duplicate item");
        assert!(
            duplicate.discarded,
            "apply must discard the stale duplicate"
        );
        let canonical = items
            .work_items
            .iter()
            .find(|item| item.id == canonical_id)
            .expect("canonical item");
        assert!(
            canonical.is_incomplete() && !canonical.discarded,
            "canonical Work must be kept"
        );
    }

    /// Issue #4465: seed the measured accretion shape — a stale Work that
    /// keeps its own container *and* has picked up the container of a reused
    /// worktree (`work-work-issue-2359-34a6ca7a` held both `work/issue-2359`
    /// and `work/issue-4465` on 2026-09-16).
    fn seed_accreted_foreign_container_work(
        project_state_root: &Path,
        worktree: &Path,
        work_id: &str,
        session_id: &str,
    ) {
        let mut own = WorkEvent::new(WorkEventKind::Start, work_id, UtcTimestamp::now());
        own.title = Some("Stale Work with its own container".to_string());
        own.status_category = Some(WorkspaceStatusCategory::Active);
        own.owner = Some("Issue #2359".to_string());
        own.agent_session_id = Some(session_id.to_string());
        own.agent_id = Some("codex".to_string());
        own.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/issue-2359".to_string()),
            worktree_path: Some(PathBuf::from("/nonexistent/work/issue-2359")),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        record_recovery_work_event(project_state_root, worktree, own);

        let canonical_worktree = dunce::canonicalize(worktree).expect("canonical worktree");
        let mut accreted = WorkEvent::new(WorkEventKind::Update, work_id, UtcTimestamp::now());
        accreted.agent_session_id = Some(session_id.to_string());
        accreted.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/20260601-0934".to_string()),
            worktree_path: Some(canonical_worktree),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        record_recovery_work_event(project_state_root, worktree, accreted);
    }

    /// Issue #4465 AC-2: `workspace.ensure` resolves the canonical container
    /// instead of refusing. `canonical_work_id` already names the single
    /// rightful owner, so a foreign ref is accretion to detach — not an
    /// authority conflict. The stale Work keeps its own container and stays
    /// incomplete.
    #[test]
    fn workspace_ensure_detaches_accreted_foreign_container_ref_instead_of_refusing() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-4465");
        write_bound_projectionless_session("session-blocked", &worktree, &project_root, 4465);
        let canonical_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-blocked",
            Some("Issue #4465"),
            "codex",
        );
        seed_accreted_foreign_container_work(
            &project_root,
            &worktree,
            "work-work-issue-2359-stale",
            "session-old",
        );

        ensure_workspace_for_agent(
            &worktree,
            WorkspaceEnsureInput {
                agent_session: "session-blocked".to_string(),
                title_summary: "Accreted container ref must self-heal".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect("an accreted foreign container ref must not block workspace.ensure");

        let items = load_workspace_work_items(&project_root)
            .expect("load work items")
            .expect("work items");
        let stale = items
            .work_items
            .iter()
            .find(|item| item.id == "work-work-issue-2359-stale")
            .expect("stale item");
        assert_eq!(
            stale.execution_containers.len(),
            1,
            "only the accreted ref is detached: {:?}",
            stale.execution_containers
        );
        assert_eq!(
            stale.execution_containers[0].branch.as_deref(),
            Some("work/issue-2359"),
            "the stale Work keeps its own container"
        );
        assert!(
            stale.is_incomplete() && !stale.discarded,
            "self-heal must never terminalize the stale Work"
        );
        let canonical = items
            .work_items
            .iter()
            .find(|item| item.id == canonical_id)
            .expect("canonical item");
        assert!(
            canonical
                .agents
                .iter()
                .any(|agent| agent.session_id == "session-blocked"),
            "the session stays attached to its canonical Work"
        );
    }

    /// Issue #4465 AC-5 / AC-6' / AC-9: where the refusal survives (Docker
    /// never bootstraps, so it cannot self-heal), it must name an operation
    /// that exists and a route that actually clears the symptom. The old text
    /// named `workspace.prune`, which has never existed — #4396 and #4465 both
    /// lost agents to that dead end.
    #[test]
    fn workspace_ensure_ambiguous_refusal_names_operations_that_exist() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let session_id = "session-docker-ambiguous";
        write_docker_session_for_owner(
            session_id,
            &repo,
            crate::cli::execution_state::ExecutionOwnerKind::Spec,
            3412,
        );
        let work_id =
            seed_exact_workspace_work(&repo, &repo, session_id, Some("Issue #3412"), "codex");
        let mut projection = WorkspaceProjection::default_for_project(&repo);
        projection.owner = Some("Issue #3412".to_string());
        let mut agent = assigned_agent_with_window(session_id, "window-docker", &repo);
        agent.workspace_id = Some(work_id.clone());
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save Docker assignment");
        seed_workspace_container_shadow(
            &repo,
            &repo,
            "work-legacy-dup",
            "historical-session",
            WorkspaceStatusCategory::Active,
        );

        let error = ensure_workspace_for_agent(
            &repo,
            WorkspaceEnsureInput {
                agent_session: session_id.to_string(),
                title_summary: "Refusal must be actionable".to_string(),
                current_focus: None,
                spec: None,
                issue: None,
                topic: None,
                boundary: None,
            },
        )
        .expect_err("a Docker same-container duplicate must fail closed");
        let message = error.to_string();

        assert!(message.contains("work-legacy-dup"), "{message}");
        assert!(message.contains(&work_id), "{message}");
        assert!(
            !message.contains("workspace.prune"),
            "the refusal must not name the nonexistent workspace.prune: {message}"
        );
        for operation in [
            "workspace.work_prune",
            "workspace.candidates",
            "workspace.join",
        ] {
            assert!(
                message.contains(operation),
                "refusal must name {operation}: {message}"
            );
        }
        // Issue #4396: a tracking number is not a recovery route. This text
        // cited `(Issue #3684, #4465)`; #3684 closed on 2026-08-27, so an
        // agent that followed the only pointer it was given reached a closed
        // Issue and stopped. Provenance belongs in the code comment above,
        // which no agent has to act on.
        assert!(
            !message.contains("Issue #"),
            "the refusal must not send an agent to a tracking Issue that can close: {message}"
        );
    }

    /// Work is changed by a Session of the project it belongs to, and a
    /// Session's place in it by that Session. The PM and a person may do both.
    #[test]
    fn work_changes_check_the_calling_session() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        write_session_with_project_state_root("session-own", &repo, &repo);
        seed_same_container_duplicate_fixture(&repo, "session-own");
        let elsewhere = temp.path().join("elsewhere");
        write_session_with_project_state_root("session-elsewhere", &elsewhere, &elsewhere);
        let mut env = TestEnv::new(repo.clone());
        let mut run_as = |caller: Option<&str>, command: WorkspaceCommand| {
            let key = gwt_agent::GWT_SESSION_ID_ENV;
            let _caller = match caller {
                Some(session) => gwt_core::test_support::ScopedEnvOverride::set(key, session),
                None => gwt_core::test_support::ScopedEnvOverride::unset(key),
            };
            run(&mut env, command, &mut String::new()).map_err(|error| error.to_string())
        };
        let prune = |dry_run| WorkspaceCommand::WorkPrune {
            dry_run,
            ids: vec!["work-legacy-dup".into()],
            project_root: None,
        };
        let join = || WorkspaceCommand::Join {
            agent_session: "session-own".into(),
            workspace_id: "work-missing".into(),
            current_focus: None,
            title_summary: None,
        };
        let create = || WorkspaceCommand::Create {
            agent_session: "session-missing".into(),
            title_summary: "Another".into(),
            current_focus: None,
            spec: None,
            issue: None,
            split_from: None,
            boundary: None,
        };
        let discarded = || {
            load_workspace_work_items(&repo)
                .unwrap()
                .unwrap()
                .work_items
                .iter()
                .any(|item| item.id == "work-legacy-dup" && item.discarded)
        };

        run_as(Some("session-elsewhere"), prune(true)).expect("a dry run changes nothing");
        let refused = run_as(Some("session-elsewhere"), prune(false)).unwrap_err();
        assert!(refused.contains("belongs to project"), "{refused}");
        assert!(!discarded());
        for command in [join(), create()] {
            let refused = run_as(Some("session-elsewhere"), command).unwrap_err();
            assert!(refused.contains("must exactly match"), "{refused}");
        }
        // Past the check, each stops at what it names.
        for caller in [Some("session-own"), None] {
            let missing = run_as(caller, join()).unwrap_err();
            assert!(missing.contains("workspace not found"), "{missing}");
        }
        let missing = run_as(None, create()).unwrap_err();
        assert!(missing.contains("agent session not found"), "{missing}");

        run_as(Some("session-own"), prune(false)).expect("its own project");
        assert!(discarded());
    }

    /// Issue #4465 AC-3': the accretion shape must be a prune candidate. The
    /// #3684 classifier requires *every* container to be foreign, so a stale
    /// Work that kept its own container escaped it — which is why the measured
    /// `owner_open=170` backlog never shrank.
    #[test]
    fn run_work_prune_detaches_accreted_foreign_container_ref() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-4465");
        std::fs::create_dir_all(&worktree).expect("worktree");
        let canonical_id = seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-live",
            Some("Issue #4465"),
            "codex",
        );
        seed_accreted_foreign_container_work(
            &project_root,
            &worktree,
            "work-work-issue-2359-stale",
            "session-old",
        );

        let mut out = String::new();
        let code = run_work_prune(&project_root, true, &[], &mut out).expect("prune dry-run");
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("detach work-work-issue-2359-stale"),
            "dry-run must propose detaching the accreted ref: {out}"
        );
        assert!(out.contains(&canonical_id), "{out}");
        let unchanged = load_workspace_work_items(&project_root)
            .expect("load work items")
            .expect("work items");
        assert_eq!(
            unchanged
                .work_items
                .iter()
                .find(|item| item.id == "work-work-issue-2359-stale")
                .expect("stale item")
                .execution_containers
                .len(),
            2,
            "dry-run must not mutate"
        );

        let mut out = String::new();
        let code = run_work_prune(&project_root, false, &[], &mut out).expect("prune apply");
        assert_eq!(code, 0, "{out}");
        let items = load_workspace_work_items(&project_root)
            .expect("load work items")
            .expect("work items");
        let stale = items
            .work_items
            .iter()
            .find(|item| item.id == "work-work-issue-2359-stale")
            .expect("stale item");
        assert_eq!(
            stale.execution_containers.len(),
            1,
            "apply must detach exactly the accreted ref: {:?}",
            stale.execution_containers
        );
        assert!(
            stale.is_incomplete() && !stale.discarded,
            "a detach never terminalizes the Work, so an open owner is no obstacle"
        );
    }

    /// Issue #4703 AC-1: distinguish direct operation writes from Host intake.
    #[test]
    fn detached_container_operation_isolation() {
        let _guard = env_guard();
        let mut restored = Vec::new();
        for operation in ["build.start", "build.phase", "workspace.update"] {
            let gwt_home = tempfile::tempdir().expect("gwt home");
            let _home = ScopedHome::set(gwt_home.path());
            let temp = tempfile::tempdir().expect("repo");
            let repo = temp.path().join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            let session_id = "session-operation-isolation";
            write_projectionless_session(session_id, &repo, &repo, 3412);
            let canonical_id =
                seed_exact_workspace_work(&repo, &repo, session_id, Some("Issue #3412"), "codex");
            let mut projection = WorkspaceProjection::default_for_project(&repo);
            projection.id = canonical_id.clone();
            projection.agents.push(assigned_agent_with_window(
                session_id,
                "project::agent-1",
                &repo,
            ));
            projection.agents[0].workspace_id = Some(canonical_id);
            save_workspace_projection(&repo, &projection).unwrap();
            let _session = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                session_id,
            );
            let stale_id = "work-work-issue-2359-stale";
            seed_accreted_foreign_container_work(&repo, &repo, stale_id, "session-old");
            let count = || {
                load_workspace_work_items(&repo)
                    .unwrap()
                    .unwrap()
                    .work_items
                    .iter()
                    .find(|item| item.id == stale_id)
                    .unwrap()
                    .execution_containers
                    .len()
            };
            assert_eq!(count(), 2);
            let mut env = TestEnv::new(repo.clone());
            let mut output = String::new();
            if operation == "build.phase" {
                assert_eq!(
                    super::super::build::run(
                        &mut env,
                        crate::cli::SkillStateAction::Start { spec: 3412 },
                        &mut output,
                    )
                    .unwrap(),
                    0,
                    "{output}"
                );
            }
            assert_eq!(
                run_work_prune(&repo, false, &[stale_id.to_string()], &mut output).unwrap(),
                0,
                "{output}"
            );
            assert_eq!(count(), 1, "{operation}: detach result: {output}");
            let code = match operation {
                "build.start" => super::super::build::run(
                    &mut env,
                    crate::cli::SkillStateAction::Start { spec: 3412 },
                    &mut output,
                ),
                "build.phase" => super::super::build::run(
                    &mut env,
                    crate::cli::SkillStateAction::Phase {
                        spec: 3412,
                        label: "red".to_string(),
                    },
                    &mut output,
                ),
                _ => run(
                    &mut env,
                    WorkspaceCommand::Update {
                        title: None,
                        status: None,
                        status_text: None,
                        summary: None,
                        progress_summary: None,
                        next_action: None,
                        owner: None,
                        agent_session: Some(session_id.to_string()),
                        current_focus: Some("Isolate persistence trigger".to_string()),
                        title_summary: None,
                    },
                    &mut output,
                ),
            }
            .unwrap();
            assert_eq!(code, 0, "{operation}: {output}");
            eprintln!("{operation}: detached=1 after_operation={}", count());
            assert_eq!(
                count(),
                1,
                "{operation}: direct operation must preserve detach"
            );
            let path = gwt_core::paths::gwt_workspace_work_items_path_for_repo_path(&repo);
            let previous = load_workspace_work_items(&repo).unwrap().unwrap();
            let event = &previous
                .work_items
                .iter()
                .find(|item| item.id == stale_id)
                .unwrap()
                .events[0];
            let content = serde_json::to_string(event).unwrap();
            gwt_core::work_events_intake::ingest_work_events_content(&path, &content)
                .expect("Host intake refold");
            eprintln!("{operation}: after_host_intake={}", count());
            if count() != 1 {
                restored.push(operation);
            }
        }
        assert!(
            restored.is_empty(),
            "intake restored detached refs: {restored:?}"
        );
    }

    /// Issue #4465 AC-4'': scoping the prune to one Work id must actually work.
    /// The `ids` filter used to be applied before canonical resolution, so
    /// naming only the stale Work silently produced zero candidates — the
    /// caller then had to run the whole machine (1100+ Works) or nothing.
    #[test]
    fn run_work_prune_ids_scope_resolves_the_canonical_owner_outside_the_scope() {
        let _guard = env_guard();
        let gwt_home = tempfile::tempdir().expect("gwt home");
        let _home = ScopedHome::set(gwt_home.path());
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("issue-4465");
        std::fs::create_dir_all(&worktree).expect("worktree");
        seed_exact_workspace_work(
            &project_root,
            &worktree,
            "session-live",
            Some("Issue #4465"),
            "codex",
        );
        seed_accreted_foreign_container_work(
            &project_root,
            &worktree,
            "work-work-issue-2359-stale",
            "session-old",
        );
        seed_accreted_foreign_container_work(
            &project_root,
            &worktree,
            "work-work-issue-4029-stale",
            "session-older",
        );

        let mut out = String::new();
        let code = run_work_prune(
            &project_root,
            false,
            &["work-work-issue-2359-stale".to_string()],
            &mut out,
        )
        .expect("scoped prune");
        assert_eq!(code, 0, "{out}");

        let items = load_workspace_work_items(&project_root)
            .expect("load work items")
            .expect("work items");
        assert_eq!(
            items
                .work_items
                .iter()
                .find(|item| item.id == "work-work-issue-2359-stale")
                .expect("scoped item")
                .execution_containers
                .len(),
            1,
            "the named Work is repaired"
        );
        assert_eq!(
            items
                .work_items
                .iter()
                .find(|item| item.id == "work-work-issue-4029-stale")
                .expect("out-of-scope item")
                .execution_containers
                .len(),
            2,
            "a Work outside the scope must be untouched"
        );
    }
}
