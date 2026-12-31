//! Launch wizard handler split out of `app_runtime/mod.rs` for SPEC-2077
//! Phase F1 / F2a-1 (arch-review handoff, 2026-05-01).
//!
//! Phase F is split into multiple sub-phases to keep blast radius small:
//! - F1 (merged): wizard state broadcast / clear helpers
//! - F2a-1 (this PR): branch-level open helpers (open_launch_wizard,
//!   open_launch_wizard_for_branch, refresh_open_launch_wizard_from_cache)
//! - F2a-2 (follow-up): issue-level open + prepared dispatch handlers
//! - F2b (follow-up): handle_launch_wizard_action (~600 lines)
//! - F3a/F3b (follow-up): spawn_wizard_shell_window* (~525 lines)
//!
//! [`LaunchWizardSession`] still lives in `mod.rs` because the larger wizard
//! handlers (Phase F2b / F3 scope) construct and mutate it; once those
//! phases land the struct can move here too.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use gwt::execution_environments::{companies, local_models, model_servers};
use gwt::github_apps::keys::OsSecretStore;
use gwt::{
    knowledge_launch_target_branch_name, KnowledgeKind, LaunchWizardCompletion,
    LaunchWizardContext, LaunchWizardHydration, LaunchWizardLaunchPath, LaunchWizardLaunchRequest,
    LaunchWizardState, LaunchWizardView, LinkedIssueKind,
};
use gwt_agent::model_connection::OtherCompany;
use uuid::Uuid;

/// Longest a CLI update started from the launch wizard may run.
const WIZARD_AGENT_UPDATE_TIMEOUT: std::time::Duration = gwt::agent_maintenance::INSTALL_TIMEOUT;

/// CLI updates are maintenance commands, never launch/profile-save requests.
/// This runs entirely on the worker, including the fresh version probe.
fn run_wizard_agent_update(
    agent_id: &str,
    config: &gwt::ShellLaunchConfig,
    config_path: Option<&Path>,
    timeout: std::time::Duration,
) -> Result<gwt::AgentOption, String> {
    let config_path = config_path
        .map(Path::to_path_buf)
        .map(Ok)
        .unwrap_or_else(|| {
            gwt::profile_dispatch::config_path().map_err(|error| error.to_string())
        })?;
    let (env, remove_env) = gwt_agent::LaunchEnvironment::from_active_profile(
        &config_path,
        gwt_agent::LaunchRuntimeTarget::Host,
    )?
    .into_parts();
    // Windows does not tell the case of a name apart.
    let taken_away =
        |key: &str| (config.remove_env.iter()).any(|name| name.eq_ignore_ascii_case(key));
    let program = config
        .command_override
        .as_deref()
        .ok_or("Update command is unavailable")?;
    let mut options = gwt_core::process_console::SpawnOptions::new(format!("{agent_id} update"))
        .forward_output(false);
    for (key, value) in env.iter().filter(|(key, _)| !taken_away(key)) {
        options = options.env(key, value);
    }
    for key in remove_env.iter().chain(&config.remove_env) {
        options = options.env_remove(key);
    }
    if let Some(cwd) = &config.working_dir {
        options = options.current_dir(cwd);
    }
    // A stalled updater would keep the wizard at "Updating" for good.
    let output = gwt_core::process_console::spawn_logged_blocking_with_deadline(
        &gwt_core::process_console::global(),
        gwt_core::process_console::ProcessKind::AgentBootstrap,
        program,
        config.command_args_override.as_deref().unwrap_or_default(),
        options,
        std::time::Instant::now() + timeout,
    )
    .map_err(|error| {
        if error.kind() == std::io::ErrorKind::TimedOut {
            format!(
                "{agent_id} updater did not finish within {} seconds and was stopped",
                timeout.as_secs()
            )
        } else {
            error.to_string()
        }
    })?;
    if !output.success() {
        let detail = if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        return Err(format!(
            "{agent_id} updater exited with {}: {}",
            output.exit_code.map_or_else(
                || "no exit code".to_string(),
                |code| format!("exit code {code}")
            ),
            detail.trim()
        ));
    }
    let detected = gwt_agent::AgentDetector::detect_by_command_with_environment(
        agent_id,
        &env,
        &remove_env,
        config.working_dir.as_deref(),
    )
    .filter(|agent| agent.version.is_some())
    .ok_or_else(|| {
        format!("{agent_id} updated, but its installed version could not be detected")
    })?;
    gwt::build_builtin_agent_options(vec![detected])
        .into_iter()
        .find(|agent| agent.id == agent_id)
        .ok_or_else(|| format!("Unknown updated agent: {agent_id}"))
}

use crate::{ShellLaunchConfig, UserEvent};
use gwt::project_runtime::continuation::{
    provider_conversation_availability, provider_conversation_availability_with_grok_home,
    session_matches_project_state, ProviderConversationAvailability,
};

fn linked_issue_kind_from_knowledge(kind: KnowledgeKind) -> LinkedIssueKind {
    match kind {
        KnowledgeKind::Issue => LinkedIssueKind::Issue,
        KnowledgeKind::Spec => LinkedIssueKind::Spec,
    }
}

fn launch_wizard_open_error(
    client_id: &str,
    title: &str,
    message: impl Into<String>,
) -> OutboundEvent {
    OutboundEvent::reply(
        client_id.to_string(),
        BackendEvent::LaunchWizardOpenError {
            title: title.to_string(),
            message: message.into(),
        },
    )
}

fn launch_agent_open_error(client_id: &str, message: impl Into<String>) -> Vec<OutboundEvent> {
    vec![launch_wizard_open_error(client_id, "Launch Agent", message)]
}

/// Why a start from the one sheet did not open.
pub(super) fn start_by_hand_error(
    client_id: &str,
    message: impl Into<String>,
) -> Vec<OutboundEvent> {
    vec![launch_wizard_open_error(
        client_id,
        "Start by hand",
        message,
    )]
}

fn start_work_open_error(client_id: &str, message: impl Into<String>) -> Vec<OutboundEvent> {
    vec![launch_wizard_open_error(client_id, "Start Work", message)]
}

fn manual_holder_fingerprint(
    owner: gwt::cli::execution_state::ExecutionOwnerKey,
    identity: &gwt_agent::SessionExecutionIdentity,
    runtime_incarnation: Option<u64>,
) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        owner.kind.as_str(),
        owner.number,
        identity.execution_binding.identity.generation_id,
        identity.execution_binding.identity.binding_id,
        identity.session_id,
        identity.execution_binding.capability_generation,
        runtime_incarnation.map_or_else(|| "remote".to_string(), |value| value.to_string()),
    )
}

fn manual_generation_operation_id(
    owner: gwt::cli::execution_state::ExecutionOwnerKey,
    binding: &gwt_agent::ExecutionBindingIdentity,
    predecessor_kind: gwt_agent::ManualLaunchSuccessorPredecessor,
    attempts: &[gwt::cli::execution_state::ContinuationAttempt],
) -> String {
    let base = manual_holder_operation_id(
        &format!(
            "{}:{}:{}:{}",
            owner.kind.as_str(),
            owner.number,
            binding.generation_id,
            binding.ledger_head_hash
        ),
        predecessor_kind,
    );
    let mut operation_id = base.clone();
    // A new user launch advances only past a durably cancelled operation.
    // Deriving its identity from that candidate preserves retries across Host
    // restarts; Prepared/Activated operations still replay their exact request.
    while let Some(attempt) = attempts
        .iter()
        .rev()
        .find(|attempt| attempt.request.operation_id == operation_id)
    {
        if attempt.status != gwt::cli::execution_state::ContinuationAttemptStatus::Aborted {
            break;
        }
        operation_id = format!("{base}:retry:{}", attempt.candidate_generation_id);
    }
    operation_id
}

fn manual_holder_operation_id(
    fingerprint: &str,
    predecessor_kind: gwt_agent::ManualLaunchSuccessorPredecessor,
) -> String {
    let kind = match predecessor_kind {
        gwt_agent::ManualLaunchSuccessorPredecessor::Blocked => "blocked",
        gwt_agent::ManualLaunchSuccessorPredecessor::Completed => "completed",
        gwt_agent::ManualLaunchSuccessorPredecessor::ExactTerminalActive => "active-terminal",
    };
    format!("manual-launch-successor:{kind}:{fingerprint}")
}

/// SPEC #3914 FR-007: the profile chosen for one silent launch, plus the
/// candidates ranked ahead of it that were passed over (empty for the head).
#[derive(Debug, Clone)]
struct SchedulerLaunchProfileChoice {
    profiles: gwt::LaunchWizardPreviousProfiles,
    selected_agent_id: Option<String>,
    selected_agent_member_id: Option<String>,
    skipped: Vec<gwt::LaunchProfileSkip>,
}

/// SPEC #3914 FR-007: make a non-head selection visible, with the reason each
/// earlier candidate was passed over. `None` when the pool head launched, so
/// both the fresh-launch and the exact-Resume paths can append it verbatim.
fn scheduler_non_head_selection_toast(
    context: &super::ProjectContext,
    issue_number: u64,
    selected_agent_id: Option<&str>,
    skipped_candidates: &[gwt::LaunchProfileSkip],
) -> Option<OutboundEvent> {
    let selected_agent_id = selected_agent_id?;
    if skipped_candidates.is_empty() {
        return None;
    }
    let reasons = skipped_candidates
        .iter()
        .map(|skip| skip.reason.as_str())
        .collect::<Vec<_>>()
        .join("; ");
    tracing::info!(
        issue = issue_number,
        agent = %selected_agent_id,
        reasons = %reasons,
        "Issues selected a non-head launch candidate"
    );
    Some(OutboundEvent::project(
        context.project_key.clone(),
        BackendEvent::SchedulerToast {
            host_notice: false,
            notification_transition: None,
            notification_transition_id: None,
            level: "info".to_string(),
            message: format!("Issue #{issue_number} launches with {selected_agent_id}: {reasons}"),
            issue_number: Some(issue_number),
        },
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_knowledge_launch_wizard_session_from_inputs(
    context: &super::ProjectContext,
    project_root: &Path,
    base_branch_name: &str,
    issue_number: u64,
    linked_issue_kind: LinkedIssueKind,
    previous_profiles: gwt::LaunchWizardPreviousProfiles,
    cache: &LaunchWizardMemoryCache,
    live_sessions: Vec<gwt::LiveSessionEntry>,
) -> LaunchWizardSession {
    let tab_id = context.tab_id.as_str();
    // #3426: the unified Issue surface preset collapses SPEC entries to
    // LinkedIssueKind::Issue, so re-canonicalize the kind from the cached
    // label evidence before it seeds the Work owner label. Absent evidence
    // keeps the caller-declared kind. This stays scoped to the owner label:
    // `linked_issue_kind` also drives `show_linked_issue` and the manual
    // branch suffix, and flipping those from a cache label would hide the
    // wizard's Linked issue section and seed `spec-N` instead of the
    // unified `issue-N` branch convention.
    let canonical_owner_kind =
        match gwt::cli::execution_state::detect_owner_kind_evidence(project_root, issue_number) {
            Some(gwt::cli::execution_state::ExecutionOwnerKind::Spec) => LinkedIssueKind::Spec,
            Some(gwt::cli::execution_state::ExecutionOwnerKind::Issue) => LinkedIssueKind::Issue,
            None => linked_issue_kind,
        };
    let base_branch_name = normalize_branch_name(base_branch_name);
    let target_branch_name = knowledge_launch_target_branch_name(linked_issue_kind, issue_number);
    let quick_start_root = project_root.to_path_buf();
    let quick_start_entries = Vec::new();
    let agent_options = cache.agent_options();
    let docker_context = None;
    let docker_service_status = gwt_docker::ComposeServiceStatus::NotFound;
    let wizard_id = Uuid::new_v4().to_string();
    // SPEC #3431 FR-070: this must be the spelling the durable execution
    // binding produces, not a display label. `workspace.ensure` compares
    // the two verbatim, so `SPEC #<n>` here wedges the Work forever.
    let owner_label = gwt::cli::execution_state::ExecutionOwnerKey {
        kind: match canonical_owner_kind {
            LinkedIssueKind::Issue => gwt::cli::execution_state::ExecutionOwnerKind::Issue,
            LinkedIssueKind::Spec => gwt::cli::execution_state::ExecutionOwnerKind::Spec,
        },
        number: issue_number,
    }
    .canonical_work_owner_label();
    let workspace_resume_context = Some(linked_issue_workspace_context(
        project_root,
        issue_number,
        owner_label,
    ));
    let mut wizard = LaunchWizardState::open_knowledge_launch_with_previous_profiles(
        LaunchWizardContext {
            selected_branch: synthetic_branch_entry(&base_branch_name),
            normalized_branch_name: target_branch_name,
            worktree_path: None,
            quick_start_root,
            live_sessions,
            docker_context,
            docker_service_status,
            linked_issue_number: Some(issue_number),
            linked_issue_kind: Some(linked_issue_kind),
            ultracode_supported: cache.claude_ultracode_supported(),
            claude_workflows_enabled: cache.claude_workflows_enabled(),
        },
        base_branch_name,
        agent_options,
        quick_start_entries,
        previous_profiles,
    );
    AppRuntime::offer_launch_accounts(&mut wizard);
    wizard.mark_runtime_context_unresolved();
    LaunchWizardSession {
        project_context: context.clone(),
        tab_id: tab_id.to_string(),
        wizard_id,
        wizard,
        workspace_resume_context,
        agent_kanban_target: None,
        auto_submit_after_runtime_resolution: None,
        scheduler_profile_save: None,
        scheduler_launch_issue_number: None,
        origin: super::LaunchWizardOrigin::Knowledge,
        manual_holder_intent: None,
    }
}

fn resolve_silent_scheduler_launch_request_with_cache(
    cache: &LaunchWizardMemoryCache,
    session: &mut LaunchWizardSession,
    project_root: &Path,
    previous_profiles: gwt::LaunchWizardPreviousProfiles,
    prepared_hydration: Option<LaunchWizardHydration>,
) -> Result<LaunchWizardLaunchRequest, String> {
    let completion = session.wizard.completion.take().ok_or_else(|| {
        session
            .wizard
            .error
            .clone()
            .unwrap_or_else(|| "Issues launch settings are incomplete".to_string())
    })?;
    let completion = match completion {
        LaunchWizardCompletion::ResolveRuntime(_config) => {
            let branch_name = session.wizard.branch_name.clone();
            let preferred_agent_id = previous_profiles.preferred_agent_id().map(str::to_string);
            let mut hydration = match prepared_hydration {
                Some(hydration) => hydration,
                None => resolve_launch_wizard_runtime_context_hydration(
                    project_root,
                    branch_name,
                    cache.clone(),
                )?,
            };
            // A silent fresh fallback must use the current saved Monitor
            // profile, not a target-branch Quick Start Session. Leaving
            // these entries populated lets the predecessor conversation
            // overwrite the selected provider/model during hydration.
            hydration.quick_start_entries.clear();
            hydration.previous_profiles = Some(previous_profiles);
            session.wizard.apply_runtime_context(hydration);
            if let Some(agent_id) = preferred_agent_id {
                session
                    .wizard
                    .apply(gwt::LaunchWizardAction::SetAgent { agent_id });
            }
            session
                .wizard
                .apply(gwt::LaunchWizardAction::UseStartMethod {
                    method: gwt::LaunchWizardStartMethodKind::StartWithLastSettings,
                });
            session.wizard.completion.take().ok_or_else(|| {
                session
                    .wizard
                    .error
                    .clone()
                    .unwrap_or_else(|| "Issues launch settings are incomplete".to_string())
            })?
        }
        completion => completion,
    };
    match completion {
        LaunchWizardCompletion::Launch(config) => Ok(*config),
        LaunchWizardCompletion::UpdateAgent { .. } => {
            Err("A CLI update is not an Issues launch".to_string())
        }
        LaunchWizardCompletion::FocusWindow { window_id } => Err(format!(
            "Issues launch resolved to existing window {window_id}"
        )),
        LaunchWizardCompletion::Cancelled => Err("Issues launch was cancelled".to_string()),
        LaunchWizardCompletion::ResolveRuntime(_) => {
            Err("Issues launch runtime context is unresolved".to_string())
        }
    }
}

/// Issue #6096: re-evaluate a prepared launch against the current prefs,
/// provider usage and capacity. Launch facts survive when the prefs-derived
/// inputs and the admission decision are unchanged; otherwise the delivery is
/// marked stale so the GUI prepares it again from scratch.
fn pending_answered_handoff(prefs_path: &Path, issue_number: u64) -> std::io::Result<bool> {
    gwt::load_scheduler_prefs(prefs_path).map(|prefs| {
        prefs.autonomous_handoffs.iter().any(|handoff| {
            handoff.issue_number == issue_number
                && handoff.state == gwt::autonomous_handoff::AutonomousHandoffState::Resumed
                && handoff.delivered_at.is_none()
        })
    })
}

fn revalidate_scheduler_launch_prepared(
    prepared: &mut SchedulerLaunchPrepared,
    input: &super::launch::SchedulerSpawnAdmissionInput,
    previous: &super::launch::PreparedSchedulerSpawnAdmission,
    cache: &LaunchWizardMemoryCache,
    provider_usage: &[gwt_core::usage::ProviderUsage],
    profile_config_path: &Result<PathBuf, String>,
    auth_probe: fn(&str) -> gwt::scheduler::ProviderAuthState,
) {
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&prepared.request.project_root);
    // Answered handoffs carry no source facts: they keep their original prefs
    // stamp and only refresh the admission, as before Issue #6096.
    if let Some(expected) = prepared.source_facts.as_ref() {
        // Stamp before reading, so a rewrite during the reads is seen as newer.
        prepared.prefs_stamp = super::scheduler_prefs_stamp(&prefs_path);
        if let Some(rejection) = expected.answer_profile_expectation.as_ref() {
            let prefs = match gwt::load_scheduler_prefs(&prefs_path) {
                Ok(prefs) => prefs,
                Err(error) => {
                    prepared.delivery.result = Err(error.to_string());
                    prepared.delivery.admission = None;
                    return;
                }
            };
            if monitor_answer_profile_changed(rejection, &prefs) {
                prepared.rejection = Some(rejection.clone());
                prepared.delivery.admission = None;
                return;
            }
        }
        let current = SchedulerLaunchSourceFacts::read(
            cache,
            provider_usage,
            &prepared.request,
            profile_config_path,
            expected.codex_preflight.clone(),
            auth_probe,
        );
        if current != *expected || !expected.base_branch_is_current(&prepared.request.project_root)
        {
            prepared.delivery.result =
                Err(super::launch::SCHEDULER_SPAWN_ADMISSION_STALE.to_string());
            prepared.delivery.admission = None;
            return;
        }
        if let Ok(prefs) = gwt::load_scheduler_prefs(&prefs_path) {
            prepared.delivery.autonomous_mode = prefs.autonomous_mode;
        }
    }
    prepared.delivery.admission = Some(input.refresh(previous));
}

fn scheduler_prepared_prefs_path(context: &super::ProjectContext) -> PathBuf {
    gwt_core::paths::gwt_project_dir(&context.project_key).join("project-state/issue-monitor.json")
}

struct SchedulerGuiPhase {
    phase: &'static str,
    issue_number: u64,
    delivery_id: Option<String>,
    elapsed_ms: f64,
    prefs_stamp_elapsed_ms: Option<f64>,
    captured_at: gwt_core::timestamp::UtcTimestamp,
}

impl SchedulerGuiPhase {
    fn emit(&self) {
        tracing::info!(target: "gwt.launch.timing", phase = self.phase,
            issue_number = self.issue_number, delivery_id = self.delivery_id.as_deref().unwrap_or("none"),
            elapsed_ms = self.elapsed_ms, prefs_stamp_elapsed_ms = self.prefs_stamp_elapsed_ms,
            captured_at = %self.captured_at.to_rfc3339(), thread = "gui", emitter = "worker",
            "Issues launch phase");
    }
}

/// Measure on the GUI; format optional diagnostics on the existing worker.
pub(super) struct SchedulerGuiPhases {
    started: std::time::Instant,
    spawner: super::BlockingTaskSpawner,
    span: tracing::Span,
    phases: Vec<SchedulerGuiPhase>,
}

impl SchedulerGuiPhases {
    pub(super) fn new(spawner: super::BlockingTaskSpawner) -> Self {
        Self {
            started: std::time::Instant::now(),
            spawner,
            span: tracing::Span::current(),
            phases: Vec::new(),
        }
    }

    pub(super) fn record(
        &mut self,
        phase: &'static str,
        issue_number: u64,
        delivery_id: Option<&str>,
        prefs_stamp_elapsed_ms: Option<f64>,
    ) {
        let now = std::time::Instant::now();
        let row = SchedulerGuiPhase {
            phase,
            issue_number,
            delivery_id: delivery_id.map(str::to_owned),
            elapsed_ms: now.duration_since(self.started).as_secs_f64() * 1000.0,
            prefs_stamp_elapsed_ms,
            captured_at: gwt_core::timestamp::UtcTimestamp::now(),
        };
        self.phases.push(row);
        self.started = now;
    }
}

impl Drop for SchedulerGuiPhases {
    fn drop(&mut self) {
        if self.phases.is_empty() {
            return;
        }
        let phases = std::mem::take(&mut self.phases);
        let span = self.span.clone();
        // Diagnostics are best effort; never panic or format synchronously
        // when a worker cannot be scheduled during shutdown/failure handling.
        let _ = self.spawner.try_spawn(move || {
            span.in_scope(|| {
                for phase in phases {
                    phase.emit();
                }
            });
        });
    }
}

fn record_scheduler_gui_phase(
    phase: &'static str,
    started: &mut SchedulerGuiPhases,
    issue_number: u64,
    delivery_id: Option<&str>,
) {
    record_scheduler_gui_phase_with_prefs(phase, started, issue_number, delivery_id, None);
}

fn record_scheduler_gui_phase_with_prefs(
    phase: &'static str,
    started: &mut SchedulerGuiPhases,
    issue_number: u64,
    delivery_id: Option<&str>,
    prefs_stamp_elapsed_ms: Option<f64>,
) {
    started.record(phase, issue_number, delivery_id, prefs_stamp_elapsed_ms);
}

fn record_scheduler_worker_phase(phase: &'static str, started: &mut std::time::Instant) {
    let now = std::time::Instant::now();
    tracing::info!(target: "gwt.launch.timing", phase, elapsed_ms = now.duration_since(*started).as_millis() as u64, thread = "worker", "Issues launch phase");
    *started = now;
}

/// The configured review model, when `reviewer` is the tool that did the work.
/// It is a model of that tool, and another one does not know it
/// (launch-profile-candidate-pool FR-013).
pub(super) fn review_model_for_tool(
    project_root: &Path,
    issue_number: u64,
    reviewer: &str,
    configured: Option<String>,
) -> Option<String> {
    configured.filter(|_| {
        gwt::work_results::last_tool(project_root, issue_number).is_none_or(|tool| tool == reviewer)
    })
}

struct SilentSchedulerLaunchRequest {
    issue_number: u64,
    linked_issue_kind: gwt::LinkedIssueKind,
    review_dispatch: Option<std::sync::Arc<gwt::AutonomousReviewDispatch>>,
    review_model: Option<String>,
    delivery_id: Option<String>,
    launch_session_strategy: gwt::SchedulerLaunchSessionStrategy,
    reservation_id: Option<String>,
}

type SchedulerResumeHandoff = Result<Option<gwt::AutonomousHandoffResumption>, String>;

#[derive(Debug, Clone)]
struct PreparedSchedulerResume {
    session: gwt_agent::Session,
    saved_switch: bool,
    autonomous_handoff: Option<gwt::AutonomousHandoffResumption>,
    session_record: Result<Vec<u8>, std::io::ErrorKind>,
    config: gwt_agent::LaunchConfig,
    workspace_resume_context: super::WorkspaceResumeContext,
    execution_blocked: bool,
    worktree_exists: bool,
    autonomous_mode: bool,
    handoff_delivery: Option<(
        String,
        Result<Option<gwt::AutonomousHandoffDeliveryPreparation>, String>,
    )>,
}

#[derive(Debug, Clone, Default)]
struct PreparedSchedulerResumeAttempt {
    resume: Option<PreparedSchedulerResume>,
    // Preserve the preflight reason across the worker-to-GUI handoff.
    // No stored session and deliberately fresh launches stay silent.
    fresh_reason: Option<&'static str>,
}

#[derive(Debug, Clone)]
struct SchedulerLaunchFacts {
    base_branch: String,
    choice: SchedulerLaunchProfileChoice,
    fresh: Option<Result<(LaunchWizardSession, LaunchWizardLaunchRequest), String>>,
    resume: Result<PreparedSchedulerResumeAttempt, String>,
}

#[derive(Debug, Clone)]
struct PreparedSchedulerDelivery {
    result: Result<Box<SchedulerLaunchFacts>, String>,
    claim: Option<(
        String,
        Result<bool, gwt::runtime_daemon_events::SchedulerControlPublishError>,
    )>,
    admission: Option<Result<super::launch::PreparedSchedulerSpawnAdmission, String>>,
    existing_window: Option<(String, bool, bool)>,
    answered_handoff_pending: bool,
    autonomous_mode: bool,
}

impl PreparedSchedulerDelivery {
    fn reusable_fresh_launch(
        &self,
        strategy: gwt::SchedulerLaunchSessionStrategy,
    ) -> Option<Box<SchedulerLaunchFacts>> {
        if strategy != gwt::SchedulerLaunchSessionStrategy::FreshRequired {
            return None;
        }
        match self.result.as_ref().ok()? {
            facts
                if facts.fresh.as_ref().is_some_and(Result::is_ok)
                    && facts
                        .resume
                        .as_ref()
                        .is_ok_and(|attempt| attempt.resume.is_none()) =>
            {
                Some(facts.clone())
            }
            _ => None,
        }
    }

    fn unsubmitted_handoff_attempt(&self) -> Option<gwt::AutonomousHandoffDeliveryAttempt> {
        let resume = self
            .result
            .as_ref()
            .ok()?
            .resume
            .as_ref()
            .ok()?
            .resume
            .as_ref()?;
        match &resume.handoff_delivery.as_ref()?.1 {
            Ok(Some(gwt::AutonomousHandoffDeliveryPreparation::Ready(attempt))) => {
                Some(attempt.clone())
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SchedulerLaunchPrepared {
    context: super::ProjectContext,
    request: super::DeferredSchedulerLaunch,
    prefs_stamp: Option<super::SchedulerPrefsStamp>,
    provider_usage: Vec<gwt_core::usage::ProviderUsage>,
    delivery: PreparedSchedulerDelivery,
    /// Prefs-derived launch inputs, kept for a worker re-evaluation.
    source_facts: Option<SchedulerLaunchSourceFacts>,
    /// Issue #6096: a worker already re-evaluated these facts and admission
    /// against newer prefs, provider usage and capacity and found them equal.
    revalidated: bool,
    pub(super) rejection: Option<Box<gwt::project_runtime::events::OwnerMonitorLaunchRejection>>,
}

#[derive(Debug, Clone)]
pub(crate) struct SchedulerPreflightRejected {
    pub(super) context: super::ProjectContext,
    pub(super) operation_id: String,
    pub(super) delivery_id: Option<String>,
    pub(super) issue_number: u64,
    pub(super) result: Result<serde_json::Value, String>,
}

fn capture_monitor_preflight_rejection(
    request: &super::DeferredSchedulerLaunch,
    prefs: &gwt::SchedulerPrefs,
    sessions_dir: &Path,
    error: &str,
) -> Option<Box<gwt::project_runtime::events::OwnerMonitorLaunchRejection>> {
    let delivery_id = request.delivery_id.as_deref()?;
    let delivery = prefs.pending_launch_deliveries.iter().find(|delivery| {
        delivery.issue_number == request.issue_number && delivery.delivery_id == delivery_id
    })?;
    let handoff = prefs
        .autonomous_handoffs
        .iter()
        .find(|handoff| {
            handoff.issue_number == request.issue_number
                && handoff.state == gwt::autonomous_handoff::AutonomousHandoffState::Resumed
                && handoff.delivered_at.is_none()
        })
        .cloned();
    let preparation_exhausted =
        error == gwt::project_runtime::events::MONITOR_PREPARATION_EXHAUSTED;
    if !(preparation_exhausted && handoff.is_none())
        && !error.contains("provider_unauthenticated")
        && !(handoff.is_some()
            && error == "answered autonomous handoff native conversation is unavailable or foreign")
    {
        return None;
    }
    let source = match &handoff {
        Some(handoff) => Some(Box::new(
            gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", handoff.session_id)))
                .ok()?,
        )),
        None => None,
    };
    Some(Box::new(
        gwt::project_runtime::events::OwnerMonitorLaunchRejection {
            operation_id: uuid::Uuid::new_v4().to_string(),
            preparation_exhausted,
            refusal: None,
            expected_delivery: Some(Box::new(delivery.clone())),
            expected_profile: prefs.effective_launch_profiles().first().cloned(),
            expected_profile_readset: None,
            expected_handoff: handoff.map(Box::new),
            expected_session: source,
        },
    ))
}

/// The delivery behind a launch the GUI could not prepare. An answer that
/// waits for its Session keeps its own path.
fn capture_monitor_preparation_refusal(
    project_root: &Path,
    issue_number: u64,
    delivery_id: &str,
    error: String,
) -> Option<Box<gwt::project_runtime::events::OwnerMonitorLaunchRejection>> {
    let prefs =
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root)).ok()?;
    if prefs.autonomous_handoffs.iter().any(|handoff| {
        handoff.issue_number == issue_number
            && handoff.state == gwt::autonomous_handoff::AutonomousHandoffState::Resumed
            && handoff.delivered_at.is_none()
    }) {
        return None;
    }
    let delivery = prefs.pending_launch_deliveries.iter().find(|delivery| {
        delivery.issue_number == issue_number
            && delivery.delivery_id == delivery_id
            && delivery.materializer_id.is_none()
    })?;
    Some(Box::new(
        gwt::project_runtime::events::OwnerMonitorLaunchRejection {
            operation_id: uuid::Uuid::new_v4().to_string(),
            preparation_exhausted: false,
            refusal: Some(error),
            expected_delivery: Some(Box::new(delivery.clone())),
            expected_profile: None,
            expected_profile_readset: None,
            expected_handoff: None,
            expected_session: None,
        },
    ))
}

fn capture_monitor_answer_profile_expectation(
    request: &super::DeferredSchedulerLaunch,
    prefs: &gwt::SchedulerPrefs,
    preparation: &Result<Box<SchedulerLaunchFacts>, String>,
) -> Option<Box<gwt::project_runtime::events::OwnerMonitorLaunchRejection>> {
    if request.delivery_id.is_some() {
        return None;
    }
    let resume = preparation
        .as_ref()
        .ok()?
        .resume
        .as_ref()
        .ok()?
        .resume
        .as_ref()?;
    let resumption = resume.autonomous_handoff.as_ref()?;
    let handoff = prefs.autonomous_handoffs.iter().find(|handoff| {
        handoff.handoff_id == resumption.handoff_id
            && handoff.issue_number == request.issue_number
            && handoff.session_id == resume.session.id
            && handoff.state == gwt::autonomous_handoff::AutonomousHandoffState::Resumed
            && handoff.delivered_at.is_none()
            && matches!(
                handoff.delivery,
                gwt::autonomous_handoff::AutonomousHandoffDeliveryState::Pending
            )
            && gwt::scheduler::autonomous_handoff_answer_prompt(handoff) == resumption.prompt
    })?;
    Some(Box::new(
        gwt::project_runtime::events::OwnerMonitorLaunchRejection {
            operation_id: uuid::Uuid::new_v4().to_string(),
            preparation_exhausted: false,
            refusal: None,
            expected_delivery: None,
            expected_profile: prefs.effective_launch_profiles().first().cloned(),
            expected_profile_readset: Some((
                prefs.launch_profile.clone(),
                prefs.launch_profiles.clone(),
            )),
            expected_handoff: Some(Box::new(handoff.clone())),
            expected_session: Some(Box::new(resume.session.clone())),
        },
    ))
}

fn monitor_answer_profile_changed(
    expected: &gwt::project_runtime::events::OwnerMonitorLaunchRejection,
    prefs: &gwt::SchedulerPrefs,
) -> bool {
    expected
        .expected_profile_readset
        .as_ref()
        .is_some_and(|(head, pool)| prefs.launch_profile != *head || prefs.launch_profiles != *pool)
}

pub(crate) type SchedulerLaunchPreparationKey =
    (String, u64, u64, Option<String>, bool, Option<String>);

#[derive(Debug, Clone)]
pub(crate) struct SchedulerLaunchFactsPrefetched {
    context: super::ProjectContext,
    request: super::DeferredSchedulerLaunch,
    token: Uuid,
    reusable: Option<Box<SchedulerLaunchFacts>>,
}

enum SchedulerFactsPrefetch {
    NotStarted,
    Pending(Uuid),
    Finished,
}

pub(crate) struct PendingSchedulerLaunch {
    context: super::ProjectContext,
    request: super::DeferredSchedulerLaunch,
    reusable: Option<Box<SchedulerLaunchFacts>>,
    prefetch: SchedulerFactsPrefetch,
    wait_reason: Option<&'static str>,
}

impl PendingSchedulerLaunch {
    /// Issue #8971: the queue is evaluated far more often than a wait changes,
    /// so record why a launch waits only when the reason does.
    fn record_wait(&mut self, reason: &'static str) {
        if self.wait_reason.replace(reason) != Some(reason) {
            tracing::info!(target: "gwt.launch.timing", issue_number = self.request.issue_number,
                delivery_id = self.request.delivery_id.as_deref().unwrap_or("none"),
                reason, "Issues launch waiting");
        }
    }
}

fn scheduler_launch_preparation_key(
    context: &super::ProjectContext,
    request: &super::DeferredSchedulerLaunch,
) -> SchedulerLaunchPreparationKey {
    (
        context.tab_id.clone(),
        context.generation,
        request.issue_number,
        request.delivery_id.clone(),
        request.launch_session_strategy == gwt::SchedulerLaunchSessionStrategy::FreshRequired,
        // Each additional launch of an Issue is its own request (Issue #8950).
        request.reservation_id.clone(),
    )
}

fn scheduler_resume_handoff(project_root: &Path, issue_number: u64) -> SchedulerResumeHandoff {
    gwt::pending_autonomous_handoff_resumption_from_prefs(
        &gwt::scheduler_prefs_path_for_repo_path(project_root),
        issue_number,
    )
    .map_err(|error| format!("failed to read the autonomous handoff answer: {error}"))
}

type SchedulerLaunchSelection = (gwt::LaunchWizardPreviousProfiles, Option<String>);

/// Issue #6096: the prefs-derived inputs a prepared launch consumed (profile,
/// member selection and autonomous handoff). Rechecking these, instead of the
/// whole prefs file, lets a busy project's unrelated rewrites keep the launch.
#[derive(Debug, Clone)]
struct SchedulerLaunchSourceFacts {
    selection: Result<SchedulerLaunchSelection, String>,
    handoff: SchedulerResumeHandoff,
    /// Successful launch facts validate their Git base separately from prefs.
    /// Answers and rejected preparations do not need another Git lookup.
    base_branch: Option<String>,
    /// Issue #6299: the host Codex preflight this delivery already ran. It is
    /// not a prefs-derived input, so it is reused, never compared.
    codex_preflight: SchedulerCodexPreflightMemo,
    /// Captured once before any immutable launch command, never refreshed.
    answer_profile_expectation:
        Option<Box<gwt::project_runtime::events::OwnerMonitorLaunchRejection>>,
}

impl PartialEq for SchedulerLaunchSourceFacts {
    fn eq(&self, other: &Self) -> bool {
        self.selection == other.selection && self.handoff == other.handoff
    }
}

/// Issue #6299: one Codex configuration preflight per profile per delivery.
/// Re-checking prefs-derived facts must not re-run a slow host probe, which
/// on a loaded host spends the launch's window-creation budget.
#[derive(Debug, Clone, Default)]
struct SchedulerCodexPreflightMemo(Option<(gwt::LaunchWizardPreviousProfile, Option<String>)>);

impl SchedulerCodexPreflightMemo {
    fn check(
        &mut self,
        profile: Option<&gwt::LaunchWizardPreviousProfile>,
        probe: impl FnOnce() -> Result<Option<String>, String>,
    ) -> Result<Option<String>, String> {
        if let (Some(profile), Some((checked, outcome))) = (profile, self.0.as_ref()) {
            if checked == profile {
                return Ok(outcome.clone());
            }
        }
        let outcome = probe()?;
        if let Some(profile) = profile {
            self.0 = Some((profile.clone(), outcome.clone()));
        }
        Ok(outcome)
    }
}

impl SchedulerLaunchSourceFacts {
    fn base_branch_is_current(&self, project_root: &Path) -> bool {
        self.base_branch.as_ref().is_none_or(|expected| {
            gwt::scheduler::scheduler_implementation_base_branch(project_root)
                .is_ok_and(|current| current == *expected)
        })
    }

    fn read(
        cache: &LaunchWizardMemoryCache,
        provider_usage_accounts: &[gwt_core::usage::ProviderUsage],
        request: &super::DeferredSchedulerLaunch,
        profile_config_path: &Result<PathBuf, String>,
        mut codex_preflight: SchedulerCodexPreflightMemo,
        auth_probe: fn(&str) -> gwt::scheduler::ProviderAuthState,
    ) -> Self {
        let issue_number = request.issue_number;
        let selection = scheduler_preparation_choice(
            cache,
            provider_usage_accounts,
            request,
            profile_config_path,
            &mut codex_preflight,
            auth_probe,
        )
        .map(|choice| (choice.profiles, choice.selected_agent_member_id));
        Self {
            selection,
            handoff: scheduler_resume_handoff(&request.project_root, issue_number),
            base_branch: None,
            codex_preflight,
            answer_profile_expectation: None,
        }
    }
}

fn scheduler_preparation_choice(
    cache: &LaunchWizardMemoryCache,
    provider_usage_accounts: &[gwt_core::usage::ProviderUsage],
    request: &super::DeferredSchedulerLaunch,
    profile_config_path: &Result<PathBuf, String>,
    codex_preflight: &mut SchedulerCodexPreflightMemo,
    auth_probe: fn(&str) -> gwt::scheduler::ProviderAuthState,
) -> Result<SchedulerLaunchProfileChoice, String> {
    // Whether a local model takes part is known only from its server.
    model_servers::look_at_local_models(&OsSecretStore::MODEL_KEYS);
    let kept = local_model_that_keeps(request)?;
    let elsewhere = |tool: &str| kept.as_deref().is_some_and(|kept| kept != tool);
    let choice = scheduler_owner_launch_profile_choice(
        cache,
        provider_usage_accounts,
        request,
        None,
        auth_probe,
        &elsewhere,
    )?;
    let preferred_profile = choice.profiles.preferred_profile();
    let config_error = codex_preflight.check(preferred_profile, || {
        scheduler_codex_config_error(preferred_profile, request, profile_config_path)
    })?;
    let Some(config_error) = config_error else {
        return Ok(choice);
    };
    scheduler_owner_launch_profile_choice(
        cache,
        provider_usage_accounts,
        request,
        Some(&config_error),
        auth_probe,
        &elsewhere,
    )
}

/// The local model that this start is for alone, because the person put the
/// work there (tools-and-accounts FR-059). An error says why it waits.
fn local_model_that_keeps(
    request: &super::DeferredSchedulerLaunch,
) -> Result<Option<String>, String> {
    use local_models::KeptWork;
    let (root, number) = (&request.project_root, request.issue_number);
    if request.launch_session_strategy == gwt::SchedulerLaunchSessionStrategy::ExplicitAlongside {
        return Ok(None);
    }
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(root);
    let prefs = gwt::load_scheduler_prefs(&prefs_path).map_err(|error| error.to_string())?;
    // A conversation can go on only where it is.
    let goes_on = |tool: &str, reason: fn(&str) -> String| match local_models::why_stopped_now(
        &OsSecretStore::MODEL_KEYS,
        tool,
    ) {
        Some(why) => Err(gwt::scheduler::no_agent_ready_refusal(&reason(&why))),
        None => Ok(None),
    };
    if let Some(tool) = local_models::answer_goes_to(number, &prefs) {
        return goes_on(&tool, local_models::answer_wait_reason);
    }
    let Some(tool) = local_models::kept_on(root, number, &prefs) else {
        return Ok(None);
    };
    match local_models::kept_work(&tool, number, &prefs) {
        KeptWork::StartsThere => Ok(Some(tool)),
        KeptWork::Waits(why) => Err(gwt::scheduler::no_agent_ready_refusal(&why)),
        // Its conversation can go on there all the same.
        KeptWork::IsThePersons(_)
            if request.launch_session_strategy
                == gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe =>
        {
            goes_on(&tool, local_models::kept_wait_reason)
        }
        KeptWork::IsThePersons(why) => Err(gwt::scheduler::no_agent_ready_refusal(&why)),
    }
}

/// Refuses a new conversation with `tool` for work that the person put on a
/// local model, where its own conversation could not go on.
fn refuse_to_leave_a_local_model(
    project_root: &Path,
    issue_number: u64,
    tool: &str,
) -> Result<(), String> {
    use local_models::KeptWork;
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
    let prefs = gwt::load_scheduler_prefs(&prefs_path).map_err(|error| error.to_string())?;
    let kept = local_models::kept_on(project_root, issue_number, &prefs);
    let Some(kept) = kept.filter(|kept| kept != tool) else {
        return Ok(());
    };
    match local_models::kept_work(&kept, issue_number, &prefs) {
        // The next try chooses it.
        KeptWork::StartsThere => Err(super::launch::SCHEDULER_SPAWN_ADMISSION_STALE.to_string()),
        KeptWork::Waits(why) | KeptWork::IsThePersons(why) => {
            Err(gwt::scheduler::no_agent_ready_refusal(&why))
        }
    }
}

/// Worker-only probe; preview selectors never execute provider commands.
fn scheduler_codex_config_error(
    profile: Option<&gwt::LaunchWizardPreviousProfile>,
    request: &super::DeferredSchedulerLaunch,
    profile_config_path: &Result<PathBuf, String>,
) -> Result<Option<String>, String> {
    let Some(profile) = profile.filter(|profile| {
        profile.agent_id.eq_ignore_ascii_case("codex")
            && profile.runtime_target == gwt_agent::LaunchRuntimeTarget::Host
    }) else {
        return Ok(None);
    };
    let branch =
        knowledge_launch_target_branch_name(request.linked_issue_kind, request.issue_number);
    let cwd = launch_runtime_worktrees(&request.project_root)
        .and_then(|worktrees| crate::usable_worktree_path_for_branch(&worktrees, &branch))
        .unwrap_or_else(|| request.project_root.clone());
    let mut builder = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Codex)
        .working_dir(&cwd)
        .fast_mode(profile.fast_mode)
        .codex_speed(profile.codex_speed);
    if let Some(model) = &profile.model {
        builder = builder.model(model);
    }
    if let Some(reasoning) = &profile.reasoning {
        builder = builder.reasoning_level(reasoning);
    }
    let mut config = builder.build();
    gwt_agent::LaunchEnvironment::for_project(
        profile_config_path.as_ref().map_err(Clone::clone)?,
        &request.project_root,
        gwt_agent::LaunchRuntimeTarget::Host,
    )?
    .with_project_root(&cwd)
    .apply_to_config(&mut config);
    match gwt_agent::check_codex_config(&config) {
        Ok(()) => Ok(None),
        Err(error) if gwt_agent::is_codex_config_preflight_failure(&error) => Ok(Some(error)),
        Err(error) => Err(error),
    }
}

/// The session this launch takes over from, when the work goes on with `tool`
/// only because the tool before it reached its usage limit (Issue #9052,
/// launch-resolver FR-024).
fn unfinished_predecessor(
    prefs: &gwt::SchedulerPrefs,
    cache: &LaunchWizardMemoryCache,
    project_root: &Path,
    branch: &str,
    issue_number: u64,
    tool: &str,
) -> Option<gwt_agent::Session> {
    cache
        .latest_resumable_branch_session(project_root, branch)
        .filter(|session| left_at_its_limit(prefs, session, issue_number, tool))
}

/// The tool a launch counts as: the company, where the model is one of its.
fn tool_of_profile(profile: &gwt::LaunchWizardPreviousProfile) -> String {
    companies::tool_of(&profile.agent_id, profile.model.as_deref())
}

fn left_at_its_limit(
    prefs: &gwt::SchedulerPrefs,
    session: &gwt_agent::Session,
    issue_number: u64,
    tool: &str,
) -> bool {
    let before = companies::tool_of_session(session);
    !local_models::runs(session)
        && session.linked_issue_number == Some(issue_number)
        && !before.eq_ignore_ascii_case(tool.trim())
        && prefs
            .launch_admission_provider_quota_holds()
            .keys()
            .any(|held| held.eq_ignore_ascii_case(&before))
}

/// The next session has a conversation of its own, so it is told where the work
/// stands instead.
fn append_handover(prompt: String, before: Option<&gwt_agent::Session>) -> String {
    let Some(before) = before else {
        return prompt;
    };
    format!(
        "{prompt}\n\nThis session takes over unfinished work. {} reached its usage limit while it was working on this Issue (gwt Session {}), and its conversation cannot be carried over. Before you change anything, run `handover.read` for that conversation, and read the Issue with its latest comments, the commits on this branch, and `git status` and `git diff` in this worktree. Uncommitted changes there are that session's unfinished work: keep them, check them and go on from them. Do not start over or discard them.",
        before.agent_id.display_name(),
        before.id,
    )
}

/// The launch prompt of an implementation, with the design rules of the project
/// and what the Issues it takes on decided about their design. Rules that
/// cannot be read do not keep the work from starting: the review reads them
/// again.
fn issue_launch_prompt(
    kind: gwt::LinkedIssueKind,
    project_root: &Path,
    base: &str,
    issue_number: u64,
    bundle: &[u64],
    delivery: gwt::scheduler::OwnerBranchDelivery,
) -> String {
    let mut numbers = vec![issue_number];
    numbers.extend_from_slice(bundle);
    let brief = gwt::design_catalog::brief_for_issues(
        project_root,
        base,
        &gwt::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root),
        &numbers,
    )
    .unwrap_or_else(|error| {
        tracing::warn!(issue_number, %error, "the launch prompt carries no design rules");
        None
    });
    let mut prompt = gwt::design_catalog::append_to_launch_prompt(
        gwt::scheduler_launch_prompt_for_base(kind, issue_number, base, delivery),
        brief.as_ref(),
    );
    prompt.push_str(&gwt::start_note::prompt_section(project_root, &numbers));
    prompt
}

/// Carry context from the exact completed slice; launch authority still comes
/// from the normal fresh successor transaction, never from Work metadata.
fn append_scheduler_completed_slice_handoff(
    prompt: String,
    project_root: &Path,
    branch: &str,
    issue_number: u64,
    strategy: gwt::SchedulerLaunchSessionStrategy,
) -> String {
    use gwt::cli::execution_state as execution;
    use gwt_core::workspace_projection as work;

    if strategy != gwt::SchedulerLaunchSessionStrategy::FreshRequired {
        return prompt;
    }
    let context = (|| {
        let (_, worktree) = launch_runtime_context_paths(project_root, branch);
        let worktree = worktree?;
        let owner = execution::current_generation_owner(&worktree).ok()??;
        if owner.number != issue_number {
            return None;
        }
        let ledger = execution::load_generation_ledger(&worktree, owner).ok()??;
        if ledger.current_effective_status() != Some(execution::ExecutionControlStatus::Completed) {
            return None;
        }
        let record = execution::load(&worktree).ok()??;
        if !execution::integrity_ok(&record)
            || record.owner_kind != owner.kind
            || record.owner_number != owner.number
            || record.status != execution::ExecutionControlStatus::Completed
        {
            return None;
        }
        let works = work::load_shared_workspace_work_items(project_root).ok()??;
        let work_id = work::current_work_id_for_launch(
            &works,
            project_root,
            Some(branch),
            Some(&worktree),
            None,
        )
        .ok()??;
        let item = works.work_items.iter().find(|item| item.id == work_id)?;
        if item.status_category != work::WorkspaceStatusCategory::Done
            || item.discarded
            || item.owner.as_deref()
                != Some(super::workspace::workspace_owner_label(owner).as_str())
            || !item
                .agents
                .iter()
                .any(|agent| agent.session_id == record.primary_session_id)
        {
            return None;
        }
        let summary = item
            .summary
            .as_deref()
            .or(item.progress_summary.as_deref())
            .and_then(gwt::project_runtime::continuation::sanitize_handoff_value);
        let next_action = item
            .latest_next_action()
            .and_then(gwt::project_runtime::continuation::sanitize_handoff_value);
        if summary.is_none() && next_action.is_none() {
            return None;
        }
        let predecessor = execution::current_execution_binding(&worktree, owner).ok()??;
        let mut lines = vec![
            "Completed slice handoff (context only)".to_string(),
            format!("Predecessor Work: {work_id}"),
            format!("Predecessor generation: {}", predecessor.generation_id),
            "Start the next slice with fresh authority. Re-read the current SPEC, plan and tasks before choosing the next incomplete acceptance criterion and minimal Plan; the predecessor notes below may be stale.".to_string(),
        ];
        for (label, value) in [
            ("Summary", summary),
            ("Next AC / minimal Plan", next_action),
        ] {
            if let Some(value) = value {
                lines.push(format!("{label}: {value}"));
            }
        }
        Some(lines.join("\n"))
    })();
    match context {
        Some(context) => format!("{prompt}\n\n{context}"),
        None => prompt,
    }
}

#[cfg(test)]
thread_local! {
    /// Launch facts prepared from scratch by this thread.
    pub(super) static SCHEDULER_LAUNCH_PREPARATIONS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

#[allow(clippy::too_many_arguments)]
fn prepare_scheduler_launch(
    context: &super::ProjectContext,
    live_sessions: Vec<gwt::LiveSessionEntry>,
    request: &super::DeferredSchedulerLaunch,
    cache: &LaunchWizardMemoryCache,
    sessions_dir: &Path,
    profile_config_path: &Result<PathBuf, String>,
    choice: SchedulerLaunchProfileChoice,
    auth_probe: fn(&str) -> gwt::scheduler::ProviderAuthState,
    handoff: SchedulerResumeHandoff,
) -> Result<SchedulerLaunchFacts, String> {
    #[cfg(test)]
    SCHEDULER_LAUNCH_PREPARATIONS.set(SCHEDULER_LAUNCH_PREPARATIONS.get() + 1);
    let mut phase_started = std::time::Instant::now();
    let project_root = &request.project_root;
    let base_branch = gwt::scheduler::scheduler_implementation_base_branch(project_root)?;
    record_scheduler_worker_phase("monitor_base_branch", &mut phase_started);
    let Some(profile) = choice.profiles.preferred_profile() else {
        return Ok(SchedulerLaunchFacts {
            base_branch,
            choice,
            fresh: None,
            resume: Ok(PreparedSchedulerResumeAttempt::default()),
        });
    };
    if scheduler_launch_provider_signed_out(profile, auth_probe) {
        return Err(gwt::scheduler::provider_unauthenticated_message(
            &profile.agent_id,
        ));
    }
    let tool = tool_of_profile(profile);
    let branch =
        knowledge_launch_target_branch_name(request.linked_issue_kind, request.issue_number);
    let resume = if request.launch_session_strategy
        != gwt::SchedulerLaunchSessionStrategy::ExplicitAlongside
        && (request.launch_session_strategy == gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe
            || handoff.as_ref().is_ok_and(|handoff| handoff.is_some()))
    {
        prepare_scheduler_resume(
            project_root,
            &branch,
            request.issue_number,
            request.linked_issue_kind,
            &tool,
            sessions_dir,
            cache,
            profile_config_path,
            request.delivery_id.as_deref(),
            handoff,
        )
    } else {
        Ok(PreparedSchedulerResumeAttempt::default())
    };
    if request.launch_session_strategy != gwt::SchedulerLaunchSessionStrategy::ExplicitAlongside
        && resume
            .as_ref()
            .is_ok_and(|attempt| attempt.resume.is_none())
    {
        refuse_to_leave_a_local_model(project_root, request.issue_number, &tool)?;
    }
    record_scheduler_worker_phase("monitor_resume_facts", &mut phase_started);
    let hydration =
        resolve_launch_wizard_runtime_context_hydration(project_root, branch, cache.clone())?;
    record_scheduler_worker_phase("monitor_runtime_hydration", &mut phase_started);
    let mut session = build_knowledge_launch_wizard_session_from_inputs(
        context,
        project_root,
        &base_branch,
        request.issue_number,
        request.linked_issue_kind,
        choice.profiles.clone(),
        cache,
        live_sessions,
    );
    record_scheduler_worker_phase("monitor_wizard_configuration", &mut phase_started);
    session.wizard.use_profile_launch_preferences();
    let delivery = gwt::scheduler_owner_branch_delivery(
        project_root,
        &base_branch,
        &session.wizard.branch_name,
    );
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
    let notes = gwt::scheduler_launch_delivery_notes(
        &prefs_path,
        request.issue_number,
        request.delivery_id.as_deref(),
    );
    let took_over_from = gwt::load_scheduler_prefs(&prefs_path)
        .ok()
        .and_then(|prefs| {
            unfinished_predecessor(
                &prefs,
                cache,
                project_root,
                &session.wizard.branch_name,
                request.issue_number,
                &tool,
            )
        });
    session
        .wizard
        .apply(gwt::LaunchWizardAction::SetInitialPrompt {
            value: append_handover(
                append_scheduler_completed_slice_handoff(
                    gwt::append_scheduler_delivery_notes(
                        issue_launch_prompt(
                            request.linked_issue_kind,
                            project_root,
                            &base_branch,
                            request.issue_number,
                            &notes.bundle,
                            delivery,
                        ),
                        request.issue_number,
                        &notes,
                    ),
                    project_root,
                    &session.wizard.branch_name,
                    request.issue_number,
                    request.launch_session_strategy,
                ),
                took_over_from.as_ref(),
            ),
        });
    record_scheduler_worker_phase("monitor_prompt", &mut phase_started);
    session
        .wizard
        .apply(gwt::LaunchWizardAction::UseStartMethod {
            method: gwt::LaunchWizardStartMethodKind::StartWithLastSettings,
        });
    let launch_request = resolve_silent_scheduler_launch_request_with_cache(
        cache,
        &mut session,
        project_root,
        choice.profiles.clone(),
        Some(hydration),
    )
    .map(|mut request| {
        if let (LaunchWizardLaunchRequest::Agent(config), Some(before)) =
            (&mut request, &took_over_from)
        {
            config.env_vars.insert(
                gwt::conversation_move::TOOK_OVER_FROM_ENV.into(),
                before.id.clone(),
            );
        }
        request
    });
    record_scheduler_worker_phase("monitor_launch_config", &mut phase_started);
    Ok(SchedulerLaunchFacts {
        base_branch,
        choice,
        fresh: Some(launch_request.map(|request| (session, request))),
        resume,
    })
}

/// SPEC #3200 Option A: build the independent-review agent's prompt from a
/// dispatch — the adversarial review prompt (criteria + diff as untrusted data,
/// bound to the reviewed SHA) plus the instruction to report the verdict back to
/// Issues daemon via the `ReviewVerdict` control for this exact SHA.
fn build_review_dispatch_prompt(dispatch: &gwt::AutonomousReviewDispatch) -> String {
    let mut base = gwt::scheduler_review::build_review_prompt(
        &dispatch.criteria_for_prompt(),
        &dispatch.reviewed_sha,
        &dispatch.diff,
    );
    if let Some(scope) = &dispatch.slice {
        base = format!(
            "{base}\n\n{}",
            gwt::scheduler_review::build_slice_review_prompt(dispatch.issue_number, scope)
        );
    }
    if let Some(design) = &dispatch.design {
        base = format!("{base}\n\n{}", gwt::design_catalog::review_prompt(design));
    }
    let prompt = format!(
        "{base}\n\nReview completion order for PR #{pr}: inspect the diff now, but before \
         finalizing or publishing a verdict, wait for all required CI checks to finish \
         using `gh pr checks {pr} --required --watch`. Pending, missing, or unreadable \
         CI evidence is a wait, never by itself a FAIL verdict. A completed CI failure \
         is evidence to evaluate; do not ignore it or turn it into PASS. Keep this \
         review pane active while waiting. After the wait, re-read PR #{pr}'s head SHA \
         and CI evidence, and re-evaluate every \
         acceptance criterion against the completed evidence. A merged PR with the \
         same head still needs its acceptance review. If the head changed or the PR \
         closed without merging, do not wait for the old head to return: report your \
         verdict for the originally reviewed SHA {sha} so the daemon's existing \
         head/closure gate can route recovery. Never review or approve the new head \
         under the old SHA.\n\n\
         After producing the refreshed verdict JSON, report it to Issues \
         daemon by running the gwtd JSON operation `issue.monitor.review_verdict` \
         with params {{\"issue_number\": {issue}, \"reviewed_sha\": \"{sha}\", \
         \"verdict_raw\": <the verdict JSON as a string>}}. The daemon re-judges the \
         verdict against the launch-time criteria; a verdict for any other SHA is \
         rejected. If the operation returns status `deferred`, no verdict was published: \
         keep this same pane active, wait for the stated condition, re-read head/CI, \
         re-evaluate the criteria, and retry with a refreshed verdict. Do not end the \
         review or escalate merely because CI is still pending. Status `obsolete` \
         means the review binding was superseded: stop this old review without \
         retrying or changing the current review.",
        issue = dispatch.issue_number,
        pr = dispatch.pr_number,
        sha = dispatch.reviewed_sha,
    );
    let Some(evidence) = &dispatch.merged_evidence else {
        return prompt;
    };
    format!(
        "{prompt}\n\nThis is a fresh review of already-merged source. Re-evaluate every acceptance criterion using the updated external evidence at {:?} (PM authorization comment {}). Preserve the previous FAIL, identified by {:?}. Add \"evidence_review_token\": {:?} to the verdict operation params.",
        evidence.review.evidence_revision,
        evidence.review.authorization_comment_id,
        evidence.review.previous_fail_id,
        evidence.verdict_token,
    )
}

use super::{
    combined_window_id, detect_wizard_docker_context_and_status, knowledge_error_event,
    knowledge_kind_for_preset, linked_issue_workspace_context, normalize_branch_name,
    preferred_issue_launch_branch, session_exact_resume_materializable, synthetic_branch_entry,
    workspace_projection_for_current_resume, workspace_resume_branch_exists,
    workspace_resume_branch_from_journal_project_root, workspace_resume_context_for_work_item,
    workspace_resume_context_from_journal, workspace_resume_context_from_projection,
    workspace_resume_owner_issue_number, AgentKanbanLaunchTarget, AppRuntime, BackendEvent,
    DispatchTarget, IssueLaunchWizardPrepared, LaunchFeedbackContext, LaunchWizardMemoryCache,
    LaunchWizardSession, OutboundEvent, SchedulerAgentSettingsSets, SchedulerProfileSaveContext,
    WindowPreset, WindowProcessStatus, WorkspaceResumeContext, WORKSPACE_OVERVIEW_JOURNAL_LIMIT,
};
use crate::usable_worktree_path_for_branch;

/// Issue #4911 AC-6: shown next to `−` and returned when the last set is
/// removed anyway.
const AGENT_SETTINGS_LAST_SET_REASON: &str =
    "At least one Agent Settings set is required: Issues needs an agent to launch.";
const AGENT_SETTINGS_ALL_AGENTS_USED_REASON: &str =
    "Every available agent already has an Agent Settings set.";
/// Issue #4911 AC-8: the form writes the whole pool, so it refuses to write
/// over a pool it did not open.
const AGENT_SETTINGS_CHANGED_ELSEWHERE_REASON: &str =
    "Scheduler settings changed in another window or through issue.monitor.profiles.set \
     while this form was open. Nothing was saved. Cancel and reopen the settings to edit the \
     current Agent Settings sets.";

/// The provider a set launches, keyed the way the saved pool dedupes it.
fn agent_settings_provider_key(agent_id: &str) -> String {
    gwt_agent::resolve_agent_id(agent_id)
        .map(|id| id.command().to_ascii_lowercase())
        .unwrap_or_else(|| agent_id.trim().to_ascii_lowercase())
}

/// Issue #4911 AC-7: the saved pool holds one candidate per provider and
/// silently drops a later duplicate, so the form refuses one instead.
fn agent_settings_duplicate_error(profiles: &[gwt::SchedulerLaunchProfile]) -> Option<String> {
    profiles.iter().enumerate().find_map(|(index, profile)| {
        let key = profile
            .agent_member_id
            .clone()
            .unwrap_or_else(|| agent_settings_provider_key(&profile.agent_id));
        profiles[..index]
            .iter()
            .position(|earlier| {
                earlier
                    .agent_member_id
                    .clone()
                    .unwrap_or_else(|| agent_settings_provider_key(&earlier.agent_id))
                    == key
            })
            .map(|earlier| {
                format!(
                    "Agent Settings {} and {} both use {}. An agent can appear in one set only; \
                     change or remove one of them.",
                    earlier + 1,
                    index + 1,
                    profile.agent_id
                )
            })
    })
}

/// A set for an agent the pool does not hold yet, resolved by the sparse rule
/// `issue.monitor.profiles.set` applies to `{agent_id}`: it inherits how the
/// first set is run, never its model.
fn new_agent_settings_profile(
    profiles: &[gwt::SchedulerLaunchProfile],
    agent_id: &str,
) -> Option<gwt::SchedulerLaunchProfile> {
    let patch = serde_json::from_value(serde_json::json!({ "agent_id": agent_id })).ok()?;
    gwt::merge_scheduler_profiles_set(profiles, profiles.first(), &[patch])
        .0
        .into_iter()
        .next()
}

/// The read-only rows of a set the form is not editing, in the vocabulary of
/// `issue.monitor.profiles` (`default` model, `auto` reasoning, `host`).
fn agent_settings_set_summary(
    profile: &gwt::SchedulerLaunchProfile,
    agents: &[gwt::AgentOption],
) -> Vec<gwt::LaunchWizardSummaryView> {
    let row = |label: &str, value: String| gwt::LaunchWizardSummaryView {
        label: label.to_string(),
        value,
    };
    let key = agent_settings_provider_key(&profile.agent_id);
    let detected_agent = agents
        .iter()
        .find(|agent| agent_settings_provider_key(&agent.id) == key);
    let agent = detected_agent.map_or_else(|| profile.agent_id.clone(), |agent| agent.name.clone());
    let mut rows = vec![
        row("Agent", agent),
        row(
            "Model",
            profile
                .model
                .clone()
                .unwrap_or_else(|| "default".to_string()),
        ),
        row(
            "Reasoning",
            profile
                .reasoning
                .clone()
                .unwrap_or_else(|| "auto".to_string()),
        ),
    ];
    if let Some(version) = detected_agent.and_then(|agent| agent.installed_version.as_ref()) {
        rows.push(row("Version", version.clone()));
    }
    rows.push(row(
        "Runtime",
        match (profile.runtime_target, profile.docker_service.as_deref()) {
            (gwt_agent::LaunchRuntimeTarget::Host, _) => "host".to_string(),
            (gwt_agent::LaunchRuntimeTarget::Docker, Some(service)) => format!("docker:{service}"),
            (gwt_agent::LaunchRuntimeTarget::Docker, None) => "docker".to_string(),
        },
    ));
    rows
}

impl SchedulerAgentSettingsSets {
    /// The sets as a save would write them. `open` is what the form reads for
    /// the open set right now; `runtime_chosen` says whether the form has been
    /// through its Runtime step, before which it reads Host for every set.
    fn resolved(
        &self,
        open: Option<gwt::SchedulerLaunchProfile>,
        runtime_chosen: bool,
    ) -> Vec<gwt::SchedulerLaunchProfile> {
        let mut profiles = self.profiles.clone();
        let (Some(open), Some(slot)) = (open, profiles.get_mut(self.active)) else {
            return profiles;
        };
        let same_agent = agent_settings_provider_key(&slot.agent_id)
            == agent_settings_provider_key(&open.agent_id);
        // A model or reasoning level only means something for the agent it was
        // chosen for, so a set whose agent changed takes the form's as they are.
        let opened_as = self.opened_as.as_ref().filter(|_| same_agent);
        type Same = fn(&gwt::SchedulerLaunchProfile, &gwt::SchedulerLaunchProfile) -> bool;
        let edited = |same: Same| !opened_as.is_some_and(|opened_as| same(opened_as, &open));
        if edited(|a, b| a.model == b.model) {
            slot.model = open.model.clone();
        }
        if edited(|a, b| a.reasoning == b.reasoning) {
            slot.reasoning = open.reasoning.clone();
        }
        if edited(|a, b| a.version == b.version) {
            slot.version = open.version.clone();
        }
        if edited(|a, b| a.session_mode == b.session_mode) {
            slot.session_mode = open.session_mode;
        }
        if edited(|a, b| a.skip_permissions == b.skip_permissions) {
            slot.skip_permissions = open.skip_permissions;
        }
        if edited(|a, b| a.fast_mode == b.fast_mode) {
            slot.fast_mode = open.fast_mode;
        }
        if edited(|a, b| a.codex_speed == b.codex_speed) {
            slot.codex_speed = open.codex_speed;
        }
        if runtime_chosen {
            slot.runtime_target = open.runtime_target;
            slot.docker_service = open.docker_service.clone();
            slot.docker_lifecycle_intent = open.docker_lifecycle_intent;
            slot.windows_shell = open.windows_shell;
        }
        if !same_agent {
            // Routing tags describe a candidate rather than a position, and the
            // form has no tag input, so they do not follow a set to another
            // agent (the rule the head switch already follows).
            slot.prefer_for.clear();
        }
        slot.agent_id = open.agent_id;
        profiles
    }
}

/// What the form reads for the open set, or why it cannot be one: the launch
/// target is a shell, or the chosen agent has no way to launch here.
fn open_agent_settings_profile(
    sets: &SchedulerAgentSettingsSets,
    wizard: &LaunchWizardState,
) -> Result<gwt::SchedulerLaunchProfile, String> {
    wizard
        .build_launch_config()
        .map(|config| gwt::SchedulerLaunchProfile::from(&config))
        .map_err(|error| {
            format!(
                "Agent Settings {} cannot be left as it is: {error}",
                sets.active + 1
            )
        })
}

impl AppRuntime {
    /// Offer the accounts that are used only when the person chooses them
    /// (tools-and-accounts FR-035).
    fn offer_launch_accounts(wizard: &mut gwt::LaunchWizardState) {
        // Accounts that cannot be read leave the choice out: gwt picks then.
        let accounts = gwt::execution_environments::model_servers::launch_accounts(
            &wizard.context.quick_start_root,
        );
        wizard.set_accounts(accounts.unwrap_or_else(|error| {
            tracing::warn!(%error, "the accounts to choose at a launch could not be read");
            Vec::new()
        }));
    }

    fn launch_wizard_view_for_session(&self, session: &LaunchWizardSession) -> LaunchWizardView {
        let mut view = session.wizard.view();
        if let Some(save_context) = session.scheduler_profile_save.as_ref() {
            let roster = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(
                &session.wizard.context.quick_start_root,
            ))
            .ok()
            .and_then(|prefs| prefs.agent_roster);
            // Nobody registers an agent, so the form offers the tools and
            // finds the place for the one that is chosen (work-slots FR-001).
            let tools: Vec<_> = roster
                .iter()
                .flat_map(|roster| &roster.members)
                .filter(|member| member.implementation_eligible())
                .filter_map(|member| member.agent_id.as_deref())
                .map(agent_settings_provider_key)
                .collect();
            view.agent_options.retain(|option| {
                option.value == view.selected_agent_id
                    || tools.contains(&agent_settings_provider_key(&option.value))
            });
            view.selected_agent_member_id = save_context
                .sets
                .as_ref()
                .and_then(|sets| sets.profiles.get(sets.active))
                .or_else(|| save_context.pool.first())
                .and_then(|profile| profile.agent_member_id.clone());
            view.title = "Configure Issues".to_string();
            if view.primary_action_label == "Create and launch"
                || view.primary_action_label == "Launch"
            {
                view.primary_action_label = "Save settings".to_string();
            }
            match save_context.sets.as_ref() {
                Some(sets) => {
                    view.scheduler_pool =
                        Some(self.agent_settings_sets_view(sets, &session.wizard));
                }
                None => {
                    let sets = SchedulerAgentSettingsSets {
                        profiles: save_context.pool.clone(),
                        active: 0,
                        opened_as: session.wizard.preview_launch_profile(),
                    };
                    view.scheduler_pool =
                        Some(self.agent_settings_sets_view(&sets, &session.wizard));
                }
            }
        } else if view.selected_launch_target == "agent" && view.selected_account.is_empty() {
            // Issue #7652: a launch that starts an agent names the execution
            // environment it runs on. Definitions or settings that cannot be
            // read leave the row out, so they never stop a launch.
            let root = &session.project_context.project_root;
            let prefs = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(root));
            if let (Ok(store), Ok(prefs)) = (gwt::execution_environments::load(), prefs) {
                let installed = self.installed_tools();
                view.execution_environment =
                    super::execution_environments::launch_wizard_environment_view(
                        &store,
                        &prefs,
                        &view.selected_agent_id,
                        &|tool| {
                            gwt_agent::resolve_agent_id(tool).is_some_and(|agent| {
                                installed.iter().any(|id| {
                                    gwt_agent::resolve_agent_id(id).as_ref() == Some(&agent)
                                })
                            })
                        },
                    );
            }
            if let Some(environment) = view.execution_environment.as_ref() {
                let after_agent = view
                    .launch_summary
                    .iter()
                    .position(|item| item.label == "Agent")
                    .map_or(view.launch_summary.len(), |index| index + 1);
                view.launch_summary.insert(
                    after_agent,
                    gwt::LaunchWizardSummaryView {
                        label: "Account".to_string(),
                        value: format!("{} · {}", environment.name, environment.note),
                    },
                );
            }
        }
        view
    }

    fn agent_settings_sets_view(
        &self,
        sets: &SchedulerAgentSettingsSets,
        wizard: &LaunchWizardState,
    ) -> gwt::LaunchWizardSchedulerPoolView {
        let profiles = sets.resolved(
            wizard.preview_launch_profile(),
            wizard.runtime_context_resolved,
        );
        gwt::LaunchWizardSchedulerPoolView {
            active_index: sets.active,
            sets: profiles
                .iter()
                .enumerate()
                .map(|(index, profile)| gwt::LaunchWizardSchedulerPoolSetView {
                    agent_member_id: profile.agent_member_id.clone(),
                    agent_id: profile.agent_id.clone(),
                    summary: if index == sets.active {
                        Vec::new()
                    } else {
                        agent_settings_set_summary(profile, &wizard.detected_agents)
                    },
                })
                .collect(),
            add_disabled_reason: self
                .unused_agent_settings_member(&wizard.context.quick_start_root, &profiles)
                .is_none()
                .then(|| AGENT_SETTINGS_ALL_AGENTS_USED_REASON.to_string()),
            remove_disabled_reason: (profiles.len() <= 1)
                .then(|| AGENT_SETTINGS_LAST_SET_REASON.to_string()),
            resulting_summary: gwt::scheduler_launch_profile_pool_summary(&profiles),
        }
    }

    /// The agent a new set starts on: the first built-in no set uses yet,
    /// installed ones first. The form's own agent picker then offers the rest.
    fn unused_agent_settings_member(
        &self,
        root: &Path,
        profiles: &[gwt::SchedulerLaunchProfile],
    ) -> Option<gwt::agent_names::AgentMember> {
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(root))
            .ok()?
            .agent_roster?
            .members
            .into_iter()
            .find(|member| {
                member.implementation_eligible()
                    && member.agent_id.is_some()
                    && !profiles.iter().any(|profile| {
                        profile.agent_member_id.as_ref() == Some(&member.agent_member_id)
                    })
            })
    }

    /// Issue #4911: apply one edit to the Agent Settings sets. `None` when
    /// `action` is not such an edit or this wizard is not the settings form,
    /// so the caller hands the action to the wizard as before.
    fn apply_agent_settings_set_action(
        &self,
        session: &mut LaunchWizardSession,
        action: &gwt::LaunchWizardAction,
    ) -> Option<Result<(), String>> {
        let context = session.scheduler_profile_save.as_ref()?;
        let mut sets = context
            .sets
            .clone()
            .unwrap_or_else(|| SchedulerAgentSettingsSets {
                profiles: context.pool.clone(),
                active: 0,
                opened_as: session.wizard.preview_launch_profile(),
            });
        let open_other_set = match action {
            gwt::LaunchWizardAction::SetAgentMember { agent_member_id } => {
                let Some(prefs) =
                    gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(
                        &session.wizard.context.quick_start_root,
                    ))
                    .ok()
                else {
                    return Some(Err("Registered Agent is unavailable; reload Agents".into()));
                };
                let Some(member) = prefs.agent_roster.as_ref().and_then(|roster| {
                    roster
                        .members
                        .iter()
                        .find(|member| member.agent_member_id == *agent_member_id)
                }) else {
                    return Some(Err("Registered Agent is unavailable; reload Agents".into()));
                };
                if !member.implementation_eligible() {
                    return Some(Err("This Agent is configured or reserved as PM; choose an implementation member".into()));
                }
                if let Some(taken) =
                    sets.profiles
                        .iter()
                        .enumerate()
                        .position(|(index, profile)| {
                            index != sets.active
                                && profile.agent_member_id.as_ref() == Some(agent_member_id)
                        })
                {
                    return Some(Err(format!(
                        "This registered Agent is already Agent Settings {}",
                        taken + 1
                    )));
                }
                let Some(tool) = member.agent_id.as_deref() else {
                    return Some(Err("Registered Agent tool is unavailable".into()));
                };
                let Some(saved) = gwt::agent_registry::member_profile(&prefs, agent_member_id)
                    .or_else(|| new_agent_settings_profile(&[], tool))
                else {
                    return Some(Err("Registered Agent tool is unavailable".into()));
                };
                let open = match open_agent_settings_profile(&sets, &session.wizard) {
                    Ok(open) => open,
                    Err(error) => return Some(Err(error)),
                };
                sets.profiles = sets.resolved(Some(open), session.wizard.runtime_context_resolved);
                let Some(slot) = sets.profiles.get_mut(sets.active) else {
                    return Some(Err("Agent Settings is unavailable".into()));
                };
                slot.agent_id = tool.into();
                slot.agent_member_id = Some(agent_member_id.clone());
                slot.model = saved.model;
                slot.reasoning = saved.reasoning;
                slot.version = saved.version;
                slot.fast_mode = saved.fast_mode;
                slot.codex_speed = saved.codex_speed;
                slot.runtime_target = saved.runtime_target;
                slot.skip_permissions = saved.skip_permissions;
                true
            }
            gwt::LaunchWizardAction::SetAgent { agent_id } => {
                let member = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(
                    &session.wizard.context.quick_start_root,
                ))
                .ok()?
                .agent_roster?
                .members
                .into_iter()
                .find(|member| {
                    member.agent_id.as_deref().is_some_and(|tool| {
                        agent_settings_provider_key(tool) == agent_settings_provider_key(agent_id)
                    })
                });
                return Some(match member {
                    Some(member) => self
                        .apply_agent_settings_set_action(
                            session,
                            &gwt::LaunchWizardAction::SetAgentMember {
                                agent_member_id: member.agent_member_id,
                            },
                        )
                        .unwrap_or(Ok(())),
                    None => Err("Choose a registered Agent from Agents".into()),
                });
            }
            gwt::LaunchWizardAction::AddAgentSettingsSet
            | gwt::LaunchWizardAction::RemoveAgentSettingsSet { .. }
            | gwt::LaunchWizardAction::MoveAgentSettingsSet { .. }
            | gwt::LaunchWizardAction::SelectAgentSettingsSet { .. }
                if session.wizard.runtime_resolution_pending
                    || session.wizard.launch_materialization_pending =>
            {
                return Some(Ok(()));
            }
            gwt::LaunchWizardAction::AddAgentSettingsSet => {
                let open = match open_agent_settings_profile(&sets, &session.wizard) {
                    Ok(open) => open,
                    Err(error) => return Some(Err(error)),
                };
                let mut profiles =
                    sets.resolved(Some(open), session.wizard.runtime_context_resolved);
                if let Some(error) = agent_settings_duplicate_error(&profiles) {
                    return Some(Err(error));
                }
                let Some(member) = self.unused_agent_settings_member(
                    &session.wizard.context.quick_start_root,
                    &profiles,
                ) else {
                    return Some(Err(AGENT_SETTINGS_ALL_AGENTS_USED_REASON.to_string()));
                };
                let Some(mut added) =
                    new_agent_settings_profile(&profiles, member.agent_id.as_deref().unwrap_or(""))
                else {
                    return Some(Err("Registered Agent tool is unavailable".into()));
                };
                let prefs = match gwt::load_scheduler_prefs(
                    &gwt::scheduler_prefs_path_for_repo_path(
                        &session.wizard.context.quick_start_root,
                    ),
                ) {
                    Ok(prefs) => prefs,
                    Err(_) => {
                        return Some(Err("Registered Agent is unavailable; reload Agents".into()))
                    }
                };
                let Some(saved) = gwt::agent_registry::member_profile(
                    &prefs,
                    &member.agent_member_id,
                )
                .or_else(|| {
                    new_agent_settings_profile(&[], member.agent_id.as_deref().unwrap_or(""))
                }) else {
                    return Some(Err("Registered Agent tool is unavailable".into()));
                };
                added.model = saved.model;
                added.reasoning = saved.reasoning;
                added.version = saved.version;
                added.fast_mode = saved.fast_mode;
                added.codex_speed = saved.codex_speed;
                added.runtime_target = saved.runtime_target;
                added.skip_permissions = saved.skip_permissions;
                added.agent_member_id = Some(member.agent_member_id);
                profiles.push(added);
                sets.active = profiles.len() - 1;
                sets.profiles = profiles;
                true
            }
            gwt::LaunchWizardAction::RemoveAgentSettingsSet { index } => {
                if sets.profiles.len() <= 1 {
                    return Some(Err(AGENT_SETTINGS_LAST_SET_REASON.to_string()));
                }
                if *index >= sets.profiles.len() {
                    return Some(Ok(()));
                }
                sets.profiles.remove(*index);
                let removed_open_set = *index == sets.active;
                if *index < sets.active {
                    sets.active -= 1;
                }
                sets.active = sets.active.min(sets.profiles.len() - 1);
                removed_open_set
            }
            gwt::LaunchWizardAction::MoveAgentSettingsSet { index, to } => {
                let (index, to) = (*index, *to);
                if index >= sets.profiles.len() || to >= sets.profiles.len() {
                    return Some(Ok(()));
                }
                let moved = sets.profiles.remove(index);
                sets.profiles.insert(to, moved);
                // The open set keeps its form wherever the move puts it.
                sets.active = if sets.active == index {
                    to
                } else if index < sets.active && to >= sets.active {
                    sets.active - 1
                } else if index > sets.active && to <= sets.active {
                    sets.active + 1
                } else {
                    sets.active
                };
                false
            }
            gwt::LaunchWizardAction::SelectAgentSettingsSet { index } => {
                if *index == sets.active || *index >= sets.profiles.len() {
                    return Some(Ok(()));
                }
                let open = match open_agent_settings_profile(&sets, &session.wizard) {
                    Ok(open) => open,
                    Err(error) => return Some(Err(error)),
                };
                let profiles = sets.resolved(Some(open), session.wizard.runtime_context_resolved);
                if let Some(error) = agent_settings_duplicate_error(&profiles) {
                    return Some(Err(error));
                }
                sets.profiles = profiles;
                sets.active = *index;
                true
            }
            _ => return None,
        };
        if open_other_set {
            let project_root = self.tab(&session.tab_id)?.project_root.clone();
            let profile = sets.profiles.get(sets.active)?.clone();
            let answered_actions = session.wizard.answered_actions;
            session.wizard = self.scheduler_settings_wizard(
                project_root,
                gwt::LaunchWizardPreviousProfiles::from_profile(Some(profile.into())),
            );
            session.wizard.answered_actions = answered_actions;
            sets.opened_as = session.wizard.preview_launch_profile();
            // A runtime resolution still in flight belongs to the form that
            // was just replaced and must not land on this one.
            session.wizard_id = Uuid::new_v4().to_string();
        }
        if let Some(save_context) = session.scheduler_profile_save.as_mut() {
            save_context.sets = Some(sets);
        }
        Some(Ok(()))
    }

    pub(crate) fn launch_wizard_for(
        &self,
        context: &super::ProjectContext,
    ) -> Option<&LaunchWizardSession> {
        self.project_state(context)?.launch_wizard.as_ref()
    }

    pub(crate) fn launch_wizard_for_mut(
        &mut self,
        context: &super::ProjectContext,
    ) -> Option<&mut LaunchWizardSession> {
        self.project_state_mut(context)?.launch_wizard.as_mut()
    }

    pub(crate) fn take_launch_wizard(
        &mut self,
        context: &super::ProjectContext,
    ) -> Option<LaunchWizardSession> {
        self.project_state_mut(context)?.launch_wizard.take()
    }

    pub(crate) fn store_launch_wizard(&mut self, session: LaunchWizardSession) {
        if let Some(state) = self.project_state_mut(&session.project_context) {
            state.launch_wizard = Some(session);
        }
    }

    pub(crate) fn project_context_for_wizard(
        &self,
        wizard_id: &str,
    ) -> Option<super::ProjectContext> {
        self.project_states.values().find_map(|state| {
            let session = state.launch_wizard.as_ref()?;
            (session.wizard_id == wizard_id
                && self.project_context_is_current(&session.project_context))
            .then(|| session.project_context.clone())
        })
    }

    pub(crate) fn launch_wizard_state_outbound(
        &self,
        context: &super::ProjectContext,
    ) -> OutboundEvent {
        OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::LaunchWizardState {
                wizard: self
                    .launch_wizard_for(context)
                    .map(|wizard| Box::new(self.launch_wizard_view_for_session(wizard))),
            },
        )
    }

    pub(crate) fn launch_wizard_state_broadcast(
        &self,
        context: &super::ProjectContext,
        wizard: Option<LaunchWizardView>,
    ) -> OutboundEvent {
        OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::LaunchWizardState {
                wizard: wizard.map(Box::new),
            },
        )
    }

    #[cfg(test)]
    pub(crate) fn clear_launch_wizard(
        &mut self,
        context: &super::ProjectContext,
    ) -> Option<LaunchWizardSession> {
        self.take_launch_wizard(context)
    }

    pub(crate) fn open_launch_wizard(
        &mut self,
        client_id: &str,
        id: &str,
        branch_name: &str,
        linked_issue_number: Option<u64>,
    ) -> Vec<OutboundEvent> {
        let Some(address) = self.window_lookup.get(id).cloned() else {
            return launch_agent_open_error(client_id, "Window not found");
        };
        let Some(tab) = self.tab(&address.tab_id) else {
            return launch_agent_open_error(client_id, "Project tab not found");
        };
        let Some(window) = tab.workspace.window(&address.raw_id) else {
            return launch_agent_open_error(client_id, "Window not found");
        };

        // Work and Branches canonicalize to Issues on create and on load, so the
        // Issues window is what hosts the Workspace launch buttons (Issue #7768).
        if window.preset.canonical_surface_preset() != WindowPreset::Issue {
            tracing::warn!(
                preset = ?window.preset,
                window_id = id,
                "open_launch_wizard rejected: wrong preset"
            );
            return launch_agent_open_error(
                client_id,
                format!(
                    "{} is not a Work surface. Open Monitor to use this action.",
                    window.preset.title()
                ),
            );
        }
        // SPEC-1934 US-7 / FR-034
        if tab.migration_pending {
            return launch_agent_open_error(
                client_id,
                "Complete the project migration before launching an agent",
            );
        }

        let project_root = tab.project_root.clone();
        let tab_id = address.tab_id.clone();
        let Some(context) = self.project_context(&tab_id) else {
            return Vec::new();
        };
        match self.open_launch_wizard_for_branch(
            &tab_id,
            &project_root,
            branch_name,
            linked_issue_number,
            None,
        ) {
            Ok(()) => vec![self.launch_wizard_state_outbound(&context)],
            Err(error) => launch_agent_open_error(client_id, error),
        }
    }

    pub(crate) fn open_launch_wizard_for_branch(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        branch_name: &str,
        linked_issue_number: Option<u64>,
        linked_issue_kind: Option<LinkedIssueKind>,
    ) -> Result<(), String> {
        self.open_launch_wizard_for_branch_with_context(
            tab_id,
            project_root,
            branch_name,
            linked_issue_number,
            linked_issue_kind,
            None,
        )
    }

    pub(crate) fn open_launch_wizard_for_branch_with_context(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        branch_name: &str,
        linked_issue_number: Option<u64>,
        linked_issue_kind: Option<LinkedIssueKind>,
        workspace_resume_context: Option<WorkspaceResumeContext>,
    ) -> Result<(), String> {
        let context = self
            .project_context(tab_id)
            .ok_or_else(|| "Project tab not found".to_string())?;
        let normalized_branch_name = normalize_branch_name(branch_name);
        let live_sessions = self.live_sessions_for_branch(tab_id, &normalized_branch_name);
        let worktree_path = None;
        let quick_start_root = project_root.to_path_buf();
        // SPEC-2014 US-27: Branches > Launch Agent must expose all
        // resumable sessions in Quick Start so users can choose a specific
        // prior conversation. The cache is already in memory, so this stays
        // off the GUI hot path's filesystem scan.
        let mut quick_start_entries = self
            .launch_wizard_cache
            .quick_start_entries(&quick_start_root, &normalized_branch_name);
        if workspace_resume_context.is_none() {
            quick_start_entries.retain(|entry| entry.resume_session_id.is_some());
        }
        let previous_profiles = agent_settings_launch_defaults(
            project_root,
            self.launch_wizard_cache.agent_preferences(),
        );
        let agent_options = self.launch_wizard_cache.agent_options();
        let docker_context = None;
        let docker_service_status = gwt_docker::ComposeServiceStatus::NotFound;
        let wizard_id = Uuid::new_v4().to_string();
        let mut wizard = LaunchWizardState::open_with_previous_profiles(
            LaunchWizardContext {
                selected_branch: synthetic_branch_entry(branch_name),
                normalized_branch_name,
                worktree_path,
                quick_start_root,
                live_sessions,
                docker_context,
                docker_service_status,
                linked_issue_number,
                linked_issue_kind,
                ultracode_supported: self.launch_wizard_cache.claude_ultracode_supported(),
                claude_workflows_enabled: self.launch_wizard_cache.claude_workflows_enabled(),
            },
            agent_options,
            quick_start_entries,
            previous_profiles,
        );
        Self::offer_launch_accounts(&mut wizard);
        wizard.mark_runtime_context_unresolved();
        if let Some(number) = linked_issue_number.filter(|_| workspace_resume_context.is_none()) {
            let (place, tools) =
                issue_plan_tools(project_root, number, &self.installed_tools(), false);
            wizard.enable_issue_plan(place, tools);
        }
        let origin = if workspace_resume_context.is_some() {
            super::LaunchWizardOrigin::WorkspaceResume
        } else {
            super::LaunchWizardOrigin::ManualLaunchAgent
        };
        self.store_launch_wizard(LaunchWizardSession {
            project_context: context.clone(),
            tab_id: tab_id.to_string(),
            wizard_id,
            wizard,
            workspace_resume_context,
            agent_kanban_target: None,
            auto_submit_after_runtime_resolution: None,
            scheduler_profile_save: None,
            scheduler_launch_issue_number: None,
            origin,
            manual_holder_intent: None,
        });

        Ok(())
    }

    pub(crate) fn open_knowledge_launch_wizard_for_base_branch(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        base_branch_name: &str,
        issue_number: u64,
        linked_issue_kind: LinkedIssueKind,
    ) -> Result<(), String> {
        let previous_profiles = agent_settings_launch_defaults(
            project_root,
            self.launch_wizard_cache.agent_preferences(),
        );
        self.open_knowledge_launch_wizard_for_base_branch_with_previous_profiles(
            tab_id,
            project_root,
            base_branch_name,
            issue_number,
            linked_issue_kind,
            previous_profiles,
        )
    }

    fn open_knowledge_launch_wizard_for_base_branch_with_previous_profiles(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        base_branch_name: &str,
        issue_number: u64,
        linked_issue_kind: LinkedIssueKind,
        previous_profiles: gwt::LaunchWizardPreviousProfiles,
    ) -> Result<(), String> {
        self.project_context(tab_id)
            .ok_or_else(|| "Project tab not found".to_string())?;
        let mut session = self.build_knowledge_launch_wizard_session(
            tab_id,
            project_root,
            base_branch_name,
            issue_number,
            linked_issue_kind,
            previous_profiles,
        );
        session.wizard.start_note = gwt::start_note::prompt_section(project_root, &[issue_number]);
        self.store_launch_wizard(session);

        Ok(())
    }

    fn build_knowledge_launch_wizard_session(
        &self,
        tab_id: &str,
        project_root: &Path,
        base_branch_name: &str,
        issue_number: u64,
        linked_issue_kind: LinkedIssueKind,
        previous_profiles: gwt::LaunchWizardPreviousProfiles,
    ) -> LaunchWizardSession {
        build_knowledge_launch_wizard_session_from_inputs(
            &self
                .project_context(tab_id)
                .expect("wizard project is open"),
            project_root,
            base_branch_name,
            issue_number,
            linked_issue_kind,
            previous_profiles,
            &self.launch_wizard_cache,
            self.live_sessions_for_branch(
                tab_id,
                &knowledge_launch_target_branch_name(linked_issue_kind, issue_number),
            ),
        )
    }

    /// A start from the Branches screen. Its list can name a branch that a
    /// later fetch found gone (repository-browser-window FR-097).
    pub(crate) fn open_branches_screen_launch_wizard(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
        branch_name: &str,
        linked_issue_number: Option<u64>,
    ) -> Vec<OutboundEvent> {
        if gwt::repository_screen::is_gone(&context.project_root, branch_name) {
            return launch_agent_open_error(
                client_id,
                gwt::repository_screen::branch_is_gone(branch_name),
            );
        }
        self.open_active_work_launch_wizard(context, client_id, branch_name, linked_issue_number)
    }

    pub(crate) fn open_active_work_launch_wizard(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
        branch_name: &str,
        linked_issue_number: Option<u64>,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let tab_id = context.tab_id.clone();
        let Some(tab) = self.tab(&tab_id) else {
            return launch_agent_open_error(client_id, "Project tab not found");
        };
        if tab.kind != gwt::ProjectKind::Git {
            return launch_agent_open_error(client_id, "Add Agent requires a Git project");
        }
        // SPEC-1934 US-7 / FR-034
        if tab.migration_pending {
            return launch_agent_open_error(
                client_id,
                "Complete the project migration before adding an agent",
            );
        }

        let project_root = tab.project_root.clone();
        match self.open_launch_wizard_for_branch(
            &tab_id,
            &project_root,
            branch_name,
            linked_issue_number,
            None,
        ) {
            Ok(()) => {
                if let Some(session) = self.launch_wizard_for_mut(context) {
                    session.origin = super::LaunchWizardOrigin::AddAgent;
                    session.wizard.launch_path = LaunchWizardLaunchPath::ManualSetup;
                }
                vec![self.launch_wizard_state_outbound(context)]
            }
            Err(error) => launch_agent_open_error(client_id, error),
        }
    }

    pub(crate) fn open_start_work_in_agent_kanban(
        &mut self,
        client_id: &str,
        board_id: &str,
        lane_id: gwt::AgentKanbanLane,
    ) -> Vec<OutboundEvent> {
        let Some(address) = self.window_lookup.get(board_id).cloned() else {
            return start_work_open_error(client_id, "Window not found");
        };
        let Some(tab) = self.tab(&address.tab_id) else {
            return start_work_open_error(client_id, "Project tab not found");
        };
        if tab.kind != gwt::ProjectKind::Git {
            return start_work_open_error(client_id, "Start Work requires a Git project");
        }
        if tab.migration_pending {
            return start_work_open_error(
                client_id,
                "Complete the project migration before starting work",
            );
        }
        let Some(board_window) = tab.workspace.window(&address.raw_id) else {
            return start_work_open_error(client_id, "Window not found");
        };
        if board_window.preset != gwt::WindowPreset::AgentKanban {
            return start_work_open_error(
                client_id,
                format!(
                    "{} is not an Agent Kanban surface. Open Agents to launch work.",
                    board_window.preset.title()
                ),
            );
        }

        let tab_id = address.tab_id.clone();
        let Some(context) = self.project_context(&tab_id) else {
            return Vec::new();
        };
        let project_root = tab.project_root.clone();
        match self.open_start_work_for_project(&tab_id, &project_root) {
            Ok(()) => {
                if let Some(session) = self.launch_wizard_for_mut(&context) {
                    session.agent_kanban_target = Some(AgentKanbanLaunchTarget {
                        board_id: address.raw_id,
                        lane_id,
                    });
                }
                self.activate_tab_for_launch_wizard_events(tab_id)
            }
            Err(error) => start_work_open_error(client_id, error),
        }
    }

    pub(crate) fn open_agent_kanban_launch_wizard(
        &mut self,
        client_id: &str,
        board_id: &str,
        lane_id: gwt::AgentKanbanLane,
    ) -> Vec<OutboundEvent> {
        let Some(address) = self.window_lookup.get(board_id).cloned() else {
            return launch_agent_open_error(client_id, "Window not found");
        };
        let Some(tab) = self.tab(&address.tab_id) else {
            return launch_agent_open_error(client_id, "Project tab not found");
        };
        if tab.kind != gwt::ProjectKind::Git {
            return launch_agent_open_error(client_id, "Launch Agent requires a Git project");
        }
        if tab.migration_pending {
            return launch_agent_open_error(
                client_id,
                "Complete the project migration before launching an agent",
            );
        }
        let Some(board_window) = tab.workspace.window(&address.raw_id) else {
            return launch_agent_open_error(client_id, "Window not found");
        };
        if board_window.preset != gwt::WindowPreset::AgentKanban {
            return launch_agent_open_error(
                client_id,
                format!(
                    "{} is not an Agent Kanban surface. Open Agents to launch work.",
                    board_window.preset.title()
                ),
            );
        }

        let tab_id = address.tab_id.clone();
        let Some(context) = self.project_context(&tab_id) else {
            return Vec::new();
        };
        let project_root = tab.project_root.clone();
        let branch_name = match gwt::start_work::resolve_launch_agent_base_branch(&project_root) {
            Ok(branch_name) => branch_name,
            Err(error) => return launch_agent_open_error(client_id, error),
        };
        match self.open_launch_wizard_for_branch(&tab_id, &project_root, &branch_name, None, None) {
            Ok(()) => {
                if let Some(session) = self.launch_wizard_for_mut(&context) {
                    session.agent_kanban_target = Some(AgentKanbanLaunchTarget {
                        board_id: address.raw_id,
                        lane_id,
                    });
                    session.wizard.launch_path = LaunchWizardLaunchPath::ManualSetup;
                }
                self.activate_tab_for_launch_wizard_events(tab_id)
            }
            Err(error) => launch_agent_open_error(client_id, error),
        }
    }

    fn activate_tab_for_launch_wizard_events(&mut self, tab_id: String) -> Vec<OutboundEvent> {
        let Some(context) = self.project_context(&tab_id) else {
            return Vec::new();
        };
        vec![self.launch_wizard_state_outbound(&context)]
    }

    pub(crate) fn resume_workspace_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
        source: gwt::WorkspaceResumeSource,
        journal_id: Option<String>,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        // SPEC-2359 / Issue #2757: Resume click failures must surface through
        // `LaunchWizardOpenError` (a client-scoped reply) instead of the
        // legacy `ProjectOpenError` broadcast, which the frontend renders only
        // on the project picker overlay and is therefore invisible while a
        // project tab is already open.
        let error_event =
            |message: &str| vec![launch_wizard_open_error(client_id, "Resume Work", message)];

        let tab_id = context.tab_id.clone();
        let Some(tab) = self.tab(&tab_id) else {
            return error_event("Project tab not found");
        };
        if tab.kind != gwt::ProjectKind::Git {
            return error_event("Resume Work requires a Git project");
        }
        // SPEC-1934 US-7 / FR-034
        if tab.migration_pending {
            return error_event("Complete the project migration before resuming work");
        }
        let project_root = tab.project_root.clone();
        let tab_title = tab.title.clone();
        let current_sessions = self
            .active_agent_sessions
            .values()
            .filter(|session| session.tab_id == tab_id)
            .collect::<Vec<_>>();

        let (branch_candidate, resume_context) = match source {
            gwt::WorkspaceResumeSource::Current => {
                let projection =
                    gwt_core::workspace_projection::load_workspace_projection(&project_root)
                        .ok()
                        .flatten()
                        .map(|projection| {
                            workspace_projection_for_current_resume(
                                projection,
                                &current_sessions,
                                &tab_title,
                                gwt_core::timestamp::UtcTimestamp::now(),
                            )
                        });
                let branch = projection
                    .as_ref()
                    .and_then(|projection| projection.git_details.as_ref())
                    .and_then(|details| details.branch.clone());
                let context = projection
                    .as_ref()
                    .map(workspace_resume_context_from_projection)
                    .unwrap_or_else(|| WorkspaceResumeContext {
                        title: Some(format!("{tab_title} Work")),
                        owner: None,
                        summary: None,
                        next_action: None,
                    });
                (branch, context)
            }
            gwt::WorkspaceResumeSource::Journal => {
                let Some(journal_id) = journal_id else {
                    return error_event("Work journal id is required");
                };
                let Ok(entries) =
                    gwt_core::workspace_projection::load_recent_workspace_journal_entries(
                        &project_root,
                        WORKSPACE_OVERVIEW_JOURNAL_LIMIT,
                    )
                else {
                    return error_event("Work journal could not be loaded");
                };
                let Some(entry) = entries.into_iter().find(|entry| entry.id == journal_id) else {
                    return error_event("Work journal entry not found");
                };
                (
                    workspace_resume_branch_from_journal_project_root(
                        &entry.project_root,
                        &project_root,
                    ),
                    workspace_resume_context_from_journal(&entry),
                )
            }
        };

        if let Some(branch_name) = branch_candidate
            .as_deref()
            .map(normalize_branch_name)
            .filter(|branch| !branch.trim().is_empty())
        {
            if workspace_resume_branch_exists(&project_root, &branch_name) {
                if let Some(window_id) =
                    self.live_agent_window_for_work(&tab_id, Some(&branch_name), None)
                {
                    return self.focus_existing_live_work_agent_events(&window_id);
                }
                let linked_issue_number =
                    workspace_resume_owner_issue_number(resume_context.owner.as_deref());
                return match self.open_launch_wizard_for_branch_with_context(
                    &tab_id,
                    &project_root,
                    &branch_name,
                    linked_issue_number,
                    None,
                    Some(resume_context),
                ) {
                    Ok(()) => vec![self.launch_wizard_state_outbound(context)],
                    Err(error) => error_event(&error),
                };
            }
        }

        match self.open_start_work_for_project_with_context(
            &tab_id,
            &project_root,
            Some(resume_context),
        ) {
            Ok(()) => vec![self.launch_wizard_state_outbound(context)],
            Err(error) => error_event(&error),
        }
    }

    // SPEC-2359 US-42: list / resume entries for the Workspace Resume
    // picker. These bypass the Launch Wizard entirely so the Resume
    // button can restart a previously-assigned agent in-place.

    pub(crate) fn list_resumable_agents_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
        operation_id: String,
        workspace_id: Option<String>,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let agents = self.collect_resumable_agents(context, workspace_id.as_deref());
        vec![OutboundEvent::reply(
            client_id.to_string(),
            BackendEvent::WorkspaceResumableAgents {
                operation_id,
                agents,
                workspace_id,
            },
        )]
    }

    pub(crate) fn resume_workspace_agent_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
        operation_id: String,
        session_id: String,
        agent_session_id: Option<String>,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let reply_error = |message: String| {
            vec![OutboundEvent::reply(
                client_id.to_string(),
                BackendEvent::WorkspaceResumeAgentError {
                    operation_id: operation_id.clone(),
                    session_id: session_id.clone(),
                    message,
                },
            )]
        };
        // SPEC-2359 W-17 (FR-398): client-scoped ack so the requesting
        // frontend can settle its pending Resume UI deterministically.
        let started_ack = |session_id: &str, branch: Option<String>| {
            OutboundEvent::reply(
                client_id.to_string(),
                BackendEvent::WorkspaceResumeAgentStarted {
                    operation_id: operation_id.clone(),
                    session_id: session_id.to_string(),
                    branch,
                },
            )
        };

        let tab_id = context.tab_id.clone();
        let Some(tab) = self.tab(&tab_id) else {
            return reply_error("Project tab not found".to_string());
        };
        if tab.kind != gwt::ProjectKind::Git {
            return reply_error("Resume requires a Git project".to_string());
        }
        if tab.migration_pending {
            return reply_error(
                "Complete the project migration before resuming an agent".to_string(),
            );
        }

        // Linked Resume is an authority-producing continuation. Route it
        // through the same coordinator as the Workspace Continue action so
        // the resumed pane is either rebound to the current generation or
        // launched with one Prepared successor. Legacy unlinked Sessions keep
        // the observation-only resume path below.
        let linked_session =
            gwt_agent::Session::load(&self.sessions_dir.join(format!("{session_id}.toml")))
                .ok()
                .filter(|session| session.linked_issue_number.is_some());
        if let Some(linked_session) = linked_session {
            if agent_session_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .is_some_and(|requested| {
                    linked_session
                        .resume_session_id_for(Some(requested))
                        .as_deref()
                        != Some(requested)
                })
            {
                return reply_error(
                    "The requested Session id is not resumable; use the Work Resume picker or start a new Work.".to_string(),
                );
            }
            let work_id =
                gwt_core::workspace_projection::load_shared_workspace_work_items(&tab.project_root)
                    .ok()
                    .flatten()
                    .and_then(|projection| {
                        projection
                            .work_items
                            .iter()
                            .find(|work| {
                                work.agents
                                    .iter()
                                    .any(|agent| agent.session_id == linked_session.id)
                            })
                            .map(|work| work.id.clone())
                    })
                    .unwrap_or_else(|| format!("work-session-{}", linked_session.id));
            let branch =
                (!linked_session.branch.trim().is_empty()).then(|| linked_session.branch.clone());
            let mut events =
                self.continue_work_events(context, client_id, operation_id.clone(), work_id);
            let failure = events.iter().find_map(|outbound| match &outbound.event {
                BackendEvent::ContinueWorkOutcome {
                    outcome: gwt::ContinueWorkOutcomeKind::Failed,
                    message,
                    ..
                } => Some(
                    message
                        .clone()
                        .unwrap_or_else(|| "Resume continuation failed".to_string()),
                ),
                _ => None,
            });
            if let Some(message) = failure {
                return reply_error(message);
            }
            events.push(started_ack(&session_id, branch));
            return events;
        }

        if let Some((window_id, live_gwt_session)) = self
            .active_agent_sessions
            .iter()
            .find(|(window_id, session)| {
                session.session_id == session_id
                    && session.tab_id == tab_id
                    && self.window_lookup.contains_key(window_id.as_str())
                    && self.window_is_live(window_id.as_str())
            })
            .map(|(window_id, session)| (window_id.clone(), session.session_id.clone()))
        {
            // SPEC-2359 D1: focusing a live window resumes the conversation it is
            // already running. If the user clicked Resume on a *different* (older)
            // Session, focusing would silently drop that intent — surface a
            // visible error instead of pretending the request succeeded.
            if self.resume_conversation_conflicts(agent_session_id.as_deref(), &live_gwt_session) {
                return reply_error(
                    "This Work is currently running a different conversation; stop it before resuming an older Session.".to_string(),
                );
            }
            let mut events = self.focus_existing_live_work_agent_events(&window_id);
            events.push(started_ack(&session_id, None));
            return events;
        }

        let project_root = tab.project_root.clone();
        let sessions_dir = self.sessions_dir.clone();
        let session_path = sessions_dir.join(format!("{session_id}.toml"));
        let session = match gwt_agent::Session::load(&session_path) {
            Ok(session) => session,
            Err(_) => {
                return reply_error(
                    "Session metadata is missing; restart via Start Work or Launch Agent."
                        .to_string(),
                );
            }
        };
        if let Some(window_id) = self.live_agent_window_for_work(
            &tab_id,
            (!session.branch.trim().is_empty()).then_some(session.branch.as_str()),
            Some(session.worktree_path.as_path()),
        ) {
            // D1: the matched live window may belong to a *different* Work on the
            // same branch/worktree. Resolve its gwt session id and apply the same
            // conversation-conflict guard before focusing.
            let live_gwt_session = self
                .active_agent_sessions
                .iter()
                .find(|(candidate, _)| candidate.as_str() == window_id.as_str())
                .map(|(_, live)| live.session_id.clone());
            if let Some(live_gwt_session) = live_gwt_session {
                if self
                    .resume_conversation_conflicts(agent_session_id.as_deref(), &live_gwt_session)
                {
                    return reply_error(
                    "This Work is currently running a different conversation; stop it before resuming an older Session.".to_string(),
                );
                }
            }
            let mut events = self.focus_existing_live_work_agent_events(&window_id);
            events.push(started_ack(
                &session_id,
                (!session.branch.trim().is_empty()).then(|| session.branch.clone()),
            ));
            return events;
        }

        let session_worktree_exists = session.worktree_path.as_path().exists();
        if !session_exact_resume_materializable(&project_root, &session) {
            return reply_error(
                "This session cannot go on here because its branch is not on this computer any more. Start the task again from Tasks.".to_string(),
            );
        }

        let config = match self.saved_session_resume_config(
            &session,
            session_worktree_exists,
            agent_session_id.as_deref(),
        ) {
            Ok(config) => config,
            Err(message) => return reply_error(message),
        };

        // Build a Workspace Resume context so the spawned window's title
        // and the Workspace projection summary keep the prior identity
        // instead of falling back to the agent's default display name.
        // #3065: the context comes from the resumed branch's own Work item,
        // never from the repo-shared current projection.
        let workspace_resume_context = Some(workspace_resume_context_for_work_item(
            &project_root,
            Some(session.branch.as_str()),
            &session.worktree_path,
        ));

        match self.spawn_agent_window(&tab_id, config, workspace_resume_context) {
            Ok(mut events) => {
                events.push(started_ack(
                    &session_id,
                    (!session.branch.trim().is_empty()).then(|| session.branch.clone()),
                ));
                events
            }
            Err(error) => reply_error(error),
        }
    }

    /// The launch that reopens a saved Session, with its conversation when it
    /// has one.
    pub(crate) fn saved_session_resume_config(
        &self,
        session: &gwt_agent::Session,
        session_worktree_exists: bool,
        agent_session_id: Option<&str>,
    ) -> Result<gwt_agent::LaunchConfig, String> {
        // Build a fresh LaunchConfig from the persisted Session and add the
        // resume_session_id only when the agent CLI captured a previous
        // conversation handle (Claude / Codex / opt-in custom agents).
        let agent_id = session.agent_id.clone();
        let mut builder = gwt_agent::AgentLaunchBuilder::new(agent_id.clone());
        if session_worktree_exists {
            builder = builder.working_dir(session.worktree_path.clone());
        }
        if !session.branch.is_empty() {
            builder = builder.branch(session.branch.clone());
        }
        if let Some(model) = session.model.clone() {
            builder = builder.model(model);
        }
        if let Some(level) = session.reasoning_level.clone() {
            builder = builder.reasoning_level(level);
        }
        builder = builder.codex_speed(session.codex_speed());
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

        // Resume the specific Session (conversation UUID) the user clicked when
        // one was requested; otherwise resume the Work's latest conversation.
        // The saved Session names the account its conversation belongs to.
        if let Some(resume_id) = session.resume_session_id_for(agent_session_id) {
            builder = builder
                .session_mode(gwt_agent::SessionMode::Resume)
                .resume_session_id(resume_id)
                .predecessor_session_id(session.id.clone());
        } else if agent_session_id.is_some_and(|id| !id.trim().is_empty()) {
            return Err(
                "The requested Session id is not resumable; use the Work Resume picker or start a new Work.".to_string(),
            );
        } else if self.launch_first_message.borrow().is_some() {
            // A picker or the latest conversation would hand the text to a
            // conversation nobody chose.
            return Err(
                gwt::session_history::SessionContinuationRefusal::NoConversation
                    .message()
                    .to_string(),
            );
        } else if session.agent_id.supports_resume_picker() {
            builder = builder.session_mode(gwt_agent::SessionMode::Resume);
        } else if session.agent_id.supports_continue_latest() {
            builder = builder.session_mode(gwt_agent::SessionMode::Continue);
        } else {
            return Err(
                "No saved conversation is available for this Session; use Continue work to start a linked execution with handoff context.".to_string(),
            );
        }

        let mut config = builder.build();
        config.place_once = session.place_once;
        gwt::session_launch::stay_on_model_server(&mut config, session);
        // Preserve the display name when resuming.
        if !session.display_name.is_empty() {
            config.display_name = session.display_name.clone();
        }
        if let Some(text) = self.launch_first_message.borrow_mut().take() {
            gwt::project_runtime::launch::append_first_message(&mut config, text, false);
        }
        Ok(config)
    }

    /// SPEC-2359 D1: true when a specific conversation was requested for resume
    /// but the live window a focus would land on is running a *different*
    /// conversation. `live_gwt_session_id` is the gwt session id (Work) owning
    /// that live window; its Session TOML's latest `agent_session_id` is the
    /// conversation it is currently running. Returns false when no specific
    /// conversation was requested (a plain Work resume is satisfied by focus).
    fn resume_conversation_conflicts(
        &self,
        requested: Option<&str>,
        live_gwt_session_id: &str,
    ) -> bool {
        let Some(requested) = requested.map(str::trim).filter(|value| !value.is_empty()) else {
            return false;
        };
        let live_conversation = {
            let path = self
                .sessions_dir
                .join(format!("{live_gwt_session_id}.toml"));
            gwt_agent::Session::load(&path)
                .ok()
                .and_then(|session| session.agent_session_id)
        };
        live_conversation.as_deref().map(str::trim) != Some(requested)
    }

    pub(crate) fn resume_branch_latest_agent_events(
        &mut self,
        client_id: &str,
        id: &str,
        branch_name: &str,
    ) -> Vec<OutboundEvent> {
        let branch_error = |message: String| {
            vec![OutboundEvent::reply(
                client_id.to_string(),
                BackendEvent::BranchError {
                    id: id.to_string(),
                    message,
                },
            )]
        };

        let Some(address) = self.window_lookup.get(id).cloned() else {
            return branch_error("Window not found".to_string());
        };
        let Some(tab) = self.tab(&address.tab_id) else {
            return branch_error("Project tab not found".to_string());
        };
        let Some(window) = tab.workspace.window(&address.raw_id) else {
            return branch_error("Window not found".to_string());
        };
        if window.preset != WindowPreset::Branches && window.preset != WindowPreset::Work {
            tracing::warn!(
                preset = ?window.preset,
                window_id = id,
                "resume_branch_latest_agent rejected: wrong preset"
            );
            return branch_error(format!(
                "{} is not a Work surface. Open Monitor to use this action.",
                window.preset.title()
            ));
        }
        if tab.kind != gwt::ProjectKind::Git {
            return branch_error("Resume requires a Git project".to_string());
        }
        if tab.migration_pending {
            return branch_error(
                "Complete the project migration before resuming an agent".to_string(),
            );
        }

        let tab_id = address.tab_id.clone();
        let Some(context) = self.project_context(&tab_id) else {
            return Vec::new();
        };
        let project_root = tab.project_root.clone();
        let normalized_branch_name = normalize_branch_name(branch_name);
        // SPEC-2359 W-17 (FR-398): client-scoped ack so the requesting
        // frontend can settle its pending Resume UI deterministically.
        let started_ack = |session_id: String, branch: String| {
            OutboundEvent::reply(
                client_id.to_string(),
                BackendEvent::WorkspaceResumeAgentStarted {
                    operation_id: String::new(),
                    session_id,
                    branch: Some(branch),
                },
            )
        };
        if let Some(window_id) =
            self.live_agent_window_for_work(&tab_id, Some(&normalized_branch_name), None)
        {
            let live_session_id = self
                .active_agent_sessions
                .get(&window_id)
                .map(|session| session.session_id.clone())
                .unwrap_or_default();
            let mut events = self.focus_existing_live_work_agent_events(&window_id);
            events.push(started_ack(live_session_id, normalized_branch_name.clone()));
            return events;
        }
        let Some(session) =
            self.latest_resumable_branch_session(&project_root, &normalized_branch_name)
        else {
            return branch_error(format!(
                "No resumable session found for {normalized_branch_name}"
            ));
        };

        if let Some(window_id) = self
            .active_agent_sessions
            .iter()
            .find(|(_, active)| active.session_id == session.id)
            .map(|(window_id, _)| window_id.clone())
        {
            if !self.window_lookup.contains_key(&window_id) {
                return branch_error(format!("Agent window not found for session {}", session.id));
            }
            let mut events = self.focus_window_events(&window_id);
            if events.is_empty() {
                events.push(self.workspace_state_broadcast(&context));
            }
            events.push(started_ack(
                session.id.clone(),
                normalized_branch_name.clone(),
            ));
            return events;
        }

        if !session_exact_resume_materializable(&project_root, &session) {
            return branch_error(format!(
                "No resumable session found for {normalized_branch_name}"
            ));
        }
        let mut config = super::launch_config_from_persisted_session(&session);
        config.launch_route = gwt_agent::LaunchRoute::Manual;
        if !session.worktree_path.as_path().exists() {
            config.working_dir = None;
        }
        if config.session_mode != gwt_agent::SessionMode::Resume {
            return branch_error(format!(
                "No resumable session found for {normalized_branch_name}"
            ));
        }
        // #3065: the context comes from the resumed branch's own Work item,
        // never from the repo-shared current projection.
        let workspace_resume_context = Some(workspace_resume_context_for_work_item(
            &project_root,
            Some(session.branch.as_str()),
            &session.worktree_path,
        ));

        match self.spawn_agent_window(&tab_id, config, workspace_resume_context) {
            Ok(mut events) => {
                events.push(started_ack(
                    session.id.clone(),
                    normalized_branch_name.clone(),
                ));
                events
            }
            Err(error) => branch_error(error),
        }
    }

    /// Build a list of agents that the Workspace Resume picker can offer
    /// for the currently-active Git project tab. Includes live agents with
    /// `lifecycle_status = Running` so the picker can show them and focus
    /// their window on click. Non-live entries require a backing Session
    /// toml on disk.
    fn collect_resumable_agents(
        &self,
        context: &super::ProjectContext,
        workspace_id: Option<&str>,
    ) -> Vec<gwt::ResumableAgentView> {
        let tab_id = context.tab_id.as_str();
        let Some(tab) = self.tab(tab_id) else {
            return Vec::new();
        };
        if tab.kind != gwt::ProjectKind::Git {
            return Vec::new();
        }
        let live_session_ids: std::collections::HashSet<&str> = self
            .active_agent_sessions
            .values()
            .filter(|session| session.tab_id == tab_id)
            .map(|session| session.session_id.as_str())
            .collect();

        let project_root = tab.project_root.clone();
        let Ok(Some(projection)) =
            gwt_core::workspace_projection::load_workspace_projection(&project_root)
        else {
            return Vec::new();
        };

        let sessions_dir = self.sessions_dir.clone();

        let workspace_work_item = workspace_id.and_then(|wid| {
            gwt_core::workspace_projection::load_shared_workspace_work_items(&project_root)
                .ok()
                .flatten()
                .and_then(|items| items.work_items.iter().find(|item| item.id == wid).cloned())
        });
        let work_item_session_ids: Option<std::collections::HashSet<String>> =
            workspace_work_item.as_ref().map(|item| {
                item.agents
                    .iter()
                    .map(|agent| agent.session_id.clone())
                    .collect()
            });
        let work_item_branch = workspace_work_item.as_ref().and_then(|item| {
            item.execution_containers
                .iter()
                .filter_map(|container| container.branch.as_deref())
                .map(str::trim)
                .find(|branch| !branch.is_empty())
                .map(str::to_string)
        });

        let resume_kind_for_session = |session: &gwt_agent::Session| {
            if session.exact_resume_session_id().is_some() {
                gwt::ResumableAgentResumeKind::Session
            } else if session.agent_id.supports_resume_picker() {
                gwt::ResumableAgentResumeKind::NativePicker
            } else {
                gwt::ResumableAgentResumeKind::MetadataOnly
            }
        };
        let lifecycle_status_for_session = |session: &gwt_agent::Session| {
            if session.should_mark_interrupted_from_lifecycle()
                || session.status == gwt_agent::AgentStatus::Interrupted
            {
                Some(gwt::ResumableAgentLifecycleStatus::Interrupted)
            } else if session.exact_auto_resume_candidate() {
                Some(gwt::ResumableAgentLifecycleStatus::Active)
            } else {
                None
            }
        };

        let mut entries: Vec<gwt::ResumableAgentView> = projection
            .agents
            .iter()
            .filter(|agent| !agent.session_id.trim().is_empty())
            .filter(|agent| match &work_item_session_ids {
                Some(ids) => ids.contains(&agent.session_id),
                None => true,
            })
            .filter_map(|agent| {
                let is_live = live_session_ids.contains(agent.session_id.as_str());
                let (resume_kind, lifecycle_status) = if is_live {
                    (
                        gwt::ResumableAgentResumeKind::Session,
                        Some(gwt::ResumableAgentLifecycleStatus::Running),
                    )
                } else {
                    let session_path = sessions_dir.join(format!("{}.toml", agent.session_id));
                    match gwt_agent::Session::load(&session_path) {
                        Ok(session) => {
                            if !session_exact_resume_materializable(&project_root, &session) {
                                return None;
                            }
                            (
                                resume_kind_for_session(&session),
                                lifecycle_status_for_session(&session),
                            )
                        }
                        Err(_) => return None,
                    }
                };
                Some(gwt::ResumableAgentView {
                    session_id: agent.session_id.clone(),
                    agent_id: agent.agent_id.clone(),
                    display_name: agent.display_name.clone(),
                    branch: agent.branch.clone(),
                    worktree_path: agent
                        .worktree_path
                        .as_ref()
                        .map(|path| path.display().to_string()),
                    last_activity_at: Some(agent.updated_at.to_rfc3339()),
                    resume_kind,
                    lifecycle_status,
                })
            })
            .collect();

        if let Some(branch) = work_item_branch.as_deref() {
            let agent_sessions = self
                .session_ledger_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .load(&self.sessions_dir);
            let project_repo_hash = gwt_core::repo_hash::detect_repo_hash(&project_root);
            let registry = crate::workspace_session_registry::branch_session_registry(
                &agent_sessions,
                project_repo_hash.as_ref().map(|hash| hash.as_str()),
            );
            let existing_session_ids: Vec<&str> = entries
                .iter()
                .map(|entry| entry.session_id.as_str())
                .collect();
            let (branch_sessions, _) =
                crate::workspace_session_registry::registry_sessions_for_branch(
                    &registry,
                    Some(branch),
                    &existing_session_ids,
                    crate::workspace_session_registry::REGISTRY_SESSION_CAP,
                );
            for session in branch_sessions {
                if !session_exact_resume_materializable(&project_root, session) {
                    continue;
                }
                if entries.iter().any(|entry| entry.session_id == session.id) {
                    continue;
                }
                entries.push(gwt::ResumableAgentView {
                    session_id: session.id.clone(),
                    agent_id: session.agent_id.command().to_string(),
                    display_name: session.display_name.clone(),
                    branch: (!session.branch.trim().is_empty()).then(|| session.branch.clone()),
                    worktree_path: Some(session.worktree_path.display().to_string()),
                    last_activity_at: Some(session.last_activity_at.to_rfc3339_seconds()),
                    resume_kind: resume_kind_for_session(session),
                    lifecycle_status: lifecycle_status_for_session(session),
                });
            }
        }

        entries.sort_by(|left, right| right.last_activity_at.cmp(&left.last_activity_at));
        entries
    }

    pub(crate) fn open_start_work_for_project(
        &mut self,
        tab_id: &str,
        project_root: &Path,
    ) -> Result<(), String> {
        self.open_start_work_for_project_with_context(tab_id, project_root, None)
    }

    pub(crate) fn open_start_work_for_project_with_context(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        workspace_resume_context: Option<WorkspaceResumeContext>,
    ) -> Result<(), String> {
        let context = self
            .project_context(tab_id)
            .ok_or_else(|| "Project tab not found".to_string())?;
        let base_branch = gwt_git::integration_base_ref(project_root);
        let work_branch = gwt::start_work::reserve_start_work_branch_name_for_project(
            project_root,
            gwt_core::timestamp::UtcTimestamp::now(),
        )
        .map_err(|error| error.to_string())?;
        let quick_start_root = project_root.to_path_buf();
        let quick_start_entries = Vec::new();
        let previous_profiles = agent_settings_launch_defaults(
            project_root,
            self.launch_wizard_cache.agent_preferences(),
        );
        let agent_options = self.launch_wizard_cache.agent_options();
        let docker_context = None;
        let docker_service_status = gwt_docker::ComposeServiceStatus::NotFound;
        let wizard_id = Uuid::new_v4().to_string();
        let mut wizard = LaunchWizardState::open_start_work_with_previous_profiles(
            LaunchWizardContext {
                selected_branch: synthetic_branch_entry(&base_branch),
                normalized_branch_name: work_branch,
                worktree_path: None,
                quick_start_root,
                live_sessions: Vec::new(),
                docker_context,
                docker_service_status,
                linked_issue_number: workspace_resume_context.as_ref().and_then(|context| {
                    workspace_resume_owner_issue_number(context.owner.as_deref())
                }),
                linked_issue_kind: None,
                ultracode_supported: self.launch_wizard_cache.claude_ultracode_supported(),
                claude_workflows_enabled: self.launch_wizard_cache.claude_workflows_enabled(),
            },
            base_branch,
            agent_options,
            quick_start_entries,
            previous_profiles,
        );
        Self::offer_launch_accounts(&mut wizard);
        wizard.mark_runtime_context_unresolved();
        self.store_launch_wizard(LaunchWizardSession {
            project_context: context.clone(),
            tab_id: tab_id.to_string(),
            wizard_id: wizard_id.clone(),
            wizard,
            workspace_resume_context,
            agent_kanban_target: None,
            auto_submit_after_runtime_resolution: None,
            scheduler_profile_save: None,
            scheduler_launch_issue_number: None,
            origin: super::LaunchWizardOrigin::StartWork,
            manual_holder_intent: None,
        });

        // SPEC-2359 US-83 / FR-444 + FR-445: populate the "open existing branch"
        // picker off the UI thread. Fetch origin first so a teammate's freshly
        // pushed branch appears even when the Branches tab was never opened, then
        // push the candidates into the live wizard via a typed event.
        let proxy = self.proxy.clone();
        let candidates_root = project_root.to_path_buf();
        let active_session_branches = self.active_session_branches_for_tab(tab_id);
        gwt_core::named_thread::spawn("gwt-start-work", move || {
            if let Ok(git_root) = gwt_git::worktree::main_worktree_root(&candidates_root) {
                let _ = gwt_git::WorktreeManager::new(&git_root).fetch_origin();
            }
            // The picker shows names only, so no cleanup verdict is measured.
            let candidates = gwt::list_branch_inventory(&candidates_root)
                .map(|entries| {
                    gwt::branch_list::eligible_remote_start_work_branch_names(
                        &entries,
                        &active_session_branches,
                    )
                })
                .unwrap_or_default();
            proxy.send(UserEvent::RefreshLaunchWizardBranchCandidates {
                wizard_id,
                candidates,
            });
        });

        Ok(())
    }

    pub(crate) fn open_issue_launch_wizard_events(
        &mut self,
        client_id: &str,
        id: &str,
        issue_number: u64,
    ) -> Vec<OutboundEvent> {
        let Some(address) = self.window_lookup.get(id).cloned() else {
            return vec![OutboundEvent::reply(
                client_id,
                knowledge_error_event(id, KnowledgeKind::Issue, "Window not found", None, None),
            )];
        };
        let Some(tab) = self.tab(&address.tab_id) else {
            return vec![OutboundEvent::reply(
                client_id,
                knowledge_error_event(
                    id,
                    KnowledgeKind::Issue,
                    "Project tab not found",
                    None,
                    None,
                ),
            )];
        };
        let Some(window) = tab.workspace.window(&address.raw_id) else {
            return vec![OutboundEvent::reply(
                client_id,
                knowledge_error_event(id, KnowledgeKind::Issue, "Window not found", None, None),
            )];
        };
        let Some(kind) = knowledge_kind_for_preset(window.preset) else {
            return vec![OutboundEvent::reply(
                client_id,
                knowledge_error_event(
                    id,
                    KnowledgeKind::Issue,
                    "Window is not a knowledge bridge",
                    None,
                    None,
                ),
            )];
        };
        // SPEC-1934 US-7 / FR-034
        if tab.migration_pending {
            return vec![OutboundEvent::reply(
                client_id,
                knowledge_error_event(
                    id,
                    KnowledgeKind::Issue,
                    "Complete the project migration before launching from an Issue",
                    None,
                    None,
                ),
            )];
        }

        let project_root = tab.project_root.clone();
        let tab_id = address.tab_id.clone();
        let Some(project_context) = self.project_context(&tab_id) else {
            return Vec::new();
        };
        let proxy = self.proxy.clone();
        let client_id = client_id.to_string();
        let id = id.to_string();
        gwt_core::named_thread::spawn("gwt-issue-launch", move || {
            let result = gwt::list_branch_inventory(&project_root)
                .map_err(|error| error.to_string())
                .and_then(|entries| {
                    preferred_issue_launch_branch(&entries)
                        .ok_or_else(|| "No local branch is available for launch".to_string())
                });
            proxy.send(UserEvent::IssueLaunchWizardPrepared(
                IssueLaunchWizardPrepared {
                    project_context,
                    client_id,
                    id,
                    knowledge_kind: kind,
                    tab_id,
                    project_root,
                    issue_number,
                    result,
                },
            ));
        });
        Vec::new()
    }

    /// Give the open launch what the queue's own launch has: its prompt, and
    /// the way back to the task for how it ends.
    pub(super) fn work_as_the_queue_would(
        &mut self,
        context: &super::ProjectContext,
        project_root: &Path,
        base_branch_name: &str,
        issue_number: u64,
        linked_issue_kind: gwt::LinkedIssueKind,
        branch: Option<&str>,
    ) {
        let target_branch = branch.map_or_else(
            || knowledge_launch_target_branch_name(linked_issue_kind, issue_number),
            str::to_string,
        );
        let delivery =
            gwt::scheduler_owner_branch_delivery(project_root, base_branch_name, &target_branch);
        let Some(session) = self.launch_wizard_for_mut(context) else {
            return;
        };
        session.scheduler_launch_issue_number = Some(issue_number);
        session.origin = super::LaunchWizardOrigin::Scheduler;
        // The prompt of the scheduler carries the note itself.
        session.wizard.start_note.clear();
        session
            .wizard
            .apply(gwt::LaunchWizardAction::SetInitialPrompt {
                value: issue_launch_prompt(
                    linked_issue_kind,
                    project_root,
                    base_branch_name,
                    issue_number,
                    &[],
                    delivery,
                ),
            });
    }

    pub(crate) fn open_scheduler_configure_wizard_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
        issue_number: u64,
        linked_issue_kind: gwt::LinkedIssueKind,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let project_root = context.project_root.clone();
        self.open_scheduler_configure_wizard_events_for_project(
            client_id,
            &project_root,
            issue_number,
            linked_issue_kind,
        )
    }

    fn initialize_scheduler_settings_roster(
        &self,
        project_root: &Path,
    ) -> Result<gwt::agent_names::AgentRoster, String> {
        gwt::mutate_scheduler_prefs_recovering(
            &gwt::scheduler_prefs_path_for_repo_path(project_root),
            &gwt::SchedulerPrefs::recovery_default(),
            |_| (),
        )
        .map_err(|error| error.to_string())?;
        gwt::agent_names::read_project_roster(project_root, &self.sessions_dir)
    }

    fn prepare_queue_launch_wizard(
        &mut self,
        client_id: &str,
        project_root: &Path,
        issue_number: u64,
        linked_issue_kind: gwt::LinkedIssueKind,
    ) -> Vec<OutboundEvent> {
        let Some(tab_id) = self.scheduler_tab_id_for_project_root(project_root) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".to_string(),
                    message: "Project tab not found".to_string(),
                    issue_number: Some(issue_number),
                },
            )
            .with_error_project_root(project_root)];
        };
        let Some(context) = self.project_context(&tab_id) else {
            return Vec::new();
        };
        let Some(tab) = self.tab(&tab_id) else {
            return Vec::new();
        };
        if tab.kind != gwt::ProjectKind::Git {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".to_string(),
                    message: "Issues launch requires a Git project".to_string(),
                    issue_number: Some(issue_number),
                },
            )
            .with_error_project_root(project_root)];
        }
        if tab.migration_pending {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".to_string(),
                    message: "Complete the project migration before launching monitored Issue work"
                        .to_string(),
                    issue_number: Some(issue_number),
                },
            )
            .with_error_project_root(project_root)];
        }

        let project_root = tab.project_root.clone();
        let base_branch_name =
            match gwt::scheduler::scheduler_implementation_base_branch(&project_root) {
                Ok(branch) => branch,
                Err(error) => {
                    return vec![OutboundEvent::reply(
                        client_id,
                        BackendEvent::SchedulerToast {
                            host_notice: false,
                            notification_transition: None,
                            notification_transition_id: None,
                            level: "error".to_string(),
                            message: error,
                            issue_number: Some(issue_number),
                        },
                    )
                    .with_error_project_root(&project_root)];
                }
            };
        let previous_profiles = self.scheduler_previous_profiles(&project_root);
        match self.open_knowledge_launch_wizard_for_base_branch_with_previous_profiles(
            &tab_id,
            &project_root,
            &base_branch_name,
            issue_number,
            linked_issue_kind,
            previous_profiles,
        ) {
            Ok(()) => {
                self.work_as_the_queue_would(
                    &context,
                    &project_root,
                    &base_branch_name,
                    issue_number,
                    linked_issue_kind,
                    None,
                );
                vec![
                    OutboundEvent::reply(
                        client_id,
                        BackendEvent::SchedulerToast {
                            host_notice: false,
                            notification_transition: None,
                            notification_transition_id: None,
                            level: "info".to_string(),
                            message: "Issues launch prepared".to_string(),
                            issue_number: Some(issue_number),
                        },
                    ),
                    self.launch_wizard_state_outbound(&context),
                ]
            }
            Err(error) => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".to_string(),
                    message: error,
                    issue_number: Some(issue_number),
                },
            )
            .with_error_project_root(&project_root)],
        }
    }

    fn open_scheduler_configure_wizard_events_for_project(
        &mut self,
        client_id: &str,
        project_root: &Path,
        issue_number: u64,
        linked_issue_kind: gwt::LinkedIssueKind,
    ) -> Vec<OutboundEvent> {
        let Some(context) = self
            .scheduler_tab_id_for_project_root(project_root)
            .and_then(|id| self.project_context(&id))
        else {
            return Vec::new();
        };
        let previous = self
            .launch_wizard_for(&context)
            .map(|session| session.wizard_id.clone());
        let events = self.prepare_queue_launch_wizard(
            client_id,
            project_root,
            issue_number,
            linked_issue_kind,
        );
        // When the settings wizard could not be opened, another wizard may
        // still be there. It belongs to the person and must stay what it is.
        if !self.launch_wizard_for(&context).is_some_and(|session| {
            Some(&session.wizard_id) != previous.as_ref()
                && session.scheduler_profile_save.is_none()
        }) {
            return events;
        }
        let roster = match self.initialize_scheduler_settings_roster(project_root) {
            Ok(roster) => roster,
            Err(message) => {
                return vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::SchedulerToast {
                        host_notice: false,
                        notification_transition: None,
                        notification_transition_id: None,
                        level: "error".into(),
                        message,
                        issue_number: Some(issue_number),
                    },
                )
                .with_error_project_root(project_root)];
            }
        };
        let pool = self.scheduler_saved_pool(project_root);
        let previous_profiles = self.scheduler_saved_head_profiles(project_root);
        let saved_agent_id = previous_profiles.preferred_agent_id().map(str::to_string);
        let opened = self
            .launch_wizard_for(&context)
            .expect("opened settings wizard");
        let mut wizard = LaunchWizardState::open_knowledge_launch_with_previous_profiles(
            opened.wizard.context.clone(),
            opened
                .wizard
                .base_branch_name
                .clone()
                .expect("Issues base branch"),
            self.launch_wizard_cache.agent_options(),
            Vec::new(),
            previous_profiles,
        );
        wizard.initial_prompt = opened.wizard.initial_prompt.clone();
        wizard.use_profile_launch_preferences();
        Self::offer_launch_accounts(&mut wizard);
        wizard.mark_runtime_context_unresolved();
        wizard.apply(gwt::LaunchWizardAction::UseStartMethod {
            method: gwt::LaunchWizardStartMethodKind::ConfigureAndStart,
        });
        // Match global Agent Settings: an unavailable saved tool must not
        // silently become the manual launch chooser's first detected tool.
        if let Some(saved_agent_id) = saved_agent_id {
            wizard.agent_id = saved_agent_id;
        }
        let mut profiles = pool.clone();
        if profiles.is_empty() {
            if let Some(member) = roster
                .members
                .iter()
                .find(|member| member.implementation_eligible())
            {
                if let Some(tool) = member.agent_id.as_ref() {
                    wizard.apply(gwt::LaunchWizardAction::SetAgent {
                        agent_id: tool.clone(),
                    });
                    wizard.agent_id = tool.clone();
                    if let Some(mut profile) = wizard
                        .preview_launch_profile()
                        .or_else(|| new_agent_settings_profile(&[], tool))
                    {
                        profile.agent_member_id = Some(member.agent_member_id.clone());
                        profiles.push(profile);
                    }
                }
            }
        }
        let sets = (!profiles.is_empty()).then(|| SchedulerAgentSettingsSets {
            profiles,
            active: 0,
            opened_as: wizard.preview_launch_profile(),
        });
        if let Some(session) = self.launch_wizard_for_mut(&context) {
            session.wizard = wizard;
            session.scheduler_profile_save = Some(SchedulerProfileSaveContext {
                client_id: client_id.to_string(),
                issue_number: Some(issue_number),
                pool,
                sets,
            });
        }
        events
            .into_iter()
            .map(|mut event| {
                if let BackendEvent::SchedulerToast { message, .. } = &mut event.event {
                    if message == "Issues launch prepared" {
                        *message = gwt::notices::SETTINGS_OPENED.to_string();
                    }
                }
                if matches!(event.event, BackendEvent::LaunchWizardState { .. }) {
                    event = self.launch_wizard_state_outbound(&context);
                }
                event
            })
            .collect()
    }

    pub(crate) fn open_scheduler_configure_profile_wizard_events(
        &mut self,
        context: &super::ProjectContext,
        client_id: &str,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let tab_id = context.tab_id.clone();
        let Some(tab) = self.tab(&tab_id) else {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".to_string(),
                    message: "Project tab not found".to_string(),
                    issue_number: None,
                },
            )
            .with_error_project_root(&context.project_root)];
        };
        if tab.kind != gwt::ProjectKind::Git {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".to_string(),
                    message: "Scheduler settings require a Git project".to_string(),
                    issue_number: None,
                },
            )
            .with_error_project_root(&context.project_root)];
        }
        if tab.migration_pending {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".to_string(),
                    message: "Complete the project migration before configuring the scheduler"
                        .to_string(),
                    issue_number: None,
                },
            )
            .with_error_project_root(&context.project_root)];
        }

        let project_root = tab.project_root.clone();
        // Issue #4366 AC-6: the settings form shows what the operator saved.
        // The launch choice skips held providers, and pre-filling from it made
        // a hold look like the saved agent had changed — and saving the form
        // unchanged wrote the fallback over the head.
        if let Err(message) = self.initialize_scheduler_settings_roster(&project_root) {
            return vec![OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".into(),
                    message,
                    issue_number: None,
                },
            )
            .with_error_project_root(&project_root)];
        }
        let previous_profiles = self.scheduler_saved_head_profiles(&project_root);
        let pool = self.scheduler_saved_pool(&project_root);
        let wizard_id = Uuid::new_v4().to_string();
        let mut wizard = self.scheduler_settings_wizard(project_root.clone(), previous_profiles);
        // Issue #4911: every saved candidate is one Agent Settings set and the
        // form opens on the first. A pool that was never configured starts as
        // the one set the form shows.
        let mut profiles = if pool.is_empty() {
            wizard
                .preview_launch_profile()
                .or_else(|| new_agent_settings_profile(&[], &wizard.agent_id))
                .into_iter()
                .collect()
        } else {
            pool.clone()
        };
        if pool.is_empty() {
            if let Some(member) =
                gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&project_root))
                    .ok()
                    .and_then(|prefs| prefs.agent_roster)
                    .and_then(|roster| {
                        roster
                            .members
                            .into_iter()
                            .find(|member| member.implementation_eligible())
                    })
            {
                if let Some(tool) = member.agent_id {
                    wizard.apply(gwt::LaunchWizardAction::SetAgent { agent_id: tool });
                    if let Some(mut profile) = wizard.preview_launch_profile() {
                        profile.agent_member_id = Some(member.agent_member_id);
                        profiles = vec![profile];
                    }
                }
            }
        }
        let sets = (!profiles.is_empty()).then(|| SchedulerAgentSettingsSets {
            profiles,
            active: 0,
            opened_as: wizard.preview_launch_profile(),
        });
        self.store_launch_wizard(LaunchWizardSession {
            project_context: context.clone(),
            tab_id: tab_id.to_string(),
            wizard_id,
            wizard,
            workspace_resume_context: None,
            agent_kanban_target: None,
            auto_submit_after_runtime_resolution: None,
            scheduler_profile_save: Some(SchedulerProfileSaveContext {
                client_id: client_id.to_string(),
                issue_number: None,
                pool,
                sets,
            }),
            scheduler_launch_issue_number: None,
            origin: super::LaunchWizardOrigin::Scheduler,
            manual_holder_intent: None,
        });

        vec![
            OutboundEvent::reply(
                client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "info".to_string(),
                    message: gwt::notices::SETTINGS_OPENED.to_string(),
                    issue_number: None,
                },
            ),
            self.launch_wizard_state_outbound(context),
        ]
    }

    /// Agent/model assistance without Monitor enrollment or Docker probing.
    pub(super) fn member_tuning_choices(
        &self,
        project_root: &Path,
    ) -> Vec<gwt::launch_wizard::SchedulerAgentChoices> {
        let mut wizard = self.scheduler_settings_wizard(
            project_root.to_path_buf(),
            gwt::LaunchWizardPreviousProfiles::default(),
        );
        for agent in gwt::build_builtin_agent_options(Vec::new()) {
            if !wizard
                .detected_agents
                .iter()
                .any(|known| known.id == agent.id)
            {
                wizard.detected_agents.push(agent);
            }
        }
        wizard.scheduler_agent_choices(&[])
    }

    pub(super) fn scheduler_profile_choices(
        &self,
        project_root: &Path,
        profiles: &[gwt::SchedulerLaunchProfile],
    ) -> gwt::launch_wizard::SchedulerProfileChoices {
        let mut wizard = self.scheduler_settings_wizard(
            project_root.to_path_buf(),
            gwt::LaunchWizardPreviousProfiles::default(),
        );
        // Settings can configure a known agent before it is installed. Keep
        // cached detection/version data and fill only missing built-in rows.
        for agent in gwt::build_builtin_agent_options(Vec::new()) {
            if !wizard
                .detected_agents
                .iter()
                .any(|known| known.id == agent.id)
            {
                wizard.detected_agents.push(agent);
            }
        }
        wizard.context.docker_context = detect_wizard_docker_context_and_status(project_root).0;
        wizard.scheduler_profile_choices(profiles)
    }

    /// Issues settings form, pre-filled from one saved profile. It
    /// configures a launch profile rather than a launch, so it has no branch,
    /// session or Docker context of its own.
    fn scheduler_settings_wizard(
        &self,
        project_root: PathBuf,
        previous_profiles: gwt::LaunchWizardPreviousProfiles,
    ) -> LaunchWizardState {
        let saved_agent_id = previous_profiles.preferred_agent_id().map(str::to_string);
        let base_branch_name = gwt::start_work::DEFAULT_START_WORK_BASE_BRANCH.to_string();
        let mut wizard = LaunchWizardState::open_start_work_with_previous_profiles(
            LaunchWizardContext {
                selected_branch: synthetic_branch_entry(&base_branch_name),
                normalized_branch_name: normalize_branch_name(&base_branch_name),
                worktree_path: None,
                quick_start_root: project_root,
                live_sessions: Vec::new(),
                docker_context: None,
                docker_service_status: gwt_docker::ComposeServiceStatus::NotFound,
                linked_issue_number: None,
                linked_issue_kind: None,
                ultracode_supported: self.launch_wizard_cache.claude_ultracode_supported(),
                claude_workflows_enabled: self.launch_wizard_cache.claude_workflows_enabled(),
            },
            base_branch_name,
            self.launch_wizard_cache.agent_options(),
            Vec::new(),
            previous_profiles,
        );
        wizard.use_profile_launch_preferences();
        Self::offer_launch_accounts(&mut wizard);
        wizard.mark_runtime_context_unresolved();
        wizard.apply(gwt::LaunchWizardAction::UseStartMethod {
            method: gwt::LaunchWizardStartMethodKind::ConfigureAndStart,
        });
        // D4: an undetected saved agent must not become an implicit pool edit.
        // Keep its identity so validation requires an explicit replacement.
        if let Some(saved_agent_id) = saved_agent_id {
            wizard.agent_id = saved_agent_id;
        }
        wizard
    }

    pub(super) fn scheduler_previous_profiles(
        &self,
        project_root: &Path,
    ) -> gwt::LaunchWizardPreviousProfiles {
        self.scheduler_launch_profile_choice(project_root, None)
            .profiles
    }

    /// Issue #4366 AC-6: the saved pool head exactly as saved. Unlike the
    /// launch choice this never skips a held provider, because it is what the
    /// Agent Settings form shows and writes back.
    pub(super) fn scheduler_saved_head_profiles(
        &self,
        project_root: &Path,
    ) -> gwt::LaunchWizardPreviousProfiles {
        match self.scheduler_saved_pool(project_root).into_iter().next() {
            Some(head) => gwt::LaunchWizardPreviousProfiles::from_profile(Some(head.into())),
            None => self.scheduler_previous_profiles(project_root),
        }
    }

    /// Issue #4079 AC-2: the saved candidate pool, read once when the Agent
    /// Settings form opens so the wizard can preview the save's effect on it.
    pub(super) fn scheduler_saved_pool(
        &self,
        project_root: &Path,
    ) -> Vec<gwt::SchedulerLaunchProfile> {
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
            .map(|prefs| prefs.launch_profile_pool())
            .unwrap_or_default()
    }

    /// Preview saved profiles, retaining the head when every candidate is
    /// held. Actual owner launches use the fallible owner selector below.
    fn scheduler_launch_profile_choice(
        &self,
        project_root: &Path,
        avoid_provider: Option<&str>,
    ) -> SchedulerLaunchProfileChoice {
        scheduler_launch_profile_choice(
            &self.launch_wizard_cache,
            &self.provider_usage_accounts,
            project_root,
            None,
            avoid_provider,
        )
    }

    /// Select an eligible candidate for an owner, rejecting all-held pools
    /// for both automatic tiers and manually configured candidates.
    fn scheduler_owner_launch_profile_choice(
        &self,
        request: &super::DeferredSchedulerLaunch,
        is_review: bool,
    ) -> Result<SchedulerLaunchProfileChoice, String> {
        gwt::agent_names::read_project_roster(&request.project_root, &self.sessions_dir)?;
        let choose = |avoid: &dyn Fn(&str) -> bool| {
            scheduler_owner_launch_profile_choice(
                &self.launch_wizard_cache,
                &self.provider_usage_accounts,
                request,
                None,
                self.scheduler_provider_auth_probe,
                avoid,
            )
        };
        // A review looks with other eyes where it can: on another tool than the
        // one that did the work.
        let maker = is_review
            .then(|| gwt::work_results::last_tool(&request.project_root, request.issue_number))
            .flatten();
        let is_maker = |tool: &str| maker.as_deref() == Some(tool);
        if maker.is_some() {
            if let Ok(choice) = choose(&|tool| is_maker(tool) || local_models::is_local_model(tool))
            {
                return Ok(choice);
            }
        }
        // To judge work asks more of a model than its level says, so a local one
        // does it only where nothing else can (tools-and-accounts FR-057).
        if is_review {
            if let Ok(choice) = choose(&|tool| local_models::is_local_model(tool)) {
                return Ok(choice);
            }
        }
        if is_review {
            return choose(&|_| false);
        }
        let kept = local_model_that_keeps(request)?;
        choose(&|tool| kept.as_deref().is_some_and(|kept| kept != tool))
    }

    #[cfg(test)]
    pub(crate) fn auto_launch_scheduler_request_events_for_project(
        &mut self,
        project_root: &Path,
        issue_number: u64,
        linked_issue_kind: gwt::LinkedIssueKind,
    ) -> Vec<OutboundEvent> {
        self.apply_scheduler_launch_delivery(
            super::DeferredSchedulerLaunch {
                project_root: project_root.to_path_buf(),
                issue_number,
                linked_issue_kind,
                delivery_id: None,
                launch_session_strategy: gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
                reservation_id: None,
            },
            None,
        )
    }

    #[cfg(test)]
    pub(crate) fn auto_launch_scheduler_delivery_events(
        &mut self,
        context: &super::ProjectContext,
        issue_number: u64,
        linked_issue_kind: gwt::LinkedIssueKind,
        delivery_id: Option<String>,
        launch_session_strategy: gwt::SchedulerLaunchSessionStrategy,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let project_root = context.project_root.clone();
        self.apply_scheduler_launch_delivery(
            super::DeferredSchedulerLaunch {
                project_root,
                issue_number,
                linked_issue_kind,
                delivery_id,
                launch_session_strategy,
                reservation_id: None,
            },
            None,
        )
    }

    #[cfg(test)]
    pub(crate) fn auto_launch_scheduler_delivery_events_for_project(
        &mut self,
        project_root: &Path,
        issue_number: u64,
        linked_issue_kind: gwt::LinkedIssueKind,
        delivery_id: Option<String>,
        launch_session_strategy: gwt::SchedulerLaunchSessionStrategy,
    ) -> Vec<OutboundEvent> {
        self.scheduler_launch_request_events(super::DeferredSchedulerLaunch {
            project_root: project_root.to_path_buf(),
            issue_number,
            linked_issue_kind,
            delivery_id,
            launch_session_strategy,
            reservation_id: None,
        })
    }

    pub(crate) fn scheduler_launch_request_events(
        &mut self,
        request: super::DeferredSchedulerLaunch,
    ) -> Vec<OutboundEvent> {
        let (issue_number, delivery_id) = (request.issue_number, &request.delivery_id);
        tracing::info!(target: "gwt.launch.timing", issue_number,
            delivery_id = delivery_id.as_deref().unwrap_or("none"),
            "Issues launch request received");
        let context = self.project_context_for_root(&request.project_root);
        if let Err(reason) = context
            .as_ref()
            .ok_or_else(|| "Project context is unavailable".to_string())
            .and_then(|context| {
                self.project_execution_admission(context, &[format!("issue:{issue_number}")])
                    .or_else(|reason| {
                        if delivery_id.as_deref().is_some_and(|id| {
                            gwt::project_execution_policy::monitor_delivery_permitted(
                                &context.project_root,
                                issue_number,
                                id,
                            )
                        }) {
                            Ok(())
                        } else {
                            Err(reason)
                        }
                    })
            })
        {
            tracing::warn!(issue_number, delivery_id = delivery_id.as_deref().unwrap_or("none"),
                %reason, "Monitor materialization withheld by Project execution policy");
            // Issue #7665: keep the delivery; a registered view resumes it.
            if let Some(state) = context.and_then(|context| self.project_state_mut(&context)) {
                let withheld = request;
                let launches = &mut state.project_views.withheld_monitor_launches;
                launches.retain(|launch| {
                    (
                        launch.issue_number,
                        launch.linked_issue_kind,
                        &launch.reservation_id,
                    ) != (
                        withheld.issue_number,
                        withheld.linked_issue_kind,
                        &withheld.reservation_id,
                    )
                });
                launches.push(withheld);
            }
            return Vec::new();
        }
        self.auto_launch_scheduler_delivery_events_for_project_with_reusable(request, None, false)
    }

    fn scheduler_launch_lane_busy(&self, context: &super::ProjectContext) -> bool {
        self.scheduler_launch_preparations.iter().any(|key| {
            self.project_context(&key.0).is_some_and(|current| {
                current.generation == key.1 && current.project_key == context.project_key
            })
        })
    }

    /// Why the preparation of this Issue's launch may not begin yet.
    fn scheduler_preparation_hold(
        &self,
        context: &super::ProjectContext,
        issue_number: u64,
        now: std::time::Instant,
    ) -> Option<&'static str> {
        if self
            .project_state(context)
            .is_some_and(|state| state.startup_pm_wait_issues.contains(&issue_number))
        {
            Some("startup is waiting for the PM")
        } else if self
            .scheduler_stale_retry_at
            .get(&(context.project_key.clone(), issue_number))
            .is_some_and(|until| now < *until)
        {
            Some("stale launch facts are waiting for their retry delay")
        } else if self.scheduler_cleanup_retries.values().any(|retry| {
            retry.issue_number == issue_number
                && retry.completion.context.project_key == context.project_key
        }) {
            Some("cleanup of the previous launch is still being retried")
        } else {
            None
        }
    }

    fn queue_scheduler_launch(
        &mut self,
        context: super::ProjectContext,
        request: super::DeferredSchedulerLaunch,
        reusable: Option<Box<SchedulerLaunchFacts>>,
        queue_head: bool,
    ) {
        let key = scheduler_launch_preparation_key(&context, &request);
        if !self.scheduler_launch_queue.iter().any(|pending| {
            scheduler_launch_preparation_key(&pending.context, &pending.request) == key
        }) {
            let index = if queue_head {
                self.scheduler_launch_queue
                    .iter()
                    .position(|pending| pending.context.project_key == context.project_key)
                    .unwrap_or(self.scheduler_launch_queue.len())
            } else {
                self.scheduler_launch_queue.len()
            };
            self.scheduler_launch_queue.insert(
                index,
                PendingSchedulerLaunch {
                    context,
                    request,
                    reusable,
                    prefetch: SchedulerFactsPrefetch::NotStarted,
                    wait_reason: None,
                },
            );
        }
        self.prefetch_scheduler_launch_facts();
    }

    fn scheduler_issue_launch_pending(
        &mut self,
        context: &super::ProjectContext,
        issue_number: u64,
        linked_issue_kind: gwt::LinkedIssueKind,
    ) -> bool {
        self.issue_agent_windows_matching(
            &context.tab_id,
            issue_number,
            &knowledge_launch_target_branch_name(linked_issue_kind, issue_number),
            |window_id| self.scheduler_window_launch_pending(window_id),
        )
        .into_iter()
        .any(|window_id| self.has_pending_agent_launch_worker(&window_id))
    }

    /// Speculate only on the current FIFO prefix. Pending completions keep their
    /// slot until the GUI consumes them, even after the worker has returned.
    fn prefetch_scheduler_launch_facts(&mut self) {
        let now = std::time::Instant::now();
        let mut positions = HashMap::new();
        for index in 0..self.scheduler_launch_queue.len() {
            let pending = &self.scheduler_launch_queue[index];
            if !self.project_context_is_current(&pending.context)
                || self
                    .scheduler_preparation_hold(&pending.context, pending.request.issue_number, now)
                    .is_some()
            {
                continue;
            }
            let limit = if self.scheduler_launch_lane_busy(&pending.context) {
                1
            } else {
                2
            };
            let position = positions
                .entry(pending.context.project_key.clone())
                .or_insert(0);
            *position += 1;
            if *position > limit
                || !matches!(pending.prefetch, SchedulerFactsPrefetch::NotStarted)
                || pending.reusable.is_some()
                || pending.request.delivery_id.is_none()
                || pending.request.launch_session_strategy
                    != gwt::SchedulerLaunchSessionStrategy::FreshRequired
            {
                continue;
            }
            // Leave TTL/recovery decisions to the normal head path. Existing
            // panes and settled deliveries do not need speculative facts.
            match pending
                .request
                .delivery_id
                .as_deref()
                .and_then(|id| self.scheduler_launch_deliveries.get(id))
            {
                Some(super::SchedulerLaunchDeliveryState::Materializing { window_id, .. })
                    if self.tracked_window_exists(window_id) =>
                {
                    continue
                }
                Some(
                    super::SchedulerLaunchDeliveryState::Rejecting { .. }
                    | super::SchedulerLaunchDeliveryState::LaunchedPendingAck { .. }
                    | super::SchedulerLaunchDeliveryState::Launched { .. }
                    | super::SchedulerLaunchDeliveryState::LaunchFailed { .. },
                ) => continue,
                _ => {}
            }
            let context = pending.context.clone();
            let request = pending.request.clone();
            let token = Uuid::new_v4();
            let cache = self.launch_wizard_cache.clone();
            let sessions_dir = self.sessions_dir.clone();
            let profile_config_path = self.profile_config_path();
            let provider_usage = self.provider_usage_accounts.clone();
            let auth_probe = self.scheduler_provider_auth_probe;
            let branch = knowledge_launch_target_branch_name(
                request.linked_issue_kind,
                request.issue_number,
            );
            let live_sessions = self.live_sessions_for_branch(&context.tab_id, &branch);
            let proxy = self.proxy.clone();
            self.scheduler_launch_queue[index].prefetch = SchedulerFactsPrefetch::Pending(token);
            if self.blocking_tasks.try_spawn_reading(move || {
                let _span = tracing::info_span!(target: "gwt.launch.timing", "issue_monitor_facts_prefetch", issue_number = request.issue_number, delivery_id = request.delivery_id.as_deref().unwrap_or("none")).entered();
                let mut phase_started = std::time::Instant::now();
                // This worker performs reads only. The normal head worker owns
                // claim, admission and all answer side effects.
                let reusable = (|| {
                    let choice = scheduler_preparation_choice(&cache, &provider_usage, &request, &profile_config_path, &mut SchedulerCodexPreflightMemo::default(), auth_probe).ok()?;
                    let handoff = scheduler_resume_handoff(&request.project_root, request.issue_number);
                    if !handoff.as_ref().is_ok_and(Option::is_none) {
                        return None;
                    }
                    let facts = prepare_scheduler_launch(&context, live_sessions, &request, &cache, &sessions_dir, &profile_config_path, choice, auth_probe, handoff).ok()?;
                    (facts.fresh.as_ref().is_some_and(Result::is_ok)
                        && facts.resume.as_ref().is_ok_and(|attempt| attempt.resume.is_none()))
                        .then(|| Box::new(facts))
                })();
                record_scheduler_worker_phase("monitor_facts_prefetch", &mut phase_started);
                proxy.send(UserEvent::SchedulerLaunchFactsPrefetched(Box::new(SchedulerLaunchFactsPrefetched { context, request, token, reusable })));
            }).is_err() {
                self.scheduler_launch_queue[index].prefetch = SchedulerFactsPrefetch::Finished;
            }
        }
    }

    pub(crate) fn handle_scheduler_launch_facts_prefetched(
        &mut self,
        prefetched: SchedulerLaunchFactsPrefetched,
    ) -> Vec<OutboundEvent> {
        if self.project_context_is_current(&prefetched.context) {
            let Some(pending) = self.scheduler_launch_queue.iter_mut().find(|pending| {
                pending.context == prefetched.context
                    && pending.request == prefetched.request
                    && matches!(pending.prefetch, SchedulerFactsPrefetch::Pending(token) if token == prefetched.token)
            }) else {
                return Vec::new();
            };
            pending.prefetch = SchedulerFactsPrefetch::Finished;
            pending.reusable = prefetched.reusable;
        }
        self.advance_scheduler_launch_queue_events()
    }

    /// Capture the next sibling after pane registration advances the preview.
    /// Independent branches can materialize concurrently; shared Git config
    /// writers and same-branch freshness are protected at their own boundaries.
    pub(super) fn advance_scheduler_launch_queue_events(&mut self) -> Vec<OutboundEvent> {
        self.advance_scheduler_launch_queue_events_at(std::time::Instant::now())
    }

    pub(super) fn advance_scheduler_launch_queue_events_at(
        &mut self,
        now: std::time::Instant,
    ) -> Vec<OutboundEvent> {
        self.retry_scheduler_launch_cleanups(now);
        self.scheduler_stale_retry_at
            .retain(|_, until| now < *until);
        let mut events = Vec::new();
        let mut waiting = HashSet::new();
        for mut pending in std::mem::take(&mut self.scheduler_launch_queue) {
            if self.project_context_is_current(&pending.context) {
                if let Some(reason) = self.scheduler_preparation_hold(
                    &pending.context,
                    pending.request.issue_number,
                    now,
                ) {
                    pending.record_wait(reason);
                    self.scheduler_launch_queue.push(pending);
                    continue;
                }
                let duplicate_inflight_delivery =
                    pending
                        .request
                        .delivery_id
                        .as_ref()
                        .is_some_and(|delivery_id| {
                            let Some(super::SchedulerLaunchDeliveryState::Materializing {
                                window_id,
                                ..
                            }) = self.scheduler_launch_deliveries.get(delivery_id)
                            else {
                                return false;
                            };
                            let Some(launch) = self.pending_launch_completions.get(window_id)
                            else {
                                return false;
                            };
                            launch.current.load(std::sync::atomic::Ordering::Acquire)
                                && launch.context.as_ref() == Some(&pending.context)
                                && self
                                    .window_lifecycle_generations
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .get(window_id)
                                    .copied()
                                    == Some(launch.generation)
                                && self
                                    .window_lookup
                                    .get(window_id)
                                    .is_some_and(|address| address.tab_id == pending.context.tab_id)
                                && self
                                    .pending_launch_feedback_contexts
                                    .get(window_id)
                                    .is_some_and(|feedback| {
                                        feedback.scheduler_launch_binding_issue_number()
                                            == Some(pending.request.issue_number)
                                            && feedback.scheduler_delivery_id.as_ref()
                                                == Some(delivery_id)
                                            && feedback.scheduler_project_root.as_ref()
                                                == Some(&pending.context.project_root)
                                    })
                        });
                if duplicate_inflight_delivery {
                    // The current immutable owner request already represents
                    // this delivery. Its duplicate must not block later Issues.
                    continue;
                }
                let wait = if self.scheduler_launch_lane_busy(&pending.context) {
                    Some("another launch of this project is being prepared")
                } else if self.scheduler_issue_launch_pending(
                    &pending.context,
                    pending.request.issue_number,
                    pending.request.linked_issue_kind,
                ) {
                    Some("another launch worker owns this Issue")
                } else if waiting.contains(&pending.context.project_key) {
                    Some("an earlier launch of this project is waiting")
                } else if matches!(pending.prefetch, SchedulerFactsPrefetch::Pending(_)) {
                    Some("launch facts are still being read")
                } else {
                    None
                };
                if let Some(reason) = wait {
                    pending.record_wait(reason);
                    waiting.insert(pending.context.project_key.clone());
                    self.scheduler_launch_queue.push(pending);
                    continue;
                }
                let request = pending.request;
                events.extend(
                    self.auto_launch_scheduler_delivery_events_for_project_with_reusable(
                        request,
                        pending.reusable,
                        true,
                    ),
                );
            } else {
                tracing::warn!(target: "gwt.launch.timing", issue_number = pending.request.issue_number,
                    delivery_id = pending.request.delivery_id.as_deref().unwrap_or("none"),
                    reason = "project context changed", "Issues queued launch discarded");
            }
        }
        self.prefetch_scheduler_launch_facts();
        events
    }

    fn observe_accepted_scheduler_materialization(
        &mut self,
        context: &super::ProjectContext,
        request: &super::DeferredSchedulerLaunch,
        window_id: &str,
        started_at: std::time::Instant,
        accepted_owner: &gwt::daemon_subscriber::ProjectOwnerIdentity,
    ) -> Vec<OutboundEvent> {
        let delivery_id = request.delivery_id.as_deref().expect("accepted delivery");
        if self
            .runtimes
            .get(window_id)
            .is_some_and(|runtime| &runtime.owner_identity == accepted_owner)
        {
            // The owner may already have committed readiness while the GUI
            // retained its placeholder. Ask that exact owner, without adopting
            // a different pane or creating a second launch.
            return self.scheduler_launch_completed_delivery_events(
                &request.project_root,
                request.issue_number,
                window_id,
                Some(delivery_id),
            );
        }
        if self.has_pending_agent_launch_worker(window_id) {
            return Vec::new();
        }
        let elapsed = started_at.elapsed();
        if elapsed < super::SCHEDULER_MATERIALIZING_TTL {
            tracing::debug!(target: "gwt.launch.timing", issue_number = request.issue_number,
                %delivery_id, %window_id, elapsed_ms = elapsed.as_millis(),
                reason = "accepted owner projection pending", "Issues observation deferred");
            return Vec::new();
        }
        let Some(super::SchedulerLaunchDeliveryState::Materializing {
            observation_error_reported,
            ..
        }) = self.scheduler_launch_deliveries.get_mut(delivery_id)
        else {
            return Vec::new();
        };
        if std::mem::replace(observation_error_reported, true) {
            return Vec::new();
        }
        tracing::error!(target: "gwt.launch.timing", issue_number = request.issue_number,
            %delivery_id, %window_id, elapsed_ms = elapsed.as_millis(),
            ?accepted_owner, current_owner = ?self.project_state(context)
                .and_then(|state| state.project_owner_identity.as_ref()),
            window_exists = self.tracked_window_exists(window_id),
            reason = "accepted owner projection unavailable within materialization budget",
            "Issues owner observation failed; accepted launch retained");
        self.scheduler_control_error_events(
            Some(&request.project_root), None,
            gwt::runtime_daemon_events::SchedulerControlPublishError::OutcomeUnknown(format!(
                "Issue #{}: accepted owner projection is unavailable after the {}s materialization budget; observation failed, the owner launch is retained",
                request.issue_number, super::SCHEDULER_MATERIALIZING_TTL.as_secs(),
            )),
            "owner-materialization-observation", Some(request.issue_number),
        )
    }

    fn auto_launch_scheduler_delivery_events_for_project_with_reusable(
        &mut self,
        request: super::DeferredSchedulerLaunch,
        reusable: Option<Box<SchedulerLaunchFacts>>,
        queue_head: bool,
    ) -> Vec<OutboundEvent> {
        let project_root = request.project_root.clone();
        let project_root = project_root.as_path();
        let issue_number = request.issue_number;
        let linked_issue_kind = request.linked_issue_kind;
        let Some(context) = self.project_context_for_root(project_root) else {
            tracing::warn!(target: "gwt.launch.timing", issue_number,
                delivery_id = request.delivery_id.as_deref().unwrap_or("none"),
                reason = "project context unavailable", "Issues preparation deferred");
            return Vec::new();
        };
        if let Some(deferred) = self.deferred_scheduler_launches.as_mut() {
            tracing::warn!(target: "gwt.launch.timing", issue_number,
                delivery_id = request.delivery_id.as_deref().unwrap_or("none"),
                reason = "startup generation reaper pending", "Issues preparation deferred");
            deferred.push(request);
            return Vec::new();
        }
        if let Some(reason) =
            self.scheduler_preparation_hold(&context, issue_number, std::time::Instant::now())
        {
            tracing::warn!(target: "gwt.launch.timing", issue_number,
                delivery_id = request.delivery_id.as_deref().unwrap_or("none"),
                reason, "Issues preparation deferred");
            self.queue_scheduler_launch(context, request, reusable, queue_head);
            return Vec::new();
        }
        // A reserved writer has not started its replacement Pane yet. Keep
        // this delivery pending instead of acknowledging the prior runtime.
        if self.scheduler_issue_launch_pending(&context, issue_number, linked_issue_kind) {
            tracing::warn!(target: "gwt.launch.timing", issue_number,
                delivery_id = request.delivery_id.as_deref().unwrap_or("none"),
                reason = "another launch worker owns this Issue", "Issues preparation deferred");
            self.queue_scheduler_launch(context, request, reusable, queue_head);
            return Vec::new();
        }
        if let Some(delivery_id) = request.delivery_id.as_deref() {
            match self.scheduler_launch_deliveries.get(delivery_id).cloned() {
                Some(super::SchedulerLaunchDeliveryState::Materializing {
                    window_id,
                    started_at,
                    accepted_owner,
                    ..
                }) => {
                    // A missing GUI row does not retire the owner's immutable operation.
                    // Unknown health is not evidence of a replacement owner either.
                    if accepted_owner.as_ref().is_some_and(|accepted| {
                        self.project_state(&context)
                            .and_then(|state| state.project_owner_identity.as_ref())
                            .is_none_or(|current| current == accepted)
                    }) {
                        return self.observe_accepted_scheduler_materialization(
                            &context,
                            &request,
                            &window_id,
                            started_at,
                            accepted_owner.as_ref().expect("accepted owner"),
                        );
                    }
                    let live_runtime =
                        self.runtimes.contains_key(&window_id) && self.window_is_live(&window_id);
                    if self.tracked_window_exists(&window_id)
                        && (live_runtime
                            || started_at.elapsed() < super::SCHEDULER_MATERIALIZING_TTL)
                    {
                        tracing::warn!(target: "gwt.launch.timing", issue_number, %delivery_id, %window_id,
                            reason = "existing materialization still active", "Issues preparation deferred");
                        return Vec::new();
                    }
                }
                Some(super::SchedulerLaunchDeliveryState::LaunchedPendingAck { window_id }) => {
                    return self.scheduler_launch_completed_delivery_events(
                        project_root,
                        issue_number,
                        &window_id,
                        Some(delivery_id),
                    )
                }
                Some(super::SchedulerLaunchDeliveryState::Launched { window_id }) => {
                    return self.replayed_launched_delivery_events(
                        project_root,
                        issue_number,
                        &window_id,
                        delivery_id,
                    );
                }
                Some(super::SchedulerLaunchDeliveryState::LaunchFailed { message, .. }) => {
                    return self.schedule_scheduler_launch_failure(context, request, message, None);
                }
                Some(super::SchedulerLaunchDeliveryState::Rejecting { .. }) => {
                    tracing::warn!(target: "gwt.launch.timing", issue_number, %delivery_id,
                        reason = "owner preflight rejection pending", "Issues preparation deferred");
                    return Vec::new();
                }
                _ => {}
            }
        }
        let key = scheduler_launch_preparation_key(&context, &request);
        if self.scheduler_launch_preparations.contains(&key) {
            tracing::warn!(target: "gwt.launch.timing", issue_number,
                delivery_id = request.delivery_id.as_deref().unwrap_or("none"),
                reason = "same delivery preparation already registered", "Issues preparation deferred");
            return Vec::new();
        }
        if self.scheduler_launch_lane_busy(&context)
            || (!queue_head
                && self.scheduler_launch_queue.iter().any(|pending| {
                    pending.context.project_key == context.project_key
                        && self.project_context_is_current(&pending.context)
                }))
        {
            tracing::warn!(target: "gwt.launch.timing", issue_number,
                delivery_id = request.delivery_id.as_deref().unwrap_or("none"),
                reason = "project preparation lane or earlier queued delivery pending", "Issues preparation deferred");
            self.queue_scheduler_launch(context, request, reusable, queue_head);
            return Vec::new();
        }
        // A replay must converge even if GUI application never reaches the owner.
        // A new durable delivery (the normal requeue operation) gets a new budget.
        let preparation_exhausted = if request.delivery_id.is_some() {
            let attempts = self
                .scheduler_launch_attempts
                .entry(key.clone())
                .or_default();
            let exhausted = *attempts >= 3;
            *attempts = attempts.saturating_add(1);
            exhausted
        } else {
            false
        };
        self.scheduler_launch_preparations.insert(key.clone());
        let cache = self.launch_wizard_cache.clone();
        let sessions_dir = self.sessions_dir.clone();
        let profile_config_path = self.profile_config_path();
        let provider_usage = self.provider_usage_accounts.clone();
        let auth_probe = self.scheduler_provider_auth_probe;
        let proxy = self.proxy.clone();
        let branch = knowledge_launch_target_branch_name(linked_issue_kind, issue_number);
        let live_sessions = self.live_sessions_for_branch(&context.tab_id, &branch);
        let known_owner_windows: std::collections::HashSet<String> = self
            .runtimes
            .values()
            .map(|runtime| runtime.owner_pane_id.clone())
            .collect();
        let admission_input =
            self.capture_scheduler_spawn_admission(project_root, issue_number, &branch);
        let failed_request = request.clone();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let _phase_span = tracing::info_span!(target: "gwt.launch.timing", "issue_monitor_launch", issue_number = request.issue_number, delivery_id = request.delivery_id.as_deref().unwrap_or("none")).entered();
            tracing::info!(target: "gwt.launch.timing", issue_number,
                delivery_id = request.delivery_id.as_deref().unwrap_or("none"),
                "Issues launch preparation started");
            let mut phase_started = std::time::Instant::now();
            let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&request.project_root);
            let prefs = gwt::load_scheduler_prefs(&prefs_path).ok();
            if preparation_exhausted {
                let error = gwt::project_runtime::events::MONITOR_PREPARATION_EXHAUSTED;
                tracing::error!(target: "gwt.launch.timing", issue_number,
                    delivery_id = request.delivery_id.as_deref().unwrap_or("none"), reason = error,
                    "Issues full preparation budget exhausted");
                let rejection = prefs.as_ref().and_then(|prefs|
                    capture_monitor_preflight_rejection(&request, prefs, &sessions_dir, error));
                proxy.send(UserEvent::SchedulerLaunchPrepared(Box::new(SchedulerLaunchPrepared {
                    context, request, prefs_stamp: None, provider_usage,
                    delivery: PreparedSchedulerDelivery { result: Err(error.into()), claim: None,
                        admission: None, existing_window: None, answered_handoff_pending: false, autonomous_mode: false },
                    source_facts: None, revalidated: false, rejection,
                })));
                return;
            }
            let existing_window = prefs.as_ref().and_then(|prefs| {
                let delivery = prefs.pending_launch_deliveries.iter().find(|delivery| {
                    delivery.issue_number == issue_number && Some(&delivery.delivery_id) == request.delivery_id.as_ref()
                })?;
                let window_id = delivery.materializer_window_id.as_ref()?;
                if !known_owner_windows.contains(window_id) { return None; }
                Some((window_id.clone(), delivery.materialized_window_id.as_ref() == Some(window_id), delivery.workspace_durable_window_id.as_ref() == Some(window_id)))
            });
            let claim = None;
            let handoff = scheduler_resume_handoff(&request.project_root, issue_number);
            let mut codex_preflight = SchedulerCodexPreflightMemo::default();
            // A durable answer returns to its exact Session. It does not
            // register a new person or allocate a name before that routing.
            let roster_ready = if handoff.as_ref().is_ok_and(Option::is_some) {
                Ok(())
            } else {
                gwt::agent_names::read_project_roster(&request.project_root, &sessions_dir).map(|_| ())
            };
            let choice = roster_ready.and_then(|_| scheduler_preparation_choice(&cache, &provider_usage, &request, &profile_config_path, &mut codex_preflight, auth_probe));
            let selection = choice.as_ref().map(|choice| (choice.profiles.clone(), choice.selected_agent_member_id.clone())).map_err(Clone::clone);
            let reusable_facts = match reusable {
                Some(facts)
                    if request.launch_session_strategy == gwt::SchedulerLaunchSessionStrategy::FreshRequired
                        && handoff.as_ref().is_ok_and(Option::is_none)
                        && facts.fresh.as_ref().is_some_and(Result::is_ok)
                        && facts.resume.as_ref().is_ok_and(|attempt| attempt.resume.is_none())
                        && choice.as_ref().is_ok_and(|choice| choice.profiles == facts.choice.profiles) => Some(facts),
                _ => None,
            };
            let mut result = choice.and_then(|choice| {
                if let Some(mut facts) = reusable_facts {
                    if let Some(profile) = choice.profiles.preferred_profile() {
                        if scheduler_launch_provider_signed_out(profile, auth_probe) {
                            return Err(gwt::scheduler::provider_unauthenticated_message(&profile.agent_id));
                        }
                    }
                    facts.choice = choice;
                    tracing::info!(target: "gwt.launch.timing", issue_number, delivery_id = request.delivery_id.as_deref().unwrap_or("none"), phase = "monitor_facts_reused", thread = "worker", "Issues launch phase");
                    return Ok(facts);
                }
                prepare_scheduler_launch(
                    &context,
                    live_sessions,
                    &request,
                    &cache,
                    &sessions_dir,
                    &profile_config_path,
                    choice,
                    auth_probe,
                    handoff.clone(),
                )
                .map(Box::new)
            });
            record_scheduler_worker_phase("monitor_launch_facts", &mut phase_started);
            // Revalidate selection on the worker after all expensive preparation and our own writes.
            // Keep the stamp from before that read, so an edit during either read or admission fails closed.
            // Issue #6096: a prefs rewrite during these reads is not itself stale. The GUI
            // compares this stamp and lets a worker re-evaluate the same source facts.
            let source_prefs_stamp = super::scheduler_prefs_stamp(&prefs_path);
            let answer_profile_expectation = prefs.as_ref().and_then(|prefs|
                capture_monitor_answer_profile_expectation(&request, prefs, &result));
            let base_branch = result.as_ref().ok().map(|facts| facts.base_branch.clone());
            let source_facts = SchedulerLaunchSourceFacts { selection, handoff, base_branch, codex_preflight, answer_profile_expectation };
            if source_facts != SchedulerLaunchSourceFacts::read(&cache, &provider_usage, &request, &profile_config_path, source_facts.codex_preflight.clone(), auth_probe)
                || !source_facts.base_branch_is_current(&request.project_root)
            {
                result = Err(super::launch::SCHEDULER_SPAWN_ADMISSION_STALE.to_string());
            }
            record_scheduler_worker_phase("monitor_source_revalidation", &mut phase_started);
            let admission = result.as_ref().ok().map(|_| admission_input.prepare());
            record_scheduler_worker_phase("monitor_admission", &mut phase_started);
            let prefs = gwt::load_scheduler_prefs(&prefs_path).ok();
            let answered_handoff_pending = prefs.as_ref().is_some_and(|prefs| prefs.autonomous_handoffs.iter().any(|handoff| handoff.issue_number == issue_number && handoff.state == gwt::autonomous_handoff::AutonomousHandoffState::Resumed && handoff.delivered_at.is_none()));
            let autonomous_mode = prefs.as_ref().is_some_and(|prefs| prefs.autonomous_mode);
            let prefs_stamp = source_prefs_stamp;
            let rejection_error = match &result {
                Err(error) => Some(error),
                Ok(facts) => facts.resume.as_ref().err(),
            };
            let rejection = rejection_error.and_then(|error| prefs.as_ref().and_then(|prefs|
                capture_monitor_preflight_rejection(&request, prefs, &sessions_dir, error)))
                .or_else(|| source_facts.answer_profile_expectation.as_ref()
                    .filter(|expected| prefs.as_ref().is_some_and(|prefs| monitor_answer_profile_changed(expected, prefs)))
                    .cloned());
            proxy.send(UserEvent::SchedulerLaunchPrepared(Box::new(SchedulerLaunchPrepared {
                context, request, prefs_stamp, provider_usage,
                delivery: PreparedSchedulerDelivery { result, claim, admission, existing_window, answered_handoff_pending, autonomous_mode },
                source_facts: Some(source_facts), revalidated: false, rejection,
            })));
        }) {
            self.scheduler_launch_preparations.remove(&key);
            return self.apply_scheduler_launch_delivery(
                failed_request,
                Some(PreparedSchedulerDelivery { result: Err(error), claim: None, admission: None, existing_window: None, answered_handoff_pending: false, autonomous_mode: false }),
            );
        }
        Vec::new()
    }

    fn cleanup_committed_scheduler_fresh_failure(
        &mut self,
        _issue_number: u64,
        _delivery_id: &str,
        _message: &str,
        fresh_execution: Option<(String, Box<gwt_agent::SessionExecutionIdentity>, u64)>,
    ) -> Vec<OutboundEvent> {
        let Some((window_id, identity, generation)) = fresh_execution else {
            return Vec::new();
        };
        let exact = self
            .window_lifecycle_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&window_id)
            .copied()
            == Some(generation)
            && self
                .active_agent_sessions
                .get(&window_id)
                .is_none_or(|active| active.session_id == identity.session_id)
            && self.pending_launch_completions.contains_key(&window_id);
        if exact {
            self.close_window_after_scheduler_finalize_events(&window_id)
        } else {
            Vec::new()
        }
    }

    fn queue_monitor_preflight_rejection(
        &mut self,
        context: super::ProjectContext,
        rejection: Box<gwt::project_runtime::events::OwnerMonitorLaunchRejection>,
    ) -> Vec<OutboundEvent> {
        let operation_id = rejection.operation_id.clone();
        let delivery_id = rejection
            .expected_delivery
            .as_deref()
            .map(|delivery| delivery.delivery_id.clone());
        let Some(issue_number) = rejection
            .expected_delivery
            .as_deref()
            .map(|delivery| delivery.issue_number)
            .or_else(|| {
                rejection
                    .expected_handoff
                    .as_deref()
                    .map(|handoff| handoff.issue_number)
            })
        else {
            return Vec::new();
        };
        if let Some(delivery_id) = delivery_id.as_ref() {
            self.scheduler_launch_deliveries.insert(
                delivery_id.clone(),
                super::SchedulerLaunchDeliveryState::Rejecting {
                    operation_id: operation_id.clone(),
                },
            );
        }
        let proxy = self.proxy.for_project(context.clone());
        let supervisor = self.daemon_supervisor.clone();
        let failure_context = context.clone();
        let failure_operation = operation_id.clone();
        let failure_delivery = delivery_id.clone();
        if let Err(error) = self.blocking_tasks.try_spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
                .and_then(|runtime| {
                    runtime.block_on(async {
                        let (client, _gui_presence) =
                            gwt::project_runtime::client::ProjectRuntimeClient::connect_for_gui(
                                context.project_root.clone(),
                                supervisor,
                            )
                            .await?;
                        let identity = client
                            .identity()
                            .cloned()
                            .ok_or("authenticated rejection owner is unavailable")?;
                        let expected_claim = rejection
                            .expected_delivery
                            .as_deref()
                            .map(|delivery| delivery.claim_id.clone());
                        let expected_source = rejection.expected_session.clone();
                        let handoff_retry = rejection.expected_handoff.is_some();
                        let value = client
                            .command(
                                gwt::project_runtime::events::OwnerCommand::RejectMonitorLaunch {
                                    rejection,
                                },
                            )
                            .await?;
                        let claimed = &value["claimed_delivery"];
                        if value["operation_id"].as_str() != Some(operation_id.as_str())
                            || value["settled"] != true
                            || value["no_pty"] != true
                            || value["no_submit"] != true
                            || value["handoff_retry"] != handoff_retry
                        {
                            return Err("Monitor preflight rejection receipt changed".into());
                        }
                        let window_id =
                            format!("{}::preflight-reject-{operation_id}", context.project_key);
                        if let Some(delivery_id) = delivery_id.as_deref() {
                            if claimed["delivery_id"].as_str() != Some(delivery_id)
                                || claimed["claim_id"].as_str() != expected_claim.as_deref()
                                || claimed["issue_number"].as_u64() != Some(issue_number)
                                || claimed["materializer_pid"].as_u64()
                                    != Some(u64::from(identity.pid))
                                || claimed["materializer_id"].as_str()
                                    != Some(identity.host_instance_id.as_str())
                                || claimed["materializer_window_id"].as_str()
                                    != Some(window_id.as_str())
                            {
                                return Err(
                                    "Monitor preflight rejection claim receipt changed".into()
                                );
                            }
                        } else {
                            let source = expected_source
                                .as_deref()
                                .ok_or("answer rejection receipt has no source")?;
                            let target: gwt::autonomous_handoff::AutonomousHandoffDeliveryTarget =
                                serde_json::from_value(value["answer_target"].clone())
                                    .map_err(|error| error.to_string())?;
                            let source_root =
                                gwt::validated_project_state_root_for_session_recovery(source)
                                    .map_err(|error| error.to_string())?;
                            if !claimed.is_null()
                                || target.delivery_id.is_some()
                                || target.gwt_session_id != source.id
                                || Some(target.native_session_id.as_str())
                                    != source.exact_resume_session_id()
                                || target.provider != source.agent_id.to_string()
                                || target.issue_number != issue_number
                                || Some(target.repo_hash.as_str()) != source.repo_hash.as_deref()
                                || !gwt::launch_runtime::same_worktree_path(
                                    Path::new(&target.project_state_root),
                                    &source_root,
                                )
                                || target.window_id != window_id
                                || target.materializer_pid != identity.pid
                                || target.materializer_id != identity.host_instance_id
                                || target.materializer_started_at != identity.host_started_at
                            {
                                return Err(
                                    "Monitor preflight rejection answer receipt changed".into()
                                );
                            }
                        }
                        Ok(value)
                    })
                });
            proxy.send(UserEvent::SchedulerPreflightRejected(Box::new(
                SchedulerPreflightRejected {
                    context,
                    operation_id,
                    delivery_id,
                    issue_number,
                    result,
                },
            )));
        }) {
            if let Some(delivery_id) = failure_delivery.as_ref().filter(|delivery_id| {
                matches!(self.scheduler_launch_deliveries.get(*delivery_id),
                Some(super::SchedulerLaunchDeliveryState::Rejecting { operation_id })
                    if operation_id == &failure_operation)
            }) {
                self.scheduler_launch_deliveries.remove(delivery_id);
            }
            return vec![OutboundEvent::project(
                failure_context.project_key,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".into(),
                    message: error.to_string(),
                    issue_number: Some(issue_number),
                },
            )];
        }
        Vec::new()
    }

    pub(crate) fn handle_monitor_preflight_rejected(
        &mut self,
        completion: SchedulerPreflightRejected,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(&completion.context)
            || completion.delivery_id.as_ref().is_some_and(|delivery_id| {
                !matches!(self.scheduler_launch_deliveries.get(delivery_id),
                Some(super::SchedulerLaunchDeliveryState::Rejecting { operation_id })
                    if operation_id == &completion.operation_id)
            })
        {
            return Vec::new();
        }
        let receipt = match completion.result {
            Ok(receipt)
                if receipt["operation_id"].as_str() == Some(completion.operation_id.as_str()) =>
            {
                receipt
            }
            Err(error) => {
                tracing::error!(target: "gwt.launch.timing", issue_number = completion.issue_number,
                    delivery_id = completion.delivery_id.as_deref().unwrap_or("none"), reason = %error,
                    "Issues owner could not settle preflight rejection");
                if let Some(delivery_id) = completion.delivery_id.as_ref() {
                    self.scheduler_launch_deliveries.remove(delivery_id);
                }
                return vec![OutboundEvent::project(
                    completion.context.project_key,
                    BackendEvent::SchedulerToast {
                        host_notice: false,
                        notification_transition: None,
                        notification_transition_id: None,
                        level: "error".into(),
                        message: error,
                        issue_number: Some(completion.issue_number),
                    },
                )];
            }
            _ => {
                tracing::error!(target: "gwt.launch.timing", issue_number = completion.issue_number,
                    reason = "preflight receipt operation changed", "Issues rejection receipt discarded");
                return Vec::new();
            }
        };
        if let Some(delivery_id) = completion.delivery_id.as_ref() {
            self.scheduler_launch_deliveries.remove(delivery_id);
        }
        let message = receipt["message"]
            .as_str()
            .unwrap_or("Monitor preflight rejected")
            .to_string();
        vec![
            OutboundEvent::project(
                completion.context.project_key.clone(),
                BackendEvent::SchedulerLaunchFailed {
                    issue_number: completion.issue_number,
                    message: message.clone(),
                },
            ),
            OutboundEvent::project(
                completion.context.project_key,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "error".into(),
                    message,
                    issue_number: Some(completion.issue_number),
                },
            ),
        ]
    }

    /// Hand a refused preparation to the owner, which records it while the
    /// delivery is still unclaimed. If that does not work, the windowless
    /// timeout ends the delivery as before.
    fn report_refused_preparation(
        &self,
        context: super::ProjectContext,
        issue_number: u64,
        delivery_id: String,
        error: String,
    ) {
        let supervisor = self.daemon_supervisor.clone();
        let _ = self.blocking_tasks.try_spawn(move || {
            let Some(rejection) = capture_monitor_preparation_refusal(
                &context.project_root,
                issue_number,
                &delivery_id,
                error,
            ) else {
                return;
            };
            let settled = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
                .and_then(|runtime| {
                    runtime.block_on(async {
                        let (client, _gui_presence) =
                            gwt::project_runtime::client::ProjectRuntimeClient::connect_for_gui(
                                context.project_root.clone(),
                                supervisor,
                            )
                            .await?;
                        client
                            .command(
                                gwt::project_runtime::events::OwnerCommand::RejectMonitorLaunch {
                                    rejection,
                                },
                            )
                            .await
                    })
                });
            match settled {
                Ok(receipt) if receipt["settled"] == true => {}
                Ok(_) => tracing::info!(target: "gwt.launch.timing", issue_number, %delivery_id,
                    "the refused launch already has an owner or is gone"),
                Err(error) => tracing::warn!(target: "gwt.launch.timing", issue_number,
                    %delivery_id, reason = %error, "Issues owner could not record a refused launch"),
            }
        });
    }

    /// Remember a failed launch and tell the operator; never decide it here.
    ///
    /// The owner that ran the launch holds the delivery and its cleanup, so it
    /// alone settles the failure. A report from the GUI for a redelivered
    /// delivery would release the row while that cleanup is still open, so the
    /// owner takes a refusal only for a delivery nobody claimed.
    /// When the owner's own record fails (Issue #7670), the Monitor's
    /// windowless timeout is the safety net: `expire_stale_unbound_launches`
    /// releases a delivery that has no window after 120 seconds, and since
    /// Issue #7679 an unproven process hold no longer stops it.
    pub(super) fn schedule_scheduler_launch_failure(
        &mut self,
        context: super::ProjectContext,
        request: super::DeferredSchedulerLaunch,
        error: String,
        failed_attempt: Option<gwt::AutonomousHandoffDeliveryAttempt>,
    ) -> Vec<OutboundEvent> {
        let previous = self
            .scheduler_launch_failure_causes
            .insert(context.project_root.clone(), error.clone());
        let finalizer_timeout =
            gwt::project_runtime::workspace::workspace_finalizer_timeout_operation_id(&error);
        let repeated = previous.as_deref() == Some(error.as_str())
            || finalizer_timeout.is_some_and(|operation_id| {
                previous.as_deref().and_then(
                    gwt::project_runtime::workspace::workspace_finalizer_timeout_operation_id,
                ) == Some(operation_id)
            });
        if !repeated {
            tracing::error!(target: "gwt.launch.timing", issue_number = request.issue_number,
                delivery_id = request.delivery_id.as_deref().unwrap_or("none"), reason = %error,
                "Issues launch did not reach an owner pane");
        }
        self.scheduler_launch_preparations
            .remove(&scheduler_launch_preparation_key(&context, &request));
        record_waiting_alongside_failure(
            &request.project_root,
            request.issue_number,
            request.launch_session_strategy,
            request.reservation_id.as_deref(),
            &error,
        );
        if let Some(delivery_id) = request.delivery_id {
            if let Some(super::SchedulerLaunchDeliveryState::LaunchFailed { message, .. }) =
                self.scheduler_launch_deliveries.get_mut(&delivery_id)
            {
                *message = error.clone();
            } else {
                // A delivery that failed before had an owner, or was reported.
                if failed_attempt.is_none()
                    && error != super::launch::SCHEDULER_SPAWN_ADMISSION_STALE
                {
                    self.report_refused_preparation(
                        context.clone(),
                        request.issue_number,
                        delivery_id.clone(),
                        error.clone(),
                    );
                }
                self.scheduler_launch_deliveries.insert(
                    delivery_id,
                    super::SchedulerLaunchDeliveryState::LaunchFailed {
                        message: error.clone(),
                        session_mode: gwt_agent::SessionMode::Normal,
                        retryable: true,
                        fresh_execution: None,
                    },
                );
            }
        }
        if repeated && finalizer_timeout.is_some() {
            return Vec::new();
        }
        vec![OutboundEvent::project(
            context.project_key,
            BackendEvent::SchedulerToast {
                host_notice: false,
                notification_transition: None,
                notification_transition_id: None,
                level: "error".into(),
                message: error,
                issue_number: Some(request.issue_number),
            },
        )
        .with_error_project_root(&context.project_root)]
    }

    pub(crate) fn handle_scheduler_launch_prepared(
        &mut self,
        prepared: SchedulerLaunchPrepared,
    ) -> Vec<OutboundEvent> {
        let mut events = self.apply_scheduler_launch_prepared(prepared);
        events.extend(self.advance_scheduler_launch_queue_events());
        events
    }

    fn apply_scheduler_launch_prepared(
        &mut self,
        prepared: SchedulerLaunchPrepared,
    ) -> Vec<OutboundEvent> {
        let SchedulerLaunchPrepared {
            context,
            request,
            prefs_stamp,
            provider_usage,
            delivery,
            source_facts,
            revalidated,
            rejection,
        } = prepared;
        let mut phase_started = SchedulerGuiPhases::new(self.blocking_tasks.clone());
        let correlation_delivery_id = request.delivery_id.clone();
        let correlation_issue_number = request.issue_number;
        let key = scheduler_launch_preparation_key(&context, &request);
        let registered = self.scheduler_launch_preparations.remove(&key);
        if !self.project_context_is_current(&context) {
            tracing::warn!(target: "gwt.launch.timing", issue_number = correlation_issue_number,
                delivery_id = correlation_delivery_id.as_deref().unwrap_or("none"),
                reason = "project context changed", "Issues prepared launch discarded");
            if let Some(attempt) = delivery.unsubmitted_handoff_attempt() {
                return self.schedule_scheduler_launch_failure(
                    context,
                    request,
                    "autonomous answer project changed before submit".to_string(),
                    Some(attempt),
                );
            }
            return Vec::new();
        }
        if !registered {
            tracing::warn!(target: "gwt.launch.timing", issue_number = correlation_issue_number,
                delivery_id = correlation_delivery_id.as_deref().unwrap_or("none"),
                reason = "preparation registration missing", "Issues prepared launch discarded");
            return Vec::new();
        }
        if let Some(rejection) = rejection {
            return self.queue_monitor_preflight_rejection(context, rejection);
        }
        // Issue #7726: an exhausted budget is terminal even when no durable
        // delivery is left to reject (the Issue was closed or stopped). Its
        // result carries no prefs stamp, so the freshness check below would
        // read it as changed prefs and prepare the same delivery forever.
        if delivery.result.as_ref().is_err_and(|error| {
            error == gwt::project_runtime::events::MONITOR_PREPARATION_EXHAUSTED
        }) {
            return self.schedule_scheduler_launch_failure(
                context,
                request,
                gwt::project_runtime::events::MONITOR_PREPARATION_EXHAUSTED.to_string(),
                None,
            );
        }
        record_scheduler_gui_phase(
            "monitor_gui_context",
            &mut phase_started,
            correlation_issue_number,
            correlation_delivery_id.as_deref(),
        );
        let roots = self
            .project_contexts()
            .into_iter()
            .map(|context| context.project_root)
            .collect::<Vec<_>>();
        let admission_stale =
            delivery
                .admission
                .as_ref()
                .is_some_and(|admission| match admission {
                    Ok(admission) => !admission.is_current(&roots),
                    Err(error) => error == super::launch::SCHEDULER_SPAWN_ADMISSION_STALE,
                });
        record_scheduler_gui_phase(
            "monitor_gui_admission",
            &mut phase_started,
            correlation_issue_number,
            correlation_delivery_id.as_deref(),
        );
        let mut session_changed = false;
        if let Ok(facts) = &delivery.result {
            let resume = facts
                .resume
                .as_ref()
                .ok()
                .and_then(|attempt| attempt.resume.as_ref());
            if let Some(resume) = resume {
                let path = self
                    .sessions_dir
                    .join(format!("{}.toml", resume.session.id));
                session_changed =
                    std::fs::read(&path).map_err(|error| error.kind()) != resume.session_record;
                if session_changed {
                    match gwt_agent::Session::load(&path) {
                        Ok(session) => self.launch_wizard_cache.record_session(session),
                        Err(_) => self.launch_wizard_cache.forget_session(&resume.session.id),
                    }
                }
            }
        }
        record_scheduler_gui_phase(
            "monitor_gui_session",
            &mut phase_started,
            correlation_issue_number,
            correlation_delivery_id.as_deref(),
        );
        // Metadata has the same freshness contract as the Monitor prefs cache.
        // Never reacquire the prefs writer lock from the GUI to validate worker facts.
        let prefs_stamp_started = std::time::Instant::now();
        let prefs_changed = !super::scheduler_prefs_stamp_is_current(
            &scheduler_prepared_prefs_path(&context),
            &prefs_stamp,
        );
        let prefs_stamp_elapsed_ms = prefs_stamp_started.elapsed().as_secs_f64() * 1000.0;
        let provider_changed = provider_usage != self.provider_usage_accounts;
        let source_changed = delivery
            .result
            .as_ref()
            .is_err_and(|error| error == super::launch::SCHEDULER_SPAWN_ADMISSION_STALE);
        record_scheduler_gui_phase_with_prefs(
            "monitor_gui_freshness",
            &mut phase_started,
            correlation_issue_number,
            correlation_delivery_id.as_deref(),
            Some(prefs_stamp_elapsed_ms),
        );
        // Issue #6096: a worker re-evaluation already accepted newer prefs and
        // provider usage. Only strict admission fences and session/source
        // changes can still refuse it, so a host slower than the prefs and
        // capacity rewrite cadence converges instead of re-preparing forever.
        let facts_revalidated = revalidated && source_facts.is_some();
        let prefs_changed = prefs_changed && !facts_revalidated;
        let provider_changed = provider_changed && !facts_revalidated;
        // A five-second host sample renewal or an unrelated prefs/provider
        // rewrite must not restart Git/base/prompt preparation. Re-evaluate the
        // admission decision and the prefs-derived launch inputs on a worker;
        // the claim and session keep their original fences.
        if (admission_stale || prefs_changed || provider_changed)
            && !revalidated
            && !session_changed
            && !source_changed
            && (source_facts.is_some() || (!prefs_changed && !provider_changed))
            && delivery.unsubmitted_handoff_attempt().is_none()
            && delivery.claim.as_ref().is_none_or(|(window_id, _)| {
                self.tab(&context.tab_id).is_some_and(|tab| {
                    *window_id
                        == combined_window_id(
                            &context.tab_id,
                            &tab.workspace.next_window_id_preview(WindowPreset::Agent),
                        )
                })
            })
        {
            if let Some(previous) = delivery
                .admission
                .as_ref()
                .and_then(|admission| admission.as_ref().ok())
                .filter(|admission| admission.can_revalidate(&roots))
            {
                let previous = previous.clone();
                let branch = knowledge_launch_target_branch_name(
                    request.linked_issue_kind,
                    request.issue_number,
                );
                let input = self.capture_scheduler_spawn_admission(
                    &request.project_root,
                    request.issue_number,
                    &branch,
                );
                let cache = self.launch_wizard_cache.clone();
                let profile_config_path = self.profile_config_path();
                let current_provider_usage = self.provider_usage_accounts.clone();
                let auth_probe = self.scheduler_provider_auth_probe;
                let mut refreshed = SchedulerLaunchPrepared {
                    context: context.clone(),
                    request: request.clone(),
                    prefs_stamp,
                    provider_usage: current_provider_usage.clone(),
                    delivery: delivery.clone(),
                    source_facts: source_facts.clone(),
                    revalidated: true,
                    rejection: None,
                };
                let proxy = self.proxy.clone();
                let span = tracing::Span::current();
                let prefs_path = scheduler_prepared_prefs_path(&context);
                self.scheduler_launch_preparations.insert(key.clone());
                let scheduled = self.blocking_tasks.try_spawn(move || {
                    let _span = span.enter();
                    let changed_prefs_keys = if prefs_changed {
                        super::SchedulerPrefsStamp::changed_keys(
                            refreshed.prefs_stamp.as_ref(),
                            &prefs_path,
                        )
                        .join(",")
                    } else {
                        String::new()
                    };
                    tracing::warn!(target: "gwt.launch.timing", phase = "monitor_gui_revalidate", issue_number = correlation_issue_number, delivery_id = correlation_delivery_id.as_deref().unwrap_or("none"), admission_stale, prefs_changed, provider_changed, changed_prefs_keys = %changed_prefs_keys, thread = "worker", "Issues launch facts re-evaluated against newer inputs");
                    let mut started = std::time::Instant::now();
                    revalidate_scheduler_launch_prepared(
                        &mut refreshed,
                        &input,
                        &previous,
                        &cache,
                        &current_provider_usage,
                        &profile_config_path,
                        auth_probe,
                    );
                    record_scheduler_worker_phase("monitor_admission_refresh", &mut started);
                    proxy.send(UserEvent::SchedulerLaunchPrepared(Box::new(refreshed)));
                });
                if let Err(error) = scheduled {
                    self.scheduler_launch_preparations.remove(&key);
                    return self.schedule_scheduler_launch_failure(context, request, error, None);
                }
                return Vec::new();
            }
        }
        if session_changed || source_changed || admission_stale || prefs_changed || provider_changed
        {
            if let Some(attempt) = delivery.unsubmitted_handoff_attempt() {
                return self.schedule_scheduler_launch_failure(
                    context,
                    request,
                    "autonomous answer launch facts changed before submit".to_string(),
                    Some(attempt),
                );
            }
            let captured_at = gwt_core::timestamp::UtcTimestamp::now();
            let span = tracing::Span::current();
            let prefs_path = scheduler_prepared_prefs_path(&context);
            let _ = self.blocking_tasks.try_spawn(move || {
                span.in_scope(|| {
                    let changed_prefs_keys = if prefs_changed {
                        super::SchedulerPrefsStamp::changed_keys(prefs_stamp.as_ref(), &prefs_path)
                            .join(",")
                    } else {
                        String::new()
                    };
                    tracing::warn!(target: "gwt.launch.timing", phase = "monitor_gui_reprepare", issue_number = correlation_issue_number, delivery_id = correlation_delivery_id.as_deref().unwrap_or("none"), session_changed, source_changed, admission_stale, prefs_changed, provider_changed, revalidated, changed_prefs_keys = %changed_prefs_keys, captured_at = %captured_at.to_rfc3339(), thread = "gui", emitter = "worker", "Issues launch facts require revalidation");
                });
            });
            let reusable = (!session_changed && provider_usage == self.provider_usage_accounts)
                .then(|| delivery.reusable_fresh_launch(request.launch_session_strategy))
                .flatten();
            if admission_stale || source_changed {
                self.scheduler_stale_retry_at.insert(
                    (context.project_key.clone(), request.issue_number),
                    std::time::Instant::now() + super::monitor_stale_retry_delay(),
                );
            }
            return self.auto_launch_scheduler_delivery_events_for_project_with_reusable(
                request, reusable, true,
            );
        }
        let events = self.apply_scheduler_launch_delivery(request, Some(delivery));
        record_scheduler_gui_phase(
            "monitor_gui_apply",
            &mut phase_started,
            correlation_issue_number,
            correlation_delivery_id.as_deref(),
        );
        events
    }

    fn apply_scheduler_launch_delivery(
        &mut self,
        request: super::DeferredSchedulerLaunch,
        prepared: Option<PreparedSchedulerDelivery>,
    ) -> Vec<OutboundEvent> {
        let super::DeferredSchedulerLaunch {
            project_root,
            issue_number,
            linked_issue_kind,
            delivery_id,
            launch_session_strategy,
            ..
        } = request.clone();
        let project_root = project_root.as_path();
        let Some(context) = self
            .scheduler_tab_id_for_project_root(project_root)
            .and_then(|id| self.project_context(&id))
        else {
            tracing::warn!(target: "gwt.launch.timing", issue_number,
                delivery_id = delivery_id.as_deref().unwrap_or("none"),
                reason = "project tab unavailable", "Issues launch deferred before spawn");
            return Vec::new();
        };
        // Issue #4378 AC-2: hold deliveries until the startup generation
        // reaper reports back, so a launch never races a stale generation.
        if let Some(deferred) = self.deferred_scheduler_launches.as_mut() {
            tracing::warn!(target: "gwt.launch.timing", issue_number,
                delivery_id = delivery_id.as_deref().unwrap_or("none"),
                reason = "startup generation reaper pending", "Issues launch deferred before spawn");
            deferred.push(request.clone());
            return Vec::new();
        }
        // A launch may have begun while the delivery's worker was preparing.
        // Recheck before replay/adoption can ACK it. Ready answer attempts keep
        // their existing exact delivery and failure-settlement paths.
        if self.scheduler_issue_launch_pending(&context, issue_number, linked_issue_kind)
            && prepared.as_ref().is_none_or(|delivery| {
                !delivery.answered_handoff_pending
                    && delivery.unsubmitted_handoff_attempt().is_none()
            })
        {
            tracing::warn!(target: "gwt.launch.timing", issue_number,
                delivery_id = delivery_id.as_deref().unwrap_or("none"),
                reason = "another launch worker owns this Issue", "Issues launch deferred before spawn");
            let reusable = prepared
                .as_ref()
                .and_then(|delivery| delivery.reusable_fresh_launch(launch_session_strategy));
            self.queue_scheduler_launch(context, request.clone(), reusable, true);
            return Vec::new();
        }
        let mut recovery_events = Vec::new();
        if let Some(delivery_id) = delivery_id.as_deref() {
            match self.scheduler_launch_deliveries.get(delivery_id).cloned() {
                Some(super::SchedulerLaunchDeliveryState::Materializing {
                    window_id,
                    started_at,
                    accepted_owner,
                    ..
                }) => {
                    if accepted_owner.as_ref().is_some_and(|accepted| {
                        self.project_state(&context)
                            .and_then(|state| state.project_owner_identity.as_ref())
                            .is_none_or(|current| current == accepted)
                    }) {
                        return self.observe_accepted_scheduler_materialization(
                            &context,
                            &request,
                            &window_id,
                            started_at,
                            accepted_owner.as_ref().expect("accepted owner"),
                        );
                    }
                    let window_exists = self.tracked_window_exists(&window_id);
                    // A live preparation or its queued completion still owns
                    // this window. The TTL only recovers abandoned placeholders.
                    // Once a runtime exists, runtime status owns exit recovery.
                    let live_runtime =
                        self.runtimes.contains_key(&window_id) && self.window_is_live(&window_id);
                    if window_exists
                        && (self.has_pending_agent_launch_worker(&window_id)
                            || live_runtime
                            || started_at.elapsed() < super::SCHEDULER_MATERIALIZING_TTL)
                    {
                        tracing::warn!(target: "gwt.launch.timing", issue_number, %delivery_id, %window_id,
                            reason = "existing materialization still active", "Issues launch deferred before spawn");
                        return Vec::new();
                    }
                    self.scheduler_launch_deliveries.remove(delivery_id);
                    self.pending_launch_feedback_contexts.remove(&window_id);
                    self.inflight_launches
                        .retain(|_, (pending_window_id, _)| pending_window_id != &window_id);
                    if window_exists {
                        recovery_events
                            .extend(self.close_window_after_scheduler_finalize_events(&window_id));
                    }
                }
                Some(super::SchedulerLaunchDeliveryState::LaunchedPendingAck { window_id }) => {
                    return self.scheduler_launch_completed_delivery_events(
                        project_root,
                        issue_number,
                        &window_id,
                        Some(delivery_id),
                    );
                }
                Some(super::SchedulerLaunchDeliveryState::Launched { window_id }) => {
                    return self.replayed_launched_delivery_events(
                        project_root,
                        issue_number,
                        &window_id,
                        delivery_id,
                    );
                }
                Some(super::SchedulerLaunchDeliveryState::LaunchFailed {
                    message,
                    session_mode,
                    retryable,
                    fresh_execution,
                }) => {
                    if prepared.is_some() {
                        return self.schedule_scheduler_launch_failure(
                            context.clone(),
                            request.clone(),
                            message,
                            None,
                        );
                    }
                    let (mut events, committed) = self
                        .scheduler_launch_failed_delivery_committed_events_with_retryability(
                            Some(project_root),
                            issue_number,
                            &message,
                            Some(delivery_id),
                            session_mode,
                            retryable,
                        );
                    if committed {
                        events.extend(self.cleanup_committed_scheduler_fresh_failure(
                            issue_number,
                            delivery_id,
                            &message,
                            fresh_execution,
                        ));
                    }
                    return events;
                }
                Some(super::SchedulerLaunchDeliveryState::Rejecting { .. }) => {
                    tracing::warn!(target: "gwt.launch.timing", issue_number, %delivery_id,
                        reason = "owner preflight rejection pending", "Issues launch deferred before spawn");
                    return Vec::new();
                }
                None => {}
            }
            let existing = match prepared.as_ref() {
                Some(prepared) => prepared
                    .existing_window
                    .clone()
                    .filter(|(window_id, _, _)| self.tracked_window_exists(window_id)),
                None => {
                    self.existing_scheduler_delivery_window(project_root, issue_number, delivery_id)
                }
            };
            if let Some((window_id, was_materialized, workspace_durable)) = existing {
                if !was_materialized {
                    let exact_live_holder = self.active_agent_sessions.contains_key(&window_id)
                        && self.runtimes.contains_key(&window_id)
                        && self.window_is_live(&window_id);
                    if !exact_live_holder {
                        recovery_events
                            .extend(self.close_window_after_scheduler_finalize_events(&window_id));
                    }
                } else {
                    return if workspace_durable {
                        self.scheduler_launch_succeeded_delivery_events(
                            project_root,
                            issue_number,
                            &window_id,
                            Some(delivery_id),
                        )
                    } else {
                        self.scheduler_launch_completed_delivery_events(
                            project_root,
                            issue_number,
                            &window_id,
                            Some(delivery_id),
                        )
                    };
                }
            }
        }
        let was_prepared = prepared.is_some();
        let failed_attempt = prepared
            .as_ref()
            .and_then(PreparedSchedulerDelivery::unsubmitted_handoff_attempt);
        let reusable = prepared
            .as_ref()
            .and_then(|prepared| prepared.reusable_fresh_launch(launch_session_strategy));
        match self.silent_scheduler_launch_events_for_project(
            project_root,
            SilentSchedulerLaunchRequest {
                issue_number,
                linked_issue_kind,
                review_dispatch: None,
                review_model: None,
                delivery_id: delivery_id.clone(),
                launch_session_strategy,
                reservation_id: request.reservation_id.clone(),
            },
            prepared,
        ) {
            Ok(Some(events)) => {
                recovery_events.extend(events);
                recovery_events
            }
            Ok(None) => {
                tracing::warn!(target: "gwt.launch.timing", issue_number,
                    delivery_id = delivery_id.as_deref().unwrap_or("none"),
                    reason = "launch profile unavailable; configuration required", "Issues did not spawn");
                if self.launch_wizard_for(&context).is_some() {
                    recovery_events.push(OutboundEvent::project(
                        context.project_key.clone(),
                        BackendEvent::SchedulerToast {
                            host_notice: false,
                            notification_transition: None,
                            notification_transition_id: None,
                            level: "info".to_string(),
                            message: "Scheduler settings are already open".to_string(),
                            issue_number: Some(issue_number),
                        },
                    ));
                    return recovery_events;
                }
                recovery_events.extend(
                    self.open_scheduler_configure_wizard_events_for_project(
                        "__issue_monitor__",
                        project_root,
                        issue_number,
                        linked_issue_kind,
                    )
                    .into_iter()
                    .map(|mut event| {
                        if matches!(event.target, DispatchTarget::Client(_)) {
                            event.target = DispatchTarget::Project(context.project_key.clone());
                        }
                        event
                    })
                    .collect::<Vec<_>>(),
                );
                recovery_events
            }
            Err(error) if was_prepared => {
                if error == super::launch::SCHEDULER_SPAWN_ADMISSION_STALE
                    && failed_attempt.is_none()
                {
                    self.scheduler_stale_retry_at.insert(
                        (context.project_key.clone(), issue_number),
                        std::time::Instant::now() + super::monitor_stale_retry_delay(),
                    );
                    recovery_events.extend(
                        self.auto_launch_scheduler_delivery_events_for_project_with_reusable(
                            request, reusable, true,
                        ),
                    );
                } else {
                    recovery_events.extend(self.schedule_scheduler_launch_failure(
                        context,
                        request.clone(),
                        error,
                        failed_attempt,
                    ));
                }
                recovery_events
            }
            Err(error) => {
                let answered_handoff_pending = gwt::load_scheduler_prefs(
                    &gwt::scheduler_prefs_path_for_repo_path(project_root),
                )
                .ok()
                .is_some_and(|prefs| {
                    prefs.autonomous_handoffs.iter().any(|handoff| {
                        handoff.issue_number == issue_number
                            && handoff.answer.is_some()
                            && handoff.delivered_at.is_none()
                    })
                });
                if answered_handoff_pending {
                    if let Some(delivery_id) = delivery_id.as_deref() {
                        self.scheduler_launch_deliveries.remove(delivery_id);
                    }
                    let disposition = " kept pending for the project owner";
                    recovery_events.push(OutboundEvent::project(context.project_key.clone(),
                        BackendEvent::SchedulerToast {
                            host_notice: false,
                            notification_transition: None,
                            notification_transition_id: None,
                            level: "error".to_string(),
                            message: format!(
                                "The scheduler could not continue the exact answered session;{disposition}: {error}"
                            ),
                            issue_number: Some(issue_number),
                        },
                    ).with_error_project_root(&context.project_root));
                } else {
                    record_waiting_alongside_failure(
                        project_root,
                        issue_number,
                        launch_session_strategy,
                        request.reservation_id.as_deref(),
                        &error,
                    );
                    recovery_events.extend(self.scheduler_launch_failed_delivery_events(
                        Some(project_root),
                        issue_number,
                        &error,
                        delivery_id.as_deref(),
                    ));
                }
                recovery_events
            }
        }
    }

    /// Issue #4802 AC-2: the live implementation agent pane already working
    /// `issue_number` on this tab — linked to the Issue, or running in the
    /// Issue's work branch worktree. Stopped and Error panes are finished, and
    /// an independent review window only observes the Issue.
    pub(super) fn live_issue_agent_window(
        &self,
        tab_id: &str,
        issue_number: u64,
        target_branch: &str,
    ) -> Option<String> {
        self.issue_agent_windows_matching(tab_id, issue_number, target_branch, |window_id| {
            // Persisted layout/hook state cannot acknowledge a delivery. Only an
            // installed owner projection can supply the fenced adoption RPC.
            if !self.runtimes.contains_key(window_id) {
                tracing::warn!(target: "gwt.launch.timing", issue_number, %window_id,
                    reason = "persisted pane has no owner runtime for adoption",
                    "Issues ignores unconnected pane metadata");
                return false;
            }
            self.scheduler_window_is_live(window_id)
        })
        .into_iter()
        .next()
    }

    pub(crate) fn pane_is_out_of_quota_on_another_tool(&self, window_id: &str, tool: &str) -> bool {
        self.provider_quota_holds.contains_key(window_id)
            && self
                .active_agent_sessions
                .get(window_id)
                .and_then(|session| gwt_agent::resolve_agent_id(&session.agent_id))
                .is_some_and(|agent| {
                    let held = self.provider_quota_holds.get(window_id);
                    let before =
                        match held {
                            Some(gwt::SchedulerFailure::ProviderUsageLimit {
                                provider, ..
                            }) if OtherCompany::from_tool(provider).is_some() => provider.as_str(),
                            _ => agent.command(),
                        };
                    !before.eq_ignore_ascii_case(tool.trim())
                })
    }

    fn issue_agent_windows_matching(
        &self,
        tab_id: &str,
        issue_number: u64,
        target_branch: &str,
        window_matches: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let Some(tab) = self.tab(tab_id) else {
            return Vec::new();
        };
        let target_branch = normalize_branch_name(target_branch);
        tab.workspace
            .persisted()
            .windows
            .iter()
            .filter(|window| window.preset == WindowPreset::Agent)
            .map(|window| (combined_window_id(tab_id, &window.id), window))
            .filter(|(window_id, window)| {
                let pending =
                    self.scheduler_pending_feedback_for_window(window_id, &tab.project_root);
                let linked_issue = pending
                    .and_then(|context| context.scheduler_issue_number)
                    .or(window.linked_issue_number)
                    .or_else(|| {
                        let session_id = window.session_id.as_deref()?;
                        self.launch_wizard_cache
                            .session_by_id(session_id)
                            .and_then(|session| session.linked_issue_number)
                    });
                let in_issue_worktree =
                    self.active_agent_sessions
                        .get(window_id)
                        .is_some_and(|active| {
                            normalize_branch_name(&active.branch_name) == target_branch
                        });
                (linked_issue == Some(issue_number) || in_issue_worktree)
                    && !pending.is_some_and(|context| context.scheduler_review_dispatch)
                    && !self.scheduler_review_dispatch_windows.contains(window_id)
                    && window_matches(window_id)
            })
            .map(|(window_id, _)| window_id)
            .collect()
    }

    /// Issue #4802 AC-2: acknowledge a launch onto the pane that is already
    /// working its Issue instead of opening a second one. The delivery goes
    /// through the same claim / materialized / durable / launched sequence a
    /// freshly spawned window uses, so the Monitor binds the running pane.
    fn adopt_live_issue_agent_window_events(
        &mut self,
        context: &super::ProjectContext,
        project_root: &Path,
        issue_number: u64,
        live_window_id: &str,
        delivery_id: Option<&str>,
        _already_claimed: bool,
    ) -> Vec<OutboundEvent> {
        tracing::warn!(
            issue_number,
            window_id = %live_window_id,
            "Issues launch refused: the Issue's worktree already has a live agent pane"
        );
        let mut events = self.queue_scheduler_launch_delivery_ack(
            project_root,
            issue_number,
            live_window_id,
            delivery_id,
            false,
            None,
        );
        events.push(OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::SchedulerToast {
                host_notice: false,
                notification_transition: None,
                notification_transition_id: None,
                level: "warn".to_string(),
                message: format!(
                    "The scheduler did not open a second pane for #{issue_number}: window {live_window_id} is already working it"
                ),
                issue_number: Some(issue_number),
            },
        ));
        events
    }

    /// A repeated request for a launch the owner already acknowledged. It may
    /// have waited in the queue behind that launch until the next one, after
    /// the person stopped the pane. An ended pane has nothing to acknowledge,
    /// and asking for it told the person of a failure that never was.
    fn replayed_launched_delivery_events(
        &mut self,
        project_root: &Path,
        issue_number: u64,
        window_id: &str,
        delivery_id: &str,
    ) -> Vec<OutboundEvent> {
        if !self.window_is_live(window_id) {
            return Vec::new();
        }
        self.scheduler_launch_succeeded_delivery_events(
            project_root,
            issue_number,
            window_id,
            Some(delivery_id),
        )
    }

    fn existing_scheduler_delivery_window(
        &self,
        project_root: &Path,
        issue_number: u64,
        delivery_id: &str,
    ) -> Option<(String, bool, bool)> {
        let tab_id = self.scheduler_tab_id_for_project_root(project_root)?;
        let tab = self.tab(&tab_id)?;
        let prefs =
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&tab.project_root))
                .ok()?;
        let delivery = prefs.pending_launch_deliveries.iter().find(|delivery| {
            delivery.issue_number == issue_number && delivery.delivery_id == delivery_id
        })?;
        let bound_window_id = delivery.materializer_window_id.as_deref()?;
        let window = tab
            .workspace
            .persisted()
            .windows
            .iter()
            .find(|window| combined_window_id(&tab_id, &window.id) == bound_window_id)?;
        // Window IDs can be reused after close. The old reservation alone
        // cannot authorize adopting or closing its current occupant.
        let owners = [
            window.linked_issue_number,
            self.scheduler_pending_feedback_for_window(bound_window_id, &tab.project_root)
                .and_then(|feedback| feedback.scheduler_issue_number),
            window.session_id.as_deref().and_then(|session_id| {
                self.launch_wizard_cache
                    .session_by_id(session_id)
                    .and_then(|session| session.linked_issue_number)
            }),
        ];
        if !owners.contains(&Some(issue_number))
            || owners
                .into_iter()
                .flatten()
                .any(|owner| owner != issue_number)
        {
            return None;
        }
        Some((
            bound_window_id.to_string(),
            delivery.materialized_window_id.as_deref() == Some(bound_window_id),
            delivery.workspace_durable_window_id.as_deref() == Some(bound_window_id),
        ))
    }

    /// SPEC #3200 Option A: handle a daemon `review_dispatch` — prepare the
    /// independent-review prompt (bound to the reviewed SHA, with the criteria +
    /// diff as untrusted data) and surface a notification that review was
    /// dispatched. Spawning the review agent in an isolated worktree on a
    /// different model, and bridging its verdict back via the `ReviewVerdict`
    /// control, is the live-integration step verified against a real PR.
    pub(crate) fn auto_dispatch_scheduler_review_events_for_project(
        &mut self,
        project_root: &Path,
        dispatch: gwt::AutonomousReviewDispatch,
    ) -> Vec<OutboundEvent> {
        let Some(context) = self.project_context_for_root(project_root) else {
            return Vec::new();
        };
        match self.host_update_drain_launch_hold() {
            Ok(None) => {}
            Ok(Some(_)) | Err(_) => {
                return self.defer_scheduler_review_dispatch_events(&context, &dispatch, None);
            }
        }
        // The person can turn work off while this request is on its way here.
        let paused =
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
                .ok()
                .and_then(|prefs| {
                    gwt::scheduler::review_pause(
                        prefs.enabled,
                        prefs.autonomous_mode,
                        dispatch.merged_evidence.is_some(),
                    )
                });
        if let Some(reason) = paused {
            return self.defer_scheduler_review_dispatch_events(&context, &dispatch, Some(reason));
        }
        let dispatch = std::sync::Arc::new(dispatch);
        tracing::info!(
            issue = dispatch.issue_number,
            pr = dispatch.pr_number,
            reviewed_sha = %dispatch.reviewed_sha,
            "autonomous independent-review dispatch"
        );
        // Spawn a FRESH-session review agent in a separate detached worktree
        // pinned to the reviewed SHA; it reviews the diff embedded in its
        // prompt and reports the verdict via the gwtd issue.monitor.review_verdict
        // op. skip_permissions is forced on the autonomous path so review runs
        // unattended.
        // SPEC #3200 FR-015: the configured review model (if any) is forced for
        // the review agent so it differs from the implementer's.
        let review_model =
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
                .ok()
                .and_then(|prefs| prefs.autonomous_tuning.review_model);
        match self.silent_scheduler_launch_events_for_project(
            project_root,
            SilentSchedulerLaunchRequest {
                issue_number: dispatch.issue_number,
                linked_issue_kind: dispatch.linked_issue_kind,
                review_dispatch: Some(dispatch.clone()),
                review_model,
                delivery_id: None,
                launch_session_strategy: gwt::SchedulerLaunchSessionStrategy::FreshRequired,
                reservation_id: None,
            },
            None,
        ) {
            Ok(Some(events)) => events,
            Ok(None) => vec![OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "warn".to_string(),
                    message: format!(
                        "Independent review for #{} could not start (launch settings unavailable)",
                        dispatch.issue_number
                    ),
                    issue_number: Some(dispatch.issue_number),
                },
            )],
            Err(error) if error.contains("update_drain") => {
                self.defer_scheduler_review_dispatch_events(&context, &dispatch, None)
            }
            Err(error) => self.scheduler_launch_failed_events(
                Some(project_root),
                dispatch.issue_number,
                &error,
            ),
        }
    }

    pub(super) fn defer_scheduler_review_dispatch_events(
        &self,
        context: &super::ProjectContext,
        dispatch: &gwt::AutonomousReviewDispatch,
        refusal: Option<&str>,
    ) -> Vec<OutboundEvent> {
        match self.publish_project_scheduler_control(
            context,
            serde_json::json!({
                "review_dispatch_deferred": dispatch,
                "refusal": refusal,
            }),
        ) {
            Ok(()) => Vec::new(),
            Err(error) => self.scheduler_control_error_events(
                Some(&context.project_root),
                None,
                error,
                "review-dispatch-deferred",
                Some(dispatch.issue_number),
            ),
        }
    }

    fn silent_scheduler_launch_events_for_project(
        &mut self,
        requested_project_root: &Path,
        request: SilentSchedulerLaunchRequest,
        prepared: Option<PreparedSchedulerDelivery>,
    ) -> Result<Option<Vec<OutboundEvent>>, String> {
        let context = self
            .project_context_for_root(requested_project_root)
            .ok_or_else(|| "Project tab not found".to_string())?;
        let SilentSchedulerLaunchRequest {
            issue_number,
            linked_issue_kind,
            review_dispatch,
            review_model,
            delivery_id,
            launch_session_strategy,
            reservation_id,
        } = request;
        let review_prompt = review_dispatch.as_deref().map(build_review_dispatch_prompt);
        let reviewed_sha = review_dispatch
            .as_deref()
            .map(|dispatch| dispatch.reviewed_sha.as_str());
        let mut phase_started = SchedulerGuiPhases::new(self.blocking_tasks.clone());
        let correlation_delivery_id = delivery_id.clone();
        let Some(tab_id) = self.scheduler_tab_id_for_project_root(requested_project_root) else {
            return Err("Project tab not found".to_string());
        };
        let (project_kind, migration_pending, project_root) = {
            let Some(tab) = self.tab(&tab_id) else {
                return Err("Project tab not found".to_string());
            };
            (tab.kind, tab.migration_pending, tab.project_root.clone())
        };
        record_scheduler_gui_phase(
            "monitor_gui_capture",
            &mut phase_started,
            issue_number,
            correlation_delivery_id.as_deref(),
        );
        let prepared_claim = prepared
            .as_ref()
            .and_then(|prepared| prepared.claim.clone());
        let prepared_autonomous_mode = prepared.as_ref().map(|prepared| prepared.autonomous_mode);
        let prepared_answered_handoff_pending = prepared
            .as_ref()
            .map(|prepared| prepared.answered_handoff_pending);
        let mut prepared_admission = prepared
            .as_ref()
            .and_then(|prepared| prepared.admission.clone());
        if project_kind != gwt::ProjectKind::Git {
            return Err("Issues launch requires a Git project".to_string());
        }
        if migration_pending {
            return Err(
                "Complete the project migration before launching monitored Issue work".to_string(),
            );
        }

        // Preparation failures still belong to the exact claimed delivery.
        let mut prepared = prepared
            .map(|prepared| prepared.result)
            .transpose()?
            .map(|facts| *facts);

        let base_branch_name = match prepared.as_ref() {
            Some(facts) => facts.base_branch.clone(),
            None => gwt::scheduler::scheduler_implementation_base_branch(&project_root)?,
        };
        let SchedulerLaunchProfileChoice {
            profiles: previous_profiles,
            selected_agent_id,
            selected_agent_member_id,
            skipped: skipped_candidates,
        } = prepared
            .as_ref()
            .map(|facts| facts.choice.clone())
            .map(Ok)
            .unwrap_or_else(|| {
                self.scheduler_owner_launch_profile_choice(
                    &super::DeferredSchedulerLaunch {
                        project_root: project_root.clone(),
                        issue_number,
                        linked_issue_kind,
                        delivery_id: delivery_id.clone(),
                        launch_session_strategy,
                        reservation_id: reservation_id.clone(),
                    },
                    review_prompt.is_some(),
                )
            })?;
        let non_head_selection_toast = scheduler_non_head_selection_toast(
            &context,
            issue_number,
            selected_agent_id.as_deref(),
            &skipped_candidates,
        );
        let Some(profile_agent_id) = previous_profiles
            .preferred_profile()
            .map(|profile| profile.agent_id.clone())
        else {
            return Ok(None);
        };
        let profile_tool = previous_profiles
            .preferred_profile()
            .map_or_else(|| profile_agent_id.clone(), tool_of_profile);
        // Issue #3676 AC-2: refuse before any terminal is spawned when the
        // profile provider's CLI is definitively unauthenticated. The error
        // funnels through the normal launch-failed path, so the active slot
        // is released instead of burning on a provider login screen.
        if prepared.is_none()
            && previous_profiles
                .preferred_profile()
                .is_some_and(|profile| {
                    scheduler_launch_provider_signed_out(
                        profile,
                        self.scheduler_provider_auth_probe,
                    )
                })
        {
            return Err(gwt::scheduler::provider_unauthenticated_message(
                &profile_agent_id,
            ));
        }
        // SPEC #3200 FR-015: for the independent review, force a different model
        // than the implementer's (when configured) so the verdict is not a
        // self-grade. `None` keeps the saved model (still a fresh session).
        let implementer_model = previous_profiles
            .preferred_profile()
            .and_then(|profile| profile.model.clone());
        let review_model =
            review_model_for_tool(&project_root, issue_number, &profile_tool, review_model);
        let review_model_override = gwt::scheduler::resolve_review_model(
            implementer_model.as_deref(),
            review_model.as_deref(),
        );
        let launch_profiles = previous_profiles.clone();
        let answered_handoff_pending = review_prompt.is_none()
            && prepared_answered_handoff_pending.unwrap_or_else(|| {
                pending_answered_handoff(
                    &gwt::scheduler_prefs_path_for_repo_path(&project_root),
                    issue_number,
                )
                .ok()
                .unwrap_or(false)
            });

        record_scheduler_gui_phase(
            "monitor_gui_profile",
            &mut phase_started,
            issue_number,
            correlation_delivery_id.as_deref(),
        );
        // FR-022: an Issue whose agent window was previously closed without a
        // merge keeps a resumable session. Re-engage by resuming that session
        // (continuing the conversation) instead of launching a fresh agent.
        // SPEC #3200 Option A: the independent review must be a FRESH session
        // (no shared context with the implementation agent), so the review path
        // skips resume and always launches a new agent.
        let target_branch = knowledge_launch_target_branch_name(linked_issue_kind, issue_number);
        let alongside = launch_session_strategy
            == gwt::SchedulerLaunchSessionStrategy::ExplicitAlongside
            && delivery_id.is_none()
            && review_prompt.is_none();
        // Automatic deliveries adopt the running implementation (#4802).
        // An explicit second session owns no part of that delivery (#8527).
        if !alongside && review_prompt.is_none() && !answered_handoff_pending {
            if let Some(live_window_id) =
                self.live_issue_agent_window(&tab_id, issue_number, &target_branch)
            {
                // Issue #9052: this pane waits for its tool's usage limit and
                // the work goes on with another tool. Two sessions never write
                // to one worktree, so this one stops first. Its output and its
                // conversation stay, and the delivery is tried again.
                if self.pane_is_out_of_quota_on_another_tool(&live_window_id, &profile_tool) {
                    let events = self.stop_window_events(&live_window_id);
                    if !events.is_empty() {
                        self.proxy.send(UserEvent::Dispatch(events));
                    }
                    return Err(super::launch::SCHEDULER_SPAWN_ADMISSION_STALE.to_string());
                }
                return Ok(Some(self.adopt_live_issue_agent_window_events(
                    &context,
                    &project_root,
                    issue_number,
                    &live_window_id,
                    delivery_id.as_deref(),
                    prepared_claim.as_ref().is_some_and(|(window_id, result)| {
                        window_id == &live_window_id && matches!(result, Ok(true))
                    }),
                )));
            }
        }
        let resume_fresh_reason = if review_prompt.is_none()
            && !alongside
            && (launch_session_strategy == gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe
                || answered_handoff_pending)
        {
            let (events, fresh_reason) = self.silent_scheduler_resume_events(
                &tab_id,
                &project_root,
                &target_branch,
                issue_number,
                linked_issue_kind,
                delivery_id.clone(),
                &profile_tool,
                prepared.as_mut().map(|facts| {
                    std::mem::replace(
                        &mut facts.resume,
                        Ok(PreparedSchedulerResumeAttempt::default()),
                    )
                }),
                prepared_admission.clone(),
            )?;
            if let Some(mut events) = events {
                // SPEC #3914 FR-007: a resumed launch reports its skipped
                // candidates like a fresh one. An empty vector means the
                // delivery stays pending, so nothing launched to report on.
                if !events.is_empty() {
                    events.extend(non_head_selection_toast);
                }
                return Ok(Some(events));
            }
            refuse_to_leave_a_local_model(&project_root, issue_number, &profile_tool)?;
            fresh_reason
        } else {
            None
        };

        record_scheduler_gui_phase(
            "monitor_gui_resume",
            &mut phase_started,
            issue_number,
            correlation_delivery_id.as_deref(),
        );
        let prepared_fresh = prepared.as_mut().and_then(|facts| facts.fresh.take());
        let (mut session, mut launch_request) = match prepared_fresh {
            Some(fresh) => fresh?,
            None => {
                let mut session = self.build_knowledge_launch_wizard_session(
                    &tab_id,
                    &project_root,
                    &base_branch_name,
                    issue_number,
                    linked_issue_kind,
                    previous_profiles,
                );
                session.wizard.use_profile_launch_preferences();
                let initial_prompt = review_prompt.clone().unwrap_or_else(|| {
                    // Issue #4630: a launch that consumed an operator requeue carries
                    // the operator's reason, read from the exact durable delivery.
                    let notes = gwt::scheduler_launch_delivery_notes(
                        &gwt::scheduler_prefs_path_for_repo_path(&project_root),
                        issue_number,
                        delivery_id.as_deref(),
                    );
                    // Issue #5043: a relaunch whose owner branch still holds
                    // undelivered source is told to deliver it, not to close over it.
                    let delivery = gwt::scheduler_owner_branch_delivery(
                        &project_root,
                        &base_branch_name,
                        &target_branch,
                    );
                    append_scheduler_completed_slice_handoff(
                        gwt::append_scheduler_delivery_notes(
                            issue_launch_prompt(
                                linked_issue_kind,
                                &project_root,
                                &base_branch_name,
                                issue_number,
                                &notes.bundle,
                                delivery,
                            ),
                            issue_number,
                            &notes,
                        ),
                        &project_root,
                        &target_branch,
                        issue_number,
                        launch_session_strategy,
                    )
                });
                session
                    .wizard
                    .apply(gwt::LaunchWizardAction::SetInitialPrompt {
                        value: initial_prompt,
                    });
                session
                    .wizard
                    .apply(gwt::LaunchWizardAction::UseStartMethod {
                        method: gwt::LaunchWizardStartMethodKind::StartWithLastSettings,
                    });
                let launch_request = self.resolve_silent_scheduler_launch_request(
                    &mut session,
                    &project_root,
                    launch_profiles,
                    None,
                )?;
                (session, launch_request)
            }
        };
        // Any path that reaches this point is a raw fresh launch: either the
        // durable policy requires it, the exact-resume preflight failed closed,
        // no candidate exists, or this is an independent review. Preserve the
        // current saved provider profile while clearing conversation identity.
        if let LaunchWizardLaunchRequest::Agent(config) = &mut launch_request {
            config.session_mode = gwt_agent::SessionMode::Normal;
            config.resume_session_id = None;
        }
        // Issue #4217 (AC-2): every launch that reaches this path was started
        // by Issues, so the route is recorded before — and
        // independently of — the `autonomous_mode` preference read below.
        launch_request.set_scheduler_launch_route();
        // SPEC #3200 T-040/FR-006: in unattended autonomous mode the
        // monitor-launched implementation agent must not stall on a permission
        // prompt. Default OFF leaves the SPEC #3165 human-gated launch untouched.
        let autonomous_mode = prepared_autonomous_mode.unwrap_or_else(|| {
            gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(&project_root))
                .map(|prefs| prefs.autonomous_mode)
                .unwrap_or(false)
        });
        launch_request.force_skip_permissions_for_autonomous(autonomous_mode);
        // Issue #4543 AC-6: nothing else names this launch surface, and both
        // steps above changed what the already-built config means. Re-decide
        // now so the Execution Control Record describes the launch that ships.
        launch_request
            .record_permission_launch_source(gwt_agent::PermissionLaunchSource::SilentScheduler);
        // Issue #4544 AC-1 / AC-5: refuse here, before the window, for the same
        // reason the unauthenticated-provider probe above refuses — and for
        // both monitor launches, not just the implementing one.
        //
        // The launch-time gate in `app_runtime::launch` only sees producing
        // owners, and the independent review agent deliberately carries no
        // Execution Control Record (`set_review_dispatch_context`). Without
        // this, a review launch on a provider that cannot skip permissions
        // would sit at a prompt with nobody watching — the same failure the
        // implementation path is protected from. The refusal funnels through
        // the normal launch-failed path, so the active slot is released.
        if let LaunchWizardLaunchRequest::Agent(config) = &launch_request {
            if let Some(record) = gwt::cli::permission_readiness::pre_launch_block(
                "issue",
                issue_number,
                &format!("monitor-launch:{issue_number}"),
                &config.permission_decision,
            ) {
                return Err(format!("launch refused: {}", record.describe()));
            }
        }
        // Issue #3478 (AC-1): the unattended agent must know it is unattended,
        // so its hooks can convert a confirmation question into a NeedsHuman
        // handoff instead of letting it hold this slot until the stuck timeout.
        launch_request.set_autonomous_execution_context(autonomous_mode, issue_number);
        // SPEC #3200 FR-015: apply the distinct review model for the review agent.
        if let (Some(model), LaunchWizardLaunchRequest::Agent(config)) =
            (&review_model_override, &mut launch_request)
        {
            // A local model has no such model, and its id names its account.
            let is_local = |model: &String| local_models::is_local_model(model);
            if !config.model.as_ref().is_some_and(is_local) {
                config.model = Some(model.clone());
            }
        }
        // SPEC-3248 P8a: the independent review agent is subordinate to the
        // implementing session's execution — it must not take over (or be
        // gated by) the Execution Control Record for the linked owner.
        // Issue #3984: the same decision is published into the review agent's
        // environment so its hooks apply the review contract instead of the
        // producing-session gates it can never satisfy.
        if review_prompt.is_some() {
            let reviewed_sha = reviewed_sha
                .filter(|sha| !sha.trim().is_empty())
                .ok_or_else(|| "Independent review requires its reviewed SHA".to_string())?;
            launch_request.set_review_dispatch_context(reviewed_sha);
            session.workspace_resume_context = None;
        }
        record_scheduler_gui_phase(
            "monitor_gui_config",
            &mut phase_started,
            issue_number,
            correlation_delivery_id.as_deref(),
        );

        let scheduler_session_mode = match &launch_request {
            LaunchWizardLaunchRequest::Agent(config) => Some(config.session_mode),
            LaunchWizardLaunchRequest::Shell(_) => None,
        };
        let feedback = LaunchFeedbackContext {
            client_id: "__issue_monitor__".to_string(),
            title: "Scheduler".to_string(),
            scheduler_issue_number: Some(issue_number),
            scheduler_delivery_id: delivery_id,
            scheduler_project_root: Some(project_root.clone()),
            scheduler_session_mode,
            scheduler_autonomous_handoff: None,
            scheduler_autonomous_submit_started: false,
            // Issue #4041: the review window observes the Issue; it never
            // owns the launch binding the implementation window holds.
            scheduler_review_dispatch: review_prompt.is_some(),
            pending_review_dispatch: review_dispatch,
        };
        let mut events = match launch_request {
            // The owner reserves a new member and a concurrent execution
            // generation. No success/failure ACK may rebind the first pane.
            // One reservation opens one Session: a repeated request finds
            // nothing left to claim and starts nobody (Issue #8950).
            LaunchWizardLaunchRequest::Agent(config) if alongside => {
                let Some(reservation) = gwt::claim_alongside_launch(
                    &project_root,
                    issue_number,
                    reservation_id.as_deref(),
                    selected_agent_member_id.as_deref(),
                )?
                else {
                    return Ok(Some(Vec::new()));
                };
                match self.spawn_reserved_agent_window(
                    &session.tab_id,
                    *config,
                    selected_agent_member_id,
                    reservation.clone(),
                ) {
                    Ok(events) => events,
                    Err(error) => {
                        gwt::fail_launch_reservation(&project_root, &reservation, &error)?;
                        return Ok(Some(vec![OutboundEvent::project(
                            context.project_key.clone(),
                            BackendEvent::SchedulerToast {
                                host_notice: false,
                                notification_transition: None,
                                notification_transition_id: None,
                                level: "error".to_string(),
                                message: error,
                                issue_number: Some(issue_number),
                            },
                        )
                        .with_error_project_root(&context.project_root)]));
                    }
                }
            }
            LaunchWizardLaunchRequest::Agent(config) => self
                .spawn_agent_window_with_monitor_intent(
                    &session.tab_id,
                    *config,
                    session.workspace_resume_context.clone(),
                    feedback,
                    prepared_admission.take().transpose()?,
                    false,
                    if review_prompt.is_some() {
                        None
                    } else {
                        selected_agent_member_id
                    },
                )?,
            LaunchWizardLaunchRequest::Shell(_) => {
                return Err("Issues automatic launch requires an agent target".to_string());
            }
        };
        record_scheduler_gui_phase(
            "monitor_gui_spawn",
            &mut phase_started,
            issue_number,
            correlation_delivery_id.as_deref(),
        );
        if let Some(reason) = resume_fresh_reason {
            events.push(OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "warn".to_string(),
                    message: format!("The scheduler started a fresh session because {reason}"),
                    issue_number: Some(issue_number),
                },
            ));
        }
        events.extend(non_head_selection_toast);
        // A review is announced when it started, not when it was asked for.
        if review_prompt.is_none() {
            events.push(OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "info".to_string(),
                    message: "Issues launch requested".to_string(),
                    issue_number: Some(issue_number),
                },
            ));
        }
        Ok(Some(events))
    }

    /// FR-022: resume an existing agent session for `target_branch` when one is
    /// available, instead of launching a fresh agent. When no resume is scheduled,
    /// return its fallback reason so a successful fresh launch can report it.
    #[allow(clippy::too_many_arguments)]
    fn silent_scheduler_resume_events(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        target_branch: &str,
        issue_number: u64,
        linked_issue_kind: gwt::LinkedIssueKind,
        delivery_id: Option<String>,
        profile_tool: &str,
        prepared: Option<Result<PreparedSchedulerResumeAttempt, String>>,
        prepared_admission: Option<Result<super::launch::PreparedSchedulerSpawnAdmission, String>>,
    ) -> Result<(Option<Vec<OutboundEvent>>, Option<String>), String> {
        let context = self
            .project_context(tab_id)
            .ok_or_else(|| "Project tab not found".to_string())?;
        let prepared = match prepared {
            Some(prepared) => prepared?,
            None => prepare_scheduler_resume(
                project_root,
                target_branch,
                issue_number,
                linked_issue_kind,
                profile_tool,
                &self.sessions_dir,
                &self.launch_wizard_cache,
                &self.profile_config_path(),
                delivery_id.as_deref(),
                scheduler_resume_handoff(project_root, issue_number),
            )?,
        };
        let Some(PreparedSchedulerResume {
            session,
            saved_switch,
            autonomous_handoff,
            mut config,
            workspace_resume_context,
            execution_blocked,
            worktree_exists,
            autonomous_mode,
            handoff_delivery,
            ..
        }) = prepared.resume
        else {
            return Ok((None, prepared.fresh_reason.map(str::to_string)));
        };
        if let Some(holder_window_id) = self.scheduler_native_conversation_holder(&session) {
            let Some(handoff) = autonomous_handoff.as_ref() else {
                if saved_switch {
                    return Err("Saved Work still has a live conversation holder".into());
                }
                return Ok((
                    None,
                    Some(format!(
                        "native conversation is already held by window {holder_window_id}"
                    )),
                ));
            };
            if !self.active_agent_sessions.contains_key(&holder_window_id) {
                if handoff_delivery.is_some() {
                    return Err("autonomous answer holder stopped before submit".to_string());
                }
                // A materializing window reserves the native writer identity
                // but is not yet a conversation that can accept an answer.
                tracing::warn!(target: "gwt.launch.timing", issue_number, %holder_window_id,
                    reason = "answer holder has not published its Session", "Issues answer delivery deferred");
                return Ok((Some(Vec::new()), None));
            }
            let Some(runtime) = self.runtimes.get(&holder_window_id) else {
                tracing::warn!(target: "gwt.launch.timing", issue_number, %holder_window_id,
                    reason = "answer holder has no connected owner runtime", "Issues answer delivery deferred");
                return Ok((Some(Vec::new()), None));
            };
            let client = runtime.client.clone();
            let owner_pane_id = runtime.owner_pane_id.clone();
            let runtime_incarnation = runtime.incarnation;
            let owner_identity = runtime.owner_identity.clone();
            let local_delivery_key = delivery_id
                .clone()
                .unwrap_or_else(|| format!("handoff:{}", handoff.handoff_id));
            if matches!(self.scheduler_launch_deliveries.get(&local_delivery_key),
                Some(super::SchedulerLaunchDeliveryState::Materializing { window_id, .. }) if window_id == &holder_window_id)
            {
                tracing::warn!(target: "gwt.launch.timing", issue_number, %holder_window_id,
                    reason = "exact answer delivery already materializing", "Issues answer delivery deferred");
                return Ok((Some(Vec::new()), None));
            }
            self.scheduler_launch_deliveries.insert(
                local_delivery_key.clone(),
                super::SchedulerLaunchDeliveryState::Materializing {
                    window_id: holder_window_id.clone(),
                    started_at: std::time::Instant::now(),
                    accepted_owner: None,
                    observation_error_reported: false,
                },
            );
            let proxy = self.proxy.clone();
            let project_root = project_root.to_path_buf();
            let failed_key = local_delivery_key.clone();
            if let Err(error) = self.blocking_tasks.try_spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| error.to_string())
                    .and_then(|runtime| {
                        runtime.block_on(client.command(
                            gwt::project_runtime::events::OwnerCommand::DeliverAutonomousAnswer {
                                id: owner_pane_id.clone(),
                                incarnation: runtime_incarnation,
                                issue_number,
                                delivery_id: delivery_id.clone(),
                            },
                        ))
                    });
                let mut submitted = false;
                let result = result.and_then(|receipt| {
                    if receipt["id"].as_str() != Some(owner_pane_id.as_str())
                        || receipt["incarnation"].as_u64() != Some(runtime_incarnation)
                    {
                        return Err("autonomous answer owner receipt identity changed".into());
                    }
                    submitted = receipt["submitted"] == true;
                    Ok(())
                });
                proxy.send(UserEvent::SchedulerAnswerDeliveryComplete(
                    super::SchedulerAnswerDelivery {
                        project_root,
                        issue_number,
                        holder_window_id,
                        delivery_id,
                        local_delivery_key,
                        owner_pane_id,
                        runtime_incarnation,
                        owner_identity,
                        submitted,
                        result,
                    },
                ));
            }) {
                self.scheduler_launch_deliveries.remove(&failed_key);
                return Err(format!(
                    "failed to schedule the autonomous answer owner request: {error}"
                ));
            }
            return Ok((Some(Vec::new()), None));
        }
        // A Blocked owner cannot regain producing authority through Resume:
        // execution.continue requires execution.reopen first. Preserve native
        // writer/answer handling above, then use the normal fresh-launch path.
        if execution_blocked {
            if saved_switch {
                return Err("Saved Work execution is blocked".into());
            }
            if autonomous_handoff.is_some() {
                return Err(
                    "answered autonomous handoff requires execution.reopen before Resume"
                        .to_string(),
                );
            }
            return Ok((None, Some("the previous execution is blocked".to_string())));
        }
        // Issue #5696: terminal Work cannot rebound in the same Session,
        // including a Completed owner that has been reopened. The Resume
        // coordinator would degrade to observation-only, so route Monitor
        // back through the fresh-launch readiness transaction instead.
        if session.linked_issue_number == Some(issue_number)
            && gwt::continuation_requires_new_session(project_root, &session)
                .map_err(|error| format!("failed to inspect Monitor resume Work: {error}"))?
        {
            if saved_switch {
                return Err("Saved Work became terminal before continuing".into());
            }
            if autonomous_handoff.is_some() {
                return Err(
                    "answered autonomous handoff requires a fresh Session because its Work is terminal"
                        .to_string(),
                );
            }
            return Ok((
                None,
                Some("the previous Work requires a new Session".to_string()),
            ));
        }
        if !worktree_exists {
            config.working_dir = None;
        }
        if config.session_mode != gwt_agent::SessionMode::Resume && !saved_switch {
            return Ok((
                None,
                Some("the stored Session has no exact resume handle".to_string()),
            ));
        }
        // Issue #4217 (AC-2): a resumed monitor launch is still a monitor
        // launch. The route is stamped whatever the preference below says.
        config.launch_route = gwt_agent::LaunchRoute::Autonomous;
        if autonomous_mode {
            config.env_vars.insert(
                gwt::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV.to_string(),
                "1".to_string(),
            );
            config.env_vars.insert(
                gwt::autonomous_handoff::GWT_AUTONOMOUS_ISSUE_ENV.to_string(),
                issue_number.to_string(),
            );
        }
        let deliver_pending_answer = autonomous_handoff.is_some();
        let workspace_resume_context = Some(workspace_resume_context);

        let feedback = LaunchFeedbackContext {
            client_id: "__issue_monitor__".to_string(),
            title: "Scheduler".to_string(),
            scheduler_issue_number: Some(issue_number),
            scheduler_delivery_id: delivery_id.clone(),
            scheduler_project_root: Some(project_root.to_path_buf()),
            scheduler_session_mode: Some(config.session_mode),
            scheduler_autonomous_handoff: None,
            scheduler_autonomous_submit_started: false,
            scheduler_review_dispatch: false,
            pending_review_dispatch: None,
        };
        let mut events = self.spawn_agent_window_with_monitor_intent(
            tab_id,
            config,
            workspace_resume_context,
            feedback,
            prepared_admission.transpose()?,
            deliver_pending_answer,
            None,
        )?;
        events.push(OutboundEvent::project(
            context.project_key.clone(),
            BackendEvent::SchedulerToast {
                host_notice: false,
                notification_transition: None,
                notification_transition_id: None,
                level: "info".to_string(),
                message: if saved_switch {
                    "Issues continued saved work"
                } else {
                    "Issues resumed existing session"
                }
                .to_string(),
                issue_number: Some(issue_number),
            },
        ));
        Ok((Some(events), None))
    }

    fn scheduler_native_conversation_holder(
        &self,
        candidate: &gwt_agent::Session,
    ) -> Option<String> {
        self.scheduler_native_conversation_holder_excluding(candidate, None)
    }

    fn scheduler_window_launch_pending(&self, window_id: &str) -> bool {
        self.initial_launch_workers.contains_key(window_id)
            || self.pending_launch_completions.contains_key(window_id)
    }

    pub(super) fn scheduler_window_is_live(&self, window_id: &str) -> bool {
        // In-place restart retains the prior runtime until the new Pane is
        // installed. Its exit receipt cannot release the current launch's writer.
        if self.scheduler_window_launch_pending(window_id) {
            return true;
        }
        // Display overlays can keep an exited quota/recovery pane Waiting or
        // Running. Preserve that pane, but not its native writer reservation.
        // Error alone may be a reader failure: only a local exit receipt proves
        // that child is gone. A busy pane with no readable proof stays reserved.
        self.window_pty_statuses.get(window_id) != Some(&WindowProcessStatus::Stopped)
            && !self
                .runtimes
                .get(window_id)
                .is_some_and(|runtime| runtime.exit_confirmed)
            && self.window_is_live(window_id)
    }

    pub(super) fn scheduler_native_conversation_holder_excluding(
        &self,
        candidate: &gwt_agent::Session,
        excluded_window_id: Option<&str>,
    ) -> Option<String> {
        let candidate_conversation_id = candidate.exact_resume_session_id()?;
        let matches_candidate = |source_session_id: &str| {
            self.scheduler_session_by_id(source_session_id)
                .is_some_and(|source| {
                    source.agent_id == candidate.agent_id
                        && source.exact_resume_session_id() == Some(candidate_conversation_id)
                })
        };
        self.active_agent_sessions
            .iter()
            .find_map(|(window_id, active)| {
                (excluded_window_id != Some(window_id.as_str())
                    && self.window_lookup.contains_key(window_id.as_str())
                    && self.scheduler_window_is_live(window_id)
                    && matches_candidate(&active.session_id))
                .then(|| window_id.clone())
            })
            .or_else(|| {
                self.pending_auto_resume_sources.iter().find_map(
                    |(window_id, source_session_id)| {
                        (excluded_window_id != Some(window_id.as_str())
                            && self.window_lookup.contains_key(window_id.as_str())
                            && self
                                .inflight_launches
                                .values()
                                .any(|(pending_window_id, _)| pending_window_id == window_id)
                            && matches_candidate(source_session_id))
                        .then(|| window_id.clone())
                    },
                )
            })
    }

    pub(super) fn scheduler_session_by_id(&self, session_id: &str) -> Option<gwt_agent::Session> {
        gwt_agent::Session::load(&self.sessions_dir.join(format!("{session_id}.toml")))
            .ok()
            .or_else(|| self.launch_wizard_cache.session_by_id(session_id).cloned())
    }

    fn resolve_silent_scheduler_launch_request(
        &self,
        session: &mut LaunchWizardSession,
        project_root: &Path,
        previous_profiles: gwt::LaunchWizardPreviousProfiles,
        prepared_hydration: Option<LaunchWizardHydration>,
    ) -> Result<LaunchWizardLaunchRequest, String> {
        resolve_silent_scheduler_launch_request_with_cache(
            &self.launch_wizard_cache,
            session,
            project_root,
            previous_profiles,
            prepared_hydration,
        )
    }

    pub(crate) fn handle_issue_launch_wizard_prepared(
        &mut self,
        prepared: IssueLaunchWizardPrepared,
    ) -> Vec<OutboundEvent> {
        let IssueLaunchWizardPrepared {
            project_context: context,
            client_id,
            id,
            knowledge_kind,
            tab_id,
            project_root,
            issue_number,
            result,
        } = prepared;
        if !self.project_context_is_current(&context) {
            return Vec::new();
        }
        if self.tab(&tab_id).is_none() {
            return vec![OutboundEvent::reply(
                &client_id,
                knowledge_error_event(id, knowledge_kind, "Project tab not found", None, None),
            )];
        }

        match result {
            Ok(base_branch_name) => {
                let linked_issue_kind = linked_issue_kind_from_knowledge(knowledge_kind);
                match self.open_knowledge_launch_wizard_for_base_branch(
                    &tab_id,
                    &project_root,
                    &base_branch_name,
                    issue_number,
                    linked_issue_kind,
                ) {
                    Ok(()) => {
                        let (place, tools) = issue_plan_tools(
                            &project_root,
                            issue_number,
                            &self.installed_tools(),
                            false,
                        );
                        if let Some(session) = self.launch_wizard_for_mut(&context) {
                            session.wizard.enable_issue_plan(place, tools);
                        }
                        vec![self.launch_wizard_state_outbound(&context)]
                    }
                    Err(error) => vec![OutboundEvent::reply(
                        &client_id,
                        knowledge_error_event(id, knowledge_kind, error, None, None),
                    )],
                }
            }
            Err(error) => vec![OutboundEvent::reply(
                &client_id,
                knowledge_error_event(id, knowledge_kind, error, None, None),
            )],
        }
    }

    #[cfg(test)]
    pub(crate) fn handle_launch_wizard_action(
        &mut self,
        context: &super::ProjectContext,
        action: gwt::LaunchWizardAction,
    ) -> Vec<OutboundEvent> {
        self.handle_launch_wizard_action_for_client(context, None, action)
    }

    fn manual_launch_generation_disposition(
        &self,
        session: &LaunchWizardSession,
        config: &gwt_agent::LaunchConfig,
    ) -> Result<super::ManualLaunchGenerationDisposition, String> {
        if !matches!(
            session.origin,
            super::LaunchWizardOrigin::ManualLaunchAgent | super::LaunchWizardOrigin::AddAgent
        ) || config.session_mode != gwt_agent::SessionMode::Normal
            || config.is_ephemeral
            || config.suppress_execution_control
            || !matches!(
                config.execution_intent,
                gwt_agent::ExecutionLaunchIntent::Automatic
            )
        {
            return Ok(super::ManualLaunchGenerationDisposition::NotApplicable);
        }
        let Some(owner_number) = config.linked_issue_number else {
            return Ok(super::ManualLaunchGenerationDisposition::Genesis);
        };
        let Some(worktree) = config.working_dir.as_deref().or(session
            .wizard
            .context
            .worktree_path
            .as_deref())
        else {
            return Ok(super::ManualLaunchGenerationDisposition::Genesis);
        };
        let owner = match gwt::cli::execution_state::current_generation_owner(worktree) {
            Ok(Some(owner)) => owner,
            Ok(None) => match gwt::cli::execution_state::recovery_generation_owner(worktree) {
                Ok(Some(_)) => {
                    return Ok(super::ManualLaunchGenerationDisposition::Unknown(
                        "Execution authority has an interrupted pointer commit; reconcile it before manual launch"
                            .to_string(),
                    ))
                }
                Ok(None) => return Ok(super::ManualLaunchGenerationDisposition::Genesis),
                Err(error) => {
                    return Ok(super::ManualLaunchGenerationDisposition::Unknown(format!(
                        "Execution authority is incomplete: {error}"
                    )))
                }
            },
            Err(error) => {
                return Ok(super::ManualLaunchGenerationDisposition::Unknown(format!(
                    "Execution authority is unreadable: {error}"
                )))
            }
        };
        if owner.number != owner_number {
            return Ok(super::ManualLaunchGenerationDisposition::Conflict(
                "The linked execution owner changed before manual launch".to_string(),
            ));
        }
        let Some(ledger) = gwt::cli::execution_state::load_generation_ledger(worktree, owner)
            .map_err(|error| error.to_string())?
        else {
            return Ok(super::ManualLaunchGenerationDisposition::Unknown(
                "The current execution owner ledger is missing".to_string(),
            ));
        };
        let status = ledger.current_effective_status().ok_or_else(|| {
            "The current execution generation has no effective status".to_string()
        })?;
        let current = gwt::cli::execution_state::current_execution_binding(worktree, owner)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| {
                "The current execution generation has no canonical binding".to_string()
            })?;
        if let Some(existing) =
            gwt::cli::execution_state::prepared_owner_launch_successor_for_predecessor(
                worktree, owner, &current,
            )
            .map_err(|error| error.to_string())?
        {
            let candidate_session_id = existing.request.initial_session_id.as_str();
            let candidate_path = self
                .sessions_dir
                .join(format!("{candidate_session_id}.toml"));
            match gwt_agent::inspect_session_path(&candidate_path) {
                gwt_agent::SessionPathState::Missing => {
                    let predecessor_kind = match existing.predecessor_status {
                        gwt::cli::execution_state::SuccessorPredecessorStatus::Blocked => {
                            gwt_agent::ManualLaunchSuccessorPredecessor::Blocked
                        }
                        gwt::cli::execution_state::SuccessorPredecessorStatus::Completed => {
                            gwt_agent::ManualLaunchSuccessorPredecessor::Completed
                        }
                        gwt::cli::execution_state::SuccessorPredecessorStatus::Active => {
                            return Ok(super::ManualLaunchGenerationDisposition::Unknown(
                                "A legacy Active successor requires reconciliation".to_string(),
                            ));
                        }
                    };
                    return Ok(super::ManualLaunchGenerationDisposition::Prepare(
                        super::ManualLaunchPreparation {
                            owner,
                            operation_id: existing.request.operation_id,
                            expected_binding: current,
                            expected_session: None,
                            expected_runtime: None,
                            predecessor_kind,
                        },
                    ));
                }
                gwt_agent::SessionPathState::Present(candidate) => {
                    if let Some(window_id) =
                        self.active_agent_sessions
                            .iter()
                            .find_map(|(window_id, active)| {
                                (active.session_id == candidate_session_id
                                    && self.window_lookup.contains_key(window_id))
                                .then(|| window_id.clone())
                            })
                    {
                        return Ok(
                            super::ManualLaunchGenerationDisposition::ExistingSuccessorWindow(
                                window_id,
                            ),
                        );
                    }
                    let exact_candidate =
                        gwt_agent::SessionExecutionIdentity::from_session(&candidate)
                            .map_err(|error| error.to_string())?;
                    let recovery_identity =
                        gwt::session_launch::recovery::durable_launch_recovery_session_identity(
                            &self.sessions_dir,
                            candidate_session_id,
                        )?;
                    if exact_candidate.is_some() && exact_candidate == recovery_identity {
                        let predecessor_kind = match existing.predecessor_status {
                            gwt::cli::execution_state::SuccessorPredecessorStatus::Blocked => {
                                gwt_agent::ManualLaunchSuccessorPredecessor::Blocked
                            }
                            gwt::cli::execution_state::SuccessorPredecessorStatus::Completed => {
                                gwt_agent::ManualLaunchSuccessorPredecessor::Completed
                            }
                            gwt::cli::execution_state::SuccessorPredecessorStatus::Active => {
                                return Ok(super::ManualLaunchGenerationDisposition::Unknown(
                                    "A legacy Active successor requires reconciliation".to_string(),
                                ));
                            }
                        };
                        return Ok(super::ManualLaunchGenerationDisposition::Prepare(
                            super::ManualLaunchPreparation {
                                owner,
                                operation_id: existing.request.operation_id,
                                expected_binding: current,
                                expected_session: None,
                                expected_runtime: None,
                                predecessor_kind,
                            },
                        ));
                    }
                    return Ok(super::ManualLaunchGenerationDisposition::Conflict(
                        "A Prepared successor Session already exists outside this window; reconcile it before launching again"
                            .to_string(),
                    ));
                }
                gwt_agent::SessionPathState::Error(error) => {
                    return Ok(super::ManualLaunchGenerationDisposition::Unknown(format!(
                        "The Prepared successor Session is unreadable: {error}"
                    )))
                }
            }
        }
        let predecessor_kind = match status {
            gwt::cli::execution_state::ExecutionControlStatus::Blocked => {
                gwt_agent::ManualLaunchSuccessorPredecessor::Blocked
            }
            gwt::cli::execution_state::ExecutionControlStatus::Completed => {
                gwt_agent::ManualLaunchSuccessorPredecessor::Completed
            }
            gwt::cli::execution_state::ExecutionControlStatus::Active => {
                gwt_agent::ManualLaunchSuccessorPredecessor::ExactTerminalActive
            }
        };
        if status != gwt::cli::execution_state::ExecutionControlStatus::Active {
            return Ok(super::ManualLaunchGenerationDisposition::Prepare(
                super::ManualLaunchPreparation {
                    owner,
                    operation_id: manual_generation_operation_id(
                        owner,
                        &current,
                        predecessor_kind,
                        &ledger.continuation_attempts,
                    ),
                    expected_binding: current,
                    expected_session: None,
                    expected_runtime: None,
                    predecessor_kind,
                },
            ));
        }
        let record = gwt::cli::execution_state::load(worktree)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "The current execution generation has no projection".to_string())?;
        let holder_path = self
            .sessions_dir
            .join(format!("{}.toml", record.primary_session_id));
        let holder = match gwt_agent::inspect_session_path(&holder_path) {
            gwt_agent::SessionPathState::Present(holder) => *holder,
            gwt_agent::SessionPathState::Missing => {
                return Err("The current execution holder Session is missing".to_string())
            }
            gwt_agent::SessionPathState::Error(error) => {
                return Err(format!(
                    "The current execution holder Session is unreadable: {error}"
                ))
            }
        };
        let predecessor = gwt_agent::SessionExecutionIdentity::from_session(&holder)
            .map_err(|error| error.to_string())?
            .filter(|identity| identity.execution_binding.identity == current)
            .ok_or_else(|| {
                "The current execution holder Session binding is not exact".to_string()
            })?;
        let local_runtime = self
            .active_agent_sessions
            .iter()
            .find_map(|(window_id, active)| {
                let runtime_incarnation = self
                    .runtimes
                    .get(window_id)
                    .map(|runtime| runtime.incarnation);
                (active.session_id == predecessor.session_id
                    && crate::runtime_support::same_worktree_path(
                        &active.worktree_path,
                        &predecessor.worktree_path,
                    )
                    && self.window_lookup.contains_key(window_id)
                    && runtime_incarnation.is_some()
                    && self.window_is_live(window_id))
                .then(|| {
                    (
                        window_id.clone(),
                        runtime_incarnation.expect("checked above"),
                    )
                })
            });
        let (local_window_id, local_runtime_incarnation) = local_runtime
            .map(|(window_id, incarnation)| (Some(window_id), Some(incarnation)))
            .unwrap_or((None, None));
        let runtime_disposition = if local_runtime_incarnation.is_some() {
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::Live
        } else {
            gwt::cli::execution_state::classify_exact_session_runtime(
                &self.sessions_dir,
                &predecessor,
            )
            .map_err(|error| error.to_string())?
        };
        let runtime_proof = match runtime_disposition {
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::Terminal(proof)
            | gwt::cli::execution_state::ExactSessionRuntimeDisposition::Defunct(proof) => {
                Some(gwt_agent::ManualLaunchRuntimeEvidence::Proof(proof))
            }
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::Live => local_window_id
                .as_deref()
                .and_then(|id| self.runtimes.get(id))
                .map(|runtime| {
                    gwt_agent::ManualLaunchRuntimeEvidence::Proof(
                        gwt_agent::ManualLaunchRuntimeProof {
                            host_pid: runtime.owner_identity.pid,
                            runtime_incarnation: runtime.incarnation,
                        },
                    )
                }),
            // Issue #3457: absence is exact evidence, not a missing proof.
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::Absent => {
                Some(gwt_agent::ManualLaunchRuntimeEvidence::Absent)
            }
            // Issue #3934: a dead Host leaves no fenced proof to carry.
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::HostDead
            | gwt::cli::execution_state::ExactSessionRuntimeDisposition::ChildExited
            | gwt::cli::execution_state::ExactSessionRuntimeDisposition::Unknown => None,
        };
        let fingerprint = manual_holder_fingerprint(owner, &predecessor, local_runtime_incarnation);
        let intent = super::ManualLaunchHolderIntent {
            operation_id: manual_generation_operation_id(
                owner,
                &current,
                predecessor_kind,
                &ledger.continuation_attempts,
            ),
            fingerprint,
            owner,
            predecessor,
            predecessor_kind,
            local_window_id,
            local_runtime_incarnation,
            runtime_proof,
        };
        match runtime_disposition {
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::Live => Ok(
                super::ManualLaunchGenerationDisposition::ConfirmLive(intent),
            ),
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::Terminal(_) => {
                if !gwt::cli::execution_state::holder_status_permits_generation_reclaim(
                    holder.status,
                ) {
                    return Ok(super::ManualLaunchGenerationDisposition::Unknown(
                        "The exact runtime is terminal but the holder Session is not durably stopped"
                            .to_string(),
                    ));
                }
                Ok(super::ManualLaunchGenerationDisposition::Prepare(
                    intent.preparation(),
                ))
            }
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::Defunct(_) => Ok(
                super::ManualLaunchGenerationDisposition::Prepare(intent.preparation()),
            ),
            // Issue #3457: the holder published no sidecar in any namespace,
            // so no Host is running it and no proof can ever appear. Unlike a
            // Terminal holder there is no exit record to cross-check against
            // the durable status, so a `.toml` a crashed Host left behind as
            // Running must still be recoverable here.
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::Absent => Ok(
                super::ManualLaunchGenerationDisposition::Prepare(intent.preparation()),
            ),
            // Issue #3934: every Host that wrote a sidecar for the holder is
            // gone, but this route needs a proof to hand the successor. The
            // scan reaper terminalizes such a generation under its own leases.
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::HostDead => {
                Ok(super::ManualLaunchGenerationDisposition::Unknown(
                    "The holder's Hosts are all gone but left no runtime exit proof".to_string(),
                ))
            }
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::ChildExited => {
                Ok(super::ManualLaunchGenerationDisposition::Unknown(
                    "The holder's PTY process has exited. The next Issues scan releases its generation; retry after that scan."
                        .to_string(),
                ))
            }
            gwt::cli::execution_state::ExactSessionRuntimeDisposition::Unknown => {
                Ok(super::ManualLaunchGenerationDisposition::Unknown(
                    "The holder has no exact runtime exit proof or liveness proof".to_string(),
                ))
            }
        }
    }

    fn manual_holder_durable_identity_is_exact(
        &self,
        intent: &super::ManualLaunchHolderIntent,
    ) -> bool {
        gwt_agent::Session::load(
            &self
                .sessions_dir
                .join(format!("{}.toml", intent.predecessor.session_id)),
        )
        .ok()
        .and_then(|session| gwt_agent::SessionExecutionIdentity::from_session(&session).ok())
        .flatten()
        .as_ref()
            == Some(&intent.predecessor)
    }

    pub(crate) fn handle_launch_wizard_action_for_client(
        &mut self,
        context: &super::ProjectContext,
        client_id: Option<&str>,
        action: gwt::LaunchWizardAction,
    ) -> Vec<OutboundEvent> {
        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let Some(mut session) = self.take_launch_wizard(context) else {
            return Vec::new();
        };
        session.wizard.answered_actions += 1;
        if session.wizard.agent_update_pending()
            && !matches!(action, gwt::LaunchWizardAction::Cancel)
        {
            self.store_launch_wizard(session);
            return vec![self.launch_wizard_state_outbound(context)];
        }
        let action_stage = Self::launch_wizard_action_error_stage(&action);
        let action_label = Self::launch_wizard_action_label(&action);
        let requested_agent_id = match &action {
            gwt::LaunchWizardAction::SetAgent { agent_id } => Some(agent_id.clone()),
            _ => None,
        };
        if session.wizard.holder_decision.is_some()
            && !matches!(
                action,
                gwt::LaunchWizardAction::Cancel
                    | gwt::LaunchWizardAction::MoveExistingPane { .. }
                    | gwt::LaunchWizardAction::StopAndStartSuccessor { .. }
            )
        {
            let error =
                "Resolve or cancel the current holder decision before changing launch settings"
                    .to_string();
            Self::log_launch_wizard_error(
                &session,
                action_stage,
                action_label,
                requested_agent_id.as_deref(),
                &error,
            );
            session.wizard.error = Some(error);
            self.store_launch_wizard(session);
            return vec![self.launch_wizard_state_outbound(context)];
        }
        if let Some(result) = self.apply_agent_settings_set_action(&mut session, &action) {
            session.wizard.error = result.err();
            if let Some(error) = session.wizard.error.as_deref() {
                Self::log_launch_wizard_error(
                    &session,
                    action_stage,
                    action_label,
                    requested_agent_id.as_deref(),
                    error,
                );
            }
            self.store_launch_wizard(session);
            return vec![self.launch_wizard_state_outbound(context)];
        }
        let mut apply_action = true;
        match &action {
            gwt::LaunchWizardAction::MoveExistingPane {
                fingerprint,
                window_id,
            } => {
                let exact = session.manual_holder_intent.as_ref().is_some_and(|intent| {
                    intent.fingerprint == *fingerprint
                        && self.manual_holder_durable_identity_is_exact(intent)
                        && intent.local_window_id.as_deref() == Some(window_id.as_str())
                        && intent.local_runtime_incarnation.is_some_and(|incarnation| {
                            self.runtimes
                                .get(window_id)
                                .is_some_and(|runtime| runtime.incarnation == incarnation)
                        })
                        && self
                            .active_agent_sessions
                            .get(window_id)
                            .is_some_and(|active| {
                                active.session_id == intent.predecessor.session_id
                                    && self.window_lookup.contains_key(window_id)
                                    && self.window_is_live(window_id)
                            })
                });
                if !exact {
                    let error = "The current holder changed; review the refreshed launch decision."
                        .to_string();
                    Self::log_launch_wizard_error(
                        &session,
                        action_stage,
                        action_label,
                        requested_agent_id.as_deref(),
                        &error,
                    );
                    session.wizard.error = Some(error);
                    self.store_launch_wizard(session);
                    return vec![self.launch_wizard_state_outbound(context)];
                }
                let mut events = self.focus_existing_live_work_agent_events(window_id);
                events.push(self.launch_wizard_state_broadcast(context, None));
                return events;
            }
            gwt::LaunchWizardAction::StopAndStartSuccessor {
                fingerprint,
                window_id,
            } => {
                let mut fixed_wizard = session.wizard.clone();
                fixed_wizard.holder_decision = None;
                fixed_wizard.error = None;
                fixed_wizard.apply(gwt::LaunchWizardAction::Submit);
                let Some(LaunchWizardCompletion::Launch(fixed_request)) =
                    fixed_wizard.completion.take()
                else {
                    let error = "The fixed successor launch configuration is no longer available"
                        .to_string();
                    Self::log_launch_wizard_error(
                        &session,
                        action_stage,
                        action_label,
                        requested_agent_id.as_deref(),
                        &error,
                    );
                    session.wizard.error = Some(error);
                    self.store_launch_wizard(session);
                    return vec![self.launch_wizard_state_outbound(context)];
                };
                let LaunchWizardLaunchRequest::Agent(mut fixed_config) = *fixed_request else {
                    let error =
                        "Manual holder handoff requires a fixed Agent launch target".to_string();
                    Self::log_launch_wizard_error(
                        &session,
                        action_stage,
                        action_label,
                        requested_agent_id.as_deref(),
                        &error,
                    );
                    session.wizard.error = Some(error);
                    self.store_launch_wizard(session);
                    return vec![self.launch_wizard_state_outbound(context)];
                };
                let Some(intent) = session.manual_holder_intent.clone().filter(|intent| {
                    intent.fingerprint == *fingerprint
                        && self.manual_holder_durable_identity_is_exact(intent)
                        && intent.local_window_id.as_deref() == Some(window_id.as_str())
                        && intent.local_runtime_incarnation.is_some_and(|incarnation| {
                            self.runtimes
                                .get(window_id)
                                .is_some_and(|runtime| runtime.incarnation == incarnation)
                        })
                        && self
                            .active_agent_sessions
                            .get(window_id)
                            .is_some_and(|active| {
                                active.session_id == intent.predecessor.session_id
                                    && self.window_lookup.contains_key(window_id)
                                    && self.window_is_live(window_id)
                            })
                }) else {
                    let error = "The current holder changed; review the refreshed launch decision."
                        .to_string();
                    Self::log_launch_wizard_error(
                        &session,
                        action_stage,
                        action_label,
                        requested_agent_id.as_deref(),
                        &error,
                    );
                    session.wizard.error = Some(error);
                    self.store_launch_wizard(session);
                    return vec![self.launch_wizard_state_outbound(context)];
                };
                // The expected identity describes the user's choice. The
                // project owner performs the exact stop, handoff and preflight.
                fixed_config.execution_intent = gwt_agent::ExecutionLaunchIntent::ManualSuccessor {
                    operation_id: intent.operation_id,
                    expected_binding: intent.predecessor.execution_binding.identity.clone(),
                    expected_predecessor: Some(Box::new(intent.predecessor)),
                    expected_runtime: intent.runtime_proof,
                    predecessor_kind: intent.predecessor_kind,
                };
                session.wizard.holder_decision = None;
                session.wizard.error = None;
                session.wizard.completion = Some(LaunchWizardCompletion::Launch(Box::new(
                    LaunchWizardLaunchRequest::Agent(fixed_config),
                )));
                apply_action = false;
            }
            _ => {}
        }
        if apply_action
            && !session.wizard.launch_materialization_pending
            && matches!(action, gwt::LaunchWizardAction::Submit)
        {
            let retained = self
                .pending_launch_completions
                .values()
                .find_map(|pending| {
                    let original = pending.manual_wizard.as_ref()?;
                    (original.wizard_id == session.wizard_id
                        && original.project_context == *context
                        && pending.current.load(std::sync::atomic::Ordering::Acquire))
                    .then(|| pending.manual_request.clone())
                    .flatten()
                });
            if let Some(super::RemoteOwnerLaunchRequest::Agent { config, .. }) = retained {
                let mut draft = session.wizard.clone();
                draft.apply(gwt::LaunchWizardAction::Submit);
                let unchanged = match draft.completion.take() {
                    Some(LaunchWizardCompletion::Launch(request)) => match *request {
                        LaunchWizardLaunchRequest::Agent(mut current) => {
                            // A fresh form decision timestamp is not a settings edit.
                            current.permission_decision.decided_at =
                                config.permission_decision.decided_at;
                            current.execution_intent = config.execution_intent.clone();
                            matches!((serde_json::to_value(current), serde_json::to_value(&config)),
                                (Ok(current), Ok(original)) if current == original)
                        }
                        _ => false,
                    },
                    _ => false,
                };
                if !unchanged {
                    session.wizard.error = Some("The retained successor has different launch settings. Restore its original settings before retrying, or cancel this launch.".into());
                    self.store_launch_wizard(session);
                    return vec![self.launch_wizard_state_outbound(context)];
                }
                session.wizard.completion = Some(LaunchWizardCompletion::Launch(Box::new(
                    LaunchWizardLaunchRequest::Agent(config),
                )));
                apply_action = false;
            }
        }
        if apply_action {
            session.wizard.apply(action);
        }
        let automatic_agent_launch = match session.wizard.completion.as_ref() {
            Some(LaunchWizardCompletion::Launch(request)) => match request.as_ref() {
                LaunchWizardLaunchRequest::Agent(config)
                    if matches!(
                        config.execution_intent,
                        gwt_agent::ExecutionLaunchIntent::Automatic
                    ) =>
                {
                    Some(config.as_ref().clone())
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(automatic_agent_launch) = automatic_agent_launch {
            match self.manual_launch_generation_disposition(&session, &automatic_agent_launch) {
                Ok(super::ManualLaunchGenerationDisposition::NotApplicable)
                | Ok(super::ManualLaunchGenerationDisposition::Genesis) => {}
                Ok(super::ManualLaunchGenerationDisposition::Prepare(preparation)) => {
                    if let Some(LaunchWizardCompletion::Launch(request)) =
                        session.wizard.completion.as_mut()
                    {
                        if let LaunchWizardLaunchRequest::Agent(config) = request.as_mut() {
                            config.execution_intent =
                                gwt_agent::ExecutionLaunchIntent::ManualSuccessor {
                                    operation_id: preparation.operation_id,
                                    expected_binding: preparation.expected_binding,
                                    expected_predecessor: preparation
                                        .expected_session
                                        .map(Box::new),
                                    expected_runtime: preparation.expected_runtime,
                                    predecessor_kind: preparation.predecessor_kind,
                                };
                        }
                    }
                }
                Ok(super::ManualLaunchGenerationDisposition::ExistingSuccessorWindow(
                    window_id,
                )) => {
                    session.wizard.completion =
                        Some(LaunchWizardCompletion::FocusWindow { window_id });
                }
                // Add Agent leaves the proven live holder in place. Normal
                // Manual Launch still requires an exact replacement decision.
                Ok(super::ManualLaunchGenerationDisposition::ConfirmLive(_))
                    if session.origin == super::LaunchWizardOrigin::AddAgent => {}
                Ok(super::ManualLaunchGenerationDisposition::ConfirmLive(intent)) => {
                    let summary = format!(
                        "{} · Session {}",
                        intent.predecessor.agent_id.display_name(),
                        intent.predecessor.session_id
                    );
                    session.wizard.holder_decision = Some(intent.decision_view(summary));
                    session.manual_holder_intent = Some(intent);
                    session.wizard.completion = None;
                }
                Ok(super::ManualLaunchGenerationDisposition::Conflict(error))
                | Ok(super::ManualLaunchGenerationDisposition::Unknown(error))
                | Err(error) => {
                    session.wizard.error = Some(error);
                    session.wizard.completion = None;
                }
            }
        }
        if let Some(error) = session.wizard.error.as_deref() {
            Self::log_launch_wizard_error(
                &session,
                action_stage,
                action_label,
                requested_agent_id.as_deref(),
                error,
            );
        }

        match session.wizard.completion.take() {
            Some(LaunchWizardCompletion::UpdateAgent {
                agent_id,
                mut config,
            }) => {
                config
                    .working_dir
                    .get_or_insert(context.project_root.clone());
                let wizard_id = session.wizard_id.clone();
                let config_path = self.profile_config_path.clone();
                let proxy = self.proxy.for_project(context.clone());
                gwt_core::named_thread::spawn("gwt-launch", move || {
                    let result = run_wizard_agent_update(
                        &agent_id,
                        &config,
                        config_path.as_deref(),
                        WIZARD_AGENT_UPDATE_TIMEOUT,
                    );
                    proxy.send(UserEvent::LaunchWizardAgentUpdated {
                        wizard_id,
                        result: Box::new(result),
                    });
                });
                self.store_launch_wizard(session);
                vec![self.launch_wizard_state_outbound(context)]
            }
            Some(LaunchWizardCompletion::Cancelled) => {
                let retained =
                    self.pending_launch_completions
                        .iter()
                        .find_map(|(window_id, pending)| {
                            pending
                                .manual_wizard
                                .as_ref()
                                .filter(|original| original.wizard_id == session.wizard_id)
                                .map(|_| window_id.clone())
                        });
                if let Some(window_id) = retained {
                    if let Some(pending) = self.pending_launch_completions.remove(&window_id) {
                        pending
                            .current
                            .store(false, std::sync::atomic::Ordering::Release);
                        let owner_id = pending.owner_pane_id.clone();
                        let operation_id = pending.operation_id.clone();
                        let client = pending.client_cell.clone();
                        let ack = pending.cancel_ack.clone();
                        let _ = self.blocking_tasks.try_spawn(move || {
                            if let Ok(executor) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                                if let Err(error) = executor.block_on(super::cancel_remote_owner_launch(&owner_id, &operation_id, &client, &ack)) {
                                    tracing::warn!(%error, "cancelled manual successor requires exact reconciliation");
                                }
                            }
                        });
                    }
                }
                vec![self.launch_wizard_state_broadcast(context, None)]
            }
            Some(LaunchWizardCompletion::FocusWindow { window_id }) => {
                let Some(address) = self.window_lookup.get(&window_id).cloned() else {
                    let error = "The selected session window is no longer available".to_string();
                    Self::log_launch_wizard_error(
                        &session,
                        "focus_window",
                        action_label,
                        requested_agent_id.as_deref(),
                        &error,
                    );
                    session.wizard.error = Some(error);
                    self.store_launch_wizard(session);
                    return vec![self.launch_wizard_state_outbound(context)];
                };
                let Some(tab) = self.tab_mut(&address.tab_id) else {
                    let error = "Project tab not found".to_string();
                    Self::log_launch_wizard_error(
                        &session,
                        "focus_window",
                        action_label,
                        requested_agent_id.as_deref(),
                        &error,
                    );
                    session.wizard.error = Some(error);
                    self.store_launch_wizard(session);
                    return vec![self.launch_wizard_state_outbound(context)];
                };
                if !tab.workspace.focus_window(&address.raw_id) {
                    let error = "The selected session window is no longer available".to_string();
                    Self::log_launch_wizard_error(
                        &session,
                        "focus_window",
                        action_label,
                        requested_agent_id.as_deref(),
                        &error,
                    );
                    session.wizard.error = Some(error);
                    self.store_launch_wizard(session);
                    return vec![self.launch_wizard_state_outbound(context)];
                }
                let _ = self.persist();
                let mut events = vec![self.workspace_state_broadcast(context)];
                events.push(self.launch_wizard_state_broadcast(context, None));
                events
            }
            Some(LaunchWizardCompletion::ResolveRuntime(_config)) => {
                let Some(project_root) = self
                    .tab(&session.tab_id)
                    .map(|tab| tab.project_root.clone())
                else {
                    let error = "Project tab not found".to_string();
                    Self::log_launch_wizard_error(
                        &session,
                        "resolve_runtime",
                        action_label,
                        requested_agent_id.as_deref(),
                        &error,
                    );
                    session.wizard.error = Some(error);
                    self.store_launch_wizard(session);
                    return vec![self.launch_wizard_state_outbound(context)];
                };
                let wizard_id = session.wizard_id.clone();
                let branch_name = session.wizard.branch_name.clone();
                let cache = self.launch_wizard_cache.clone();
                let proxy = self.proxy.clone();
                session
                    .wizard
                    .mark_runtime_resolution_pending("Preparing runtime context...");
                gwt_core::named_thread::spawn("gwt-launch", move || {
                    let result = resolve_launch_wizard_runtime_context_hydration(
                        &project_root,
                        branch_name,
                        cache,
                    );
                    proxy.send(UserEvent::LaunchWizardRuntimeResolved {
                        wizard_id,
                        result: Box::new(result),
                    });
                });
                self.store_launch_wizard(session);
                vec![self.launch_wizard_state_outbound(context)]
            }
            Some(LaunchWizardCompletion::Launch(config)) => {
                if let Some(save_context) = session.scheduler_profile_save.clone() {
                    return self.save_scheduler_profile_from_launch_request(
                        session,
                        save_context,
                        *config,
                    );
                }
                session
                    .wizard
                    .mark_launch_materialization_pending("Preparing worktree...");
                self.project_state_mut(context)
                    .expect("current wizard project")
                    .pending_launch_wizard_materializations
                    .insert(session.wizard_id.clone(), session.clone());
                self.proxy
                    .send(UserEvent::LaunchWizardLaunchMaterializationRequested {
                        wizard_id: session.wizard_id.clone(),
                        client_id: client_id.map(str::to_string),
                        config,
                    });
                self.store_launch_wizard(session);
                vec![self.launch_wizard_state_outbound(context)]
            }
            None => {
                self.store_launch_wizard(session);
                vec![self.launch_wizard_state_outbound(context)]
            }
        }
    }

    pub(crate) fn handle_launch_wizard_launch_materialization_requested(
        &mut self,
        wizard_id: String,
        client_id: Option<String>,
        config: LaunchWizardLaunchRequest,
    ) -> Vec<OutboundEvent> {
        let Some(pending_session) = self.project_states.values_mut().find_map(|state| {
            state
                .pending_launch_wizard_materializations
                .remove(&wizard_id)
        }) else {
            return Vec::new();
        };
        let context = pending_session.project_context.clone();
        if !self.project_context_is_current(&context) {
            return Vec::new();
        }
        let owns_visible_slot = self
            .launch_wizard_for(&context)
            .is_some_and(|session| session.wizard_id == wizard_id);
        let mut session = if owns_visible_slot {
            self.take_launch_wizard(&context)
                .expect("matching visible launch wizard")
        } else {
            pending_session
        };
        let scheduler_project_root = session
            .scheduler_launch_issue_number
            .and_then(|_| self.tab(&session.tab_id))
            .map(|tab| tab.project_root.clone());

        let retry_window = self.pending_launch_completions.iter().find_map(|(window, pending)| {
            if !pending.current.load(std::sync::atomic::Ordering::Acquire)
                || pending.context.as_ref() != Some(&context)
                || self.window_lifecycle_generations.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner).get(window).copied() != Some(pending.generation) {
                return None;
            }
            pending.manual_wizard.as_ref().filter(|original| {
                original.wizard_id == wizard_id && original.project_context == context
            }).and(pending.manual_request.as_ref()).and_then(|request| match (request, &config) {
                (super::RemoteOwnerLaunchRequest::Agent { config: original, .. }, LaunchWizardLaunchRequest::Agent(current))
                    if matches!((serde_json::to_value(original), serde_json::to_value(current)),
                        (Ok(original), Ok(current)) if original == current) => Some(window.clone()),
                _ => None,
            })
        });
        if let Some(window_id) = retry_window {
            let mut pending = self.pending_launch_completions.remove(&window_id).unwrap();
            let request = pending.manual_request.clone().unwrap();
            let requested_agent = match &request {
                super::RemoteOwnerLaunchRequest::Agent { config, .. } => {
                    config.agent_id.command().to_string()
                }
                _ => unreachable!(),
            };
            let result = self.queue_project_owner_launch_request(
                &context,
                window_id.clone(),
                Some(pending.generation),
                pending.operation_id.clone(),
                request,
            );
            match result {
                Ok(mut events) => {
                    self.pending_launch_completions
                        .get_mut(&window_id)
                        .unwrap()
                        .manual_wizard = Some(session.clone());
                    if owns_visible_slot {
                        self.store_launch_wizard(session);
                        events.push(self.launch_wizard_state_outbound(&context));
                    }
                    events.extend(self.status_events(
                        window_id,
                        WindowProcessStatus::Starting,
                        Some("Launching...".into()),
                    ));
                    return events;
                }
                Err(error) => {
                    pending.manual_wizard = Some(session.clone());
                    self.pending_launch_completions.insert(window_id, pending);
                    return self.finish_launch_wizard_agent_spawn(
                        session,
                        owns_visible_slot,
                        &requested_agent,
                        Err(error),
                    );
                }
            }
        }

        match config {
            LaunchWizardLaunchRequest::Agent(config) => self.materialize_launch_wizard_agent_with(
                session,
                owns_visible_slot,
                config,
                move |runtime, session, config| {
                    let workspace_resume_context = session.workspace_resume_context.clone();
                    // A human adding a second implementation from Issues uses
                    // the same owner route as Add Agent, without taking over
                    // the running implementation's Monitor feedback.
                    let monitor_issue = session.scheduler_launch_issue_number.filter(|_| {
                        runtime
                            .live_agent_window_for_work(
                                &session.tab_id,
                                config.branch.as_deref(),
                                config.working_dir.as_deref(),
                            )
                            .is_none()
                    });
                    let launch_feedback_context =
                        client_id.map(|client_id| LaunchFeedbackContext {
                            client_id,
                            title: if session.wizard.wizard_mode == gwt::LaunchWizardMode::StartWork
                            {
                                "Start Work".to_string()
                            } else {
                                "Launch Agent".to_string()
                            },
                            scheduler_issue_number: monitor_issue,
                            scheduler_delivery_id: None,
                            scheduler_project_root: scheduler_project_root.clone(),
                            scheduler_session_mode: Some(config.session_mode),
                            scheduler_autonomous_handoff: None,
                            scheduler_autonomous_submit_started: false,
                            scheduler_review_dispatch: false,
                            pending_review_dispatch: None,
                        });
                    let agent_member_id = session.wizard.issue_plan_place().map(str::to_string);
                    let alongside = (session.origin == super::LaunchWizardOrigin::AddAgent
                        // One press never adds a second agent: it shows the
                        // one that already works there.
                        || (session.scheduler_launch_issue_number.is_some()
                            && monitor_issue.is_none()
                            && !session.wizard.starts_in_one_go()))
                        && config.session_mode == gwt_agent::SessionMode::Normal
                        && matches!(
                            config.execution_intent,
                            gwt_agent::ExecutionLaunchIntent::Automatic
                        );
                    if agent_member_id.is_some() || alongside {
                        runtime.spawn_requested_agent_window(
                            &session.tab_id,
                            *config,
                            workspace_resume_context,
                            launch_feedback_context,
                            agent_member_id,
                            alongside,
                        )
                    } else if let Some(target) = session.agent_kanban_target.clone() {
                        runtime.spawn_agent_window_in_agent_kanban(
                            &session.tab_id,
                            *config,
                            workspace_resume_context,
                            launch_feedback_context,
                            target,
                        )
                    } else if let Some(launch_feedback_context) = launch_feedback_context {
                        runtime.spawn_agent_window_with_feedback(
                            &session.tab_id,
                            *config,
                            workspace_resume_context,
                            launch_feedback_context,
                        )
                    } else {
                        runtime.spawn_agent_window(
                            &session.tab_id,
                            *config,
                            workspace_resume_context,
                        )
                    }
                },
            ),
            LaunchWizardLaunchRequest::Shell(config) => {
                match self.spawn_wizard_shell_window(&session.tab_id, *config) {
                    Ok(mut events) => {
                        if owns_visible_slot {
                            events.insert(0, self.launch_wizard_state_broadcast(&context, None));
                        }
                        events
                    }
                    Err(error) => {
                        Self::log_launch_wizard_error(
                            &session,
                            "spawn_shell_window",
                            "submit",
                            None,
                            &error,
                        );
                        session.wizard.clear_launch_materialization_pending();
                        session.wizard.error = Some(error);
                        if owns_visible_slot {
                            self.store_launch_wizard(session);
                            vec![self.launch_wizard_state_outbound(&context)]
                        } else {
                            Vec::new()
                        }
                    }
                }
            }
        }
    }

    pub(super) fn materialize_launch_wizard_agent_with<F>(
        &mut self,
        mut session: LaunchWizardSession,
        owns_visible_slot: bool,
        config: Box<gwt_agent::LaunchConfig>,
        spawn: F,
    ) -> Vec<OutboundEvent>
    where
        F: FnOnce(
            &mut Self,
            &LaunchWizardSession,
            Box<gwt_agent::LaunchConfig>,
        ) -> Result<Vec<OutboundEvent>, String>,
    {
        let context = session.project_context.clone();
        if !self.project_context_is_current(&context) {
            return Vec::new();
        }
        let requested_agent_id = config.agent_id.command().to_string();
        let execution_intent = config.execution_intent.clone();
        let checking = |runtime: &Self| -> HashSet<String> {
            runtime
                .inflight_launches
                .values()
                .map(|(marker, _)| marker.clone())
                .filter(|marker| marker.starts_with(super::launch::PERMISSION_CHECK_PREFIX))
                .collect()
        };
        let before = checking(self);
        let spawn_result = spawn(self, &session, config);
        // The tool's permissions are being checked, so nothing started yet.
        // The screen keeps what was written until the answer is known.
        if let (Ok(_), Some(marker)) = (&spawn_result, checking(self).difference(&before).next()) {
            self.permission_check_wizards
                .insert(marker.clone(), session.wizard_id.clone());
            if !owns_visible_slot {
                return Vec::new();
            }
            session
                .wizard
                .mark_launch_materialization_pending("Checking what the tool may do...");
            self.store_launch_wizard(session);
            return vec![self.launch_wizard_state_outbound(&context)];
        }
        self.settle_launch_wizard_agent_spawn(
            session,
            owns_visible_slot,
            requested_agent_id.as_str(),
            &execution_intent,
            spawn_result,
        )
    }

    pub(super) fn settle_launch_wizard_agent_spawn(
        &mut self,
        session: LaunchWizardSession,
        owns_visible_slot: bool,
        requested_agent_id: &str,
        execution_intent: &gwt_agent::ExecutionLaunchIntent,
        spawn_result: Result<Vec<OutboundEvent>, String>,
    ) -> Vec<OutboundEvent> {
        let context = session.project_context.clone();
        let manual_operation = match execution_intent {
            gwt_agent::ExecutionLaunchIntent::ManualSuccessor { operation_id, .. }
                if matches!(
                    session.origin,
                    super::LaunchWizardOrigin::ManualLaunchAgent
                        | super::LaunchWizardOrigin::AddAgent
                ) =>
            {
                Some(operation_id.clone())
            }
            _ => None,
        };
        let spawn_result = match spawn_result {
            Ok(mut events) => {
                if let Some(pending) = manual_operation.as_deref().and_then(|operation| {
                    self.pending_launch_completions
                        .values_mut()
                        .find(|pending| {
                            pending.operation_id == operation
                                && pending.context.as_ref() == Some(&context)
                                && pending.manual_request.is_some()
                        })
                }) {
                    pending.manual_wizard = Some(session.clone());
                    if owns_visible_slot {
                        self.store_launch_wizard(session);
                        events.push(self.launch_wizard_state_outbound(&context));
                    }
                    return events;
                }
                Ok(events)
            }
            Err(error) => Err(error),
        };
        self.finish_launch_wizard_agent_spawn(
            session,
            owns_visible_slot,
            requested_agent_id,
            spawn_result,
        )
    }

    pub(super) fn finish_launch_wizard_agent_spawn(
        &mut self,
        mut session: LaunchWizardSession,
        owns_visible_slot: bool,
        requested_agent_id: &str,
        spawn_result: Result<Vec<OutboundEvent>, String>,
    ) -> Vec<OutboundEvent> {
        let context = session.project_context.clone();
        if !self.project_context_is_current(&context) {
            return Vec::new();
        }
        match spawn_result {
            Ok(mut events) => {
                if owns_visible_slot {
                    events.insert(0, self.launch_wizard_state_broadcast(&context, None));
                }
                events
            }
            Err(error) => {
                Self::log_launch_wizard_error(
                    &session,
                    "spawn_agent_window",
                    "submit",
                    Some(requested_agent_id),
                    &error,
                );
                session.wizard.clear_launch_materialization_pending();
                session.wizard.error = Some(error);
                if owns_visible_slot {
                    self.store_launch_wizard(session);
                    vec![self.launch_wizard_state_outbound(&context)]
                } else {
                    Vec::new()
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn prepare_manual_successor_before_pane(
        &self,
        project_root: &Path,
        config: &mut Box<gwt_agent::LaunchConfig>,
    ) -> Result<(), String> {
        gwt::project_runtime::continuation::prepare_manual_successor_before_pane(
            project_root,
            &self.sessions_dir,
            self.agent_capability_issuer.as_ref(),
            config.as_mut(),
            false,
        )
        .map(drop)
    }

    pub(super) fn save_scheduler_profile_from_launch_request(
        &mut self,
        mut session: LaunchWizardSession,
        save_context: SchedulerProfileSaveContext,
        config: LaunchWizardLaunchRequest,
    ) -> Vec<OutboundEvent> {
        let context = session.project_context.clone();
        if !self.project_context_is_current(&context) {
            return Vec::new();
        }
        let SchedulerProfileSaveContext {
            client_id,
            issue_number,
            pool: opened_pool,
            sets,
        } = save_context;
        let LaunchWizardLaunchRequest::Agent(config) = config else {
            session.wizard.error =
                Some("Scheduler settings require an agent launch target".to_string());
            self.store_launch_wizard(session);
            return vec![self.launch_wizard_state_outbound(&context)];
        };
        let Some(project_root) = self
            .tab(&session.tab_id)
            .map(|tab| tab.project_root.clone())
        else {
            session.wizard.error = Some("Project tab not found".to_string());
            self.store_launch_wizard(session);
            return vec![self.launch_wizard_state_outbound(&context)];
        };
        let prefs_path = gwt::scheduler_prefs_path_for_repo_path(&project_root);
        let launch_profile = gwt::SchedulerLaunchProfile::from(config.as_ref());
        // Issue #4911: the settings form saves every Agent Settings set, in
        // order; the open one is the profile this request carries.
        let sets = sets.map(|sets| sets.resolved(Some(launch_profile.clone()), true));
        if let Some(error) = sets.as_deref().and_then(agent_settings_duplicate_error) {
            session.wizard.error = Some(error);
            self.store_launch_wizard(session);
            return vec![self.launch_wizard_state_outbound(&context)];
        }
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            std::time::Instant::now() + std::time::Duration::from_millis(250),
        );
        let saved = gwt::mutate_scheduler_prefs_recovering(
            &prefs_path,
            &gwt::SchedulerPrefs::recovery_default(),
            |prefs| {
                // Issue #4911 AC-8: compared under the prefs lock, so a pool
                // written since the form opened is never replaced unseen.
                if sets.is_some() && prefs.launch_profile_pool() != opened_pool {
                    return Err(AGENT_SETTINGS_CHANGED_ELSEWHERE_REASON.to_string());
                }
                if prefs.advance_effect_authority_epoch().is_none() {
                    return Err(
                        "Failed to save the scheduler settings: authority epoch overflow"
                            .to_string(),
                    );
                }
                if let Some(profiles) = sets.as_ref() {
                    gwt::agent_names::validate_registered_profiles(prefs, profiles)?;
                }
                match sets {
                    Some(sets) => prefs.set_launch_profile_pool(sets),
                    // SPEC #3914 FR-003 / Issue #4079 AC-1: the per-Issue
                    // Agent Settings save is a switch, so it writes the pool
                    // head (and the `launch_profile` mirror the Monitor
                    // launches from). Upserting by provider left the head —
                    // and therefore the effective agent — untouched whenever
                    // the chosen provider already sat further down the pool.
                    None => prefs.set_head_launch_profile(launch_profile),
                }
                let mut monitor =
                    gwt::SchedulerState::with_prefs(gwt::SchedulerConfig::default(), prefs.clone());
                monitor.set_launch_profile_pool(prefs.launch_profile_pool());
                *prefs = monitor.prefs();
                Ok(())
            },
        );
        match saved {
            Ok((_, Ok(()))) => {}
            Ok((_, Err(error))) => {
                session.wizard.error = Some(error);
                self.store_launch_wizard(session);
                return vec![self.launch_wizard_state_outbound(&context)];
            }
            Err(error) => {
                session.wizard.error =
                    Some(format!("Failed to save the scheduler settings: {error}"));
                self.store_launch_wizard(session);
                return vec![self.launch_wizard_state_outbound(&context)];
            }
        }
        let mut events = vec![
            self.launch_wizard_state_broadcast(&context, None),
            OutboundEvent::reply(
                &client_id,
                BackendEvent::SchedulerToast {
                    host_notice: false,
                    notification_transition: None,
                    notification_transition_id: None,
                    level: "info".to_string(),
                    message: gwt::notices::SETTINGS_SAVED.to_string(),
                    issue_number,
                },
            ),
        ];
        events.extend(self.local_scheduler_events_for(&context, Some(&client_id), |_| {}));
        events
    }

    pub(crate) fn handle_launch_wizard_agent_updated(
        &mut self,
        wizard_id: String,
        result: Result<gwt::AgentOption, String>,
    ) -> Vec<OutboundEvent> {
        let refresh = result.is_ok();
        let context = self.project_states.values().find_map(|state| {
            state
                .launch_wizard
                .as_ref()
                .filter(|session| session.wizard_id == wizard_id)
                .map(|session| session.project_context.clone())
        });
        let event = context.and_then(|context| {
            let mut session = self.take_launch_wizard(&context)?;
            session.wizard.finish_agent_update(result);
            self.store_launch_wizard(session);
            Some(self.launch_wizard_state_outbound(&context))
        });
        // The pool view reads the cache: render before starting a Loading slot.
        // Refresh remains Host-wide, even if the form was closed.
        if refresh {
            self.launch_wizard_cache.refresh_agent_options();
        }
        event.into_iter().collect()
    }

    pub(crate) fn handle_launch_wizard_runtime_resolved(
        &mut self,
        wizard_id: String,
        result: Result<LaunchWizardHydration, String>,
    ) -> Vec<OutboundEvent> {
        let Some(context) = self.project_context_for_wizard(&wizard_id) else {
            return Vec::new();
        };
        let Some(mut session) = self.take_launch_wizard(&context) else {
            return Vec::new();
        };
        if session.wizard_id != wizard_id {
            self.store_launch_wizard(session);
            return Vec::new();
        }
        match result {
            Ok(mut hydration) => {
                // Issue #4911: the Runtime step proposes where the open Agent
                // Settings set runs, so it starts from that set's own saved
                // runtime rather than from the last launch in this repository.
                if let Some(open_set) = session
                    .scheduler_profile_save
                    .as_ref()
                    .and_then(|save_context| save_context.sets.as_ref())
                    .and_then(|sets| sets.profiles.get(sets.active))
                {
                    hydration.previous_profiles = hydration
                        .previous_profiles
                        .map(|profiles| profiles.with_repo_local(Some(open_set.clone().into())));
                }
                session.wizard.apply_runtime_context(hydration);
                let auto_submit = session
                    .auto_submit_after_runtime_resolution
                    .take()
                    .filter(|_| session.wizard.error.is_none());
                self.store_launch_wizard(session);
                if let Some(client_id) = auto_submit {
                    return self.handle_launch_wizard_action_for_client(
                        &context,
                        Some(&client_id),
                        gwt::LaunchWizardAction::Submit,
                    );
                }
                vec![self.launch_wizard_state_outbound(&context)]
            }
            Err(error) => {
                Self::log_launch_wizard_error(
                    &session,
                    "resolve_runtime",
                    "runtime_resolved",
                    None,
                    &error,
                );
                session.wizard.set_hydration_error(error);
                self.store_launch_wizard(session);
                vec![self.launch_wizard_state_outbound(&context)]
            }
        }
    }
}

/// The place that a launch on `issue_number` takes, and the tools it can start
/// on: gwt's own choice first, then the project's tools in the order they are
/// tried. One that cannot start stays on the list with the reason. Settings
/// that cannot be read offer nothing, which leaves the launch on the settings
/// form.
///
/// A start `from_queue` takes no place here: gwt gives it one as it gives the
/// queue's own launches, which also frees the places of agents that ended.
pub(super) fn issue_plan_tools(
    project_root: &Path,
    issue_number: u64,
    installed: &[String],
    from_queue: bool,
) -> (Option<String>, Vec<gwt::LaunchWizardToolCandidate>) {
    let Ok(prefs) =
        gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
    else {
        return Default::default();
    };
    let Some(roster) = prefs.agent_roster.as_ref() else {
        return Default::default();
    };
    let project_key = prefs.agent_registry_project_key.as_deref().unwrap_or("");
    let places = || {
        roster.members.iter().filter(|member| {
            !member.belongs_to_another_project(project_key)
                && member.implementation_eligible()
                && !member.left_out
        })
    };
    let free = places().find(|member| member.assignment.is_none());
    // Without a free one, the list still says which tools there are.
    let Some(place) = free.or_else(|| places().next()) else {
        return Default::default();
    };
    let is_installed = |tool: &str| {
        gwt_agent::resolve_agent_id(tool).is_some_and(|agent| {
            installed
                .iter()
                .any(|id| gwt_agent::resolve_agent_id(id).as_ref() == Some(&agent))
        })
    };
    let full = (free.is_none() && !from_queue).then(|| gwt::agent_names::NO_FREE_PLACE.to_string());
    let profile = |only: Option<&str>| {
        let member = &place.agent_member_id;
        let candidate = match only {
            Some(tool) => prefs.member_launch_candidate_by_hand(member, Some(issue_number), tool),
            None => prefs.member_launch_candidate_with_tool_filter(
                member,
                Some(issue_number),
                is_installed,
            ),
        };
        candidate
            .filter(|candidate| {
                is_installed(&candidate.agent_id)
                    && only.is_none_or(|only| only == candidate.agent_id)
            })
            .map(|candidate| {
                gwt::LaunchWizardPreviousProfile::from(with_environment_runtime(
                    &prefs,
                    candidate,
                    Some(issue_number),
                ))
            })
    };
    let own = profile(None);
    let mut offered = prefs.tools_for_issue(issue_number);
    // One gwt no longer works with is no choice (tools-and-accounts FR-055).
    // A person chooses a local model as the account of the start.
    offered.retain(|(tool, _)| {
        !gwt::execution_environments::is_retired(tool) && !local_models::is_local_model(tool)
    });
    let mut tools = vec![gwt::LaunchWizardToolCandidate {
        tool: None,
        unavailable_reason: full.clone().or_else(|| {
            let why = if offered.is_empty() {
                "This project has no tool to start with. Look in Tools and accounts."
            } else {
                "No tool can start this work now."
            };
            own.is_none().then(|| why.to_string())
        }),
        profile: own,
    }];
    for (tool, reason) in offered {
        let name = gwt_agent::resolve_agent_id(&tool)
            .map_or_else(|| tool.clone(), |agent| agent.display_name().to_string());
        let profile = profile(Some(&tool));
        let unavailable_reason = full.clone().or_else(|| {
            if !is_installed(&tool) {
                Some(format!("{name} is not installed on this computer."))
            } else if profile.is_none() {
                reason.or_else(|| Some(format!("{name} cannot start this work now.")))
            } else {
                None
            }
        });
        tools.push(gwt::LaunchWizardToolCandidate {
            tool: Some(tool),
            unavailable_reason,
            profile,
        });
    }
    let place = free
        .filter(|_| !from_queue)
        .map(|member| member.agent_member_id.clone());
    (place, tools)
}

fn agent_settings_launch_defaults(
    project_root: &Path,
    previous: gwt::LaunchWizardPreviousProfiles,
) -> gwt::LaunchWizardPreviousProfiles {
    let pool = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(project_root))
        .map(|prefs| prefs.launch_profile_pool())
        .unwrap_or_default();
    previous.with_agent_defaults(pool.into_iter().map(Into::into))
}

fn resolve_launch_wizard_runtime_context_hydration(
    project_root: &Path,
    branch_name: String,
    cache: LaunchWizardMemoryCache,
) -> Result<LaunchWizardHydration, String> {
    let (context_path, resolved_worktree_path) =
        launch_runtime_context_paths(project_root, &branch_name);
    let quick_start_entries = cache.quick_start_entries(&context_path, &branch_name);
    let previous_profiles =
        agent_settings_launch_defaults(project_root, cache.previous_profiles(&context_path));
    let agent_options = cache.agent_options();
    let (docker_context, docker_service_status) =
        detect_wizard_docker_context_and_status(&context_path);
    Ok(LaunchWizardHydration {
        selected_branch: None,
        normalized_branch_name: branch_name,
        worktree_path: resolved_worktree_path,
        quick_start_root: context_path,
        docker_context,
        docker_service_status,
        agent_options,
        quick_start_entries,
        previous_profiles: Some(previous_profiles),
        // Runtime re-resolution preserves picker candidates set at first hydration.
        open_branch_candidates: Vec::new(),
    })
}

/// The Docker services a launch in `project_root` can choose from, read from
/// the same checkout the launch reads.
pub(super) fn project_docker_services(project_root: &Path) -> Vec<String> {
    let (path, _) = launch_runtime_context_paths(project_root, "");
    detect_wizard_docker_context_and_status(&path)
        .0
        .map(|docker| docker.services)
        .unwrap_or_default()
}

fn launch_runtime_context_paths(
    project_root: &Path,
    branch_name: &str,
) -> (PathBuf, Option<PathBuf>) {
    let worktrees = launch_runtime_worktrees(project_root);
    if let Some(worktree_path) = worktrees
        .as_deref()
        .and_then(|worktrees| usable_worktree_path_for_branch(worktrees, branch_name))
    {
        return (worktree_path.clone(), Some(worktree_path));
    }
    if project_root_is_git_worktree(project_root) {
        return (project_root.to_path_buf(), None);
    }
    if let Some(default_worktree_path) = worktrees
        .as_deref()
        .and_then(default_runtime_detection_worktree_path)
    {
        return (default_worktree_path, None);
    }
    (project_root.to_path_buf(), None)
}

fn launch_runtime_worktrees(project_root: &Path) -> Option<Vec<gwt_git::WorktreeInfo>> {
    let main_repo_path = gwt_git::worktree::main_worktree_root(project_root).ok()?;
    gwt_git::WorktreeManager::new(&main_repo_path).list().ok()
}

fn project_root_is_git_worktree(project_root: &Path) -> bool {
    let output = gwt_core::process::hidden_command("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(project_root)
        .output();
    output.is_ok_and(|output| {
        output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true"
    })
}

fn default_runtime_detection_worktree_path(worktrees: &[gwt_git::WorktreeInfo]) -> Option<PathBuf> {
    ["develop", "main"]
        .iter()
        .find_map(|branch| usable_worktree_path_for_branch(worktrees, branch))
}

impl AppRuntime {
    pub(crate) fn spawn_wizard_shell_window(
        &mut self,
        tab_id: &str,
        config: ShellLaunchConfig,
    ) -> Result<Vec<OutboundEvent>, String> {
        let context = self
            .project_context(tab_id)
            .ok_or("Project tab not found")?;
        let tab = self.tab_mut(tab_id).ok_or("Project tab not found")?;
        let title = format!(
            "{} · {}",
            config.display_name,
            config.branch.as_deref().unwrap_or("work")
        );
        let window = tab
            .workspace
            .add_window_with_title(WindowPreset::Shell, title, false);
        tab.workspace
            .set_surface_owner(&window.id, Some(gwt::WindowSurfaceOwner::Agents));
        self.register_window(tab_id, &window.id);
        let window_id = combined_window_id(tab_id, &window.id);
        let generation = self
            .window_lifecycle_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&window_id)
            .copied();
        self.window_pty_statuses
            .insert(window_id.clone(), WindowProcessStatus::Starting);
        self.window_hook_states.remove(&window_id);
        let mut events = vec![self.workspace_state_broadcast(&context)];
        events.extend(self.status_events(
            window_id.clone(),
            WindowProcessStatus::Starting,
            Some("Launching...".into()),
        ));
        events.extend(self.queue_project_owner_shell(
            &context,
            window_id,
            generation,
            Box::new(config),
            false,
        )?);
        Ok(events)
    }

    pub(super) fn refresh_open_launch_wizard_from_cache(
        &mut self,
        project: &super::ProjectContext,
    ) {
        let Some(context) = self
            .launch_wizard_for(project)
            .map(|session| session.wizard.context.clone())
        else {
            return;
        };
        let agent_options = self.launch_wizard_cache.agent_options();
        let quick_start_entries = self
            .launch_wizard_cache
            .quick_start_entries(&context.quick_start_root, &context.normalized_branch_name);
        let Some(session) = self.launch_wizard_for_mut(project) else {
            return;
        };
        session.wizard.apply_hydration(LaunchWizardHydration {
            selected_branch: Some(context.selected_branch),
            normalized_branch_name: context.normalized_branch_name,
            worktree_path: context.worktree_path,
            quick_start_root: context.quick_start_root,
            docker_context: context.docker_context,
            docker_service_status: context.docker_service_status,
            agent_options,
            quick_start_entries,
            previous_profiles: None,
            // Cache refresh preserves picker candidates set at first hydration.
            open_branch_candidates: Vec::new(),
        });
    }
}

#[cfg(test)]
mod review_dispatch_tests {
    use super::build_review_dispatch_prompt;

    #[test]
    fn review_dispatch_prompt_is_adversarial_sha_bound_and_reports_back() {
        let dispatch = gwt::AutonomousReviewDispatch {
            issue_number: 42,
            pr_number: 99,
            reviewed_sha: "abc123".to_string(),
            required_criteria: vec!["AC-1".to_string()],
            criterion_texts: vec![
                ("AC-1".to_string(), "hook が exit 0 で終わる".to_string()),
                (
                    "AC-3".to_string(),
                    "[release-verification] 実機".to_string(),
                ),
            ],
            diff: "diff --git a/x b/x".to_string(),
            merged_evidence: None,
            linked_issue_kind: gwt::LinkedIssueKind::Spec,
            slice: None,
            design: None,
            bundle: Vec::new(),
        };
        let prompt = build_review_dispatch_prompt(&dispatch);
        assert!(
            prompt.contains("REFUTE"),
            "adversarial framing carried through"
        );
        assert!(prompt.contains("UNTRUSTED DATA"), "injection framing");
        assert!(
            prompt.contains("- AC-1: hook が exit 0 で終わる\n"),
            "required criterion with its text"
        );
        assert!(
            !prompt.contains("AC-3"),
            "deferred criterion is not required"
        );
        assert!(prompt.contains("abc123"), "bound to the reviewed SHA");
        assert!(
            prompt.contains("issue.monitor.review_verdict"),
            "instructs verdict report-back via the gwtd op"
        );
        assert!(prompt.contains("42"), "names the issue");
        assert!(prompt.contains("PR #99"), "names the reviewed PR");
        assert!(
            prompt.contains("--required --watch"),
            "waits for required CI"
        );
        assert!(
            prompt.contains("deferred"),
            "handles nonterminal publication"
        );
        assert!(
            prompt.contains("re-evaluate"),
            "refreshes the verdict after CI"
        );
        assert!(!prompt.contains("Design check"));

        // design-phase-agent FR-013: a project with a design catalog.
        let design = gwt::design_catalog::DesignBrief {
            reference: "origin/develop".into(),
            rules: "- UI-1 One state model: draw from it".into(),
            decisions: None,
            playbooks: Vec::new(),
        };
        let judged = build_review_dispatch_prompt(&gwt::AutonomousReviewDispatch {
            design: Some(design.clone()),
            ..dispatch
        });
        let check = judged
            .find(&gwt::design_catalog::review_prompt(&design))
            .expect("the design check");
        assert!(
            check
                < judged
                    .find("After producing the refreshed verdict")
                    .unwrap()
        );
    }
}

#[cfg(test)]
mod manual_successor_identity_tests {
    use super::manual_generation_operation_id;

    #[test]
    fn manual_successor_operation_id_is_generation_stable_across_runtime_incarnations() {
        let owner = gwt::cli::execution_state::ExecutionOwnerKey {
            kind: gwt::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 3547,
        };
        let binding = gwt_agent::ExecutionBindingIdentity {
            generation_id: "generation-1".to_string(),
            binding_id: "binding-1".to_string(),
            ledger_head_hash: "head-1".to_string(),
        };

        let before_runtime_replacement = manual_generation_operation_id(
            owner,
            &binding,
            gwt_agent::ManualLaunchSuccessorPredecessor::ExactTerminalActive,
            &[],
        );
        let after_runtime_replacement = manual_generation_operation_id(
            owner,
            &binding,
            gwt_agent::ManualLaunchSuccessorPredecessor::ExactTerminalActive,
            &[],
        );

        assert_eq!(before_runtime_replacement, after_runtime_replacement);
        assert!(before_runtime_replacement.contains("generation-1"));
        assert!(before_runtime_replacement.contains("head-1"));
    }
}

#[cfg(test)]
mod launch_agent_branch_resolution_tests {
    use std::{fs, path::Path};

    use tempfile::tempdir;

    use gwt::start_work::resolve_launch_agent_base_branch;

    const NO_BRANCHES_ERROR: &str =
        "No branches exist in this repository; create an initial commit first";

    #[test]
    fn issue_7536_prefetched_launch_base_must_still_match_integration_ref() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_committed_repo(&repo, "main");
        let facts = super::SchedulerLaunchSourceFacts {
            selection: Err(String::new()),
            handoff: Ok(None),
            base_branch: Some("main".into()),
            codex_preflight: Default::default(),
            answer_profile_expectation: None,
        };
        assert!(facts.base_branch_is_current(&repo));
        run_git(
            &repo,
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        assert!(!facts.base_branch_is_current(&repo));
        let develop = super::SchedulerLaunchSourceFacts {
            base_branch: Some("develop".into()),
            ..facts
        };
        assert!(develop.base_branch_is_current(&repo));
        run_git(&repo, &["update-ref", "-d", "refs/remotes/origin/develop"]);
        assert!(!develop.base_branch_is_current(&repo));
    }

    fn run_git(cwd: &Path, args: &[&str]) {
        let output = gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} in {} failed: {}",
            cwd.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn git_stdout(cwd: &Path, args: &[&str]) -> String {
        let output = gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} in {} failed: {}",
            cwd.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn init_committed_repo(repo: &Path, branch: &str) {
        fs::create_dir_all(repo).expect("create repository");
        run_git(repo, &["init", "-q", "-b", branch]);
        run_git(repo, &["config", "user.name", "Test User"]);
        run_git(repo, &["config", "user.email", "test@example.com"]);
        fs::write(repo.join("README.md"), "fixture\n").expect("write fixture");
        run_git(repo, &["add", "README.md"]);
        run_git(repo, &["commit", "-qm", "fixture"]);
    }

    fn init_bare_workspace(
        workspace: &Path,
        head_branch: &str,
        additional_branches: &[&str],
        checked_out_branch: Option<&str>,
    ) {
        fs::create_dir_all(workspace).expect("create workspace");
        let seed = workspace.join("seed");
        init_committed_repo(&seed, head_branch);
        for branch in additional_branches {
            run_git(&seed, &["branch", branch]);
        }

        let bare = workspace.join("repo.git");
        let bare_arg = bare.to_string_lossy().into_owned();
        run_git(workspace, &["init", "--bare", &bare_arg]);
        run_git(&seed, &["remote", "add", "origin", &bare_arg]);
        run_git(&seed, &["push", "-q", "origin", head_branch]);
        for branch in additional_branches {
            run_git(&seed, &["push", "-q", "origin", branch]);
        }

        let head_ref = format!("refs/heads/{head_branch}");
        run_git(&bare, &["symbolic-ref", "HEAD", &head_ref]);
        if let Some(branch) = checked_out_branch {
            let worktree = workspace.join(branch);
            let worktree_arg = worktree.to_string_lossy().into_owned();
            run_git(&bare, &["worktree", "add", "-q", &worktree_arg, branch]);
        }
    }

    fn init_empty_bare_workspace(workspace: &Path) {
        fs::create_dir_all(workspace).expect("create workspace");
        let bare = workspace.join("repo.git");
        let bare_arg = bare.to_string_lossy().into_owned();
        run_git(workspace, &["init", "--bare", &bare_arg]);
    }

    #[test]
    fn launch_agent_branch_resolution_prefers_checked_out_develop_in_container_workspace() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let workspace = temp.path().join("workspace");
        init_bare_workspace(&workspace, "main", &["develop"], Some("develop"));

        assert_eq!(
            resolve_launch_agent_base_branch(&workspace),
            Ok("develop".to_string())
        );
    }

    #[test]
    fn launch_agent_branch_resolution_uses_checked_out_main_without_develop() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let workspace = temp.path().join("workspace");
        init_bare_workspace(&workspace, "main", &[], Some("main"));

        assert_eq!(
            resolve_launch_agent_base_branch(&workspace),
            Ok("main".to_string())
        );
    }

    #[test]
    fn launch_agent_branch_resolution_preserves_existing_normal_current_branch() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_committed_repo(&repo, "feature/current");

        assert_eq!(
            resolve_launch_agent_base_branch(&repo),
            Ok("feature/current".to_string())
        );
    }

    #[test]
    fn launch_agent_branch_resolution_uses_existing_bare_head_without_default_worktree() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let workspace = temp.path().join("workspace");
        init_bare_workspace(&workspace, "master", &[], None);

        assert_eq!(
            resolve_launch_agent_base_branch(&workspace),
            Ok("master".to_string())
        );
    }

    #[test]
    fn launch_agent_branch_resolution_rejects_empty_bare_repository() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let workspace = temp.path().join("workspace");
        init_empty_bare_workspace(&workspace);

        assert_eq!(
            resolve_launch_agent_base_branch(&workspace),
            Err(NO_BRANCHES_ERROR.to_string())
        );
    }

    #[test]
    fn launch_agent_branch_resolution_rejects_unborn_current_branch() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("create repository");
        run_git(&repo, &["init", "-q", "-b", "future"]);

        assert_eq!(
            resolve_launch_agent_base_branch(&repo),
            Err(NO_BRANCHES_ERROR.to_string())
        );
    }

    #[test]
    fn launch_agent_branch_resolution_uses_develop_worktree_from_detached_head() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_committed_repo(&repo, "main");
        run_git(&repo, &["branch", "develop"]);
        let develop = temp.path().join("develop");
        let develop_arg = develop.to_string_lossy().into_owned();
        run_git(&repo, &["worktree", "add", "-q", &develop_arg, "develop"]);
        run_git(&repo, &["checkout", "-q", "--detach", "HEAD"]);

        assert_eq!(
            resolve_launch_agent_base_branch(&repo),
            Ok("develop".to_string())
        );
    }

    #[test]
    fn launch_agent_branch_resolution_falls_back_from_unusable_root_git_metadata() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let workspace = temp.path().join("workspace");
        init_bare_workspace(&workspace, "master", &[], None);
        fs::write(workspace.join(".git"), "gitdir: missing\n").expect("write broken gitdir");

        assert_eq!(
            resolve_launch_agent_base_branch(&workspace),
            Ok("master".to_string())
        );
    }

    #[test]
    fn launch_agent_branch_resolution_prefers_develop_when_project_root_is_bare() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let workspace = temp.path().join("workspace");
        init_bare_workspace(&workspace, "main", &["develop"], Some("develop"));

        assert_eq!(
            resolve_launch_agent_base_branch(&workspace.join("repo.git")),
            Ok("develop".to_string())
        );
    }

    #[test]
    fn launch_agent_branch_resolution_rejects_local_ref_that_is_not_a_commit() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let workspace = temp.path().join("workspace");
        init_bare_workspace(&workspace, "master", &["main"], Some("main"));
        let blob = git_stdout(&workspace.join("seed"), &["rev-parse", "master:README.md"]);
        fs::write(
            workspace.join("repo.git/refs/heads/main"),
            format!("{blob}\n"),
        )
        .expect("replace main ref with blob");

        assert_eq!(
            resolve_launch_agent_base_branch(&workspace),
            Ok("master".to_string())
        );
    }

    #[test]
    fn launch_agent_branch_resolution_preserves_git_error_when_fallback_is_unavailable() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let workspace = temp.path().join("workspace");
        fs::create_dir_all(&workspace).expect("create workspace");
        fs::write(workspace.join(".git"), "gitdir: missing\n").expect("write broken gitdir");

        let error = resolve_launch_agent_base_branch(&workspace).expect_err("reject metadata");
        assert_ne!(error, NO_BRANCHES_ERROR);
        assert!(
            error.contains("rev-parse --git-common-dir"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn launch_agent_branch_resolution_preserves_malformed_local_ref_error() {
        // `git` is resolved through PATH, which sibling tests replace under the env lock.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        init_committed_repo(&repo, "main");
        fs::write(repo.join(".git/refs/heads/main"), "not-an-object-id\n")
            .expect("corrupt main ref");

        let error = resolve_launch_agent_base_branch(&repo).expect_err("reject broken ref");
        assert_ne!(error, NO_BRANCHES_ERROR);
        assert!(
            error.contains("symbolic-ref") || error.contains("broken ref"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn launch_agent_branch_resolution_does_not_report_branch_zero_for_detached_nondefault_branch() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        init_committed_repo(&repo, "feature/current");
        run_git(&repo, &["checkout", "-q", "--detach", "HEAD"]);

        let error = resolve_launch_agent_base_branch(&repo).expect_err("require base branch");
        assert_ne!(error, NO_BRANCHES_ERROR);
        assert!(
            error.contains("current or checked-out develop/main"),
            "unexpected error: {error}"
        );
    }
}

#[cfg(test)]
fn select_scheduler_profiles_with_codex_config(
    pool: &[gwt::SchedulerLaunchProfile],
    config_error: Option<&str>,
    select: impl FnOnce(&[gwt::SchedulerLaunchProfile]) -> gwt::LaunchProfileSelection,
) -> gwt::LaunchProfileSelection {
    select_scheduler_profiles_excluding(
        pool,
        |profile, _| codex_config_exclusion(profile, config_error),
        select,
    )
}

fn codex_config_exclusion(
    profile: &gwt::SchedulerLaunchProfile,
    config_error: Option<&str>,
) -> Option<String> {
    (profile.agent_id.eq_ignore_ascii_case("codex")
        && profile.runtime_target == gwt_agent::LaunchRuntimeTarget::Host)
        .then_some(config_error?.to_string())
}

/// Issue #7741: why a candidate cannot start a session right now. A
/// candidate whose tool is signed out is passed over for the next execution
/// environment instead of failing the launch.
///
/// Sign-in is read only when the pool offers another candidate to move on
/// to. A lone candidate is checked once, where the launch is prepared, as it
/// always was.
fn scheduler_candidate_exclusion(
    profile: &gwt::SchedulerLaunchProfile,
    pool_size: usize,
    codex_config_error: Option<&str>,
    auth_probe: impl Fn(&str) -> gwt::scheduler::ProviderAuthState,
) -> Option<String> {
    codex_config_exclusion(profile, codex_config_error).or_else(|| {
        (pool_size > 1
            && auth_probe(&profile.agent_id) == gwt::scheduler::ProviderAuthState::Unauthenticated)
            .then(|| gwt::scheduler::provider_unauthenticated_message(&profile.agent_id))
    })
}

fn scheduler_launch_provider_signed_out(
    profile: &gwt::LaunchWizardPreviousProfile,
    auth_probe: fn(&str) -> gwt::scheduler::ProviderAuthState,
) -> bool {
    // The key of another company and a local model need no sign-in of the tool
    // that runs on them.
    !local_models::runs_on_a_server(&tool_of_profile(profile))
        && gwt::scheduler::tool_sign_in_is_missing(
            &profile.agent_id,
            profile.runtime_target,
            auth_probe,
        )
}

/// The reason no candidate was eligible: the refusal that names what to fix,
/// when one of the skipped candidates carries it.
fn scheduler_no_candidate_error(
    codex_config_error: Option<&str>,
    skipped: &[gwt::LaunchProfileSkip],
    fallback: &str,
) -> String {
    codex_config_error
        .or_else(|| {
            skipped
                .iter()
                .map(|skip| skip.reason.as_str())
                .find(|reason| reason.starts_with("provider_unauthenticated"))
        })
        .unwrap_or(fallback)
        .to_string()
}

/// Run `select` over the candidates `exclusion` leaves, reporting the
/// excluded ones as skipped with their reason and the pool's own indexes.
fn select_scheduler_profiles_excluding(
    pool: &[gwt::SchedulerLaunchProfile],
    exclusion: impl Fn(&gwt::SchedulerLaunchProfile, usize) -> Option<String>,
    select: impl FnOnce(&[gwt::SchedulerLaunchProfile]) -> gwt::LaunchProfileSelection,
) -> gwt::LaunchProfileSelection {
    let reasons: Vec<_> = pool
        .iter()
        .map(|profile| exclusion(profile, pool.len()))
        .collect();
    if reasons.iter().all(Option::is_none) {
        return select(pool);
    }
    let eligible: Vec<_> = pool
        .iter()
        .enumerate()
        .filter(|(index, _)| reasons[*index].is_none())
        .collect();
    let profiles: Vec<_> = eligible
        .iter()
        .map(|(_, profile)| (*profile).clone())
        .collect();
    let mut selection = select(&profiles);
    selection.selected = selection.selected.map(|index| eligible[index].0);
    for skipped in &mut selection.skipped {
        skipped.index = eligible[skipped.index].0;
    }
    for (index, reason) in reasons.into_iter().enumerate() {
        if let Some(reason) = reason {
            selection.skipped.push(gwt::LaunchProfileSkip {
                index,
                agent_id: pool[index].agent_id.clone(),
                reason,
            });
        }
    }
    selection.skipped.sort_by_key(|skipped| skipped.index);
    selection
}

#[cfg(test)]
mod limit_handover_tests {
    use super::*;

    /// launch-resolver FR-024: only a tool at its limit hands work over, and
    /// the next session is told to keep what is unfinished in the worktree.
    #[test]
    fn work_left_at_a_limit_is_handed_to_the_next_tool() {
        let mut session =
            gwt_agent::Session::new("/tmp/repo", "work/issue-42", gwt_agent::AgentId::ClaudeCode);
        session.linked_issue_number = Some(42);
        let mut prefs = gwt::SchedulerPrefs::default();
        assert!(
            !left_at_its_limit(&prefs, &session, 42, "codex"),
            "no limit"
        );
        prefs
            .provider_quota_holds
            .insert("claude".into(), "2999-01-01T00:00:00Z".into());
        assert!(left_at_its_limit(&prefs, &session, 42, "codex"));
        assert!(!left_at_its_limit(&prefs, &session, 42, "claude"));
        assert!(!left_at_its_limit(&prefs, &session, 7, "codex"));
        let mut private = session.clone();
        private.execution_account = Some(gwt_agent::ExecutionAccount::model_server("local"));
        assert!(!left_at_its_limit(&prefs, &private, 42, "codex"));

        assert_eq!(append_handover("Do it.".into(), None), "Do it.");
    }

    /// tools-and-accounts FR-046: the key of another company is left and taken
    /// like a tool, though Claude Code runs on both sides.
    #[test]
    fn work_goes_from_and_to_the_key_of_another_company_with_a_handover() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let file = gwt_core::paths::gwt_home().join("machine-state/model-servers.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let saved = serde_json::json!({"schema_version": 1, "servers": [{
            "id": "key-1", "name": "Z.ai", "company": "zai", "key_end": "1234",
            "model": "glm-5.3", "models": ["glm-5.3"], "takes_work": true}]});
        std::fs::write(&file, saved.to_string()).unwrap();
        let mut session =
            gwt_agent::Session::new("/tmp/repo", "work/issue-42", gwt_agent::AgentId::ClaudeCode);
        session.linked_issue_number = Some(42);
        let mut prefs = gwt::SchedulerPrefs::default();
        let hold = |prefs: &mut gwt::SchedulerPrefs, tool: &str| {
            let until = "2999-01-01T00:00:00Z".to_string();
            prefs.provider_quota_holds = [(tool.to_string(), until)].into();
        };
        hold(&mut prefs, "claude");
        let to = companies::tool_of("claude", Some("glm-5.3"));
        assert_eq!(to, "company-zai");
        assert!(left_at_its_limit(&prefs, &session, 42, &to));

        session.execution_account = Some(gwt_agent::ExecutionAccount::model_server("key-1"));
        assert!(
            !left_at_its_limit(&prefs, &session, 42, "claude"),
            "no limit of Z.ai"
        );
        hold(&mut prefs, "company-zai");
        assert!(left_at_its_limit(&prefs, &session, 42, "claude"));
        assert!(!left_at_its_limit(&prefs, &session, 42, &to));
    }

    #[test]
    fn the_next_tool_is_told_what_was_left_at_a_limit() {
        let session =
            gwt_agent::Session::new("/tmp/repo", "work/issue-42", gwt_agent::AgentId::ClaudeCode);
        let prompt = append_handover("Do it.".into(), Some(&session));
        assert!(prompt.starts_with("Do it."), "{prompt}");
        for part in [
            "Claude Code reached its usage limit",
            &session.id,
            "Do not start over",
        ] {
            assert!(prompt.contains(part), "{prompt}");
        }
    }
}

#[cfg(test)]
mod codex_config_candidate_tests {
    use super::*;

    const CONFIG_ERROR: &str = "codex_config_preflight: invalid config; gwt retries this launch automatically without spending an attempt";

    fn profile(agent: &str) -> gwt::SchedulerLaunchProfile {
        serde_json::from_value(serde_json::json!({"agent_id": agent})).expect("profile")
    }

    fn select(pool: &[gwt::SchedulerLaunchProfile]) -> gwt::LaunchProfileSelection {
        gwt::select_launch_profile(pool, &Default::default(), None, "2026-10-23T00:00:00Z")
    }

    #[test]
    fn invalid_host_codex_config_falls_back_with_original_pool_indexes() {
        let pool = vec![profile("codex"), profile("claude")];
        let selected =
            select_scheduler_profiles_with_codex_config(&pool, Some(CONFIG_ERROR), select);
        assert_eq!(selected.selected, Some(1));
        assert_eq!(selected.skipped.len(), 1);
        assert_eq!(selected.skipped[0].index, 0);
        assert_eq!(selected.skipped[0].reason, CONFIG_ERROR);
    }
}

/// Issue #7741: what an Issues launch chooses for a project, read through the
/// same selector the launch worker uses.
#[cfg(test)]
mod execution_environment_choice_tests {
    use super::*;
    use gwt::execution_environments as environments;
    use gwt::scheduler::ProviderAuthState;

    struct Project {
        _lock: gwt_core::test_support::EnvLockGuard,
        _home: gwt_core::test_support::ScopedGwtHome,
        temp: tempfile::TempDir,
        cache: LaunchWizardMemoryCache,
    }

    impl Project {
        /// A project whose Issues settings are exactly `prefs`, as a file an
        /// earlier gwt could have written.
        fn with_saved_settings(prefs: serde_json::Value) -> Self {
            let lock = crate::env_test_lock()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let temp = tempfile::tempdir().expect("tempdir");
            let home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
            let project = Self {
                _lock: lock,
                _home: home,
                cache: LaunchWizardMemoryCache::load_with_agent_options(temp.path(), Vec::new()),
                temp,
            };
            let mut saved = serde_json::to_value(gwt::SchedulerPrefs::default()).unwrap();
            for (key, value) in prefs.as_object().expect("settings object") {
                saved[key] = value.clone();
            }
            let prefs: gwt::SchedulerPrefs = serde_json::from_value(saved).expect("prefs");
            gwt::save_scheduler_prefs(&project.prefs_path(), &prefs).expect("save prefs");
            project
        }

        fn root(&self) -> PathBuf {
            self.temp.path().join("repo")
        }

        /// The Project Manager of this project, which is open in gwt.
        fn place_a_project_manager_on_claude_code(&self) {
            let session =
                gwt_agent::Session::new("/tmp/pm", "develop", gwt_agent::AgentId::ClaudeCode);
            session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
            let running = serde_json::from_value(serde_json::json!({"registration": {
                "session_id": session.id, "agent_id": "claude", "worktree_path": "",
            }}))
            .unwrap();
            let prefs = gwt::pm_registry::pm_prefs_path_for_repo_path(&self.root());
            gwt::pm_registry::save_pm_prefs(&prefs, &running).unwrap();
            let open = serde_json::from_value(serde_json::json!({"tabs": [{
                "id": "tab", "title": "", "project_root": self.root(), "kind": "git",
            }]}))
            .unwrap();
            let path = gwt_core::paths::gwt_session_state_path();
            gwt::save_session_state(&path, &open).unwrap();
        }

        fn prefs_path(&self) -> PathBuf {
            gwt::scheduler_prefs_path_for_repo_path(&self.root())
        }

        /// The one local model of this computer.
        fn save_model_server(&self, server: serde_json::Value) {
            let file = gwt_core::paths::gwt_home().join("machine-state/model-servers.json");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let saved = serde_json::json!({"schema_version": 1, "servers": [server]});
            std::fs::write(file, saved.to_string()).unwrap();
        }

        fn list(&self, entries: &[(&str, &str)]) {
            gwt::mutate_scheduler_prefs(&self.prefs_path(), |prefs| {
                prefs.execution_environments = entries
                    .iter()
                    .map(|(environment_id, tool)| gwt::ProjectExecutionEnvironment {
                        environment_id: environment_id.to_string(),
                        tool: tool.to_string(),
                        ..Default::default()
                    })
                    .collect();
            })
            .expect("save list");
        }

        fn choose(
            &self,
            auth_probe: fn(&str) -> ProviderAuthState,
        ) -> Result<SchedulerLaunchProfileChoice, String> {
            scheduler_owner_launch_profile_choice(
                &self.cache,
                &[],
                &super::super::DeferredSchedulerLaunch {
                    project_root: self.root(),
                    issue_number: 42,
                    linked_issue_kind: gwt::LinkedIssueKind::Issue,
                    delivery_id: None,
                    launch_session_strategy: gwt::SchedulerLaunchSessionStrategy::ResumeIfSafe,
                    reservation_id: None,
                },
                None,
                auth_probe,
                &|_| false,
            )
        }
    }

    fn signed_in(_: &str) -> ProviderAuthState {
        ProviderAuthState::Unknown
    }

    fn claude_signed_out(agent_id: &str) -> ProviderAuthState {
        if agent_id == "claude" {
            ProviderAuthState::Unauthenticated
        } else {
            ProviderAuthState::Unknown
        }
    }

    fn all_signed_out(_: &str) -> ProviderAuthState {
        ProviderAuthState::Unauthenticated
    }

    fn two_candidates() -> serde_json::Value {
        serde_json::json!({
            "launch_profiles": [
                {"agent_id": "codex", "model": "gpt-6-sol"},
                {"agent_id": "claude", "model": "opus"},
            ],
        })
    }

    #[test]
    fn explicit_alongside_selects_idle_member_of_the_holders_tool() {
        let project = Project::with_saved_settings(serde_json::json!({
            "launch_profiles": [{"agent_id":"claude","agent_member_id":"holder"}],
            "agent_roster": {"schema_version":1,"revision":1,"members":[
                {"agent_member_id":"holder","agent_id":"claude","name":"A","created_at":"now",
                 "assignment":{"issue_number":42,"reservation_id":"live","host_pid":std::process::id()}},
                {"agent_member_id":"idle","agent_id":"claude","name":"B","created_at":"now"}
            ]}
        }));
        let select = |launch_session_strategy| {
            scheduler_preparation_choice(
                &project.cache,
                &[],
                &super::super::DeferredSchedulerLaunch {
                    project_root: project.root(),
                    issue_number: 42,
                    linked_issue_kind: gwt::LinkedIssueKind::Issue,
                    delivery_id: None,
                    launch_session_strategy,
                    reservation_id: None,
                },
                &Ok(project.temp.path().join("config.toml")),
                &mut Default::default(),
                signed_in,
            )
            .unwrap()
            .selected_agent_member_id
        };
        use gwt::SchedulerLaunchSessionStrategy::{ExplicitAlongside, ResumeIfSafe};
        assert_eq!(select(ResumeIfSafe).as_deref(), Some("holder"));
        assert_eq!(select(ExplicitAlongside).as_deref(), Some("idle"));
    }

    /// tools-and-accounts AC-068: work the person put on a local model starts
    /// there again or waits, also in a new conversation.
    #[test]
    fn work_put_on_a_local_model_starts_nowhere_else() {
        use gwt::SchedulerLaunchSessionStrategy::{FreshRequired, ResumeIfSafe};
        const DESK: &str = "model-server-desk";
        let project = Project::with_saved_settings(serde_json::json!({
            "launch_profiles": [{"agent_id": "claude", "agent_member_id": "one"}],
            "agent_roster": {"schema_version": 1, "revision": 1, "members": [
                {"agent_member_id": "one", "agent_id": "claude", "name": "A", "created_at": "now"},
            ]},
        }));
        environments::mutate(|store| {
            store.register_account("claude");
            Ok(())
        })
        .unwrap();
        gwt::mutate_scheduler_prefs(&project.prefs_path(), |prefs| {
            let easy = serde_json::from_value(serde_json::json!({"level": "level_1"})).unwrap();
            let by = gwt::scheduler::WorkSettingsAuthor::Pm;
            prefs.set_issue_work_settings(42, easy, by).unwrap();
        })
        .unwrap();
        let desk = |more: serde_json::Value| {
            let mut server = serde_json::json!({
                "id": DESK, "name": "desk", "address": "http://127.0.0.1:9",
                "model": "qwen3-coder", "models": ["qwen3-coder"], "formats": ["anthropic_messages"],
            });
            for (key, value) in more.as_object().unwrap() {
                server[key] = value.clone();
            }
            project.save_model_server(server);
        };
        let ask = |strategy| super::super::DeferredSchedulerLaunch {
            project_root: project.root(),
            issue_number: 42,
            linked_issue_kind: gwt::LinkedIssueKind::Issue,
            delivery_id: None,
            launch_session_strategy: strategy,
            reservation_id: None,
        };
        let keeps = |strategy| local_model_that_keeps(&ask(strategy));
        desk(serde_json::json!({}));
        assert_eq!(keeps(FreshRequired), Ok(None), "nobody put it there");

        let results = project.prefs_path().with_file_name("work-results.jsonl");
        let line = serde_json::json!({
            "issue_number": 42, "at": "2026-12-30T01:00:00Z", "event": "started",
            "tool": DESK, "model": "qwen3-coder", "chosen": {"by": "hand"},
        });
        std::fs::write(results, format!("{line}\n")).unwrap();
        assert_eq!(keeps(FreshRequired), Ok(Some(DESK.into())));
        let choice = scheduler_owner_launch_profile_choice(
            &project.cache,
            &[],
            &ask(FreshRequired),
            None,
            signed_in,
            &|tool| tool != DESK,
        )
        .unwrap();
        let profile = choice.profiles.preferred_profile().unwrap();
        assert_eq!(tool_of_profile(profile), DESK);
        let leaves = |tool| refuse_to_leave_a_local_model(&project.root(), 42, tool);
        assert_eq!(leaves(DESK), Ok(()));
        assert!(leaves("claude").is_err());

        // The start itself asks for it, and goes nowhere while it is off.
        desk(serde_json::json!({"has_answered": true}));
        let start = |strategy| {
            let profile_config = Ok(project.temp.path().join("profiles.toml"));
            scheduler_preparation_choice(
                &project.cache,
                &[],
                &ask(strategy),
                &profile_config,
                &mut Default::default(),
                signed_in,
            )
        };
        for strategy in [FreshRequired, ResumeIfSafe] {
            let why = start(strategy).unwrap_err();
            assert!(why.contains("Work starts there by itself"), "{why}");
        }

        // One that takes no work by itself goes on in its conversation only,
        // and that waits for it too.
        desk(serde_json::json!({"own_work": "asked"}));
        let why = keeps(ResumeIfSafe).unwrap_err();
        assert!(why.contains("Work starts there by itself"), "{why}");
        let here = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", here.local_addr().unwrap());
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for stream in here.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 4096]);
                let body = r#"{"data":[{"id":"qwen3-coder"}]}"#;
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        desk(serde_json::json!({"own_work": "asked", "address": address}));
        assert_eq!(keeps(ResumeIfSafe), Ok(None));
        let why = keeps(FreshRequired).unwrap_err();
        assert!(
            why.contains("You gave this task to the local model desk"),
            "{why}"
        );
        assert!(leaves("claude")
            .unwrap_err()
            .contains("the local model desk"));
    }

    /// Issue #8950 AC-4: a nominated launch never falls back to another member.
    #[test]
    fn nominated_alongside_selects_only_the_named_member() {
        for (nominee, expected) in [("named", Some("named")), ("removed", None)] {
            let project = Project::with_saved_settings(serde_json::json!({
                "launch_profiles": [
                    {"agent_id":"claude","agent_member_id":"first"},
                    {"agent_id":"claude","agent_member_id":"named"}
                ],
                "agent_roster": {"schema_version":1,"revision":1,"members":[
                    {"agent_member_id":"first","agent_id":"claude","name":"A","created_at":"now"},
                    {"agent_member_id":"named","agent_id":"claude","name":"B","created_at":"now"}
                ]},
                "launch_reservations": [{
                    "reservation_id": "r", "issue_number": 42, "agent_member_id": nominee,
                    "alongside": true, "requested_at": gwt_core::timestamp::UtcTimestamp::now().to_rfc3339()
                }]
            }));
            let choice = scheduler_owner_launch_profile_choice(
                &project.cache,
                &[],
                &super::super::DeferredSchedulerLaunch {
                    project_root: project.root(),
                    issue_number: 42,
                    linked_issue_kind: gwt::LinkedIssueKind::Issue,
                    delivery_id: None,
                    launch_session_strategy: gwt::SchedulerLaunchSessionStrategy::ExplicitAlongside,
                    reservation_id: None,
                },
                None,
                signed_in,
                &|_| false,
            );
            match expected {
                Some(member) => assert_eq!(
                    choice.unwrap().selected_agent_member_id.as_deref(),
                    Some(member)
                ),
                None => assert!(choice
                    .unwrap_err()
                    .starts_with("nominated_member_unavailable")),
            }
        }
    }

    /// FR-105, AC-072: the start itself refuses while only the Project Manager's
    /// share is left, and the scheduler takes that refusal for a wait.
    #[test]
    fn a_start_is_refused_until_a_tool_has_more_than_the_project_managers_share() {
        use gwt_core::usage::{snapshot_store, ProviderUsage, UsageProvider, UsageState};
        use gwt_core::usage::{UsageWindow, WindowKind};
        let project = Project::with_saved_settings(serde_json::json!({
            "launch_profiles": [
                {"agent_id":"claude","agent_member_id":"m-claude"},
                {"agent_id":"codex","agent_member_id":"m-codex"}
            ],
            "agent_roster": {"schema_version":1,"revision":1,"members":[
                {"agent_member_id":"m-claude","agent_id":"claude","name":"A","created_at":"now"},
                {"agent_member_id":"m-codex","agent_id":"codex","name":"B","created_at":"now"}
            ]}
        }));
        environments::mutate(|store| {
            store.register_account("claude");
            store.register_account("codex");
            Ok(())
        })
        .unwrap();
        let used = |claude: f32, codex: f32| {
            let now = gwt_core::timestamp::UtcTimestamp::now();
            let reset = gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2099-01-01T00:00:00Z");
            let rows = [
                (UsageProvider::ClaudeCode, claude),
                (UsageProvider::Codex, codex),
            ]
            .map(|(provider, used)| ProviderUsage {
                windows: vec![UsageWindow::new(WindowKind::Weekly, used, reset)],
                ..ProviderUsage::degraded(provider, UsageState::Ok)
            });
            let path = snapshot_store::provider_usage_snapshot_path();
            snapshot_store::write_provider_usage_snapshot(&path, &rows, now).unwrap();
        };
        // Its share is kept on the tool the Project Manager is on, alone.
        project.place_a_project_manager_on_claude_code();
        used(85.0, 100.0);
        let refused = project.choose(signed_in).unwrap_err();
        assert!(
            refused.contains("kept for the Project Manager"),
            "{refused}"
        );
        assert!(gwt::scheduler::waits_for_room(&refused), "{refused}");

        used(85.0, 85.0);
        let started = project.choose(signed_in).unwrap();
        assert_eq!(started.selected_agent_id.as_deref(), Some("codex"));
        // One has room but is signed out, and the other keeps the rest: that
        // is over once the other has room again.
        fn codex_signed_out(agent_id: &str) -> ProviderAuthState {
            if agent_id == "codex" {
                ProviderAuthState::Unauthenticated
            } else {
                ProviderAuthState::Unknown
            }
        }
        let refused = project.choose(codex_signed_out).unwrap_err();
        assert!(gwt::scheduler::waits_for_room(&refused), "{refused}");
        // A sign-in that is missing is not a limit.
        let refused = project.choose(all_signed_out).unwrap_err();
        assert!(!gwt::scheduler::waits_for_room(&refused), "{refused}");
    }

    #[test]
    fn an_existing_project_launches_the_same_before_and_after_the_carry_over() {
        let project = Project::with_saved_settings(two_candidates());
        let saved = std::fs::read(project.prefs_path()).unwrap();
        let before = project.choose(signed_in).expect("launches before");
        assert_eq!(before.selected_agent_id.as_deref(), Some("codex"));

        // The first read of the screens creates the accounts and environments
        // from what the project already launches.
        let prefs = gwt::load_scheduler_prefs(&project.prefs_path()).unwrap();
        let store = environments::ensure_accounts(&prefs.current_launch_tools()).unwrap();
        let (list_saved, list) = environments::project_list(&store, &prefs);
        let ids: Vec<_> = list
            .iter()
            .map(|entry| entry.environment_id.as_str())
            .collect();
        assert_eq!((list_saved, ids), (false, vec!["codex", "claude"]));

        let after = project.choose(signed_in).expect("launches after");
        assert_eq!(after.selected_agent_id, before.selected_agent_id);
        assert_eq!(
            after.profiles, before.profiles,
            "model and options are kept"
        );
        assert_eq!(
            std::fs::read(project.prefs_path()).unwrap(),
            saved,
            "the project's saved settings are not rewritten"
        );
    }

    #[test]
    fn a_signed_out_environment_is_skipped_for_the_next_one_on_the_list() {
        let project = Project::with_saved_settings(two_candidates());
        project.list(&[("claude", "claude"), ("codex", "codex")]);
        assert_eq!(
            project
                .choose(signed_in)
                .unwrap()
                .selected_agent_id
                .as_deref(),
            Some("claude"),
            "the list order is the priority"
        );

        let choice = project
            .choose(claude_signed_out)
            .expect("uses the next one");
        assert_eq!(choice.selected_agent_id.as_deref(), Some("codex"));
        assert_eq!(choice.skipped.len(), 1);
        assert_eq!(choice.skipped[0].agent_id, "claude");
        assert!(choice.skipped[0]
            .reason
            .starts_with("provider_unauthenticated"));

        let refused = project.choose(all_signed_out).unwrap_err();
        assert!(refused.starts_with("provider_unauthenticated"), "{refused}");
    }

    #[test]
    fn a_runtime_option_change_takes_effect_from_the_next_session() {
        let project = Project::with_saved_settings(two_candidates());
        project.list(&[("claude", "claude"), ("codex", "codex")]);
        environments::ensure_accounts(&["claude".into(), "codex".into()]).unwrap();
        let profile = |project: &Project| {
            project
                .choose(signed_in)
                .unwrap()
                .profiles
                .preferred_profile()
                .cloned()
                .unwrap()
        };
        let first = profile(&project);
        assert_eq!(first.model.as_deref(), Some("opus"));
        assert!(!first.fast_mode);

        environments::mutate(|store| {
            let claude = store.environments.iter_mut().find(|e| e.id == "claude");
            claude.unwrap().runtime.model = Some("sonnet".into());
            Ok(())
        })
        .unwrap();

        let next = profile(&project);
        assert_eq!(next.agent_id, "claude");
        assert_eq!(next.model.as_deref(), Some("sonnet"));

        // Issue #4777 AC-PERM6: options an earlier version saved here still
        // reach the launches Issues starts.
        assert!(!next.skip_permissions && !next.fast_mode);
        environments::mutate(|store| {
            for environment in &mut store.environments {
                environment.runtime.skip_permissions = true;
                environment.runtime.fast_mode = true;
            }
            Ok(())
        })
        .unwrap();
        let next = profile(&project);
        assert!(next.skip_permissions && next.fast_mode);
    }
}

/// The PM reads this reason back with the same instruction (Issue #8950).
fn record_waiting_alongside_failure(
    project_root: &Path,
    issue_number: u64,
    strategy: gwt::SchedulerLaunchSessionStrategy,
    reservation_id: Option<&str>,
    error: &str,
) {
    if strategy != gwt::SchedulerLaunchSessionStrategy::ExplicitAlongside {
        return;
    }
    if let Err(cause) =
        gwt::fail_waiting_alongside_launch(project_root, issue_number, reservation_id, error)
    {
        tracing::warn!(issue_number, %cause, "additional launch failure was not recorded");
    }
}

fn scheduler_owner_launch_profile_choice(
    cache: &LaunchWizardMemoryCache,
    provider_usage_accounts: &[gwt_core::usage::ProviderUsage],
    request: &super::DeferredSchedulerLaunch,
    codex_config_error: Option<&str>,
    auth_probe: fn(&str) -> gwt::scheduler::ProviderAuthState,
    avoid: &dyn Fn(&str) -> bool,
) -> Result<SchedulerLaunchProfileChoice, String> {
    use gwt::scheduler::ProviderAuthState;

    let project_root = &request.project_root;
    let issue_number = request.issue_number;
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
    let mut prefs = gwt::load_scheduler_prefs(&prefs_path).map_err(|error| error.to_string())?;
    let mut nominee = None;
    if request.launch_session_strategy == gwt::SchedulerLaunchSessionStrategy::ExplicitAlongside
        && request.delivery_id.is_none()
    {
        nominee = prefs
            .next_alongside_nominee(issue_number, request.reservation_id.as_deref())
            .flatten()
            .map(str::to_string);
        // Only filter this selection snapshot. Ordinary delivery may reuse
        // the holder of this Issue, but a second session needs an idle member.
        if let Some(roster) = &mut prefs.agent_roster {
            roster.members.retain(|member| {
                if let Some(nominee) = &nominee {
                    // The owner's reservation proves this member idle.
                    return member.agent_member_id == *nominee;
                }
                member.assignment.is_none()
                    && !prefs.pending_launch_deliveries.iter().any(|delivery| {
                        delivery.agent_member_id.as_ref() == Some(&member.agent_member_id)
                    })
            });
        }
    }
    let nominee = nominee;
    let store = gwt::execution_environments::load_for_work().ok();
    let started = |tool: &str| match &store {
        Some(store) => companies::started_tool(store, tool).to_owned(),
        None => tool.to_owned(),
    };
    let auth_state = |tool: &str| {
        // A key takes the place of a sign-in, and so does a local model.
        if local_models::runs_on_a_server(tool) {
            return ProviderAuthState::Authenticated;
        }
        let state = auth_probe(tool);
        if state == ProviderAuthState::Unauthenticated
            && store
                .as_ref()
                .is_some_and(|store| store.has_signed_in_managed_account(tool))
        {
            ProviderAuthState::Authenticated
        } else {
            state
        }
    };
    let exclusion = |profile: &gwt::SchedulerLaunchProfile, pool_size: usize| {
        scheduler_candidate_exclusion(profile, pool_size, codex_config_error, auth_state)
    };
    let options = cache.agent_options();
    let usable = |tool: &str| {
        let started = started(tool);
        !avoid(tool)
            && gwt_agent::resolve_agent_id(&started)
                .is_some_and(|agent| agent.supports_monitor_initial_prompt())
            && options
                .iter()
                .find(|option| option.id == started)
                .is_none_or(|option| option.available)
            && auth_state(tool) != ProviderAuthState::Unauthenticated
    };
    // A nominated launch runs that member's own profile or nobody's.
    let pool = match nominee.as_deref() {
        Some(member) => vec![prefs
            .member_launch_candidate_with_tool_filter(member, Some(issue_number), usable)
            .ok_or_else(|| {
                format!("nominated_member_unavailable: {member} is not idle or has no usable launch profile")
            })?],
        None => prefs.registered_launch_profiles_with_tool_filter(issue_number, usable),
    };
    if prefs
        .launch_profile_pool()
        .first()
        .is_some_and(|profile| profile.agent_member_id.is_some())
        && pool.is_empty()
    {
        return Err(gwt::scheduler::no_agent_ready_refusal(
            &prefs.unavailable_tools_reason_with(issue_number, |tool| {
                auth_state(tool) == ProviderAuthState::Unauthenticated
            }),
        ));
    }
    if !pool.is_empty() {
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
        let selection = select_scheduler_profiles_excluding(&pool, exclusion, |pool| {
            gwt::select_launch_profile(
                pool,
                &prefs.launch_admission_provider_quota_holds(),
                None,
                &now,
            )
        });
        let index = selection.selected.ok_or_else(|| {
            scheduler_no_candidate_error(
                codex_config_error,
                &selection.skipped,
                gwt::scheduler::EVERY_TOOL_HELD_REFUSAL,
            )
        })?;
        let profile = with_environment_runtime(
            &prefs,
            with_inherited_runtime(cache, project_root, pool[index].clone()),
            Some(issue_number),
        );
        return Ok(SchedulerLaunchProfileChoice {
            profiles: gwt::LaunchWizardPreviousProfiles::from_profile(Some(profile.clone().into())),
            selected_agent_member_id: profile.agent_member_id.clone(),
            selected_agent_id: Some(profile.agent_id),
            skipped: selection.skipped,
        });
    }
    if !prefs.execution_environments.is_empty() {
        return Err("No tool is ready for this project. Check Tools and accounts.".into());
    }
    let choice = scheduler_launch_profile_choice(
        cache,
        provider_usage_accounts,
        project_root,
        Some(issue_number),
        None,
    );
    if let Some(error) = codex_config_error.filter(|_| {
        choice.profiles.preferred_profile().is_some_and(|profile| {
            profile.agent_id.eq_ignore_ascii_case("codex")
                && profile.runtime_target == gwt_agent::LaunchRuntimeTarget::Host
        })
    }) {
        return Err(error.to_string());
    }
    Ok(choice)
}

/// Issue #7729 AC-4 (SPEC #7007 item 197): a candidate that inherits its place
/// runs where this project's last launch ran. The session history is read
/// only for such a candidate.
fn with_inherited_runtime(
    cache: &LaunchWizardMemoryCache,
    project_root: &Path,
    mut profile: gwt::SchedulerLaunchProfile,
) -> gwt::SchedulerLaunchProfile {
    if profile.runtime_inherit {
        profile.resolve_inherited_runtime(cache.previous_profiles(project_root).repo_local());
    }
    profile
}

/// Whether the queue would start this task in Docker now. Reads settings and
/// sessions, so not on the event loop.
pub(super) fn scheduler_starts_in_docker(
    cache: &LaunchWizardMemoryCache,
    project_root: &Path,
    number: u64,
) -> bool {
    scheduler_launch_profile_choice(cache, &[], project_root, Some(number), None)
        .profiles
        .repo_local()
        .is_some_and(|profile| profile.runtime_target == gwt_agent::LaunchRuntimeTarget::Docker)
}

fn with_environment_runtime(
    prefs: &gwt::SchedulerPrefs,
    profile: gwt::SchedulerLaunchProfile,
    issue_number: Option<u64>,
) -> gwt::SchedulerLaunchProfile {
    gwt::execution_environments::candidate_as_started(prefs, profile, issue_number)
}

fn scheduler_launch_profile_choice(
    cache: &LaunchWizardMemoryCache,
    _provider_usage_accounts: &[gwt_core::usage::ProviderUsage],
    project_root: &Path,
    issue_number: Option<u64>,
    avoid_provider: Option<&str>,
) -> SchedulerLaunchProfileChoice {
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
    if let Ok(prefs) = gwt::load_scheduler_prefs(&prefs_path) {
        let pool = prefs.preview_launch_profile_pool(issue_number);
        if !pool.is_empty() {
            let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
            let selection = gwt::select_launch_profile(
                &pool,
                &prefs.launch_admission_provider_quota_holds(),
                avoid_provider,
                &now,
            );
            let (index, skipped) = match selection.selected {
                Some(index) => (index, selection.skipped),
                None => {
                    tracing::warn!(
                        project_root = %project_root.display(),
                        skipped = ?selection.skipped,
                        "every Issues launch candidate is held; previewing the saved pool head"
                    );
                    (0, Vec::new())
                }
            };
            let mut profile = with_environment_runtime(
                &prefs,
                with_inherited_runtime(cache, project_root, pool[index].clone()),
                issue_number,
            );
            // This is what a person is offered for a start of their own, which
            // names its account. Without one it is the tool's.
            profile.model = profile
                .model
                .filter(|model| !local_models::is_local_model(model));
            return SchedulerLaunchProfileChoice {
                profiles: gwt::LaunchWizardPreviousProfiles::from_profile(Some(
                    profile.clone().into(),
                )),
                selected_agent_member_id: profile.agent_member_id.clone(),
                selected_agent_id: Some(profile.agent_id),
                skipped,
            };
        }
    }
    let profiles = cache.previous_profiles(project_root);
    let profiles = if profiles.repo_local().is_some() {
        profiles
    } else {
        let fallback_profile = profiles.preferred_profile().cloned();
        profiles.with_repo_local(fallback_profile)
    };
    SchedulerLaunchProfileChoice {
        profiles,
        selected_agent_id: None,
        selected_agent_member_id: None,
        skipped: Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_scheduler_resume(
    project_root: &Path,
    target_branch: &str,
    issue_number: u64,
    linked_issue_kind: gwt::LinkedIssueKind,
    profile_tool: &str,
    sessions_dir: &Path,
    cache: &LaunchWizardMemoryCache,
    profile_config_path: &Result<PathBuf, String>,
    delivery_id: Option<&str>,
    autonomous_handoff: Result<Option<gwt::AutonomousHandoffResumption>, String>,
) -> Result<PreparedSchedulerResumeAttempt, String> {
    let autonomous_handoff = autonomous_handoff?;
    let prefs_path = gwt::scheduler_prefs_path_for_repo_path(project_root);
    let prefs = gwt::load_scheduler_prefs(&prefs_path);
    let saved_source = if autonomous_handoff.is_none() && delivery_id.is_some() {
        gwt::scheduler::load_switch_resume_source(
            prefs.as_ref().map_err(|error| error.to_string())?,
            project_root,
            sessions_dir,
            issue_number,
            delivery_id,
        )?
    } else {
        None
    };
    let saved_switch = saved_source.is_some();
    let session = if let Some(source) = saved_source {
        if normalize_branch_name(&source.branch) != normalize_branch_name(target_branch) {
            return Err("Saved Work source branch changed before continuing".into());
        }
        source
    } else if let Some(handoff) = autonomous_handoff.as_ref() {
        let session =
            gwt_agent::Session::load(&sessions_dir.join(format!("{}.toml", handoff.session_id)))
                .ok()
                .or_else(|| cache.session_by_id(&handoff.session_id).cloned())
                .ok_or_else(|| {
                    format!(
                        "answered autonomous handoff {} references unavailable gwt Session {}",
                        handoff.handoff_id, handoff.session_id
                    )
                })?;
        if session.linked_issue_number != Some(issue_number)
            || normalize_branch_name(&session.branch) != normalize_branch_name(target_branch)
            || !session_matches_project_state(&session, project_root)
        {
            return Err(format!(
                "answered autonomous handoff {} does not match Issue #{issue_number}'s exact Session",
                handoff.handoff_id
            ));
        }
        session
    } else {
        let Some(session) = cache.latest_resumable_branch_session(project_root, target_branch)
        else {
            return Ok(PreparedSchedulerResumeAttempt::default());
        };
        // The conversation's own slot went on with another Issue. The work
        // starts now in a free one, in a new conversation.
        if session.agent_member_id.as_deref().is_some_and(|slot| {
            prefs
                .as_ref()
                .is_ok_and(|prefs| prefs.slot_works_on_another_issue(slot, issue_number))
        }) {
            return Ok(PreparedSchedulerResumeAttempt::default());
        }
        session
    };
    let session_record = std::fs::read(sessions_dir.join(format!("{}.toml", session.id)))
        .map_err(|error| error.kind());
    // Issue #3676 AC-1: a stored session only qualifies for resume when
    // its provider matches the Monitor's current launch profile. A
    // mismatched provider must fall through to a fresh launch on the
    // profile provider instead of re-binding the slot to the old CLI.
    if !companies::tool_of_session(&session).eq_ignore_ascii_case(profile_tool.trim())
        // The answer a person gave belongs to that very conversation. On a local
        // model it goes on once the model answers.
        && !(local_models::runs(&session) && (saved_switch || autonomous_handoff.is_some()))
        && !prefs.as_ref().is_ok_and(|prefs| {
            local_models::goes_on(&session, project_root, issue_number, prefs)
        })
    {
        if saved_switch {
            return Err("Saved Work source provider does not match the Monitor profile".into());
        }
        if autonomous_handoff.is_some() {
            return Err(
                "answered autonomous handoff provider does not match the Monitor profile"
                    .to_string(),
            );
        }
        return Ok(PreparedSchedulerResumeAttempt {
            fresh_reason: Some(
                "the stored Session provider does not match the current launch profile",
            ),
            ..Default::default()
        });
    }
    if !session_exact_resume_materializable(project_root, &session) {
        if saved_switch {
            return Err("Saved Work source can no longer be materialized".into());
        }
        if autonomous_handoff.is_some() {
            return Err(
                "answered autonomous handoff Session can no longer be materialized".to_string(),
            );
        }
        return Ok(PreparedSchedulerResumeAttempt {
            fresh_reason: Some("the stored Session branch is no longer available"),
            ..Default::default()
        });
    }
    let grok_home = if session.agent_id == gwt_agent::AgentId::GrokBuild {
        let (effective_env, _) = gwt_agent::LaunchEnvironment::from_active_profile(
            &profile_config_path.clone()?,
            session.runtime_target,
        )?
        .into_parts();
        gwt_core::usage::grok::grok_home_from_env(&effective_env, &session.worktree_path)
    } else {
        None
    };
    let mut config = super::launch_config_from_persisted_session(&session);
    if saved_switch {
        gwt::project_runtime::continuation::configure_provider_continuation_with_grok_home(
            &mut config,
            &session,
            grok_home.as_deref(),
        );
        // Preserve the exact source for inherited member admission even when
        // Continue Work must open a fresh provider conversation.
        config.predecessor_session_id = Some(session.id.clone());
    } else {
        let provider_availability = if session.agent_id == gwt_agent::AgentId::GrokBuild {
            provider_conversation_availability_with_grok_home(&session, grok_home.as_deref())
        } else {
            provider_conversation_availability(&session)
        };
        if provider_availability != ProviderConversationAvailability::Present {
            if autonomous_handoff.is_some() {
                return Err(
                    "answered autonomous handoff native conversation is unavailable or foreign"
                        .to_string(),
                );
            }
            let reason = match provider_availability {
                ProviderConversationAvailability::Missing => "native conversation is missing",
                ProviderConversationAvailability::Foreign => {
                    "native conversation ownership does not match this worktree"
                }
                ProviderConversationAvailability::Unknown => {
                    "native conversation could not be verified"
                }
                ProviderConversationAvailability::Present => unreachable!(),
            };
            return Ok(PreparedSchedulerResumeAttempt {
                fresh_reason: Some(reason),
                ..Default::default()
            });
        }
    }
    if autonomous_handoff.is_none()
        && (saved_switch || linked_issue_kind == gwt::LinkedIssueKind::Issue)
    {
        let base_branch = gwt::scheduler::scheduler_implementation_base_branch(project_root)?;
        let delivery =
            gwt::scheduler_owner_branch_delivery(project_root, &base_branch, target_branch);
        let mut notes =
            gwt::scheduler_launch_delivery_notes(&prefs_path, issue_number, delivery_id);
        let prompt = issue_launch_prompt(
            linked_issue_kind,
            project_root,
            &base_branch,
            issue_number,
            &notes.bundle,
            delivery,
        );
        if !saved_switch {
            notes.requeue_reason = None;
        }
        config.args.push(gwt::append_scheduler_delivery_notes(
            prompt,
            issue_number,
            &notes,
        ));
    }
    let workspace_resume_context = workspace_resume_context_for_work_item(
        project_root,
        Some(session.branch.as_str()),
        &session.worktree_path,
    );
    let execution_blocked = session.linked_issue_number == Some(issue_number)
        && gwt::cli::execution_state::load(&session.worktree_path)
            .map_err(|error| format!("failed to inspect Monitor resume authority: {error}"))?
            .is_some_and(|record| {
                record.owner_number == issue_number
                    && record.status == gwt::cli::execution_state::ExecutionControlStatus::Blocked
            });
    let worktree_exists = session.worktree_path.exists();
    let autonomous_mode = prefs.map(|prefs| prefs.autonomous_mode).unwrap_or(false);
    Ok(PreparedSchedulerResumeAttempt {
        resume: Some(PreparedSchedulerResume {
            session,
            saved_switch,
            autonomous_handoff,
            session_record,
            config,
            workspace_resume_context,
            execution_blocked,
            worktree_exists,
            autonomous_mode,
            handoff_delivery: None,
        }),
        fresh_reason: None,
    })
}

#[cfg(test)]
mod codex_preflight_memo_tests {
    use std::cell::Cell;

    use super::SchedulerCodexPreflightMemo;

    fn codex_profile(model: &str) -> gwt::LaunchWizardPreviousProfile {
        gwt::LaunchWizardPreviousProfile {
            agent_id: "codex".to_string(),
            model: Some(model.to_string()),
            reasoning: None,
            session_mode: gwt_agent::SessionMode::Normal,
            skip_permissions: false,
            fast_mode: false,
            codex_speed: Default::default(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::Connect,
            windows_shell: None,
        }
    }

    #[test]
    fn source_fact_recheck_reuses_the_delivery_codex_preflight() {
        // Issue #6299: the source-fact recheck after preparation must not run
        // a second slow host preflight for the same profile.
        let probes = Cell::new(0);
        let profile = codex_profile("gpt-5.5");
        let mut memo = SchedulerCodexPreflightMemo::default();
        let first = memo.check(Some(&profile), || {
            probes.set(probes.get() + 1);
            Ok(Some("codex_config_preflight: broken".to_string()))
        });
        let mut recheck = memo.clone();
        let second = recheck.check(Some(&profile), || {
            probes.set(probes.get() + 1);
            Ok(None)
        });

        assert_eq!(probes.get(), 1);
        assert_eq!(first, second);
    }

    #[test]
    fn a_different_profile_or_a_failed_probe_is_checked_again() {
        let probes = Cell::new(0);
        let mut memo = SchedulerCodexPreflightMemo::default();
        let failed = memo.check(Some(&codex_profile("gpt-5.5")), || {
            probes.set(probes.get() + 1);
            Err("profile config unavailable".to_string())
        });
        assert!(failed.is_err());
        let _ = memo.check(Some(&codex_profile("gpt-5.5")), || {
            probes.set(probes.get() + 1);
            Ok(None)
        });
        let _ = memo.check(Some(&codex_profile("gpt-5.4")), || {
            probes.set(probes.get() + 1);
            Ok(None)
        });

        assert_eq!(probes.get(), 3);
    }
}

#[cfg(all(test, unix))]
mod wizard_agent_update_tests {
    use super::*;

    /// Runs `script` as the updater and returns why it failed.
    fn failed_update(script: &str, remove_env: Vec<String>, seconds: u64) -> String {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let config = gwt::ShellLaunchConfig {
            working_dir: Some(temp.path().to_path_buf()),
            branch: None,
            base_branch: None,
            display_name: "Codex Setup".to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::default(),
            windows_shell: None,
            env_vars: HashMap::new(),
            remove_env,
            command_override: Some("sh".to_string()),
            command_args_override: Some(vec!["-c".to_string(), script.to_string()]),
        };
        run_wizard_agent_update(
            "codex",
            &config,
            Some(&temp.path().join("config.toml")),
            std::time::Duration::from_secs(seconds),
        )
        .unwrap_err()
    }

    #[test]
    fn a_stalled_updater_ends_with_a_reason() {
        let error = failed_update("exec sleep 600", Vec::new(), 1);
        assert!(error.contains("did not finish"), "{error}");
    }

    /// The update names what must not reach it, such as the module path that
    /// stops Windows PowerShell (#9682).
    #[test]
    fn an_updater_does_not_get_what_the_update_takes_away() {
        let script = "echo \"home: ${HOME-taken away}\" >&2; exit 3";
        let kept = failed_update(script, Vec::new(), 30);
        assert!(!kept.contains("taken away"), "{kept}");
        let error = failed_update(script, vec!["HOME".to_string()], 30);
        assert!(error.contains("home: taken away"), "{error}");
    }
}
