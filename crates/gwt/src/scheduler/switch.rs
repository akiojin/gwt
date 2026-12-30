//! Durable, fail-closed safe-switch intentions; execution belongs to the Host.
use super::*;
use gwt_core::timestamp::UtcTimestamp;

/// Verifying, committing and pushing takes the source minutes; a turn that
/// ended without the acknowledgement by then has none to give.
const CHECKPOINT_ANSWER_LIMIT: time::Duration = time::Duration::minutes(15);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSwitchDisposition {
    #[default]
    SwitchToTarget,
    SaveAndReturn,
}

impl AgentSwitchDisposition {
    fn is_switch_to_target(&self) -> bool {
        *self == Self::SwitchToTarget
    }

    pub(crate) fn permits_target(self, target: Option<u64>) -> bool {
        match self {
            Self::SwitchToTarget => target.is_some_and(|number| number > 0),
            Self::SaveAndReturn => target.is_none(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSwitchRequest {
    pub operation_id: String,
    pub member_id: String,
    pub expected_roster_revision: u64,
    #[serde(
        default,
        skip_serializing_if = "AgentSwitchDisposition::is_switch_to_target"
    )]
    pub disposition: AgentSwitchDisposition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_issue_number: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentSwitchAction {
    Read {
        #[serde(default)]
        request_id: Option<String>,
    },
    Request {
        operation_id: String,
        member_id: String,
        expected_roster_revision: u64,
        #[serde(
            default,
            skip_serializing_if = "AgentSwitchDisposition::is_switch_to_target"
        )]
        disposition: AgentSwitchDisposition,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_issue_number: Option<u64>,
    },
    Cancel {
        operation_id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSwitchStage {
    Requested,
    Checkpointing,
    CheckpointVerified,
    StoppingCurrent,
    LaunchingNext,
    Returned,
    Resuming,
    Completed,
    Cancelled,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSwitchSource {
    pub assignment: crate::agent_names::AgentMemberAssignment,
    pub window_id: String,
    pub claim_id: String,
    pub confirmation: SchedulerLaunchConfirmation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSwitchCheckpoint {
    pub verified_head: String,
    pub work_id: String,
    pub board_entry_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSwitchResumeCondition {
    pub blocker_numbers: Vec<u64>,
    pub reason: String,
    pub next_action: String,
}

/// Issue #9165: a save that a stop asked for. Nothing blocks the Issue, so
/// nothing has to resume it: the seat ends once its work is saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSwitchStop {
    pub reason: String,
    /// The Project stop this belongs to; none when one seat was asked to stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_deadline_ms: Option<i64>,
    /// Who asked for it; none on a request of the Project stop itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<TaskStopActor>,
    #[serde(default, skip_serializing_if = "TaskStopNext::is_hold")]
    pub next: TaskStopNext,
    /// gwt asked because the conversation is nearly full
    /// (agent-seat-and-conversation FR-005): the task goes on at once, in a
    /// new conversation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub renews: bool,
}

impl AgentSwitchStop {
    pub(crate) fn for_a_full_conversation() -> Self {
        Self {
            reason: "The conversation is nearly full".into(),
            project_deadline_ms: None,
            by: None,
            next: TaskStopNext::QueueFront,
            renews: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSwitchIntent {
    pub request: AgentSwitchRequest,
    pub source: AgentSwitchSource,
    pub stage: AgentSwitchStage,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_stop: Option<SchedulerRuntimeStopRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<AgentSwitchCheckpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_condition: Option<AgentSwitchResumeCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<AgentSwitchStop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_delivery_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runtime_exit_confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_input_revision: Option<u64>,
    /// When the source was asked to save; a switch waits for its answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_requested_at: Option<UtcTimestamp>,
}

/// User-facing state intentionally omits the execution proof and filesystem identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSwitchView {
    pub operation_id: String,
    pub member_id: String,
    pub source_issue_number: u64,
    pub source_session_id: String,
    #[serde(
        default,
        skip_serializing_if = "AgentSwitchDisposition::is_switch_to_target"
    )]
    pub disposition: AgentSwitchDisposition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_issue_number: Option<u64>,
    pub stage: AgentSwitchStage,
    pub created_at: String,
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_work_id: Option<String>,
    /// The commit that holds the saved work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_head: Option<String>,
    #[serde(default)]
    pub can_resume_saved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSwitchSnapshot {
    pub project_key: String,
    pub intents: Vec<AgentSwitchView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// One Project stop asks one Session once, whichever process looks at it.
fn project_stop_operation(deadline_ms: i64, session_id: &str) -> String {
    operation_named(&format!("project-stop:{deadline_ms}:{session_id}"))
}

/// One conversation is asked once.
fn renewal_operation(session_id: &str) -> String {
    operation_named(&format!("conversation-renewal:{session_id}"))
}

fn operation_named(name: &str) -> String {
    use sha2::{Digest as _, Sha256};
    let digest = Sha256::digest(name);
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes)
        .into_uuid()
        .to_string()
}

impl AgentSwitchIntent {
    /// The source was asked to save long enough ago. The caller also has to see
    /// it idle: a turn still at work may yet answer.
    pub fn checkpoint_is_overdue(&self, now: UtcTimestamp) -> bool {
        self.stage == AgentSwitchStage::Checkpointing
            && self
                .checkpoint_requested_at
                .or_else(|| self.created_at.parse().ok())
                .is_some_and(|asked| now - asked >= CHECKPOINT_ANSWER_LIMIT)
    }

    /// The seat ended its turn to hear the request to save, and something in its
    /// worktree has kept gwt from typing it since `idle_since`. A helper of the
    /// agent itself may run as long as the seat does.
    pub(crate) fn save_request_came_too_late(
        &self,
        idle_since: UtcTimestamp,
        now: UtcTimestamp,
    ) -> bool {
        let asked = self.created_at.parse().unwrap_or(idle_since);
        self.stage == AgentSwitchStage::Requested
            && self.stop.is_some()
            && now - idle_since.max(asked) >= CHECKPOINT_ANSWER_LIMIT
    }

    pub(crate) fn accepts_runtime_exit_receipt(&self) -> bool {
        self.stage == AgentSwitchStage::StoppingCurrent
            || (self.stage == AgentSwitchStage::Unknown
                && self.request.disposition == AgentSwitchDisposition::SwitchToTarget)
    }

    pub(crate) fn has_admission_pin(&self) -> bool {
        matches!(
            self.stage,
            AgentSwitchStage::StoppingCurrent
                | AgentSwitchStage::LaunchingNext
                | AgentSwitchStage::Resuming
                | AgentSwitchStage::Unknown
        )
    }

    pub(super) fn admission_exclusion(
        &self,
        number: Option<u64>,
        member: Option<&str>,
        source_resume: bool,
    ) -> Option<String> {
        let selected_member = member == Some(self.request.member_id.as_str());
        let source = number.is_some() && number == self.source.assignment.issue_number;
        let target = number.is_some() && number == self.request.target_issue_number;
        if !self.has_admission_pin() || (!source && !target && !selected_member) {
            return None;
        }
        let allowed = selected_member
            && source != target
            && ((source && source_resume)
                || (target
                    && self.stage == AgentSwitchStage::LaunchingNext
                    && self.runtime_exit_confirmed));
        (!allowed).then(|| format!("agent_switch_pending: member {} is pinned by switch {}; wait for the selected target or explicitly resume its saved source work", self.request.member_id, self.request.operation_id))
    }
}

impl SchedulerState {
    /// Plan against existing candidate observations without publishing source absence.
    /// Normal claim and materialization gates run again after physical exit.
    pub fn agent_switch_target_exclusions(&self, intent: &AgentSwitchIntent) -> Vec<String> {
        let Some(target) = intent.request.target_issue_number else {
            return vec!["Switch has no target Issue".into()];
        };
        let mut proposed = self.clone();
        if let Some(member) = proposed.agent_roster.as_mut().and_then(|roster| {
            roster
                .members
                .iter_mut()
                .find(|member| member.agent_member_id == intent.request.member_id)
        }) {
            if member
                .assignment
                .as_ref()
                .is_some_and(|current| current.is_same_reservation(&intent.source.assignment))
            {
                member.assignment = None;
            }
        }
        if proposed
            .agent_switch_intents
            .get(&intent.request.operation_id)
            .is_some_and(|saved| saved.request == intent.request && saved.source == intent.source)
        {
            proposed
                .agent_switch_intents
                .remove(&intent.request.operation_id);
        }
        let mut reasons = proposed.claim_candidate_exclusions(target);
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        if proposed.issue_is_closed(target)
            || proposed
                .inbox_item(target)
                .is_some_and(|item| item.issue.state != SchedulerIssueState::Open)
        {
            reasons.push("target_closed: wait for a canonical Reopened revision".into());
        }
        if !proposed.has_launch_profile() {
            reasons.push("launch_profile_missing: configure an Issues launch profile".into());
        }
        if proposed.launch_auth_required {
            reasons.push("github_auth_required: restore Issues authentication".into());
        }
        if let Some(hold) = proposed.launch_admission_hold_at(&now) {
            reasons.push(format!("launch_admission_held: {hold:?}"));
        }
        if !proposed.retry_ready_for_saved_profile(target, &now) {
            reasons.push("target_retry_held: wait for the normal launch policy".into());
        }
        if let Some(record) = proposed.permission_readiness_block_for_launch(target, &now) {
            reasons.push(format!("permission_readiness: {}", record.reason));
        }
        // The Host rechecks the exact source runtime before stopping it.
        let occupied_after_source_exit = self.occupied_slot_count().saturating_sub(1);
        if self.effective_max_active_agents() <= occupied_after_source_exit {
            reasons.push("target_capacity_held: no normal launch slot after source exit".into());
        }
        if !self.config.enabled {
            reasons.push("issue_monitor_disabled: enable Issues before switching".into());
        }
        reasons
    }
}

/// The Host UI retains the target-switch controls. Targetless writes belong
/// to the registered PM CLI and cannot be requested through the canvas.
pub fn mutate_project_agent_switch(
    root: &Path,
    sessions_dir: &Path,
    action: AgentSwitchAction,
) -> Result<AgentSwitchSnapshot, String> {
    mutate_project_agent_switch_inner(root, sessions_dir, action, false)
}

/// The CLI authenticates the registered PM before calling this entry point.
pub(crate) fn mutate_project_agent_switch_as_pm(
    root: &Path,
    sessions_dir: &Path,
    action: AgentSwitchAction,
) -> Result<AgentSwitchSnapshot, String> {
    mutate_project_agent_switch_inner(root, sessions_dir, action, true)
}

fn mutate_project_agent_switch_inner(
    root: &Path,
    sessions_dir: &Path,
    action: AgentSwitchAction,
    pm_authorized: bool,
) -> Result<AgentSwitchSnapshot, String> {
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let project = gwt_core::paths::project_scope_hash(root).to_string();
    if let AgentSwitchAction::Read { request_id } = &action {
        return load_scheduler_prefs(&path)
            .map(|prefs| {
                let mut snapshot = prefs.agent_switch_snapshot(&project);
                snapshot.request_id = request_id.clone();
                snapshot
            })
            .map_err(|error| error.to_string());
    }
    let host = crate::process::current_hostname();
    let request = match &action {
        AgentSwitchAction::Request {
            operation_id,
            member_id,
            expected_roster_revision,
            disposition,
            target_issue_number,
        } => Some(AgentSwitchRequest {
            operation_id: operation_id.clone(),
            member_id: member_id.clone(),
            expected_roster_revision: *expected_roster_revision,
            disposition: *disposition,
            target_issue_number: *target_issue_number,
        }),
        _ => None,
    };
    let operation = match &action {
        AgentSwitchAction::Request { operation_id, .. }
        | AgentSwitchAction::Cancel { operation_id } => operation_id,
        AgentSwitchAction::Read { .. } => unreachable!("read returned before mutation"),
    };
    if !pm_authorized
        && request
            .as_ref()
            .is_some_and(|request| request.disposition == AgentSwitchDisposition::SaveAndReturn)
    {
        return Err("Save-and-return requires the registered project PM".into());
    }
    let prepared = if let Some(request) = &request {
        let mut observed = load_scheduler_prefs(&path).map_err(|error| error.to_string())?;
        let existing = observed.agent_switch_intents.contains_key(operation);
        let return_observations =
            if !existing && request.disposition == AgentSwitchDisposition::SaveAndReturn {
                let source = observed.resolve_agent_switch_source(&request.member_id, &host)?;
                Some(refresh_agent_switch_return_dependencies(root, &source)?)
            } else {
                None
            };
        let preview = observed.request_agent_switch(
            request.clone(),
            &host,
            return_observations
                .as_ref()
                .map(|observations| (root, observations)),
        )?;
        if existing {
            // Retries are about the original operation, never a new Session incarnation.
            None
        } else {
            let (stop, source_agent_id) =
                capture_switch_source(root, sessions_dir, &path, &preview)?;
            Some((preview, stop, source_agent_id, return_observations))
        }
    } else {
        None
    };
    let (saved, _) = crate::try_mutate_scheduler_prefs(&path, |prefs| {
        if let Some(request) = request {
            let existing = prefs.agent_switch_intents.contains_key(operation);
            let accepted = prefs
                .request_agent_switch(
                    request,
                    &host,
                    prepared.as_ref().and_then(|(_, _, _, observations)| {
                        observations
                            .as_ref()
                            .map(|observations| (root, observations))
                    }),
                )
                .map_err(io::Error::other)?;
            if !existing {
                let (preview, stop, source_agent_id, _) = prepared
                    .as_ref()
                    .ok_or_else(|| io::Error::other("Switch operation changed before commit"))?;
                if accepted.source != preview.source || !stop_matches_source(&accepted.source, stop)
                {
                    return Err(io::Error::other(
                        "Source assignment changed before switch commit",
                    ));
                }
                let intent = prefs
                    .agent_switch_intents
                    .get_mut(operation)
                    .expect("request inserted operation");
                intent.runtime_stop = Some(stop.clone());
                if intent.request.disposition == AgentSwitchDisposition::SaveAndReturn {
                    intent.source_agent_id = Some(source_agent_id.clone());
                }
            }
        } else {
            if !pm_authorized
                && prefs
                    .agent_switch_intents
                    .get(operation)
                    .is_some_and(|intent| {
                        intent.request.disposition == AgentSwitchDisposition::SaveAndReturn
                    })
            {
                return Err(io::Error::other(
                    "Save-and-return cancellation requires the registered project PM",
                ));
            }
            let interrupted = prefs
                .agent_switch_intents
                .get(operation)
                .is_some_and(|intent| intent.stage == AgentSwitchStage::Unknown);
            if interrupted {
                prefs.cancel_interrupted_agent_switch(operation, &host, switch_runtime_ended)
            } else {
                prefs.cancel_agent_switch(operation)
            }
            .map_err(io::Error::other)?;
        }
        Ok(())
    })
    .map_err(|error| error.to_string())?;
    let readback = load_scheduler_prefs(&path).map_err(|error| error.to_string())?;
    if saved.agent_switch_intents.get(operation) != readback.agent_switch_intents.get(operation) {
        return Err("Switch operation changed during readback; read its status before retrying (the request may already be saved)".into());
    }
    Ok(readback.agent_switch_snapshot(&project))
}

/// The exact runtime behind the saved assignment, and the agent it runs.
fn capture_switch_source(
    root: &Path,
    sessions_dir: &Path,
    path: &Path,
    preview: &AgentSwitchIntent,
) -> Result<(SchedulerRuntimeStopRequest, String), String> {
    let session_id = preview
        .source
        .assignment
        .session_id
        .as_deref()
        .ok_or("Source Session is unavailable")?;
    let session = gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml")))
        .map_err(|error| error.to_string())?;
    let session_root = session
        .project_state_root
        .as_deref()
        .unwrap_or(&session.worktree_path);
    if session.id != session_id
        || crate::scheduler_prefs_path_for_repo_path(session_root) != path
        || crate::pm_registry::pane_is_pm(root, Some(&session.worktree_path), Some(&session.id))
    {
        return Err("Source must be an implementation Session in this project".into());
    }
    let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)?
        .ok_or("Source execution identity is unavailable")?;
    let stop = crate::monitor_duplicate_runtime::capture_stop_request(
        root,
        preview
            .source
            .assignment
            .issue_number
            .ok_or("Source Issue is unavailable")?,
        &preview.source.window_id,
        Some(session_id),
        &preview.created_at,
    )
    .map_err(|error| error.to_string())?
    .ok_or("Exact source runtime is unavailable; keep the current Session")?;
    if stop.execution_identity != identity || !stop_matches_source(&preview.source, &stop) {
        return Err("Source runtime changed before switch request".into());
    }
    // The key of another company is a tool of its own (tools-and-accounts FR-042).
    let tool = crate::execution_environments::companies::tool_of_session(&session);
    Ok((stop, tool))
}

/// Issue #9165: ask the seat of one Issue to save its work and end. Answers the
/// operation that carries the request, also when the seat was asked before.
///
/// Only the intention is written here. The Host types it once into an idle
/// seat, and ends the seat only after its saved checkpoint was verified.
pub(crate) fn request_save_before_stop(
    root: &Path,
    sessions_dir: &Path,
    issue_number: u64,
    stop: AgentSwitchStop,
) -> Result<String, String> {
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let host = crate::process::current_hostname();
    let observed = load_scheduler_prefs(&path).map_err(|error| error.to_string())?;
    let preview = match observed
        .clone()
        .request_agent_stop(issue_number, &stop, &host)?
    {
        AgentStopRequest::Asked(operation) => return Ok(operation),
        AgentStopRequest::New(preview) => preview,
    };
    let (proof, source_agent_id) = capture_switch_source(root, sessions_dir, &path, &preview)?;
    let (_, operation) = crate::try_mutate_scheduler_prefs(&path, |prefs| {
        let accepted = match prefs
            .request_agent_stop(issue_number, &stop, &host)
            .map_err(io::Error::other)?
        {
            AgentStopRequest::Asked(operation) => return Ok(operation),
            AgentStopRequest::New(accepted) => accepted,
        };
        if accepted.source != preview.source {
            return Err(io::Error::other(
                "The seat changed before the save request; nothing was asked",
            ));
        }
        let operation = accepted.request.operation_id.clone();
        let intent = prefs
            .agent_switch_intents
            .get_mut(&operation)
            .expect("request inserted operation");
        intent.runtime_stop = Some(proof.clone());
        intent.source_agent_id = Some(source_agent_id.clone());
        Ok(operation)
    })
    .map_err(|error| error.to_string())?;
    Ok(operation)
}

enum AgentStopRequest {
    /// The seat was asked before; nothing is asked again.
    Asked(String),
    New(Box<AgentSwitchIntent>),
}

/// Whether the gwt that ran the switch and the Session it was stopping are both
/// provably gone. A process that took the same number later does not count.
fn switch_runtime_ended(stop: &SchedulerRuntimeStopRequest) -> bool {
    let host_ended = crate::process::host_process_liveness(stop.host_pid) == Some(false)
        || crate::process::host_process_start_time(stop.host_pid)
            .is_some_and(|started| started != stop.host_started_at);
    host_ended
        && !crate::process::exact_pty_process_tree_is_alive(stop.child_pid, stop.child_started_at)
}

fn stop_matches_source(source: &AgentSwitchSource, stop: &SchedulerRuntimeStopRequest) -> bool {
    let assignment = &source.assignment;
    assignment.issue_number == Some(stop.issue_number)
        && assignment.session_id.as_deref() == Some(&stop.session_id)
        && source.window_id == stop.window_id
        && assignment.host_pid == stop.host_pid
        && assignment.host_started_at == Some(stop.host_started_at)
        && stop.execution_identity.session_id == stop.session_id
        && stop.execution_identity.execution_binding.session_id == stop.session_id
        && stop.execution_identity.linked_issue_number == Some(stop.issue_number)
        && stop.runtime_incarnation > 0
        && stop.child_pid > 0
        && stop.child_started_at > 0
}

pub(crate) fn refresh_agent_switch_return_dependencies(
    root: &Path,
    source: &AgentSwitchSource,
) -> Result<BTreeMap<u64, SchedulerDependencyObservation>, String> {
    let owner = source
        .assignment
        .issue_number
        .ok_or("Source Issue is unavailable")?;
    let cache_root = crate::issue_cache::issue_cache_root_for_repo_path(root)
        .ok_or("Source Issue repository is unavailable")?;
    let issues = crate::scheduler_worker::load_cached_scheduler_dependency_candidates(
        &cache_root,
        owner,
        |number| {
            crate::issue_cache::refresh_issue_cache_entry_from_remote(
                root,
                &cache_root,
                IssueNumber(number),
            )
        },
    )?;
    let (account, repo) = crate::scheduler_worker::github_remote_owner_and_repo(root)
        .map_err(|error| error.to_string())?;
    issues
        .iter()
        .map(|issue| {
            let completed = if issue.number == owner {
                None
            } else {
                Some(
                    crate::scheduler_worker::try_issue_completed_by_merged_pr(
                        &account, &repo, issue,
                    )
                    .map_err(|error| error.to_string())?,
                )
            };
            Ok((
                issue.number,
                SchedulerDependencyObservation::new(issue, completed),
            ))
        })
        .collect()
}

impl SchedulerPrefs {
    fn resolve_agent_switch_source(
        &self,
        member_id: &str,
        host: &str,
    ) -> Result<AgentSwitchSource, String> {
        let unavailable = || {
            "Current member assignment or launch identity is unavailable or ambiguous".to_string()
        };
        let roster = self.agent_roster.as_ref().ok_or_else(unavailable)?;
        roster.validate()?;
        let member = roster
            .members
            .iter()
            .find(|member| member.agent_member_id == member_id && member.implementation_eligible())
            .ok_or_else(unavailable)?;
        let assignment = member.assignment.as_ref().ok_or_else(unavailable)?;
        let session = assignment
            .session_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or_else(unavailable)?;
        let issue = assignment
            .issue_number
            .filter(|number| *number > 0)
            .ok_or_else(unavailable)?;
        if host.is_empty()
            || assignment
                .project_key
                .as_deref()
                .is_some_and(|key| self.agent_registry_project_key.as_deref() != Some(key))
            || assignment.host_id != host
            || assignment.host_pid == 0
            || assignment.host_started_at.is_none()
            || assignment.reservation_id.is_empty()
            || assignment
                .delivery_id
                .as_ref()
                .is_none_or(|id| id.is_empty())
            || roster
                .members
                .iter()
                .filter(|member| {
                    member.assignment.as_ref().is_some_and(|other| {
                        other.session_id.as_deref() == Some(session)
                            || (other.issue_number == Some(issue)
                                && other.project_key.as_deref().is_none_or(|key| {
                                    self.agent_registry_project_key.as_deref() == Some(key)
                                }))
                    })
                })
                .count()
                != 1
        {
            return Err(unavailable());
        }
        let launches: Vec<_> = self
            .launched_issues
            .iter()
            .filter(|launch| launch.issue_number == issue)
            .collect();
        let [launch] = launches.as_slice() else {
            return Err(unavailable());
        };
        let claim_id = self
            .launched_claims
            .get(&issue)
            .filter(|id| !id.is_empty())
            .ok_or_else(unavailable)?;
        let confirmation = self
            .launch_confirmations
            .get(&issue)
            .ok_or_else(unavailable)?;
        if launch.window_id.is_empty()
            || self.launch_bindings.get(&launch.window_id) != Some(&issue)
            || self
                .launch_bindings
                .values()
                .filter(|number| **number == issue)
                .count()
                != 1
            || confirmation.window_id != launch.window_id
            || confirmation.claim_id.as_ref() != Some(claim_id)
            || confirmation.delivery_id != assignment.delivery_id
        {
            return Err(unavailable());
        }
        Ok(AgentSwitchSource {
            assignment: assignment.clone(),
            window_id: launch.window_id.clone(),
            claim_id: claim_id.clone(),
            confirmation: confirmation.clone(),
        })
    }

    /// Call under the preferences writer lock. Only an intention is persisted.
    pub fn request_agent_switch(
        &mut self,
        request: AgentSwitchRequest,
        host: &str,
        return_observations: Option<(&Path, &BTreeMap<u64, SchedulerDependencyObservation>)>,
    ) -> Result<AgentSwitchIntent, String> {
        if !request
            .disposition
            .permits_target(request.target_issue_number)
        {
            return Err("Invalid switch disposition and target Issue combination".into());
        }
        if !uuid::Uuid::parse_str(&request.operation_id)
            .is_ok_and(|id| id.hyphenated().to_string() == request.operation_id)
        {
            return Err("operation_id must be a canonical lowercase hyphenated UUID".into());
        }
        if let Some(existing) = self.agent_switch_intents.get(&request.operation_id) {
            return if existing.request == request {
                Ok(existing.clone())
            } else {
                Err("operation_id already names a different switch request".into())
            };
        }
        if self.agent_switch_intents.values().any(|intent| {
            intent.request.member_id == request.member_id
                && !matches!(
                    intent.stage,
                    AgentSwitchStage::Completed
                        | AgentSwitchStage::Cancelled
                        | AgentSwitchStage::Failed
                )
        }) {
            return Err("This member already has an unresolved switch request".into());
        }
        if self
            .agent_roster
            .as_ref()
            .is_none_or(|roster| roster.revision != request.expected_roster_revision)
        {
            return Err("Agent roster changed; read the current schedule before retrying".into());
        }
        let source = self.resolve_agent_switch_source(&request.member_id, host)?;
        let intent = AgentSwitchIntent {
            request,
            source,
            stage: AgentSwitchStage::Requested,
            created_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            reason: None,
            runtime_stop: None,
            checkpoint: None,
            resume_condition: None,
            stop: None,
            resume_delivery_id: None,
            source_agent_id: None,
            runtime_exit_confirmed: false,
            source_input_revision: None,
            checkpoint_requested_at: None,
        };
        match intent.request.disposition {
            AgentSwitchDisposition::SwitchToTarget => {
                if !self.agent_switch_target_available(&intent, host) {
                    return Err("Switch target is no longer queued and reserved to this member, or is already in flight".into());
                }
            }
            AgentSwitchDisposition::SaveAndReturn => {
                let (root, observations) = return_observations
                    .ok_or("Save-and-return requires current dependency observations")?;
                self.validate_agent_switch_return_condition(
                    root,
                    &intent,
                    None,
                    Some(observations),
                )?
            }
        }
        self.agent_switch_intents
            .insert(intent.request.operation_id.clone(), intent.clone());
        Ok(intent)
    }

    /// The seats of this Project stop on `host` that were not asked to save yet,
    /// or only those that one gwt process runs.
    pub fn seats_to_ask_before_stop(&self, host: &str, host_pid: Option<u32>) -> Vec<u64> {
        let Some(deadline) = self.stop_deadline_ms.filter(|_| !self.enabled) else {
            return Vec::new();
        };
        self.agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter_map(|member| member.assignment.as_ref())
            .filter(|assignment| {
                assignment.host_id == host && host_pid.is_none_or(|pid| assignment.host_pid == pid)
            })
            .filter_map(|assignment| {
                let number = assignment.issue_number?;
                let session = assignment.session_id.as_deref()?;
                (self
                    .launched_issues
                    .iter()
                    .any(|launched| launched.issue_number == number)
                    && !self
                        .agent_switch_intents
                        .contains_key(&project_stop_operation(deadline, session)))
                .then_some(number)
            })
            .collect()
    }

    /// Call under the preferences writer lock. Only an intention is written.
    fn request_agent_stop(
        &mut self,
        issue_number: u64,
        stop: &AgentSwitchStop,
        host: &str,
    ) -> Result<AgentStopRequest, String> {
        if !self.agent_stop_is_wanted(stop) {
            return Err("The Project is not stopping any more".into());
        }
        let roster = self
            .agent_roster
            .as_ref()
            .ok_or("No agent is launched for this Issue")?;
        let member = roster
            .members
            .iter()
            .find(|member| {
                member.assignment.as_ref().is_some_and(|assignment| {
                    assignment.issue_number == Some(issue_number)
                        && assignment.project_key.as_deref().is_none_or(|key| {
                            self.agent_registry_project_key.as_deref() == Some(key)
                        })
                })
            })
            .ok_or("No agent is launched for this Issue")?;
        let source = self.resolve_agent_switch_source(&member.agent_member_id, host)?;
        let session = source.assignment.session_id.as_deref().unwrap_or_default();
        let operation_id = match stop.project_deadline_ms {
            Some(deadline) => project_stop_operation(deadline, session),
            None if stop.renews => renewal_operation(session),
            None => uuid::Uuid::new_v4().to_string(),
        };
        if self.agent_switch_intents.contains_key(&operation_id) {
            return Ok(AgentStopRequest::Asked(operation_id));
        }
        if let Some(pending) = self.agent_switch_intents.values().find(|intent| {
            intent.request.member_id == member.agent_member_id
                && !matches!(
                    intent.stage,
                    AgentSwitchStage::Completed
                        | AgentSwitchStage::Cancelled
                        | AgentSwitchStage::Failed
                )
        }) {
            return if pending.stop.is_some() && pending.source == source {
                let operation = pending.request.operation_id.clone();
                // Whoever stops the task decides what becomes of it, also when
                // gwt was about to go on with it in a new conversation.
                let pending = self
                    .agent_switch_intents
                    .get_mut(&operation)
                    .expect("found above");
                if pending.stop.as_ref().is_some_and(|pending| pending.renews)
                    && !stop.renews
                    && matches!(
                        pending.stage,
                        AgentSwitchStage::Requested
                            | AgentSwitchStage::Checkpointing
                            | AgentSwitchStage::CheckpointVerified
                    )
                {
                    pending.stop = Some(stop.clone());
                }
                Ok(AgentStopRequest::Asked(operation))
            } else {
                Err("This member already has an unresolved switch request".into())
            };
        }
        let intent = AgentSwitchIntent {
            request: AgentSwitchRequest {
                operation_id: operation_id.clone(),
                member_id: member.agent_member_id.clone(),
                expected_roster_revision: roster.revision,
                disposition: AgentSwitchDisposition::SaveAndReturn,
                target_issue_number: None,
            },
            source,
            stage: AgentSwitchStage::Requested,
            created_at: UtcTimestamp::now().to_rfc3339(),
            reason: None,
            runtime_stop: None,
            checkpoint: None,
            resume_condition: None,
            stop: Some(stop.clone()),
            resume_delivery_id: None,
            source_agent_id: None,
            runtime_exit_confirmed: false,
            source_input_revision: None,
            checkpoint_requested_at: None,
        };
        self.agent_switch_intents
            .insert(operation_id, intent.clone());
        Ok(AgentStopRequest::New(Box::new(intent)))
    }

    /// The Issue whose work goes on in a new conversation when the one of
    /// `session_id` gets full: this Project runs it by itself, no answer waits
    /// to be told to this very conversation, and it was not asked before.
    pub(crate) fn renewable_issue(&self, session_id: &str) -> Option<u64> {
        if !self.enabled || !self.autonomous_mode {
            return None;
        }
        let number = self
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter_map(|member| member.assignment.as_ref())
            .find(|assignment| assignment.session_id.as_deref() == Some(session_id))?
            .issue_number?;
        (self
            .launched_issues
            .iter()
            .any(|launched| launched.issue_number == number)
            && !self
                .autonomous_handoffs
                .iter()
                .any(|handoff| handoff.issue_number == number && handoff.delivered_at.is_none())
            && !self
                .agent_switch_intents
                .contains_key(&renewal_operation(session_id)))
        .then_some(number)
    }

    /// The request to `session_id` to save its work and end that is told as soon
    /// as its turn ends.
    pub(crate) fn save_request_waiting_for(&self, session_id: &str) -> Option<&AgentSwitchIntent> {
        self.agent_switch_intents.values().find(|intent| {
            intent.stage == AgentSwitchStage::Requested
                && intent.source.assignment.session_id.as_deref() == Some(session_id)
                && intent
                    .stop
                    .as_ref()
                    .is_some_and(|stop| self.agent_stop_is_wanted(stop))
        })
    }

    /// Whether a seat was asked for something it has not been told yet.
    pub(crate) fn waits_to_ask_a_seat(&self) -> bool {
        self.agent_switch_intents
            .values()
            .any(|intent| intent.stage == AgentSwitchStage::Requested)
    }

    /// Whether the work of `session_id` goes on in a new conversation because
    /// its own was full.
    pub fn conversation_was_renewed(&self, session_id: &str) -> bool {
        self.agent_switch_intents.values().any(|intent| {
            intent.stage == AgentSwitchStage::Completed
                && intent.stop.as_ref().is_some_and(|stop| stop.renews)
                && intent.source.assignment.session_id.as_deref() == Some(session_id)
        })
    }

    /// A Project that was started again takes its own request back.
    fn agent_stop_is_wanted(&self, stop: &AgentSwitchStop) -> bool {
        stop.project_deadline_ms
            .is_none_or(|deadline| !self.enabled && self.stop_deadline_ms == Some(deadline))
    }

    pub fn agent_switch_source_unchanged(&self, intent: &AgentSwitchIntent, host: &str) -> bool {
        self.resolve_agent_switch_source(&intent.request.member_id, host)
            .ok()
            .as_ref()
            == Some(&intent.source)
    }

    pub fn agent_switch_target_available(&self, intent: &AgentSwitchIntent, host: &str) -> bool {
        let Some(target) = intent.request.target_issue_number else {
            return false;
        };
        target > 0 && intent.source.assignment.issue_number != Some(target)
            && self.agent_roster.as_ref().is_some_and(|roster| roster.members.iter().any(|member| member.agent_member_id == intent.request.member_id && member.implementation_eligible() && member.assignment.as_ref().is_some_and(|assignment| assignment.host_id == host && assignment.project_key.as_deref().is_none_or(|key| self.agent_registry_project_key.as_deref() == Some(key)))))
            && self.agent_issue_schedule.validate().is_ok()
            && match self.agent_issue_schedule.reservations.iter().find(|reservation| reservation.issue_number == target) {
                Some(reservation) => reservation.host_id == host && reservation.agent_member_id == intent.request.member_id,
                None => self.queued_issue_is_decided(host, target),
            }
            && self.terminal_queues.get(host).is_some_and(|queue| queue.entries.iter().filter(|entry| entry.number == target).count() == 1)
            && !self.pending_effects.iter().any(|effect| matches!(effect.payload, SchedulerEffectPayload::AcquireClaim { issue_number, .. } if issue_number == target))
            && !self.launching_issues.iter().any(|entry| entry.issue_number == target)
            && !self.pending_launch_deliveries.iter().any(|entry| entry.issue_number == target)
            && !self.launched_issues.iter().any(|entry| entry.issue_number == target)
            && !self.launch_bindings.values().any(|number| *number == target)
            && !self.agent_roster.iter().flat_map(|roster| &roster.members).any(|member| member.assignment.as_ref().is_some_and(|assignment| assignment.issue_number == Some(target) && assignment.project_key.as_deref().is_none_or(|key| self.agent_registry_project_key.as_deref() == Some(key))))
    }

    pub fn agent_switch_destination_available(
        &self,
        root: &Path,
        intent: &AgentSwitchIntent,
        host: &str,
    ) -> bool {
        if !intent
            .request
            .disposition
            .permits_target(intent.request.target_issue_number)
        {
            return false;
        }
        match intent.request.disposition {
            AgentSwitchDisposition::SwitchToTarget => {
                self.agent_switch_target_available(intent, host)
            }
            AgentSwitchDisposition::SaveAndReturn if intent.stop.is_some() => intent
                .stop
                .as_ref()
                .is_some_and(|stop| self.agent_stop_is_wanted(stop)),
            AgentSwitchDisposition::SaveAndReturn => self
                .validate_agent_switch_return_condition(
                    root,
                    intent,
                    intent.resume_condition.as_ref(),
                    None,
                )
                .is_ok(),
        }
    }

    fn validate_agent_switch_return_condition(
        &self,
        root: &Path,
        intent: &AgentSwitchIntent,
        proposed: Option<&AgentSwitchResumeCondition>,
        observations: Option<&BTreeMap<u64, SchedulerDependencyObservation>>,
    ) -> Result<(), String> {
        use gwt_github::issue_auto_claim::{
            claim_is_active, claim_is_queued, extract_claim_comments,
        };

        let owner = intent
            .source
            .assignment
            .issue_number
            .ok_or("Source Issue is unavailable")?;
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_path(root)
            .ok_or("Source Issue repository is unavailable")?;
        let cache = gwt_github::Cache::new(cache_root.clone());
        let initial = cache
            .load_entry(IssueNumber(owner))
            .ok_or("Source Issue is not observed")?;
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        let claim_owner = crate::process::current_claim_owner();
        if !self.enabled
            || initial.snapshot.state != gwt_github::IssueState::Open
            || initial
                .snapshot
                .labels
                .iter()
                .any(|label| label.eq_ignore_ascii_case("hold"))
            || self
                .failed_issues
                .iter()
                .any(|failed| failed.issue_number == owner)
            || self
                .open_pr_observations
                .get(&owner)
                .is_some_and(|observation| observation.hold.is_some())
            || self
                .agent_issue_schedule
                .reservations
                .iter()
                .any(|reservation| {
                    reservation.issue_number == owner
                        && reservation.reason == AgentScheduleReason::AssignedByYou
                        && (reservation.host_id != intent.source.assignment.host_id
                            || reservation.agent_member_id != intent.request.member_id)
                })
            || extract_claim_comments(&initial.snapshot.comments)
                .iter()
                .any(|claim| {
                    claim.issue_number == owner
                        && claim.claim_id != intent.source.claim_id
                        && !crate::process::same_host_and_user(&claim.owner, &claim_owner)
                        && (claim_is_active(claim, &now) || claim_is_queued(claim, &now))
                })
        {
            return Err("Source Issue is held or no longer eligible for save-and-return".into());
        }
        let mut generations = BTreeMap::new();
        let issues = crate::scheduler_worker::load_cached_scheduler_dependency_candidates(
            &cache_root,
            owner,
            |number| {
                let number = IssueNumber(number);
                let generation = cache
                    .current_generation(number)
                    .map_err(|error| error.to_string())?;
                generations.insert(number, generation);
                Ok(())
            },
        )?;
        if generations.into_iter().any(|(number, expected)| {
            !cache
                .current_generation(number)
                .is_ok_and(|current| current == expected)
        }) || cache
            .load_entry(IssueNumber(owner))
            .is_none_or(|latest| latest.snapshot != initial.snapshot)
        {
            return Err("Issue cache changed while observing return dependencies".into());
        }
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), self.clone());
        monitor.observe_dependency_candidates(&issues);
        if let Some(observations) = observations {
            if !monitor.dependency_facts.get(&owner).is_some_and(|facts| {
                observations
                    .get(&owner)
                    .is_some_and(|observed| facts.source_hash == observed.source_hash)
            }) {
                return Err("Source Issue changed after dependency review".into());
            }
            monitor.observe_dependency_completions(observations);
            if proposed.is_some() && !monitor.switch_ack_blocker_observations_complete(owner) {
                return Err("One or more declared blockers changed after dependency review; retry the acknowledgement".into());
            }
        }
        if monitor.issue_is_closed(owner) {
            return Err("Source Issue closure has not been reconciled".into());
        }
        let status = monitor
            .dependency_status(owner, None)
            .filter(|status| !status.cycle && !status.blocked_by.is_empty())
            .ok_or("Save-and-return requires at least one observed unfinished blocker")?;
        let unfinished = status
            .blocked_by
            .iter()
            .filter_map(|blocker| {
                monitor
                    .dependency_facts
                    .get(&blocker.number)
                    .filter(|facts| {
                        facts.state == SchedulerIssueState::Open
                            && (observations.is_none()
                                || monitor.dependency_outcome(blocker.number, None)
                                    == Some(Some(false)))
                    })
                    .map(|_| blocker.number)
            })
            .collect::<BTreeSet<_>>();
        if unfinished.is_empty() {
            return Err("Save-and-return requires at least one observed unfinished blocker".into());
        }
        if let Some(proposed) = proposed {
            let saved = proposed
                .blocker_numbers
                .iter()
                .copied()
                .collect::<BTreeSet<_>>();
            if saved.is_empty()
                || saved.len() != proposed.blocker_numbers.len()
                || !saved.is_subset(&unfinished)
                || (observations.is_some() && saved != unfinished)
                || proposed.reason.trim().is_empty()
                || proposed.next_action.trim().is_empty()
            {
                return Err("Saved resume condition must match the currently unfinished blockers and include a reason and next action".into());
            }
        }
        Ok(())
    }

    fn can_resume_agent_switch_source(&self, intent: &AgentSwitchIntent, host: &str) -> bool {
        // Continue Work keeps its existing authority and liveness checks.
        matches!(
            intent.stage,
            AgentSwitchStage::Unknown | AgentSwitchStage::LaunchingNext
        ) && intent.checkpoint.is_some()
            && intent.source.assignment.host_id == host
            && intent
                .source
                .assignment
                .issue_number
                .is_some_and(|number| number > 0)
            && intent.request.target_issue_number.is_none_or(|target| {
                !self.scheduled_issue_has_pending_claim(target)
                    && !self.scheduled_issue_in_flight(target)
                    && !self
                        .launch_bindings
                        .values()
                        .any(|number| *number == target)
            })
    }

    pub(crate) fn agent_switch_admission_exclusion_except(
        &self,
        number: Option<u64>,
        member: &str,
        inherited: bool,
        host: &str,
        except_operation: Option<&str>,
    ) -> Option<String> {
        self.agent_switch_intents
            .iter()
            .filter(|(operation, _)| except_operation != Some(operation.as_str()))
            .find_map(|(_, intent)| {
                let source_resume = inherited && self.can_resume_agent_switch_source(intent, host);
                intent.admission_exclusion(number, Some(member), source_resume)
            })
    }

    /// Called only at the end of a successful explicit source reservation transaction.
    pub(crate) fn abandon_agent_switch_for_source_resume(
        &mut self,
        number: Option<u64>,
        member: &str,
        inherited: bool,
        host: &str,
    ) {
        let abandoned: Vec<_> = self
            .agent_switch_intents
            .values()
            .filter(|intent| {
                inherited
                    && intent.request.member_id == member
                    && intent.source.assignment.issue_number == number
                    && self.can_resume_agent_switch_source(intent, host)
            })
            .map(|intent| intent.request.operation_id.clone())
            .collect();
        for operation in abandoned {
            let intent = self
                .agent_switch_intents
                .get_mut(&operation)
                .expect("saved source was checked");
            intent.stage = AgentSwitchStage::Failed;
            intent.reason =
                Some("Saved source work was explicitly resumed; switch abandoned".into());
        }
    }

    /// The gwt that wrote this request ended. A save before a stop that never
    /// reached its seat leaves nothing behind, so the next gwt may ask; one that
    /// was typed stays on record and is never typed again.
    pub(crate) fn cancel_agent_switch_of_ended_host(
        &mut self,
        operation: &str,
    ) -> Result<(), String> {
        if self
            .agent_switch_intents
            .get(operation)
            .is_some_and(|intent| {
                intent.stop.is_some() && intent.stage == AgentSwitchStage::Requested
            })
        {
            self.agent_switch_intents.remove(operation);
            return Ok(());
        }
        self.cancel_agent_switch(operation).map(|_| ())
    }

    pub fn cancel_agent_switch(&mut self, operation: &str) -> Result<AgentSwitchIntent, String> {
        let intent = self
            .agent_switch_intents
            .get_mut(operation)
            .ok_or("Unknown switch operation")?;
        if intent.stage == AgentSwitchStage::Cancelled {
            return Ok(intent.clone());
        }
        if !matches!(
            intent.stage,
            AgentSwitchStage::Requested
                | AgentSwitchStage::Checkpointing
                | AgentSwitchStage::CheckpointVerified
        ) {
            return Err("Switch cannot be cancelled after stopping has begun".into());
        }
        intent.stage = AgentSwitchStage::Cancelled;
        intent.reason = Some("Cancelled before stopping the current Session".into());
        Ok(intent.clone())
    }

    /// A switch whose gwt ended half way pins its member and both Issues until
    /// somebody resumes the saved work, which a closed source Issue or a missing
    /// checkpoint makes impossible. Once nothing of it can still be running, an
    /// explicit cancel releases the pin; no stop or launch is replayed.
    fn cancel_interrupted_agent_switch(
        &mut self,
        operation: &str,
        host: &str,
        runtime_ended: impl FnOnce(&SchedulerRuntimeStopRequest) -> bool,
    ) -> Result<AgentSwitchIntent, String> {
        let intent = self
            .agent_switch_intents
            .get(operation)
            .ok_or("Unknown switch operation")?;
        if intent.stage != AgentSwitchStage::Unknown {
            return Err("Switch was not interrupted".into());
        }
        if intent.source.assignment.host_id != host {
            return Err("Only the machine that ran this switch can tell that it has ended".into());
        }
        if intent.request.target_issue_number.is_some_and(|target| {
            self.scheduled_issue_has_pending_claim(target)
                || self.scheduled_issue_in_flight(target)
                || self
                    .launch_bindings
                    .values()
                    .any(|number| *number == target)
        }) {
            return Err("The switch's target Issue is still being launched".into());
        }
        if !intent.runtime_stop.as_ref().is_some_and(runtime_ended) {
            return Err("The switch or its source Session may still be running".into());
        }
        let intent = self
            .agent_switch_intents
            .get_mut(operation)
            .expect("switch was checked");
        intent.stage = AgentSwitchStage::Cancelled;
        intent.reason = Some("Cancelled after the switch was interrupted and had ended".into());
        Ok(intent.clone())
    }

    pub fn transition_agent_switch(
        &mut self,
        operation: &str,
        next: AgentSwitchStage,
        reason: Option<String>,
    ) -> Result<AgentSwitchIntent, String> {
        use AgentSwitchStage::*;
        let intent = self
            .agent_switch_intents
            .get(operation)
            .ok_or("Unknown switch operation")?;
        let current = intent.stage;
        if current != next
            && !(matches!(
                (current, next),
                (Requested, Checkpointing) | (CheckpointVerified, StoppingCurrent)
            ) || matches!(
                (intent.request.disposition, current, next),
                (
                    AgentSwitchDisposition::SwitchToTarget,
                    StoppingCurrent,
                    LaunchingNext
                ) | (
                    AgentSwitchDisposition::SwitchToTarget,
                    LaunchingNext,
                    Completed
                ) | (
                    AgentSwitchDisposition::SaveAndReturn,
                    StoppingCurrent,
                    Returned
                ) | (AgentSwitchDisposition::SaveAndReturn, Returned, Resuming)
                    | (
                        AgentSwitchDisposition::SaveAndReturn,
                        Resuming,
                        Returned | Completed
                    )
            ) || (intent.stop.is_some() && (current, next) == (StoppingCurrent, Completed))
                || (matches!(next, Failed | Unknown)
                    && !matches!(current, Completed | Cancelled | Failed | Unknown)))
        {
            return Err("Unsafe switch stage transition".into());
        }
        if next == Checkpointing && intent.runtime_stop.is_none() {
            return Err(
                "Exact initial runtime identity is unavailable; keep the current Session".into(),
            );
        }
        if next == StoppingCurrent
            && (intent.checkpoint.is_none()
                || intent.runtime_stop.is_none()
                || !self.agent_switch_source_unchanged(intent, &intent.source.assignment.host_id)
                || match intent.request.disposition {
                    AgentSwitchDisposition::SwitchToTarget => !self
                        .agent_switch_target_available(intent, &intent.source.assignment.host_id),
                    AgentSwitchDisposition::SaveAndReturn => {
                        intent.resume_condition.is_none() && intent.stop.is_none()
                    }
                })
        {
            return Err("Switch checkpoint, source, or target changed before stop".into());
        }
        if (matches!(next, LaunchingNext | Returned | Resuming)
            || (next == Completed && intent.stop.is_some()))
            && (!intent.runtime_exit_confirmed || intent.checkpoint.is_none())
        {
            return Err("Current runtime exit has not been physically confirmed".into());
        }
        if matches!(next, Returned | Resuming)
            && (intent.request.disposition != AgentSwitchDisposition::SaveAndReturn
                || intent.runtime_stop.is_none()
                || intent.resume_condition.is_none())
        {
            return Err("Save-and-return has no verified continuation condition".into());
        }
        let intent = self
            .agent_switch_intents
            .get_mut(operation)
            .expect("operation was checked");
        if next == Checkpointing && intent.stage != Checkpointing {
            intent.checkpoint_requested_at = Some(UtcTimestamp::now());
        }
        intent.stage = next;
        intent.reason = reason;
        Ok(intent.clone())
    }

    /// Store the Host-verified receipt only for the originally captured runtime.
    pub fn verify_agent_switch_checkpoint(
        &mut self,
        operation: &str,
        checkpoint: AgentSwitchCheckpoint,
        stop: SchedulerRuntimeStopRequest,
        host: &str,
        resume: Option<(
            AgentSwitchResumeCondition,
            &Path,
            &BTreeMap<u64, SchedulerDependencyObservation>,
        )>,
    ) -> Result<AgentSwitchIntent, String> {
        let intent = self
            .agent_switch_intents
            .get(operation)
            .ok_or("Unknown switch operation")?;
        if intent.stage == AgentSwitchStage::CheckpointVerified {
            return if intent.checkpoint.as_ref() == Some(&checkpoint)
                && intent.resume_condition.as_ref()
                    == resume.as_ref().map(|(condition, _, _)| condition)
                && intent.runtime_stop.as_ref() == Some(&stop)
                && intent.source.assignment.host_id == host
                && stop_matches_source(&intent.source, &stop)
            {
                Ok(intent.clone())
            } else {
                Err("Checkpoint retry differs from the saved receipt or original runtime".into())
            };
        }
        if intent.stage != AgentSwitchStage::Checkpointing
            || intent.runtime_stop.as_ref() != Some(&stop)
            || !self.agent_switch_source_unchanged(intent, host)
            || !stop_matches_source(&intent.source, &stop)
            || !matches!(checkpoint.verified_head.len(), 40 | 64)
            || !checkpoint
                .verified_head
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || checkpoint.work_id.trim().is_empty()
            || checkpoint.board_entry_id.trim().is_empty()
        {
            return Err(
                "Checkpoint does not match the saved source and exact runtime identity".into(),
            );
        }
        let resume_condition = match intent.request.disposition {
            AgentSwitchDisposition::SwitchToTarget
                if resume.is_none() && self.agent_switch_target_available(intent, host) =>
            {
                None
            }
            AgentSwitchDisposition::SwitchToTarget => {
                return Err(
                    "Target switch requires an eligible target and no resume condition".into(),
                );
            }
            AgentSwitchDisposition::SaveAndReturn if intent.stop.is_some() => {
                if resume.is_some() {
                    return Err("A save before a stop takes no resume condition".into());
                }
                None
            }
            AgentSwitchDisposition::SaveAndReturn => {
                let (condition, root, observations) =
                    resume.ok_or("Save-and-return requires a resume condition")?;
                self.validate_agent_switch_return_condition(
                    root,
                    intent,
                    Some(&condition),
                    Some(observations),
                )?;
                Some(condition)
            }
        };
        let intent = self
            .agent_switch_intents
            .get_mut(operation)
            .expect("operation was checked");
        intent.checkpoint = Some(checkpoint);
        intent.resume_condition = resume_condition;
        intent.stage = AgentSwitchStage::CheckpointVerified;
        intent.reason = None;
        Ok(intent.clone())
    }

    /// Startup never resumes an unexecuted intent or repeats a destructive action.
    pub fn recover_agent_switches_after_restart(&mut self, host: &str) -> Vec<String> {
        let mut changed = Vec::new();
        for (operation, intent) in &mut self.agent_switch_intents {
            if intent.source.assignment.host_id != host {
                continue;
            }
            intent.stage = match intent.stage {
                AgentSwitchStage::Requested
                | AgentSwitchStage::Checkpointing
                | AgentSwitchStage::CheckpointVerified => AgentSwitchStage::Cancelled,
                AgentSwitchStage::StoppingCurrent | AgentSwitchStage::LaunchingNext => {
                    AgentSwitchStage::Unknown
                }
                _ => continue,
            };
            intent.reason = Some("Host restarted; saved intent will not be replayed".into());
            changed.push(operation.clone());
        }
        changed
    }

    pub fn agent_switch_snapshot(&self, project_key: &str) -> AgentSwitchSnapshot {
        let host = crate::process::current_hostname();
        let mut intents: Vec<_> = self
            .agent_switch_intents
            .values()
            .map(|intent| AgentSwitchView {
                operation_id: intent.request.operation_id.clone(),
                member_id: intent.request.member_id.clone(),
                source_issue_number: intent.source.assignment.issue_number.unwrap_or_default(),
                source_session_id: intent
                    .source
                    .assignment
                    .session_id
                    .clone()
                    .unwrap_or_default(),
                target_issue_number: intent.request.target_issue_number,
                disposition: intent.request.disposition,
                stage: intent.stage,
                created_at: intent.created_at.clone(),
                reason: intent.reason.clone(),
                saved_work_id: intent
                    .checkpoint
                    .as_ref()
                    .map(|checkpoint| checkpoint.work_id.clone()),
                saved_head: intent
                    .checkpoint
                    .as_ref()
                    .map(|checkpoint| checkpoint.verified_head.clone()),
                can_resume_saved: self.can_resume_agent_switch_source(intent, &host),
            })
            .collect();
        intents.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then(a.operation_id.cmp(&b.operation_id))
        });
        AgentSwitchSnapshot {
            project_key: project_key.into(),
            intents,
            request_id: None,
        }
    }
}

impl SchedulerState {
    fn switch_ack_blocker_observations_complete(&self, owner: u64) -> bool {
        self.dependency_facts.get(&owner).is_some_and(|owner| {
            owner.declarations.blocked_by.iter().all(|&blocker| {
                self.dependency_facts.get(&blocker).is_some_and(|facts| {
                    self.dependency_completions.contains_key(&blocker)
                        && match facts.state {
                            SchedulerIssueState::Closed => {
                                self.dependency_closed_observation_is_current(blocker)
                            }
                            SchedulerIssueState::Open => {
                                matches!(self.dependency_outcome(blocker, None), Some(Some(_)))
                            }
                        }
                })
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored_prefs() -> serde_json::Value {
        let mut value = serde_json::to_value(SchedulerPrefs::default()).unwrap();
        value["agent_switch_intents"] = serde_json::json!({
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa": {
                "request": {"operation_id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "member_id":"member", "expected_roster_revision":1, "target_issue_number":42},
                "source": {"assignment":{"role":"implementation", "reservation_id":"reservation", "session_id":"session", "issue_number":41, "spec_number":null, "delivery_id":"delivery", "host_id":"host", "host_pid":1, "host_started_at":2}, "window_id":"window", "claim_id":"claim", "confirmation":{"window_id":"window", "claim_id":"claim", "delivery_id":"delivery", "confirmed_at":"2026-10-25T00:00:00Z"}},
                "stage":"requested", "source_input_revision":7
            }
        });
        value
    }

    fn fixture() -> (SchedulerPrefs, AgentSwitchRequest, AgentSwitchIntent) {
        let mut prefs: SchedulerPrefs = serde_json::from_value(stored_prefs()).unwrap();
        let intent = prefs.agent_switch_intents.pop_first().unwrap().1;
        prefs.agent_roster = Some(crate::agent_names::AgentRoster {
            schema_version: 1,
            revision: 1,
            members: vec![crate::agent_names::AgentMember {
                pm_eligible: false,
                pm_project_key: None,
                agent_id: None,
                agent_member_id: "member".into(),
                name: "Member".into(),
                created_at: "2026-10-25T00:00:00Z".into(),
                origin_session_id: None,
                last_issue_number: Some(41),
                last_spec_number: None,
                last_owner_project_key: None,
                assignment: Some(intent.source.assignment.clone()),
                traits: Default::default(),
                avatar: Default::default(),
                only_projects: Default::default(),
                left_out: false,
                place: false,
            }],
        });
        prefs.launched_issues.push(SchedulerLaunchedIssue {
            issue_number: 41,
            window_id: "window".into(),
        });
        prefs.launch_bindings.insert("window".into(), 41);
        prefs.launched_claims.insert(41, "claim".into());
        prefs
            .launch_confirmations
            .insert(41, intent.source.confirmation.clone());
        prefs.terminal_queues.insert(
            "host".into(),
            SchedulerTerminalQueue {
                entries: vec![SchedulerTerminalQueueEntry {
                    number: 42,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        prefs
            .agent_issue_schedule
            .reservations
            .push(AgentIssueReservation {
                host_id: "host".into(),
                agent_member_id: "member".into(),
                issue_number: 42,
                reason: AgentScheduleReason::QueueOrder,
            });
        (prefs, intent.request.clone(), intent)
    }

    fn stop_fixture() -> SchedulerRuntimeStopRequest {
        serde_json::from_value(serde_json::json!({
            "issue_number":41, "window_id":"window", "session_id":"session",
            "host_pid":1, "host_started_at":2, "runtime_incarnation":3,
            "child_pid":4, "child_started_at":5, "requested_at":"2026-10-25T00:00:00Z",
            "execution_identity": {"session_id":"session", "worktree_path":"/repo", "branch":"issue-41",
                "agent_id":{"type":"Codex"}, "linked_issue_number":41,
                "execution_binding":{"schema_version":1, "session_id":"session", "repo_hash":"repo",
                    "owner_kind":"issue", "owner_number":41, "identity":{"generation_id":"generation", "binding_id":"binding", "ledger_head_hash":"ledger"}, "capability_generation":1}}
        })).unwrap()
    }

    #[test]
    fn foreign_project_owner_numbers_do_not_block_local_switch() {
        let (mut prefs, request, mut intent) = fixture();
        prefs.agent_registry_project_key = Some("bbbbbbbbbbbbbbbb".into());
        let roster = prefs.agent_roster.as_mut().unwrap();
        roster.schema_version = 2;
        roster.members[0].assignment.as_mut().unwrap().project_key =
            Some("bbbbbbbbbbbbbbbb".into());
        intent.source.assignment.project_key = Some("bbbbbbbbbbbbbbbb".into());
        let mut foreign = roster.members[0].clone();
        foreign.agent_member_id = "foreign-member".into();
        foreign.name = "Foreign member".into();
        let assignment = foreign.assignment.as_mut().unwrap();
        assignment.project_key = Some("aaaaaaaaaaaaaaaa".into());
        assignment.reservation_id = "foreign-reservation".into();
        assignment.session_id = Some("foreign-session".into());
        assignment.delivery_id = Some("foreign-delivery".into());
        roster.members.push(foreign);
        assert!(
            prefs.agent_switch_source_unchanged(&intent, "host"),
            "the same source number in another project is not an ambiguous local source"
        );

        prefs.agent_roster.as_mut().unwrap().members[1]
            .assignment
            .as_mut()
            .unwrap()
            .issue_number = Some(42);
        let foreign_assignment = prefs.agent_roster.as_ref().unwrap().members[1]
            .assignment
            .clone();
        assert!(
            prefs.agent_switch_target_available(&intent, "host"),
            "another project's Issue 42 does not occupy the local switch target"
        );
        assert!(prefs
            .clone()
            .request_agent_switch(request.clone(), "host", None)
            .is_ok());
        assert_eq!(
            prefs.agent_roster.as_ref().unwrap().members[1].assignment,
            foreign_assignment
        );

        let mut local_target_busy = prefs.clone();
        local_target_busy.agent_roster.as_mut().unwrap().members[1]
            .assignment
            .as_mut()
            .unwrap()
            .project_key = Some("bbbbbbbbbbbbbbbb".into());
        assert!(
            !local_target_busy.agent_switch_target_available(&intent, "host"),
            "a true local Issue 42 assignment still blocks the target"
        );
        let mut foreign_source = prefs;
        foreign_source.agent_roster.as_mut().unwrap().members[0]
            .assignment
            .as_mut()
            .unwrap()
            .project_key = Some("aaaaaaaaaaaaaaaa".into());
        assert!(
            foreign_source
                .request_agent_switch(request, "host", None)
                .is_err(),
            "the current project cannot switch a member assigned to another project"
        );
    }

    #[test]
    fn agent_switch_intents_survive_preferences_and_state_roundtrip() {
        let value = stored_prefs();
        let expected = value["agent_switch_intents"].clone();
        let prefs: SchedulerPrefs = serde_json::from_value(value).unwrap();
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        monitor.rebase_daemon_driver_prefs(&monitor.prefs());
        monitor.rebase_gui_observer_prefs(&monitor.prefs());
        assert_eq!(
            serde_json::to_value(monitor.prefs()).unwrap()["agent_switch_intents"],
            expected
        );
    }

    #[test]
    fn agent_switch_request_is_idempotent_and_conflicts_preserve_current() {
        let (mut prefs, request, _) = fixture();
        let before = prefs.clone();
        let intent = prefs
            .request_agent_switch(request.clone(), "host", None)
            .unwrap();
        assert_eq!(intent.stage, AgentSwitchStage::Requested);
        assert_eq!(
            prefs
                .request_agent_switch(request.clone(), "host", None)
                .unwrap(),
            intent
        );
        let mut changed = request.clone();
        changed.target_issue_number = Some(43);
        assert!(prefs.request_agent_switch(changed, "host", None).is_err());
        let mut another = request;
        another.operation_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".into();
        assert!(prefs.request_agent_switch(another, "host", None).is_err());
        prefs.agent_switch_intents.clear();
        assert_eq!(
            prefs, before,
            "request cannot mutate launch/claim/queue state"
        );
    }

    #[test]
    fn agent_switch_request_requires_canonical_uuid() {
        let (prefs, request, _) = fixture();
        for noncanonical in [
            request.operation_id.to_uppercase(),
            request.operation_id.replace('-', ""),
        ] {
            let mut request = request.clone();
            request.operation_id = noncanonical;
            let mut unchanged = prefs.clone();
            assert!(unchanged
                .request_agent_switch(request, "host", None)
                .is_err());
            assert_eq!(unchanged, prefs);
        }
    }

    #[test]
    fn agent_switch_target_planning_uses_normal_candidate_readiness_without_mutation() {
        let (mut prefs, _, mut intent) = fixture();
        let host = crate::process::current_hostname();
        prefs.enabled = true;
        prefs.launch_profile =
            Some(serde_json::from_value(serde_json::json!({"agent_id":"codex"})).unwrap());
        prefs.agent_roster.as_mut().unwrap().members[0]
            .assignment
            .as_mut()
            .unwrap()
            .host_id = host.clone();
        prefs.agent_issue_schedule.reservations[0].host_id = host.clone();
        let queue = prefs.terminal_queues.remove("host").unwrap();
        prefs.terminal_queues.insert(host.clone(), queue);
        intent.source.assignment.host_id = host;
        intent.stage = AgentSwitchStage::StoppingCurrent;
        prefs
            .agent_switch_intents
            .insert(intent.request.operation_id.clone(), intent.clone());
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        monitor.set_source_repository(Some(("fixture", "queue")));
        let issue = SchedulerIssue {
            number: 42,
            author_login: Some("fixture".into()),
            title: "Ready target".into(),
            labels: vec!["design".into(), "gwt-queue".into()],
            state: SchedulerIssueState::Open,
            body: Some("<!-- gwt-spec id=42 version=1 -->".into()),
            url: None,
            readiness: SchedulerReadiness::Ready,
            updated_at: Some("2026-10-26T00:00:00Z".into()),
        };
        monitor.record_candidate(issue.clone());
        monitor.set_agent_capacity(AgentCapacity {
            measurement_complete: true,
            machine_budget: Some(2),
            recommended_worker_limit: 1,
            ..AgentCapacity::default()
        });
        assert_eq!(monitor.effective_max_active_agents(), 1);
        assert_eq!(monitor.occupied_slot_count(), 1);
        let before = serde_json::to_value(&monitor).unwrap();
        assert!(
            monitor.agent_switch_target_exclusions(&intent).is_empty(),
            "planning ignores only the saved source member assignment and switch pin"
        );
        assert_eq!(serde_json::to_value(&monitor).unwrap(), before);
        let exclusions = |candidate: &SchedulerState| {
            let before = serde_json::to_value(candidate).unwrap();
            let reasons = candidate.agent_switch_target_exclusions(&intent);
            assert_eq!(
                serde_json::to_value(candidate).unwrap(),
                before,
                "planning cannot mutate state or pending effects"
            );
            reasons
        };
        let mut holds = Vec::new();
        let mut zero_capacity = monitor.clone();
        zero_capacity.set_agent_capacity(AgentCapacity {
            measurement_complete: true,
            ..AgentCapacity::default()
        });
        assert_eq!(zero_capacity.effective_max_active_agents(), 0);
        holds.push(("zero capacity", !exclusions(&zero_capacity).is_empty()));
        let mut crowded = monitor.clone();
        assert!(crowded.record_monitor_runtime_windows(
            101,
            1001,
            BTreeMap::from([(41, 1), (43, 1)]),
            BTreeMap::from([("window".into(), 41), ("other-runtime".into(), 43)]),
            "2026-10-26T00:00:00Z",
        ));
        assert_eq!(crowded.occupied_slot_count(), 2);
        holds.push(("other occupied slot", !exclusions(&crowded).is_empty()));
        let mut manual = monitor.clone();
        manual.apply_machine_policy(&crate::machine_agent_settings::Policy {
            mode: SchedulerMaxActiveMode::Manual,
            manual_limit: Some(1),
            last_change: None,
            worker_count: None,
        });
        assert!(
            exclusions(&manual).is_empty(),
            "Manual capacity one allows replacing its exact one source slot"
        );
        let mut missing_profile = monitor.clone();
        missing_profile.launch_profiles.clear();
        holds.push(("missing profile", !exclusions(&missing_profile).is_empty()));
        let mut drain = monitor.clone();
        drain.set_update_drain(
            SchedulerUpdateDrainReason::Manual,
            "99.0.0",
            "2026-10-26T00:00:00Z",
        );
        holds.push(("update drain", !exclusions(&drain).is_empty()));
        let mut quota = monitor.clone();
        quota
            .provider_quota_holds
            .insert("codex".into(), "9999-01-01T00:00:00Z".into());
        holds.push(("provider quota", !exclusions(&quota).is_empty()));
        let mut unsupported = monitor.clone();
        unsupported.launch_profiles[0].agent_id = "openclaw".into();
        holds.push((
            "permission incompatible",
            !exclusions(&unsupported).is_empty(),
        ));
        let mut closed = monitor.clone();
        let mut closed_issue = issue.clone();
        closed_issue.state = SchedulerIssueState::Closed;
        closed.record_candidate(closed_issue);
        holds.push(("current closed revision", !exclusions(&closed).is_empty()));
        let mut durable_closed = monitor.clone();
        durable_closed.closure_records.insert(
            42,
            IssueClosureRecord {
                issue_number: 42,
                generation: 1,
                state: IssueClosureState::Closed,
                evidence: IssueClosureEvidence::ExplicitRevision,
                issue_updated_at: Some("2026-10-26T00:00:01Z".into()),
                reopened_after_close: false,
            },
        );
        holds.push(("durable closed", !exclusions(&durable_closed).is_empty()));
        durable_closed.transition_issue_closure(
            42,
            IssueClosureState::Reopened,
            IssueClosureEvidence::ExplicitRevision,
            Some("2026-10-26T00:00:02Z".into()),
        );
        assert!(
            exclusions(&durable_closed).is_empty(),
            "a canonical newer Reopened revision lifts the durable close"
        );
        assert!(
            holds.iter().all(|(_, held)| *held),
            "normal target holds were missed: {holds:?}"
        );
        let mut not_ready = monitor.clone();
        let mut changed = issue.clone();
        changed.readiness = SchedulerReadiness::NotReady;
        not_ready.record_candidate(changed);
        assert!(!not_ready.agent_switch_target_exclusions(&intent).is_empty());
        assert!(monitor.record_blocked_by_claim(
            issue,
            "another-holder",
            "2026-10-27T00:00:00Z",
            Some("foreign-claim")
        ));
        assert!(!monitor.agent_switch_target_exclusions(&intent).is_empty());
        let mut disabled = not_ready;
        disabled.config.enabled = false;
        assert!(disabled
            .agent_switch_target_exclusions(&intent)
            .iter()
            .any(|reason| reason.contains("disabled")));
    }

    #[test]
    fn agent_switch_rejects_stale_source_target_and_caller_identity() {
        let (prefs, request, _) = fixture();
        assert!(prefs
            .clone()
            .request_agent_switch(request.clone(), "host", None)
            .is_ok());
        let changes: [fn(&mut SchedulerPrefs); 6] = [
            |p| p.agent_roster.as_mut().unwrap().revision += 1,
            |p| {
                p.agent_roster.as_mut().unwrap().members[0]
                    .assignment
                    .as_mut()
                    .unwrap()
                    .session_id = None
            },
            |p| p.launch_bindings.clear(),
            |p| p.launch_confirmations.get_mut(&41).unwrap().delivery_id = Some("other".into()),
            |p| p.terminal_queues.clear(),
            |p| p.agent_issue_schedule.reservations[0].agent_member_id = "other".into(),
        ];
        for change in changes {
            let mut changed = prefs.clone();
            change(&mut changed);
            let before = changed.clone();
            assert!(changed
                .request_agent_switch(request.clone(), "host", None)
                .is_err());
            assert_eq!(changed, before);
        }
        assert!(prefs
            .clone()
            .request_agent_switch(request.clone(), "remote", None)
            .is_err());
        let mut raw = serde_json::to_value(request).unwrap();
        raw["session_id"] = "caller-session".into();
        assert!(serde_json::from_value::<AgentSwitchRequest>(raw).is_err());
    }

    #[test]
    fn agent_switch_source_matches_full_assignment_and_launch_generation() {
        let (prefs, _, intent) = fixture();
        assert!(prefs.agent_switch_source_unchanged(&intent, "host"));
        assert!(prefs.agent_switch_target_available(&intent, "host"));
        let mut changed = prefs.clone();
        changed.agent_roster.as_mut().unwrap().members[0]
            .assignment
            .as_mut()
            .unwrap()
            .reservation_id = "successor".into();
        assert!(!changed.agent_switch_source_unchanged(&intent, "host"));
        let mut changed = prefs.clone();
        changed.launched_claims.insert(41, "successor".into());
        assert!(!changed.agent_switch_source_unchanged(&intent, "host"));
        let mut changed = prefs;
        changed.launched_issues.push(SchedulerLaunchedIssue {
            issue_number: 42,
            window_id: "target".into(),
        });
        assert!(!changed.agent_switch_target_available(&intent, "host"));
    }

    /// Nothing else releases a member whose switch was interrupted when the
    /// source Issue has closed since, or nothing was saved.
    #[test]
    fn an_interrupted_switch_is_cancelled_only_once_it_has_provably_ended() {
        let (mut prefs, request, mut intent) = fixture();
        let operation = request.operation_id.clone();
        intent.stage = AgentSwitchStage::Unknown;
        intent.runtime_stop = Some(stop_fixture());
        prefs.agent_switch_intents.insert(operation.clone(), intent);
        assert!(prefs
            .agent_switch_admission_exclusion_except(Some(41), "member", false, "host", None)
            .is_some());
        for (host, ended) in [("remote", true), ("host", false)] {
            assert!(prefs
                .cancel_interrupted_agent_switch(&operation, host, |_| ended)
                .is_err());
        }
        let mut launching = prefs.clone();
        launching.launch_bindings.insert("window".into(), 42);
        assert!(launching
            .cancel_interrupted_agent_switch(&operation, "host", |_| true)
            .is_err());
        let mut unproven = prefs.clone();
        unproven
            .agent_switch_intents
            .get_mut(&operation)
            .unwrap()
            .runtime_stop = None;
        assert!(unproven
            .cancel_interrupted_agent_switch(&operation, "host", |_| true)
            .is_err());
        assert_eq!(
            prefs
                .cancel_interrupted_agent_switch(&operation, "host", |_| true)
                .unwrap()
                .stage,
            AgentSwitchStage::Cancelled
        );
        assert!(prefs
            .agent_switch_admission_exclusion_except(Some(41), "member", false, "host", None)
            .is_none());
    }

    /// agent-seat-and-conversation FR-043: the seat waits a while with its turn
    /// ended, not for ever.
    #[test]
    fn a_save_request_nothing_lets_through_is_given_up() {
        let at = |minute: i64| {
            "2026-12-26T09:00:00Z".parse::<UtcTimestamp>().unwrap()
                + time::Duration::minutes(minute)
        };
        let (_, _, mut intent) = fixture();
        intent.stage = AgentSwitchStage::Requested;
        intent.created_at = at(0).to_rfc3339();
        assert!(
            !intent.save_request_came_too_late(at(0), at(60)),
            "a switch to another Issue releases no Stop"
        );
        intent.stop = Some(AgentSwitchStop::for_a_full_conversation());
        assert!(!intent.save_request_came_too_late(at(10), at(24)));
        assert!(intent.save_request_came_too_late(at(10), at(25)));
        // Idle long before it was asked.
        assert!(!intent.save_request_came_too_late(at(-60), at(14)));
        assert!(intent.save_request_came_too_late(at(-60), at(15)));
        intent.stage = AgentSwitchStage::Checkpointing;
        assert!(!intent.save_request_came_too_late(at(10), at(25)));
    }

    #[test]
    fn agent_switch_cancels_before_stop_and_never_replays_after_restart() {
        let (mut prefs, request, mut intent) = fixture();
        let operation = request.operation_id.clone();
        prefs.request_agent_switch(request, "host", None).unwrap();
        assert_eq!(
            prefs.cancel_agent_switch(&operation).unwrap().stage,
            AgentSwitchStage::Cancelled
        );
        assert_eq!(
            prefs.cancel_agent_switch(&operation).unwrap().stage,
            AgentSwitchStage::Cancelled
        );
        for stage in [
            AgentSwitchStage::Requested,
            AgentSwitchStage::Checkpointing,
            AgentSwitchStage::CheckpointVerified,
            AgentSwitchStage::StoppingCurrent,
            AgentSwitchStage::LaunchingNext,
        ] {
            intent.stage = stage;
            prefs
                .agent_switch_intents
                .insert(operation.clone(), intent.clone());
            assert_eq!(
                prefs.recover_agent_switches_after_restart("remote"),
                Vec::<String>::new()
            );
            assert_eq!(
                prefs.recover_agent_switches_after_restart("host"),
                vec![operation.clone()]
            );
            let recovered = &prefs.agent_switch_intents[&operation];
            if matches!(
                stage,
                AgentSwitchStage::StoppingCurrent | AgentSwitchStage::LaunchingNext
            ) {
                assert_eq!(recovered.stage, AgentSwitchStage::Unknown);
                assert!(prefs.cancel_agent_switch(&operation).is_err());
            } else {
                assert_eq!(recovered.stage, AgentSwitchStage::Cancelled);
            }
            assert!(prefs
                .recover_agent_switches_after_restart("host")
                .is_empty());
        }
    }

    #[test]
    fn agent_switch_read_echo_is_transient_and_legacy_read_stays_compatible() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        fs::create_dir_all(&root).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let prefs = SchedulerPrefs::default();
        crate::save_scheduler_prefs(&path, &prefs).unwrap();
        let before = fs::read(&path).unwrap();
        let action: AgentSwitchAction =
            serde_json::from_value(serde_json::json!({"kind":"read", "request_id":"read-one"}))
                .expect("correlated read");
        let read = mutate_project_agent_switch(&root, &gwt_core::paths::gwt_sessions_dir(), action)
            .unwrap();
        assert_eq!(
            serde_json::to_value(read).unwrap()["request_id"],
            "read-one"
        );
        let action: AgentSwitchAction =
            serde_json::from_value(serde_json::json!({"kind":"read"})).unwrap();
        let read = mutate_project_agent_switch(&root, &gwt_core::paths::gwt_sessions_dir(), action)
            .unwrap();
        assert!(serde_json::to_value(read)
            .unwrap()
            .get("request_id")
            .is_none());
        assert!(serde_json::to_value(prefs.agent_switch_snapshot("project"))
            .unwrap()
            .get("request_id")
            .is_none());
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "read correlation is never persisted"
        );
    }

    #[test]
    fn agent_switch_snapshot_orders_creation_and_hides_runtime_proof() {
        let (mut prefs, _, mut intent) = fixture();
        intent.created_at = "2026-10-25T00:00:00Z".into();
        prefs
            .agent_switch_intents
            .insert(intent.request.operation_id.clone(), intent.clone());
        intent.request.operation_id = "00000000-0000-4000-8000-000000000000".into();
        intent.created_at = "2026-10-25T00:00:01Z".into();
        intent.stage = AgentSwitchStage::Unknown;
        intent.runtime_exit_confirmed = false;
        intent.source.assignment.host_id = crate::process::current_hostname();
        intent.checkpoint = Some(AgentSwitchCheckpoint {
            verified_head: "a".repeat(40),
            work_id: "saved-work".into(),
            board_entry_id: "board".into(),
        });
        prefs
            .agent_switch_intents
            .insert(intent.request.operation_id.clone(), intent.clone());
        let view = prefs.agent_switch_snapshot("project");
        assert_eq!(view.project_key, "project");
        assert_eq!(
            view.intents.last().unwrap().operation_id,
            intent.request.operation_id
        );
        assert_eq!(
            view.intents.last().unwrap().saved_work_id.as_deref(),
            Some("saved-work")
        );
        assert!(view.intents.last().unwrap().can_resume_saved);
        let raw = serde_json::to_string(&view).unwrap();
        assert!(
            !raw.contains("reservation")
                && !raw.contains("claim")
                && !raw.contains("runtime_stop")
                && !raw.contains("source_input_revision")
        );
        prefs
            .agent_switch_intents
            .get_mut(&intent.request.operation_id)
            .unwrap()
            .stage = AgentSwitchStage::LaunchingNext;
        assert!(
            prefs
                .agent_switch_snapshot("project")
                .intents
                .last()
                .unwrap()
                .can_resume_saved,
            "saved work recovery stays available while a target is waiting"
        );
    }

    fn project_stop(deadline: i64) -> AgentSwitchStop {
        AgentSwitchStop {
            reason: "The Project is stopping".into(),
            project_deadline_ms: Some(deadline),
            by: None,
            next: TaskStopNext::Hold,
            renews: false,
        }
    }

    fn asked(request: AgentStopRequest) -> Option<String> {
        match request {
            AgentStopRequest::Asked(operation) => Some(operation),
            AgentStopRequest::New(_) => None,
        }
    }

    /// Issue #9165 AC-1 and AC-2: one Project stop asks a seat once, also when
    /// gwt starts again while the stop is pending.
    #[test]
    fn a_project_stop_asks_each_seat_to_save_once() {
        let (mut prefs, _, _) = fixture();
        let seats = |prefs: &SchedulerPrefs| prefs.seats_to_ask_before_stop("host", Some(1));
        prefs.enabled = true;
        assert!(seats(&prefs).is_empty(), "nothing is stopping");
        prefs.enabled = false;
        assert!(seats(&prefs).is_empty(), "off without a pending stop");
        prefs.stop_deadline_ms = Some(500);
        assert_eq!(seats(&prefs), [41]);
        assert!(prefs.seats_to_ask_before_stop("host", Some(2)).is_empty());
        assert!(prefs.seats_to_ask_before_stop("other", None).is_empty());

        let stop = project_stop(500);
        let AgentStopRequest::New(first) = prefs.request_agent_stop(41, &stop, "host").unwrap()
        else {
            panic!("the first look asks");
        };
        let operation = first.request.operation_id.clone();
        assert!(seats(&prefs).is_empty());
        assert_eq!(
            asked(prefs.request_agent_stop(41, &stop, "host").unwrap()),
            Some(operation.clone())
        );

        // gwt ended before the request was typed: the next one asks.
        prefs.cancel_agent_switch_of_ended_host(&operation).unwrap();
        assert_eq!(seats(&prefs), [41]);
        prefs.request_agent_stop(41, &stop, "host").unwrap();
        prefs
            .agent_switch_intents
            .get_mut(&operation)
            .unwrap()
            .runtime_stop = Some(stop_fixture());
        prefs
            .transition_agent_switch(&operation, AgentSwitchStage::Checkpointing, None)
            .unwrap();
        // It ended after that: the seat has read it, and reads it once.
        prefs.cancel_agent_switch_of_ended_host(&operation).unwrap();
        assert_eq!(
            prefs.agent_switch_intents[&operation].stage,
            AgentSwitchStage::Cancelled
        );
        assert!(seats(&prefs).is_empty());
        assert!(asked(prefs.request_agent_stop(41, &stop, "host").unwrap()).is_some());

        // Another stop, later, is another request.
        prefs.stop_deadline_ms = Some(900);
        assert_eq!(seats(&prefs), [41]);
        assert!(prefs.request_agent_stop(41, &stop, "host").is_err());
    }

    /// Issue #9165 AC-3 and AC-4: the seat ends only behind a verified save, and
    /// a Project that was started again keeps it.
    #[test]
    fn a_seat_ends_only_after_its_save_and_only_while_the_stop_stands() {
        for deadline in [Some(500), None] {
            let (mut prefs, _, _) = fixture();
            prefs.enabled = false;
            prefs.stop_deadline_ms = Some(500);
            let stop = AgentSwitchStop {
                reason: "stop".into(),
                project_deadline_ms: deadline,
                by: None,
                next: TaskStopNext::Hold,
                renews: false,
            };
            prefs.request_agent_stop(41, &stop, "host").unwrap();
            let operation = prefs.agent_switch_intents.keys().next().unwrap().clone();
            assert_eq!(
                asked(prefs.request_agent_stop(41, &stop, "host").unwrap()),
                Some(operation.clone()),
                "a repeated ask answers the first request"
            );
            prefs
                .agent_switch_intents
                .get_mut(&operation)
                .unwrap()
                .runtime_stop = Some(stop_fixture());
            prefs
                .transition_agent_switch(&operation, AgentSwitchStage::Checkpointing, None)
                .unwrap();
            assert!(prefs
                .transition_agent_switch(&operation, AgentSwitchStage::StoppingCurrent, None)
                .is_err());

            let mut restarted = prefs.clone();
            restarted.enabled = true;
            restarted.stop_deadline_ms = None;
            let intent = restarted.agent_switch_intents[&operation].clone();
            assert_eq!(
                restarted.agent_switch_destination_available(Path::new("/repo"), &intent, "host"),
                deadline.is_none(),
                "starting the Project again takes back its own request only"
            );

            let head = "a".repeat(40);
            prefs
                .verify_agent_switch_checkpoint(
                    &operation,
                    AgentSwitchCheckpoint {
                        verified_head: head.clone(),
                        work_id: "work".into(),
                        board_entry_id: "board".into(),
                    },
                    stop_fixture(),
                    "host",
                    None,
                )
                .unwrap();
            prefs
                .transition_agent_switch(&operation, AgentSwitchStage::StoppingCurrent, None)
                .unwrap();
            assert!(
                prefs
                    .transition_agent_switch(&operation, AgentSwitchStage::Completed, None)
                    .is_err(),
                "the runtime has not ended"
            );
            prefs
                .agent_switch_intents
                .get_mut(&operation)
                .unwrap()
                .runtime_exit_confirmed = true;
            prefs
                .transition_agent_switch(&operation, AgentSwitchStage::Completed, None)
                .unwrap();
            let view = prefs.agent_switch_snapshot("project");
            assert_eq!(view.intents[0].saved_head.as_deref(), Some(head.as_str()));
            assert!(
                prefs.saved_switch_resume(41).is_none(),
                "nothing to wait for"
            );
        }
    }

    /// issue-monitor-autonomous-mode AC-182: the task's screen can tell a stop
    /// that waits for its save from one that got none, and take both back.
    #[test]
    fn a_stop_of_one_task_shows_its_save_and_can_be_taken_back() {
        let (mut prefs, _, _) = fixture();
        let stop = AgentSwitchStop {
            reason: STOPPED_WITHOUT_REASON.into(),
            project_deadline_ms: None,
            by: Some(TaskStopActor::Person),
            next: TaskStopNext::QueueFront,
            renews: false,
        };
        let shown = |prefs: &SchedulerPrefs| {
            SchedulerState::with_prefs(Default::default(), prefs.clone()).task_stop_views()
        };
        prefs.request_agent_stop(41, &stop, "host").unwrap();
        let operation = prefs.agent_switch_intents.keys().next().unwrap().clone();
        let [saving] = shown(&prefs).try_into().unwrap();
        assert_eq!(
            (saving.issue_number, saving.state),
            (41, TaskStopState::Saving)
        );
        assert_eq!(
            (saving.by, saving.next, saving.reason),
            (Some(TaskStopActor::Person), TaskStopNext::QueueFront, None)
        );

        prefs
            .transition_agent_switch(&operation, AgentSwitchStage::Failed, Some("why".into()))
            .unwrap();
        let [missed] = shown(&prefs).try_into().unwrap();
        assert_eq!(missed.state, TaskStopState::NotSaved);
        assert_eq!(missed.detail.as_deref(), Some("why"));
        assert_eq!(prefs.launched_issues.len(), 1, "it keeps running");

        prefs.keep_task_running(41).unwrap();
        assert!(shown(&prefs).is_empty());
        assert!(
            prefs.keep_task_running(41).is_err(),
            "nothing waits any more"
        );
        assert!(matches!(
            prefs.request_agent_stop(41, &stop, "host").unwrap(),
            AgentStopRequest::New(_)
        ));
        assert_eq!(shown(&prefs)[0].state, TaskStopState::Saving);

        // What the owner does once the save is verified.
        let intent = prefs
            .agent_switch_intents
            .values()
            .find(|intent| intent.stage == AgentSwitchStage::Requested)
            .unwrap()
            .clone();
        let target = SchedulerStopTarget {
            issue_number: 41,
            claim_id: Some(intent.source.claim_id.clone()),
            delivery_id: intent.source.assignment.delivery_id.clone(),
            window_id: Some(intent.source.window_id.clone()),
        };
        let now = "2026-12-26T05:00:00Z";
        let mut front = SchedulerState::with_prefs(Default::default(), prefs.clone());
        assert!(matches!(
            front.stop_saved_task(&target, &stop, "abc", now),
            SchedulerStopOutcome::Stopped { .. }
        ));
        assert_eq!(front.status_view().terminal_queue[0].number, 41);
        assert!(front.prefs().person_placed.contains_key(&41));
        assert!(front.task_stop_views().is_empty());

        let mut held = SchedulerState::with_prefs(Default::default(), prefs);
        let hold = AgentSwitchStop {
            next: TaskStopNext::Hold,
            ..stop
        };
        held.stop_saved_task(&target, &hold, "abc", now);
        let [stopped] = held.task_stop_views().try_into().unwrap();
        assert_eq!(stopped.state, TaskStopState::Stopped);
        assert_eq!(stopped.saved_commit.as_deref(), Some("abc"));
        assert_eq!((stopped.at.as_deref(), stopped.reason), (Some(now), None));
    }

    /// agent-seat-and-conversation AC-017: a full conversation is asked once, and
    /// its task goes on at the front of the queue in a new one.
    #[test]
    fn the_task_of_a_full_conversation_goes_on_in_a_new_one() {
        let (mut prefs, _, _) = fixture();
        let session = prefs.agent_roster.as_ref().unwrap().members[0]
            .assignment
            .as_ref()
            .unwrap()
            .session_id
            .clone()
            .unwrap();
        assert_eq!(prefs.renewable_issue(&session), None, "a person runs it");
        prefs.enabled = true;
        prefs.autonomous_mode = true;
        assert_eq!(prefs.renewable_issue(&session), Some(41));
        assert_eq!(prefs.renewable_issue("another"), None);

        let renewal = AgentSwitchStop::for_a_full_conversation();
        let AgentStopRequest::New(asked) = prefs.request_agent_stop(41, &renewal, "host").unwrap()
        else {
            panic!("the first look asks");
        };
        let operation = asked.request.operation_id;
        assert_eq!(prefs.renewable_issue(&session), None, "asked once");
        assert_eq!(
            prefs
                .save_request_waiting_for(&session)
                .map(|intent| &intent.request.operation_id),
            Some(&operation)
        );
        assert!(prefs.save_request_waiting_for("another").is_none());
        let shown = SchedulerState::with_prefs(Default::default(), prefs.clone());
        assert!(shown.task_stop_views().is_empty(), "nobody stops the task");

        // A person who stops it meanwhile decides what becomes of it.
        let mut stopped = prefs.clone();
        let by_person = AgentSwitchStop {
            by: Some(TaskStopActor::Person),
            next: TaskStopNext::Hold,
            renews: false,
            ..renewal.clone()
        };
        let again = stopped.request_agent_stop(41, &by_person, "host").unwrap();
        assert_eq!(self::asked(again), Some(operation.clone()));
        assert_eq!(
            stopped.agent_switch_intents[&operation].stop.as_ref(),
            Some(&by_person)
        );
        // And a stop that waits already is not turned into a renewal.
        stopped.request_agent_stop(41, &renewal, "host").unwrap();
        assert_eq!(
            stopped.agent_switch_intents[&operation].stop.as_ref(),
            Some(&by_person)
        );

        let source = &prefs.agent_switch_intents[&operation].source;
        let target = SchedulerStopTarget {
            issue_number: 41,
            claim_id: Some(source.claim_id.clone()),
            delivery_id: source.assignment.delivery_id.clone(),
            window_id: Some(source.window_id.clone()),
        };
        let mut front = SchedulerState::with_prefs(Default::default(), prefs.clone());
        front.terminal_queue_push(&[41], "pm", "2026-12-26T04:00:00Z");
        front.person_moves_in_queue(41, 0, "2026-12-26T04:00:00Z");
        front.stop_saved_task(&target, &renewal, "abc", "2026-12-26T05:00:00Z");
        assert_eq!(front.status_view().terminal_queue[0].number, 41);
        assert!(front.prefs().person_placed.is_empty(), "gwt put it there");
        assert!(front.task_stop_views().is_empty());
        assert_eq!(
            front.queued_launch_session_strategies.get(&41),
            Some(&SchedulerLaunchSessionStrategy::FreshRequired)
        );

        assert!(!prefs.conversation_was_renewed(&session));
        prefs
            .agent_switch_intents
            .get_mut(&operation)
            .unwrap()
            .stage = AgentSwitchStage::Completed;
        assert!(prefs.conversation_was_renewed(&session));
        assert!(prefs.save_request_waiting_for(&session).is_none());
    }

    #[test]
    fn agent_switch_waits_a_bounded_time_for_the_source_to_save() {
        let (mut prefs, _, mut intent) = fixture();
        let operation = intent.request.operation_id.clone();
        intent.runtime_stop = Some(stop_fixture());
        let requested_only = intent.clone();
        prefs.agent_switch_intents.insert(operation.clone(), intent);
        let asked = prefs
            .transition_agent_switch(&operation, AgentSwitchStage::Checkpointing, None)
            .unwrap();
        let since = asked.checkpoint_requested_at.unwrap();
        let after = |minutes| since + time::Duration::minutes(minutes);
        assert!(!asked.checkpoint_is_overdue(after(14)));
        assert!(asked.checkpoint_is_overdue(after(15)));
        assert!(!requested_only.checkpoint_is_overdue(after(60)));

        // Saying again why it waits does not start the wait over.
        let explained = prefs
            .transition_agent_switch(
                &operation,
                AgentSwitchStage::Checkpointing,
                Some("Waiting".into()),
            )
            .unwrap();
        assert_eq!(explained.checkpoint_requested_at, Some(since));
        // A switch saved by an earlier version has only its start.
        let mut saved = explained;
        saved.checkpoint_requested_at = None;
        saved.created_at = since.to_rfc3339();
        assert!(saved.checkpoint_is_overdue(after(15)));
    }

    #[test]
    fn agent_switch_checkpoint_requires_original_runtime_and_ordered_stages() {
        let (mut prefs, _, mut intent) = fixture();
        let operation = intent.request.operation_id.clone();
        let stop = stop_fixture();
        let receipt = AgentSwitchCheckpoint {
            verified_head: "a".repeat(40),
            work_id: "work".into(),
            board_entry_id: "board".into(),
        };
        intent.runtime_stop = Some(stop.clone());
        prefs.agent_switch_intents.insert(operation.clone(), intent);
        assert!(prefs
            .transition_agent_switch(&operation, AgentSwitchStage::StoppingCurrent, None)
            .is_err());
        assert_eq!(
            prefs
                .transition_agent_switch(&operation, AgentSwitchStage::Checkpointing, None)
                .unwrap()
                .stage,
            AgentSwitchStage::Checkpointing
        );
        let before = prefs.clone();
        let mut successor = stop.clone();
        successor.runtime_incarnation += 1;
        assert!(prefs
            .verify_agent_switch_checkpoint(&operation, receipt.clone(), successor, "host", None)
            .is_err());
        assert_eq!(prefs, before);
        assert_eq!(
            prefs
                .verify_agent_switch_checkpoint(
                    &operation,
                    receipt.clone(),
                    stop.clone(),
                    "host",
                    None
                )
                .unwrap()
                .checkpoint,
            Some(receipt.clone())
        );
        let verified = prefs.clone();
        assert_eq!(
            prefs
                .verify_agent_switch_checkpoint(
                    &operation,
                    receipt.clone(),
                    stop.clone(),
                    "host",
                    None
                )
                .unwrap(),
            verified.agent_switch_intents[&operation]
        );
        assert_eq!(prefs, verified, "an identical ACK retry is readback only");
        let mut changed = receipt;
        changed.work_id = "other-work".into();
        assert!(prefs
            .verify_agent_switch_checkpoint(&operation, changed, stop.clone(), "host", None)
            .is_err());
        let mut successor = stop.clone();
        successor.runtime_incarnation += 1;
        assert!(prefs
            .verify_agent_switch_checkpoint(
                &operation,
                verified.agent_switch_intents[&operation]
                    .checkpoint
                    .clone()
                    .unwrap(),
                successor,
                "host",
                None,
            )
            .is_err());
        assert_eq!(prefs, verified);
        for next in [
            AgentSwitchStage::StoppingCurrent,
            AgentSwitchStage::LaunchingNext,
            AgentSwitchStage::Completed,
        ] {
            if next == AgentSwitchStage::LaunchingNext {
                assert!(
                    prefs
                        .transition_agent_switch(&operation, next, None)
                        .is_err(),
                    "stop request acknowledgement is not physical exit confirmation"
                );
                prefs
                    .agent_switch_intents
                    .get_mut(&operation)
                    .unwrap()
                    .runtime_exit_confirmed = true;
            }
            assert_eq!(
                prefs
                    .transition_agent_switch(&operation, next, None)
                    .unwrap()
                    .stage,
                next
            );
            assert!(prefs.cancel_agent_switch(&operation).is_err());
        }
        assert_eq!(
            prefs.monitor_runtime_stop_requests, before.monitor_runtime_stop_requests,
            "intent transitions do not enqueue stop effects"
        );
        assert_eq!(prefs.launched_issues, before.launched_issues);
    }

    #[test]
    fn agent_switch_return_requires_exit_and_only_pins_during_resume() {
        let (mut prefs, _, mut intent) = fixture();
        intent.request.disposition = AgentSwitchDisposition::SaveAndReturn;
        intent.request.target_issue_number = None;
        intent.stage = AgentSwitchStage::StoppingCurrent;
        intent.runtime_stop = Some(stop_fixture());
        intent.checkpoint = Some(AgentSwitchCheckpoint {
            verified_head: "a".repeat(40),
            work_id: "saved-work".into(),
            board_entry_id: "board".into(),
        });
        intent.resume_condition = Some(AgentSwitchResumeCondition {
            blocker_numbers: vec![42],
            reason: "Waiting for dependency".into(),
            next_action: "Resume saved work".into(),
        });
        let operation = intent.request.operation_id.clone();
        prefs.agent_switch_intents.insert(operation.clone(), intent);
        assert!(prefs
            .transition_agent_switch(&operation, AgentSwitchStage::Returned, None)
            .is_err());
        prefs
            .agent_switch_intents
            .get_mut(&operation)
            .unwrap()
            .runtime_exit_confirmed = true;
        assert!(prefs
            .transition_agent_switch(&operation, AgentSwitchStage::LaunchingNext, None)
            .is_err());
        let returned = prefs
            .transition_agent_switch(&operation, AgentSwitchStage::Returned, None)
            .unwrap();
        assert!(!returned.has_admission_pin());
        assert!(!prefs.can_resume_agent_switch_source(&returned, "host"));
        assert!(prefs.cancel_agent_switch(&operation).is_err());
        let resuming = prefs
            .transition_agent_switch(&operation, AgentSwitchStage::Resuming, None)
            .unwrap();
        assert!(resuming.has_admission_pin());
        assert!(resuming
            .admission_exclusion(Some(41), Some("member"), false)
            .is_some());
        assert!(prefs
            .recover_agent_switches_after_restart("host")
            .is_empty());
        assert_eq!(prefs.agent_switch_intents[&operation], resuming);
    }

    #[test]
    fn save_and_return_ack_requires_current_evidence_for_every_declared_blocker() {
        let issue = |number, body: Option<&str>| SchedulerIssue {
            number,
            body: body.map(str::to_owned),
            author_login: None,
            title: format!("Issue {number}"),
            labels: Vec::new(),
            state: SchedulerIssueState::Open,
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: Some("2026-10-27T00:00:00Z".into()),
        };
        let owner = issue(41, Some("Blocked-by: #42 #43"));
        let first = issue(42, None);
        let mut second = issue(43, None);
        let observations = BTreeMap::from([
            (42, SchedulerDependencyObservation::new(&first, Some(false))),
            (
                43,
                SchedulerDependencyObservation::new(&second, Some(false)),
            ),
        ]);
        let mut monitor = SchedulerState::new(SchedulerConfig::default());
        second.updated_at = Some("2026-10-27T00:01:00Z".into());
        monitor.observe_dependency_candidates(&[owner.clone(), first.clone(), second.clone()]);
        monitor.observe_dependency_completions(&observations);
        assert_eq!(monitor.dependency_outcome(42, None), Some(Some(false)));
        assert_eq!(monitor.dependency_outcome(43, None), None);
        assert!(!monitor.switch_ack_blocker_observations_complete(41));

        second.state = SchedulerIssueState::Closed;
        let closed = SchedulerDependencyObservation::new(&second, Some(true));
        monitor.observe_dependency_candidates(&[owner, first, second]);
        monitor.observe_dependency_completions(&BTreeMap::from([
            (42, observations[&42].clone()),
            (43, closed),
        ]));
        assert!(monitor.switch_ack_blocker_observations_complete(41));
    }

    #[test]
    fn unknown_targetless_switch_cannot_accept_an_exit_receipt_or_return_its_slot() {
        let (mut prefs, _, mut intent) = fixture();
        intent.stage = AgentSwitchStage::Unknown;
        assert!(intent.accepts_runtime_exit_receipt());
        intent.request.disposition = AgentSwitchDisposition::SaveAndReturn;
        intent.request.target_issue_number = None;
        assert!(!intent.accepts_runtime_exit_receipt());
        assert!(intent.has_admission_pin());
        intent.runtime_exit_confirmed = true;
        let operation = intent.request.operation_id.clone();
        prefs.agent_switch_intents.insert(operation.clone(), intent);
        assert!(prefs
            .transition_agent_switch(&operation, AgentSwitchStage::Returned, None)
            .is_err());
    }

    #[test]
    fn agent_switch_service_old_uuid_retry_cannot_replace_runtime_proof() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        let (mut prefs, request, mut intent) = fixture();
        intent.runtime_stop = Some(stop_fixture());
        prefs
            .agent_switch_intents
            .insert(request.operation_id.clone(), intent.clone());
        // A retry must preserve the old proof even after its source is gone.
        prefs.agent_roster.as_mut().unwrap().members[0].assignment = None;
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        save_scheduler_prefs(&path, &prefs).unwrap();
        let action: AgentSwitchAction = serde_json::from_value(serde_json::json!({
            "kind":"request", "operation_id":request.operation_id, "member_id":request.member_id,
            "expected_roster_revision":request.expected_roster_revision, "target_issue_number":request.target_issue_number,
        })).unwrap();
        let snapshot =
            mutate_project_agent_switch(&root, &gwt_core::paths::gwt_sessions_dir(), action)
                .unwrap();
        assert_eq!(
            snapshot.project_key,
            gwt_core::paths::project_scope_hash(&root).to_string()
        );
        assert_eq!(
            load_scheduler_prefs(&path).unwrap().agent_switch_intents[&intent.request.operation_id],
            intent
        );
        let before = fs::read(&path).unwrap();
        assert_eq!(
            mutate_project_agent_switch(
                &root,
                &gwt_core::paths::gwt_sessions_dir(),
                AgentSwitchAction::Read { request_id: None }
            )
            .unwrap(),
            snapshot
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "read never reconciles or writes preferences"
        );
    }

    #[test]
    fn agent_switch_host_cannot_request_or_cancel_save_and_return() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let (mut prefs, request, mut intent) = fixture();
        intent.request.disposition = AgentSwitchDisposition::SaveAndReturn;
        intent.request.target_issue_number = None;
        prefs
            .agent_switch_intents
            .insert(request.operation_id.clone(), intent);
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        save_scheduler_prefs(&path, &prefs).unwrap();
        for action in [
            AgentSwitchAction::Request {
                operation_id: request.operation_id.clone(),
                member_id: request.member_id,
                expected_roster_revision: request.expected_roster_revision,
                disposition: AgentSwitchDisposition::SaveAndReturn,
                target_issue_number: None,
            },
            AgentSwitchAction::Cancel {
                operation_id: request.operation_id,
            },
        ] {
            let error = mutate_project_agent_switch(&root, &sessions_dir, action).unwrap_err();
            assert!(error.contains("registered project PM"), "{error}");
        }
        assert_eq!(
            load_scheduler_prefs(&path).unwrap().agent_switch_intents,
            prefs.agent_switch_intents
        );
    }
}
