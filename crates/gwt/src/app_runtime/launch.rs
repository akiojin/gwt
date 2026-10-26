//! Session / launch lifecycle split out of `app_runtime/mod.rs` for
//! SPEC-3064 Phase 1 (Pass 2).
//!
//! Owns:
//! - Reexports of the shared launch payload types ([`ProcessLaunch`],
//!   [`AgentLaunchCompletion`], [`AgentLaunchResult`]) and the success dispatch bridge
//!   (`dispatch_agent_launch_success`)
//! - Reexports of [`LaunchWizardMemoryCache`] and
//!   `launch_config_from_persisted_session` from the shared library
//! - SPEC-2809 launch stage correlation (`next_agent_launch_stage_id`
//!   fed by the `AppRuntime::agent_launch_stage_counter` field per
//!   SPEC-3064 FR-002, `emit_agent_launch_stage`) and the
//!   SPEC-2359 in-flight launch dedup (`INFLIGHT_LAUNCH_TTL`,
//!   `inflight_launch_key`)
//! - Issue<->branch link persistence (`IssueBranchLinkStore`,
//!   `record_issue_branch_link_with_cache_dir`, ...) and the codex managed
//!   hook discovery / trust registration helpers
//! - The launch / spawn / close-work method surface
//!   ([`AppRuntime::start_window`],
//!   [`AppRuntime::spawn_agent_window_async`], [`AppRuntime::close_work`],
//!   [`AppRuntime::mark_agent_session_stopped`], ...)
//!
//! Behavior-preserving move: `WindowRuntime`, `LaunchWizardSession`, and
//! `AppRuntime::new` stay in `mod.rs` and are reached via `super`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

pub use gwt::launch_wizard::LaunchWizardMemoryCache;
pub(crate) use gwt::project_runtime::launch_finalization::heal_lost_generation_publication_best_effort;
#[cfg(test)]
pub use gwt::project_runtime::launch_payload::AgentLaunchRuntimeContext;
pub use gwt::project_runtime::launch_payload::{
    AgentLaunchCompletion, AgentLaunchResult, ProcessLaunch,
};
pub(super) use gwt::session_launch::launch_config_from_persisted_session;
#[cfg(test)]
pub(super) use gwt::session_launch::{
    apply_resume_identity_to_session, resume_handle_unavailable_reason,
};

use super::agent_maintenance;
use super::continuation::{
    durable_launch_recovery_exists, pending_execution_activation_status,
    pending_fresh_execution_activation_status,
};
use super::{
    active_agent_session_matches_work, combined_window_id, normalize_branch_name,
    ActiveAgentSession, AgentCapabilityIssuer, AgentKanbanLaunchTarget, AppEventProxy, AppRuntime,
    LaunchFeedbackContext, LiveSessionEntry, OutboundEvent, PendingContinueWork, UserEvent,
    WindowPreset, WindowProcessStatus, WorkspaceResumeContext,
};

pub(super) use gwt::project_runtime::continuation::claim_prepared_manual_successor_launch;

pub(crate) struct PendingLaunchCompletion {
    pub(crate) generation: u64,
    pub(crate) context: Option<super::ProjectContext>,
    pub(crate) current: Arc<AtomicBool>,
    pub(crate) operation_id: String,
    pub(crate) owner_pane_id: String,
    pub(crate) client_cell: super::RemoteLaunchClientCell,
    pub(crate) cancel_ack: super::RemoteLaunchCancelAck,
}

impl Drop for PendingLaunchCompletion {
    fn drop(&mut self) {
        self.current.store(false, Ordering::Release);
    }
}

#[cfg(test)]
pub(super) fn dispatch_agent_launch_success<F>(
    proxy: AppEventProxy,
    window_id: String,
    window_generation: Option<u64>,
    completion: AgentLaunchCompletion,
    spawn_project_index_bootstrap: F,
) where
    F: FnOnce(AppEventProxy, PathBuf),
{
    let project_index_root = completion.4.clone();
    proxy.send(UserEvent::LaunchComplete {
        window_id,
        window_generation,
        result: Box::new(Ok(completion)),
    });
    spawn_project_index_bootstrap(proxy, project_index_root);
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

/// Disk and process inputs captured before the GUI accepts a Monitor launch.
pub(super) use gwt::project_runtime::installation::{
    IssueMonitorSpawnAdmissionInput, PreparedIssueMonitorSpawnAdmission,
    ISSUE_MONITOR_SPAWN_ADMISSION_STALE, prepare_host_update_drain_launch_hold,
};
#[cfg(test)]
use gwt::project_runtime::installation::issue_monitor_prefs_fence_digest;

fn record_issue_monitor_gui_spawn_phase(
    issue_number: Option<u64>,
    phase: &'static str,
    started: &mut super::wizard::IssueMonitorGuiPhases,
) {
    if let Some(issue_number) = issue_number {
        started.record(phase, issue_number, None, None);
    }
}

#[derive(Debug, Clone)]
struct AgentWindowSpawnOptions {
    inherited_agent_name: Option<String>,
    workspace_resume_context: Option<WorkspaceResumeContext>,
    launch_feedback_context: Option<LaunchFeedbackContext>,
    agent_kanban_target: Option<AgentKanbanLaunchTarget>,
    continuation: Option<PendingContinueWork>,
    prepared_monitor_admission: Option<PreparedIssueMonitorSpawnAdmission>,
}

pub(super) use gwt::project_runtime::launch::{
    issue_monitor_trust_candidate_from_feedback, IssueMonitorTrustCandidate,
};

pub(super) use gwt::project_runtime::installation::IssueBranchLinkStore;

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
pub(super) use gwt::project_runtime::installation::emit_agent_launch_stage;

pub(super) use gwt::project_runtime::installation::launch_argv_summary;

/// SPEC-2359 W-17 (FR-398): dedup window for launches that are past window
/// registration but not yet live. Entries also clear on launch completion.
const INFLIGHT_LAUNCH_TTL: std::time::Duration = std::time::Duration::from_secs(60);

pub use gwt::project_runtime::launch_readiness::{
    continue_work_readiness_decision, ContinueWorkReadinessWatch, LaunchPaneDisposition,
    ReadinessDeadlineDecision, ReadinessPaneEvidence,
};

/// Issue #5194 AC-2: name the SessionStart hook configuration the agent should
/// have discovered, so an unready handoff tells a missing hook file apart from
/// a hook that ran but did not reach gwt in time.
pub(crate) use gwt::project_runtime::launch_readiness::readiness_hook_config_diagnosis;

/// Identity of a launch for in-flight dedup. Includes the agent and the
/// resume conversation so parallel restores of *different* Sessions on the
/// same Work (startup auto-resume) and multi-agent launches on one Work stay
/// allowed — only a re-request of the *same* launch dedupes. `None` when the
/// config carries neither a branch nor a working dir: such launches have no
/// stable Work identity and must never dedup against each other.
pub(super) use gwt::project_runtime::installation::inflight_launch_key;

#[cfg(test)]
pub(super) use gwt::project_runtime::launch::{
    codex_hook_discovery_mode_for_launch_config,
    codex_hook_discovery_mode_from_codex_version_output,
    codex_hook_discovery_mode_from_detected_codex_version, effective_host_codex_config_path,
    maybe_register_codex_managed_hook_trust_for_launch,
    register_codex_managed_project_trust_for_resolved_launch_with_host_context,
    validate_issue_monitor_managed_codex_worktree, HostEnvKeySemantics,
};

/// Choose one actual checkout whose repository and checked-out branch prove
/// the owner being repaired. Historical foreign or missing paths grant no
/// local mutation authority.
pub(super) use gwt::project_runtime::agent_dispatch::pm_successor_recovery_checkout;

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

    /// A stale GUI completion may cancel only its captured owner booking.
    pub(crate) fn cleanup_stale_project_completion(&self, event: &UserEvent) {
        match event {
            UserEvent::ProjectCompletion { event, .. } => {
                self.cleanup_stale_project_completion(event)
            }
            UserEvent::RemoteOwnerLaunchComplete(completion) => {
                let completion = completion.clone();
                let _ = self.blocking_tasks.try_spawn(move || {
                    if let Ok(executor) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        let _ = executor.block_on(super::cancel_remote_owner_launch(
                            &completion.owner_pane_id,
                            &completion.operation_id,
                            &completion.client_cell,
                            &completion.cancel_ack,
                        ));
                    }
                });
            }
            _ => {}
        }
    }

    pub(super) fn has_pending_agent_launch_worker(&mut self, window_id: &str) -> bool {
        if self
            .pending_launch_completions
            .get(window_id)
            .is_some_and(|pending| pending.current.load(Ordering::Acquire))
        {
            return true;
        }
        let Some(worker) = self.initial_launch_workers.get_mut(window_id) else {
            return false;
        };
        let Some(handle) = worker.as_ref() else {
            return true; // A normally returned worker has queued its completion.
        };
        if !handle.is_finished() {
            return true;
        }
        let returned = worker
            .take()
            .expect("finished launch worker")
            .join()
            .is_ok();
        if !returned {
            self.initial_launch_workers.remove(window_id);
        }
        returned
    }

    pub(super) fn launch_error_events_with_continue_work(
        &mut self,
        window_id: String,
        detail: String,
        launch_feedback_context: Option<LaunchFeedbackContext>,
    ) -> Vec<OutboundEvent> {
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
    ) -> Vec<OutboundEvent> {
        self.register_window(tab_id, raw_id);
        let window_id = combined_window_id(tab_id, raw_id);
        if preset.is_agent_terminal() && self.agent_maintenance.busy {
            let detail = agent_maintenance::AGENT_MAINTENANCE_BUSY.to_string();
            self.set_window_status(tab_id, raw_id, WindowProcessStatus::Error);
            self.window_details
                .insert(window_id.clone(), detail.clone());
            return self.status_events(window_id, WindowProcessStatus::Error, Some(detail));
        }
        if preset.is_agent_terminal() {
            if let Some(detail) = self.host_update_drain_launch_hold().unwrap_or_else(Some) {
                self.set_window_status(tab_id, raw_id, WindowProcessStatus::Error);
                self.window_details
                    .insert(window_id.clone(), detail.clone());
                return self.status_events(window_id, WindowProcessStatus::Error, Some(detail));
            }
        }
        if !preset.requires_process() {
            self.set_window_status(tab_id, raw_id, WindowProcessStatus::Running);
            return self.status_events(window_id, WindowProcessStatus::Running, None);
        }
        let Some(context) = self.project_context(tab_id) else {
            return Vec::new();
        };
        let generation = self
            .window_lifecycle_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&window_id)
            .copied();
        let result = match preset {
            WindowPreset::Claude | WindowPreset::Codex => {
                let agent = if preset == WindowPreset::Claude {
                    gwt_agent::AgentId::ClaudeCode
                } else {
                    gwt_agent::AgentId::Codex
                };
                let config = gwt_agent::AgentLaunchBuilder::new(agent)
                    .working_dir(&context.project_root)
                    .build();
                self.queue_project_owner_launch(
                    &context,
                    window_id.clone(),
                    generation,
                    Box::new(config),
                    Box::default(),
                )
            }
            WindowPreset::Shell => {
                let config = gwt::launch_wizard::ShellLaunchConfig {
                    working_dir: Some(context.project_root.clone()),
                    branch: None,
                    base_branch: None,
                    display_name: preset.title().to_string(),
                    runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
                    docker_service: None,
                    docker_lifecycle_intent: Default::default(),
                    windows_shell: None,
                    env_vars: Default::default(),
                    remove_env: Vec::new(),
                    command_override: None,
                    command_args_override: None,
                };
                self.queue_project_owner_shell(
                    &context,
                    window_id.clone(),
                    generation,
                    Box::new(config),
                )
            }
            _ => Err(format!("{} cannot be launched directly", preset.title())),
        };
        match result {
            Ok(mut events) => {
                events.extend(self.status_events(
                    window_id,
                    WindowProcessStatus::Starting,
                    Some("Launching...".into()),
                ));
                events
            }
            Err(error) => {
                self.set_window_status(tab_id, raw_id, WindowProcessStatus::Error);
                self.window_details.insert(window_id.clone(), error.clone());
                self.status_events(window_id, WindowProcessStatus::Error, Some(error))
            }
        }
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
        workspace_resume_context: Option<WorkspaceResumeContext>,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_options(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                inherited_agent_name: None,
                workspace_resume_context,
                launch_feedback_context: None,
                agent_kanban_target: None,
                continuation: None,
                prepared_monitor_admission: None,
            },
        )
    }

    pub(crate) fn spawn_agent_window_with_feedback(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        launch_feedback_context: LaunchFeedbackContext,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_options(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                inherited_agent_name: None,
                workspace_resume_context,
                launch_feedback_context: Some(launch_feedback_context),
                agent_kanban_target: None,
                continuation: None,
                prepared_monitor_admission: None,
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_agent_window_with_prepared_monitor_admission(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        launch_feedback_context: LaunchFeedbackContext,
        prepared: PreparedIssueMonitorSpawnAdmission,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_options(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                inherited_agent_name: None,
                workspace_resume_context,
                launch_feedback_context: Some(launch_feedback_context),
                agent_kanban_target: None,
                continuation: None,
                prepared_monitor_admission: Some(prepared),
            },
        )
    }

    pub(crate) fn spawn_agent_window_in_agent_kanban(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        launch_feedback_context: Option<LaunchFeedbackContext>,
        target: AgentKanbanLaunchTarget,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_options(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                inherited_agent_name: None,
                workspace_resume_context,
                launch_feedback_context,
                agent_kanban_target: Some(target),
                continuation: None,
                prepared_monitor_admission: None,
            },
        )
    }

    pub(crate) fn spawn_agent_window_with_identity(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        workspace_resume_context: Option<WorkspaceResumeContext>,
        inherited_agent_name: Option<String>,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_options(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                inherited_agent_name,
                workspace_resume_context,
                launch_feedback_context: None,
                agent_kanban_target: None,
                continuation: None,
                prepared_monitor_admission: None,
            },
        )
    }

    pub(crate) fn spawn_continue_work_window(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        workspace_resume_context: WorkspaceResumeContext,
        continuation: PendingContinueWork,
    ) -> Result<Vec<OutboundEvent>, String> {
        self.spawn_agent_window_with_options(
            tab_id,
            config,
            AgentWindowSpawnOptions {
                inherited_agent_name: None,
                workspace_resume_context: Some(workspace_resume_context),
                launch_feedback_context: None,
                agent_kanban_target: None,
                continuation: Some(continuation),
                prepared_monitor_admission: None,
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
    ) -> Vec<OutboundEvent> {
        let events = self.focus_window_events(window_id);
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

    pub(super) fn host_update_drain_launch_hold(&self) -> Result<Option<String>, String> {
        let project_roots = self
            .project_contexts()
            .into_iter()
            .map(|context| context.project_root)
            .collect::<Vec<_>>();
        prepare_host_update_drain_launch_hold(&project_roots)
    }

    pub(super) fn capture_issue_monitor_spawn_admission(
        &self,
        project_root: &Path,
        issue_number: u64,
        target_branch: &str,
    ) -> IssueMonitorSpawnAdmissionInput {
        IssueMonitorSpawnAdmissionInput {
            project_root: project_root.to_path_buf(),
            host_project_roots: self
                .project_contexts()
                .into_iter()
                .map(|context| context.project_root)
                .collect(),
            issue_number,
            target_branch: target_branch.to_string(),
            issue_link_cache_dir: self.issue_link_cache_dir.clone(),
        }
    }

    fn spawn_agent_window_with_options(
        &mut self,
        tab_id: &str,
        config: gwt_agent::LaunchConfig,
        options: AgentWindowSpawnOptions,
    ) -> Result<Vec<OutboundEvent>, String> {
        use gwt::project_runtime::launch_payload::{ManualSuccessorChoice, OwnerLaunchMetadata};
        if self.agent_maintenance.busy {
            return Err(agent_maintenance::AGENT_MAINTENANCE_BUSY.to_string());
        }
        let context = self.project_context(tab_id)
            .ok_or_else(|| "Project tab not found".to_string())?;
        let AgentWindowSpawnOptions {
            inherited_agent_name, workspace_resume_context, launch_feedback_context,
            agent_kanban_target, continuation, prepared_monitor_admission,
        } = options;
        if continuation.is_some() {
            return Err("Continue Work must be coordinated by the project execution owner".into());
        }
        let is_review = config.env_vars.get("GWT_REVIEW_DISPATCH").is_some_and(|value| value == "1");
        let issue_number = launch_feedback_context.as_ref()
            .and_then(|feedback| feedback.issue_monitor_issue_number);
        let resume_context = if is_review { None } else { workspace_resume_context };
        let metadata = OwnerLaunchMetadata {
            inherited_agent_name: inherited_agent_name.clone(),
            workspace_resume_context: resume_context.clone(),
            launch_feedback_context,
            manual_successor: ManualSuccessorChoice::from_intent(&config.execution_intent)?,
        };
        // Focus and layout are GUI projections. Admission, names, claims,
        // Session creation and the physical launch belong to the owner.
        if issue_number.is_none() && metadata.manual_successor.is_none() {
            if let Some(window_id) = self.live_agent_window_for_work(
                tab_id, config.branch.as_deref(), config.working_dir.as_deref(),
            ) {
                return Ok(self.focus_existing_live_work_agent_events(&window_id));
            }
        }
        let inflight_key = inflight_launch_key(tab_id, &config);
        if issue_number.is_none() && metadata.manual_successor.is_none() {
            if let Some((window_id, _)) = inflight_key.as_deref().and_then(|key| self.inflight_launches.get(key)) {
                return Ok(self.focus_existing_live_work_agent_events(&window_id.clone()));
            }
        }
        let purpose = if is_review {
            config.linked_issue_number.map(|number| format!("Review · Issue #{number}"))
        } else {
            resume_context.as_ref().and_then(WorkspaceResumeContext::purpose_title)
                .or_else(|| prepared_monitor_admission.as_ref().map(|prepared| prepared.purpose_title.clone()))
        };
        let tab = self.tab_mut(tab_id).ok_or_else(|| "Project tab not found".to_string())?;
        let window = tab.workspace.add_window_with_title(WindowPreset::Agent, config.display_name.clone(), true);
        if let Some(name) = inherited_agent_name { tab.workspace.set_agent_name(&window.id, Some(name)); }
        if let Some(purpose) = purpose { let _ = tab.workspace.set_purpose_title(&window.id, Some(purpose)); }
        let _ = tab.workspace.set_agent_id(&window.id, config.agent_id.command().to_string());
        let _ = tab.workspace.set_linked_issue_number(&window.id, config.linked_issue_number);
        if let Some(target) = agent_kanban_target {
            let _ = tab.workspace.place_agent_window_in_kanban(&window.id, &target.board_id, target.lane_id, None);
        } else if let Some(issue_number) = issue_number {
            if let Some(host) = tab.workspace.issue_preview_host_window_id() {
                let _ = tab.workspace.place_agent_window_in_issue_preview(&window.id, &host, issue_number);
            }
        }
        let raw_id = window.id.clone();
        self.register_window(tab_id, &raw_id);
        let window_id = combined_window_id(tab_id, &raw_id);
        let generation = self.window_lifecycle_generations.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner).get(&window_id).copied();
        self.window_pty_statuses.insert(window_id.clone(), initial_agent_window_status(&config));
        self.window_hook_states.remove(&window_id);
        if let Some(key) = inflight_key {
            self.inflight_launches.insert(key, (window_id.clone(), std::time::Instant::now()));
        }
        self.queue_project_owner_launch(&context, window_id, generation, Box::new(config), Box::new(metadata))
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
                    window_generation: None,
                    result: Box::new(Err(error.into())),
                });
                return;
            }
        };
        Self::spawn_agent_window_async_with_claim(
            proxy,
            sessions_dir,
            project_root,
            window_id,
            None,
            config,
            profile_config_path,
            agent_capability_issuer,
            prepared_manual_launch_claim,
            None,
            false,
        );
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn spawn_agent_window_async_with_claim(
        proxy: AppEventProxy,
        sessions_dir: PathBuf,
        project_root: String,
        window_id: String,
        window_generation: Option<u64>,
        config: gwt_agent::LaunchConfig,
        profile_config_path: PathBuf,
        agent_capability_issuer: Option<AgentCapabilityIssuer>,
        prepared_manual_launch_claim: Option<gwt_agent::SessionActiveLaunchHandshake>,
        issue_monitor_trust_candidate: Option<IssueMonitorTrustCandidate>,
        issue_monitor_launch: bool,
    ) {
        use gwt::project_runtime::launch::{AgentLaunchEvent, AgentLaunchInput};
        let event_proxy = proxy.clone();
        let event_window_id = window_id.clone();
        let project_key = gwt_core::paths::resolve_project_scope(Path::new(&project_root)).hash;
        let result = gwt::project_runtime::launch::prepare_agent_launch(
            AgentLaunchInput {
                sessions_dir,
                project_root,
                window_id: window_id.clone(),
                config,
                profile_config_path,
                agent_capability_issuer,
                prepared_manual_launch_claim,
                issue_monitor_trust_candidate,
                issue_monitor_launch,
            },
            move |event| match event {
                AgentLaunchEvent::Progress { message } => {
                    event_proxy.send(UserEvent::LaunchProgress {
                        window_id: event_window_id.clone(),
                        message,
                    })
                }
                AgentLaunchEvent::TerminalOutput { data } => {
                    event_proxy.send(UserEvent::LaunchTerminalOutput {
                        window_id: event_window_id.clone(),
                        data,
                    })
                }
                AgentLaunchEvent::Toast {
                    level,
                    message,
                    issue_number,
                } => event_proxy.send(UserEvent::Dispatch(vec![OutboundEvent::project(
                    project_key.clone(),
                    gwt::protocol::BackendEvent::IssueMonitorToast {
                        level,
                        message,
                        issue_number,
                        notification_transition: None,
                        notification_transition_id: None,
                    },
                )])),
            },
        );
        match result {
            Ok(completion) => dispatch_agent_launch_success(
                proxy,
                window_id,
                window_generation,
                completion,
                |proxy, project_index_root| {
                    crate::project_index_bootstrap::request_project_index_refresh(
                        &proxy,
                        project_index_root,
                    );
                },
            ),
            Err(error) => proxy.send(UserEvent::LaunchComplete {
                window_id,
                window_generation,
                result: Box::new(Err(error)),
            }),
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
        let work_id = work_id.trim();
        if work_id.is_empty() {
            return Vec::new();
        }
        let close_kind = match close_kind.trim().to_ascii_lowercase().as_str() {
            "done" => gwt_core::workspace_projection::WorkCloseKind::Done,
            "discarded" => gwt_core::workspace_projection::WorkCloseKind::Discarded,
            other => {
                tracing::warn!(
                    work_id = %work_id,
                    close_kind = %other,
                    "ignoring Work close with unknown close_kind"
                );
                return Vec::new();
            }
        };

        if !self.project_context_is_current(context) {
            return Vec::new();
        }
        let project_root = context.project_root.clone();

        // The session id of an agent-session Work is encoded in the Work id
        // (`work-session-<session_id>`). A live agent owns the Work when any
        // active session matches that id.
        let session_id = work_id
            .strip_prefix("work-session-")
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let has_live_agent = session_id.is_some_and(|session_id| {
            self.active_agent_sessions
                .values()
                .any(|session| session.session_id == session_id)
        });

        let decision = gwt_core::workspace_projection::decide_work_close(has_live_agent, None);

        match decision {
            gwt_core::workspace_projection::WorkCloseDecision::BlockedLiveAgent => {
                // FR-352: never clean up a Work while its agent session is live.
                tracing::warn!(
                    work_id = %work_id,
                    session_id = session_id.unwrap_or_default(),
                    "Work close blocked: owning agent session is still live; stop the agent before closing"
                );
                return Vec::new();
            }
            gwt_core::workspace_projection::WorkCloseDecision::RecordOnly => {
                // Work close records lifecycle only. Worktree deletion is an
                // independent cleanup operation with its own safety gates.
            }
        }

        // Record the terminal close in the work history. Idempotent against an
        // already-closed Work, so a duplicate close emits no new event.
        let recorded = Self::record_work_close(&project_root, work_id, close_kind);
        if let Err(error) = recorded {
            tracing::warn!(
                work_id = %work_id,
                error = %error,
                "failed to record Work terminal close event"
            );
        }

        // Broadcast the refreshed projection so the Work leaves the active
        // surface for every connected client.
        self.active_work_projection_broadcast_for_tab(&context.tab_id)
            .into_iter()
            .collect()
    }

    fn record_work_close(project_root:&Path,work_id:&str,kind:gwt_core::workspace_projection::WorkCloseKind)->Result<bool,String> {
        gwt::project_runtime::agent_dispatch::record_work_close(project_root,work_id,kind)
    }

    pub(super) fn close_work_for_agent(&mut self,principal:&gwt::agent_capability::AgentSessionPrincipal,work_id:&str,close_kind:&str)->Result<bool,(String,bool)> {
        let context=self.project_context_for_root(principal.canonical_project_root()).ok_or_else(||("authenticated project is not open".into(),false))?;
        let panes=self.agent_dispatch_pane_projection();
        let live=self.active_agent_sessions.values().filter(|session|self.tab(&session.tab_id).is_some_and(|tab|principal.authorizes_project_root(&tab.project_root))).map(|session|session.session_id.clone()).collect();
        let result=gwt::project_runtime::agent_dispatch::close_work_for_agent(&context.project_root,&self.sessions_dir,&panes,&live,principal,work_id,close_kind,|| {
            self.cached_work_close_target(&context,work_id)?;
            if !self.project_context_is_current(&context) {return Err(("project changed before Work close".into(),false));}
            Ok(())
        });
        if result.is_ok() {let _=self.active_work_projection_broadcast_for_tab(&context.tab_id);}
        result
    }

    fn supersede_invalid_work_for_pm(&mut self,context:&super::ProjectContext,work_id:&str)->Result<bool,(String,bool)> {
        if !self.project_context_is_current(context) {return Err(("project changed before Work supersession".into(),false));}
        let live=self.active_agent_sessions.values().map(|session|session.session_id.clone()).collect();
        let result=gwt::project_runtime::agent_dispatch::supersede_invalid_work_for_pm(&context.project_root,&self.sessions_dir,&live,work_id);
        if result.is_ok() {let _=self.active_work_projection_broadcast_for_tab(&context.tab_id);}
        result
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
}

#[cfg(test)]
#[path = "agent_launch_stage_tests.rs"]
mod agent_launch_stage_tests;

#[cfg(test)]
mod lazy_session_ledger_tests {
    use super::LaunchWizardMemoryCache;

    #[test]
    fn launch_complete_worker_resolves_session_ledger_before_gui_apply() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let (mut runtime, recorded, tasks, window_id, result) =
            crate::app_runtime::tests::queued_agent_completion_fixture(dir.path());
        runtime.launch_wizard_cache =
            LaunchWizardMemoryCache::load_with_agent_options(&runtime.sessions_dir, Vec::new());
        let executor = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("fixture executor");
        let owner = executor.block_on(gwt::project_runtime::test_support::ProjectOwnerHarness::start(dir.path()))
            .expect("production owner fixture");
        executor.block_on(owner.set_pty_start_gate(std::env::current_exe().expect("fixture binary"),
            vec!["app_runtime::tests::pty_start_gate_helper".into(), "--exact".into(), "--nocapture".into()]))
            .expect("use actual fixture gate");
        let (process, ..) = result.expect("immutable fixture command");
        let mut config = gwt_agent::AgentLaunchBuilder::new(gwt_agent::AgentId::Custom("fixture".into()))
            .working_dir(dir.path()).build();
        config.command = process.command;
        config.args = process.args;
        let address = runtime.window_lookup.get(&window_id).expect("window address").clone();
        runtime.register_window(&address.tab_id, &address.raw_id);
        let context = runtime.project_context(&address.tab_id).expect("project context");
        let generation = runtime.window_lifecycle_generations.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner).get(&window_id).copied();
        runtime.queue_project_owner_launch(&context, window_id.clone(), generation,
            Box::new(config), Box::default()).expect("queue actual owner launch");
        crate::app_runtime::tests::drain_queued_blocking_tasks(&tasks);
        let completion = crate::app_runtime::tests::take_remote_owner_launch_completion(&recorded);
        assert!(completion.result.is_ok(), "owner launch failed: {:?}", completion.result.as_ref().err());
        // This cache ingest panics if the launch worker did not resolve its ledger.
        runtime.handle_remote_owner_launch_complete(completion);
        assert!(runtime.active_agent_sessions.contains_key(&window_id));
        executor.block_on(owner.shutdown());
    }
}

#[cfg(all(test, windows))]
mod agent_window_status_tests {
    use super::*;

    #[cfg(windows)]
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

#[cfg(test)]
mod agent_schedule_admission_tests {
    use super::*;
    use std::fs;
    #[test]
    fn agent_schedule_prepared_admission_fences_member_change_but_not_other_plans() {
        let temp = tempfile::tempdir().unwrap();
        let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let path = temp.path().join("issue-monitor.json");
        let mut value = serde_json::json!({"agent_issue_schedule":{"revision":1,"reservations":[
            {"host_id":gwt::process::current_hostname(),"agent_member_id":"a","issue_number":42,"reason":"queue_order"},
            {"host_id":gwt::process::current_hostname(),"agent_member_id":"b","issue_number":43,"reason":"queue_order"}
        ]}});
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let original = issue_monitor_prefs_fence_digest(&path, Some(42)).unwrap();
        value["agent_issue_schedule"]["revision"] = serde_json::json!(2);
        value["agent_issue_schedule"]["reservations"][1]["agent_member_id"] =
            serde_json::json!("c");
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(
            issue_monitor_prefs_fence_digest(&path, Some(42)).unwrap(),
            original,
            "other member's next Issue must not invalidate this admission"
        );
        value["agent_issue_schedule"]["reservations"][0]["agent_member_id"] =
            serde_json::json!("b");
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert_ne!(
            issue_monitor_prefs_fence_digest(&path, Some(42)).unwrap(),
            original,
            "a prepared launch cannot silently change its selected member"
        );
    }
}
