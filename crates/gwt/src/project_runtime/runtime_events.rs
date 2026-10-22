//! Observations and exact pane teardown executed on the project owner.
use std::sync::{Arc, Mutex};
use base64::Engine;
use crate::{BackendEvent, WindowProcessStatus, project_transport::OutboundEvent};
use super::owner::{ProjectRuntime, ProjectRuntimeOutput, ProjectRuntimeCommand, CloseExactRequest};

// Display observations only: none of these facts authorizes a Session write.
#[derive(Default)]
pub(super) struct RuntimeObservations {
    approval: std::collections::HashMap<String, ApprovalPromptLatch>,
    approval_epoch: u64,
    approval_deadlines: std::collections::HashMap<String, (std::time::Instant, u64, u64)>,
    quota_holds: std::collections::HashMap<String, crate::IssueMonitorFailure>,
    quota_candidates: std::collections::HashMap<String, ProviderQuotaCandidate>,
    quota_deadlines: std::collections::HashMap<String, (std::time::Instant, u64)>,
    released_quota_notices: std::collections::HashMap<String, gwt_core::usage::ProviderLimitNotice>,
    api_error_holds: std::collections::HashMap<String, gwt_core::usage::ProviderApiError>,
    usage_accounts: Vec<gwt_core::usage::ProviderUsage>,
    usage_received_at: Option<std::time::Instant>,
    last_agent_activity: std::collections::HashMap<String, chrono::DateTime<chrono::Utc>>,
    last_heartbeat: std::collections::HashMap<String, chrono::DateTime<chrono::Utc>>,
    pub(super) last_output_at: std::collections::HashMap<String, chrono::DateTime<chrono::Utc>>,
}
impl RuntimeObservations {
    fn take_monitor_heartbeat_slot(&mut self, id: &str, now: chrono::DateTime<chrono::Utc>) -> bool {
        self.last_agent_activity.insert(id.into(), now);
        if self.last_heartbeat.get(id).is_some_and(|last| (now - *last).num_seconds() < 60) { return false; }
        self.last_heartbeat.insert(id.into(), now);
        true
    }
}
#[derive(Clone, Copy, Default)]
struct ApprovalPromptLatch {
    active_fingerprint: Option<u64>, resolving_fingerprint: Option<u64>,
    resolution_started: bool, pending_settle_token: Option<u64>,
}
#[derive(Clone, Copy)]
struct ProviderQuotaCandidate { first_seen: chrono::DateTime<chrono::Utc> }
const PROVIDER_QUOTA_SETTLE_SECS: i64 = 120;
const QUOTA_NOTICE_TAIL_LINES: usize = 8;
const API_ERROR_TAIL_LINES: usize = 16;
#[doc(hidden)]
pub const AGENT_ERROR_TAIL_MAX_CHARS: usize = 240;
const EXACT_RESUME_FAILURE_SIGNATURE: &str = "No conversation found with session ID";

const PROVIDER_ERROR_PREFIX: &str = "Error: ";
const RESUME_WRITER_CONFLICT_OUTER_PREFIX: &str = "Failed to resume session from ";
const RESUME_WRITER_CONFLICT_PREFIX: &str = "thread/resume failed during TUI bootstrap:";
const RESUME_WRITER_CONFLICT_SUFFIX: &str = "already has an active writer";
const RESUME_WRITER_CONFLICT_CODE: &str = "(code -32600)";
impl ProjectRuntime {
    fn issue_monitor_heartbeat(&mut self, id: &str) {
        if self.retained_stopped_panes.contains(id) { return; }
        let Some(pane) = self.panes.get(id) else { return; };
        let Some(session) = pane.session.as_ref() else { return; };
        if self.active_agent_sessions.get(id).is_none_or(|active| active.session_id != session.id) { return; }
        let now = chrono::Utc::now();
        if !self.observation.take_monitor_heartbeat_slot(id, now) { return; }
        let prefs_path = crate::issue_monitor_prefs_path_for_repo_path(&self.project_root);
        let issue_number = self.monitor_deliveries.get(id).map(|delivery| delivery.issue_number)
            .or_else(|| {
                let prefs = crate::load_issue_monitor_prefs(&prefs_path).ok()?;
                prefs.launched_issues.iter().find(|launched| launched.window_id == id).map(|launched| launched.issue_number)
            });
        let Some(issue_number) = issue_number else { return; };
        let payload = crate::runtime_daemon_events::issue_monitor_payload("control", serde_json::json!({
            "heartbeat": { "issue_number": issue_number,
                "at": now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), "agent_id": self.pane_agent_id(id) }
        }), std::process::id());
        if let Err(error) = crate::daemon_publisher::publish_issue_monitor_control(&self.project_root, payload) {
            tracing::debug!(%error, pane_id=id, "owner Monitor heartbeat publish failed (non-fatal)");
        }
    }

    pub(super) fn handle_provider_usage_snapshot(&mut self, accounts: Vec<gwt_core::usage::ProviderUsage>, now: chrono::DateTime<chrono::Utc>) -> Vec<OutboundEvent> {
        self.publish_provider_usage_observation(&accounts, now);
        self.observation.usage_received_at = Some(std::time::Instant::now());
        let released = self.observation
            .quota_holds
            .iter()
            .filter_map(|(window_id, failure)| {
                let crate::IssueMonitorFailure::ProviderUsageLimit {
                    provider,
                    evidence: Some(evidence),
                    ..
                } = failure
                else {
                    return None;
                };
                let account = accounts.iter().find(|account| {
                    Some(account.provider) == crate::issue_monitor::usage_provider_for_agent(provider)
                })?;
                evidence
                    .contradicted_by(account, now)
                    .then(|| (window_id.clone(), evidence.screen_text.clone()))
            })
            .collect::<Vec<_>>();
        let mut events = Vec::new();
        for (window_id, screen) in released {
            if let Some(notice) = screen.as_deref().and_then(|screen| {
                gwt_core::usage::detect_provider_limit_notice(
                    screen,
                    &now.with_timezone(&chrono::Local),
                )
            }) {
                self.observation.released_quota_notices
                    .insert(window_id.clone(), notice);
            }
            self.observation.quota_holds.remove(&window_id);
            self.observation.quota_candidates.remove(&window_id);
            self.observation.quota_deadlines.remove(&window_id);
            self.window_details.remove(&window_id);
            if let Some(state) = self.window_status(&window_id) {
                events.extend(self.status_events(window_id, state, None));
            }
        }
        self.observation.usage_accounts = accounts;
        events.extend(self.sweep_provider_quota_candidates(now));
        events
    }

    fn observe_terminal_status(&mut self, id: &str, status: WindowProcessStatus, exit_confirmed: bool, detail: Option<String>) -> Option<String> {
        let approval = self.observation.approval.contains_key(id)
            || (status == WindowProcessStatus::Error && self.current_screen_approval_prompt(id).is_some());
        let detail = if approval && status == WindowProcessStatus::Error {
            Some("Agent approval prompt ended unexpectedly".into())
        } else { detail };
        let terminal = matches!(status, WindowProcessStatus::Stopped | WindowProcessStatus::Error);
        let agent_id = self.pane_agent_id(id);
        let notice = if exit_confirmed && terminal && agent_id.is_some() && !self.retained_stopped_panes.contains(id) {
            let tail = self.screen_tail(id, QUOTA_NOTICE_TAIL_LINES, "\n").unwrap_or_default();
            gwt_core::usage::detect_provider_limit_notice(&format!("{}\n{tail}", detail.as_deref().unwrap_or_default()), &chrono::Local::now())
                .filter(|notice| self.observation.released_quota_notices.get(id) != Some(notice))
                .filter(|_| !self.provider_reports_healthy_for_pane(agent_id.as_deref(), id))
        } else { None };
        let detail = if let Some(notice) = notice {
            let evidence = crate::IssueMonitorProviderQuotaHoldEvidence::screen_notice(
                &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true), id,
                &self.screen_tail(id, QUOTA_NOTICE_TAIL_LINES, "\n").or_else(|| detail.clone()).unwrap_or_default(),
            ).with_poller(agent_id.as_deref(), &self.observation.usage_accounts);
            let events = self.commit_provider_quota_hold(id, &notice, agent_id.as_deref(), evidence);
            self.publish(events);
            self.window_details.get(id).cloned()
        } else if status == WindowProcessStatus::Error && agent_id.is_some() && !approval {
            compose_agent_error_detail(detail, self.screen_tail(id, 3, " ").as_deref())
        } else { detail };
        if terminal {
            self.observation.approval.remove(id); self.observation.approval_deadlines.remove(id);
            self.observation.quota_candidates.remove(id); self.observation.quota_deadlines.remove(id);
            self.observation.api_error_holds.remove(id);
        }
        if (status == WindowProcessStatus::Error
            || (status == WindowProcessStatus::Stopped && exit_confirmed))
            && !self.retained_stopped_panes.contains(id)
            && !self.observation.quota_holds.contains_key(id)
        {
            let message = detail.as_deref().unwrap_or(if status == WindowProcessStatus::Error {
                "Agent entered error state"
            } else {
                "Agent process exited"
            });
            let mode = self.panes.get(id).and_then(|pane| pane.session.as_ref()).map(|session| session.session_mode).unwrap_or_default();
            let failure = classify_issue_monitor_failure(message, mode);
            if let Err(error) = self.monitor_runtime_failure(id, message, failure) {
                tracing::warn!(pane_id = %id, %error, "could not report observed Monitor failure");
            }
        }
        match detail.as_ref().filter(|detail| !detail.is_empty()) {
            Some(detail) => { self.window_details.insert(id.into(), detail.clone()); },
            None => { self.window_details.remove(id); },
        }
        detail
    }
    pub(super) fn pane_hold_reason(&self, id: &str) -> Option<String> {
        (self.observation.quota_holds.contains_key(id) || self.observation.api_error_holds.contains_key(id))
            .then(|| self.window_details.get(id).cloned()).flatten()
    }

    pub(super) fn observed_window_status(&self, id: &str, status: WindowProcessStatus) -> WindowProcessStatus {
        let status = crate::window_state::apply_provider_quota_block(status, self.observation.quota_holds.contains_key(id));
        let status = crate::window_state::apply_provider_api_error_block(status, self.observation.api_error_holds.contains_key(id));
        if self.observation.approval.contains_key(id) && !matches!(status, WindowProcessStatus::Stopped | WindowProcessStatus::Error) {
            WindowProcessStatus::Waiting
        } else { status }
    }
    pub(super) fn next_observation_deadline(&self) -> Option<std::time::Instant> {
        self.observation.approval_deadlines.values().map(|value| value.0)
            .chain(self.observation.quota_deadlines.values().map(|value| value.0)).min()
    }
    pub(super) fn process_observation_deadlines(&mut self) {
        let now = std::time::Instant::now();
        let approval = self.observation.approval_deadlines.iter().filter(|(_, value)| value.0 <= now)
            .map(|(id, value)| (id.clone(), value.1, value.2)).collect::<Vec<_>>();
        for (id, incarnation, token) in approval {
            self.observation.approval_deadlines.remove(&id);
            if self.panes.get(&id).is_some_and(|pane| pane.incarnation == incarnation) {
                let events = self.handle_runtime_approval_settle(&id, token); self.publish(events);
            }
        }
        let quota = self.observation.quota_deadlines.iter().filter(|(_, value)| value.0 <= now)
            .map(|(id, value)| (id.clone(), value.1)).collect::<Vec<_>>();
        for (id, incarnation) in quota {
            self.observation.quota_deadlines.remove(&id);
            if self.panes.get(&id).is_some_and(|pane| pane.incarnation == incarnation) {
                let events = self.observe_provider_quota_notice_from_screen(&id, chrono::Utc::now()); self.publish(events);
            }
        }
    }
    pub(super) fn clear_pane_observations(&mut self, id: &str) {
        self.observation.approval.remove(id); self.observation.approval_deadlines.remove(id);
        self.observation.quota_holds.remove(id); self.observation.quota_candidates.remove(id);
        self.observation.quota_deadlines.remove(id); self.observation.released_quota_notices.remove(id);
        self.observation.api_error_holds.remove(id); self.observation.last_output_at.remove(id);
        self.observation.last_agent_activity.remove(id); self.observation.last_heartbeat.remove(id);
    }
    pub(super) fn complete_input(&mut self, target: CloseExactRequest, resolves_approval: bool, result: Result<(), String>, reply: tokio::sync::oneshot::Sender<Result<(), String>>) {
        let current = self.panes.get(&target.pane_id).is_some_and(|pane| pane.incarnation == target.incarnation
            && pane.identity == target.identity && pane.session.as_ref().map(|session| session.id.as_str()) == target.session_id.as_deref());
        if current {
            if resolves_approval && result.is_err() { self.cancel_runtime_approval_resolution(&target.pane_id); }
            if result.is_ok() { self.flush_pending_pm_wake(&target.pane_id); }
        }
        let _ = reply.send(result);
    }
    fn pane_agent_id(&self, id: &str) -> Option<String> {
        self.active_agent_sessions.get(id).map(|active| active.agent_id.clone())
            .or_else(|| self.panes.get(id)?.session.as_ref().map(|session| session.agent_id.to_string()))
    }
    fn current_approval_screen(&self, id: &str) -> Option<(crate::window_state::ApprovalPromptProvider, String)> {
        use crate::window_state::ApprovalPromptProvider;
        let provider = match self.pane_agent_id(id).as_deref().and_then(gwt_agent::resolve_agent_id) {
            Some(gwt_agent::AgentId::Codex) => ApprovalPromptProvider::Codex,
            Some(gwt_agent::AgentId::ClaudeCode) => ApprovalPromptProvider::ClaudeCode,
            _ => return None,
        };
        let screen = self.panes.get(id)?.pane.lock().ok()?.screen().contents();
        Some((provider, screen))
    }
    fn current_screen_approval_prompt(&self, id: &str) -> Option<u64> {
        let (provider, screen) = self.current_approval_screen(id)?;
        crate::window_state::approval_prompt_fingerprint(provider, &screen)
    }
    fn schedule_runtime_approval_settle(&mut self, id: &str) {
        let Some(pane) = self.panes.get(id) else { return; };
        self.observation.approval_epoch = self.observation.approval_epoch.wrapping_add(1).max(1);
        let token = self.observation.approval_epoch;
        let Some(latch) = self.observation.approval.get_mut(id) else { return; };
        latch.pending_settle_token = Some(token);
        self.observation.approval_deadlines.insert(id.into(), (std::time::Instant::now() + std::time::Duration::from_millis(100), pane.incarnation, token));
    }
    fn set_runtime_approval_latch(&mut self, id: &str, latch: Option<ApprovalPromptLatch>, _publish: bool, force: bool) -> Vec<OutboundEvent> {
        if !self.panes.contains_key(id) { self.observation.approval.remove(id); return Vec::new(); }
        let before = self.window_status(id);
        let waiting = self.observation.approval.contains_key(id);
        let overlay_changed = waiting != latch.is_some();
        if let Some(latch) = latch { self.observation.approval.insert(id.into(), latch); }
        else { self.observation.approval.remove(id); self.observation.approval_deadlines.remove(id); }
        if !overlay_changed && !force { return Vec::new(); }
        self.window_status(id).filter(|status| force || before != Some(*status))
            .map(|status| self.status_events(id.into(), status, None)).unwrap_or_default()
    }
    fn observe_codex_directory_trust_prompt_from_screen(&mut self, id: &str) {
        if self.current_approval_screen(id).is_some_and(|(provider, screen)| crate::window_state::directory_trust_prompt_fingerprint(provider, &screen).is_some()) {
            if let Err(error) = self.monitor_runtime_failure(id, "Codex requires directory trust confirmation for the managed worktree", Some(crate::IssueMonitorFailure::CodexDirectoryTrustPrompt)) {
                tracing::warn!(pane_id = %id, %error, "could not record directory trust prompt");
            }
        }
    }
    fn observe_permission_prompt_regression(&mut self, window_id: &str, prompt: Option<u64>) {
        let Some(fingerprint) = prompt else {
            return;
        };
        let Some(session) = self.active_agent_sessions.get(window_id) else {
            return;
        };
        let (worktree, session_id, agent_id) = (
            session.worktree_path.clone(),
            session.session_id.clone(),
            session.agent_id.clone(),
        );
        // A producing-work launch is the only one that carries an Execution
        // Control Record, and the record must be this session's — a pane
        // sitting in a worktree whose execution belongs to someone else is
        // not evidence about that execution.
        let Ok(Some(record)) = crate::cli::execution_state::load(&worktree) else {
            return;
        };
        if record.primary_session_id != session_id {
            return;
        }
        if !Self::launch_had_to_be_prompt_free(&session_id) {
            return;
        }
        // The prompt stays on screen across many output chunks. Recording it
        // once is the fact; recording it per chunk would take the trusted
        // store write lease in a loop for no added truth.
        if matches!(crate::cli::permission_readiness::load(&worktree), Ok(Some(_))) {
            return;
        }
        match crate::cli::permission_readiness::record_prompt_regression(
            &worktree,
            record.owner_kind.as_str(),
            record.owner_number,
            &session_id,
            &agent_id,
            fingerprint,
        ) {
            Ok(recorded) => tracing::warn!(
                gate_id = %recorded.gate_id,
                owner = record.owner_number,
                provider = %agent_id,
                "permission prompt regression recorded on a launch that had to be prompt-free (Issue #4544)"
            ),
            Err(error) => tracing::warn!(
                %error,
                owner = record.owner_number,
                "could not record the permission prompt regression"
            ),
        }
    }

    /// Whether this session's launch was required to run without permission
    /// prompts.
    ///
    /// Today that is exactly the unattended route: an autonomous launch has no
    /// human who could answer. A manual Start Work launch may still legitimately
    /// prompt, and treating it as a regression would block deliveries that were
    /// never broken.
    fn launch_had_to_be_prompt_free(session_id: &str) -> bool {
        crate::cli::execution_state::session_launch_route(Some(session_id))
            .is_some_and(|route| !route.is_attended())
    }

    pub(super) fn observe_runtime_approval_prompt(
        &mut self,
        window_id: &str,
        observed: Option<u64>,
    ) -> Vec<OutboundEvent> {
        let current = self.observation.approval.get(window_id).copied();
        match (current, observed) {
            (None, None) => Vec::new(),
            (None, Some(fingerprint)) => self.set_runtime_approval_latch(
                window_id,
                Some(ApprovalPromptLatch {
                    active_fingerprint: Some(fingerprint),
                    resolving_fingerprint: None,
                    resolution_started: false,
                    pending_settle_token: None,
                }),
                true,
                false,
            ),
            (Some(latch), None)
                if latch.resolution_started
                    && (latch.active_fingerprint.is_none()
                        || latch.resolving_fingerprint == latch.active_fingerprint) =>
            {
                if latch.pending_settle_token.is_none() {
                    self.schedule_runtime_approval_settle(window_id);
                }
                Vec::new()
            }
            (Some(_), None) => Vec::new(),
            (Some(mut latch), Some(fingerprint))
                if latch.active_fingerprint.is_none()
                    || latch.active_fingerprint == Some(fingerprint) =>
            {
                latch.active_fingerprint = Some(fingerprint);
                if latch.resolution_started {
                    latch.resolving_fingerprint = None;
                    latch.resolution_started = false;
                    latch.pending_settle_token = None;
                }
                self.observation.approval
                    .insert(window_id.to_string(), latch);
                Vec::new()
            }
            (Some(_), Some(fingerprint)) => {
                let mut events = self.set_runtime_approval_latch(window_id, None, true, true);
                events.extend(self.set_runtime_approval_latch(
                    window_id,
                    Some(ApprovalPromptLatch {
                        active_fingerprint: Some(fingerprint),
                        resolving_fingerprint: None,
                        resolution_started: false,
                        pending_settle_token: None,
                    }),
                    true,
                    true,
                ));
                events
            }
        }
    }

    pub(super) fn begin_runtime_approval_resolution(&mut self, window_id: &str) {
        let Some(latch) = self.observation.approval.get_mut(window_id) else {
            return;
        };
        latch.resolving_fingerprint = latch.active_fingerprint;
        latch.resolution_started = true;
        latch.pending_settle_token = None;
    }

    pub(super) fn cancel_runtime_approval_resolution(&mut self, window_id: &str) {
        let Some(latch) = self.observation.approval.get_mut(window_id) else {
            return;
        };
        latch.resolving_fingerprint = None;
        latch.resolution_started = false;
        latch.pending_settle_token = None;
    }

    pub(super) fn handle_runtime_approval_settle(
        &mut self,
        window_id: &str,
        token: u64,
    ) -> Vec<OutboundEvent> {
        let Some(latch) = self.observation.approval.get(window_id).copied() else {
            return Vec::new();
        };
        if latch.pending_settle_token != Some(token) || !latch.resolution_started {
            return Vec::new();
        }
        let Some((provider, screen)) = self.current_approval_screen(window_id) else {
            return Vec::new();
        };
        if let Some(fingerprint) = crate::window_state::approval_prompt_fingerprint(provider, &screen)
        {
            return self.observe_runtime_approval_prompt(window_id, Some(fingerprint));
        }
        if crate::window_state::has_approval_prompt_evidence(provider, &screen) {
            if let Some(latch) = self.observation.approval.get_mut(window_id) {
                if latch.pending_settle_token == Some(token) {
                    latch.pending_settle_token = None;
                }
            }
            return Vec::new();
        }
        self.set_runtime_approval_latch(window_id, None, true, false)
    }

    fn screen_tail(&self, id: &str, lines: usize, separator: &str) -> Option<String> {
        let runtime = self.panes.get(id)?;
        let pane = runtime.pane.lock().ok()?;
        let contents = pane.screen().contents();
        let screen_lines: Vec<&str> = contents
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let start = screen_lines.len().saturating_sub(lines);
        let tail = screen_lines[start..].join(separator);
        (!tail.is_empty()).then_some(tail)
    }

    pub(super) fn observe_provider_quota_notice(
        &mut self,
        window_id: &str,
        screen: Option<&str>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<OutboundEvent> {
        if self.observation.quota_holds.contains_key(window_id) {
            return Vec::new();
        }
        if self.pane_agent_id(window_id).is_none() {
            return Vec::new();
        }
        let notice = screen.and_then(|screen| {
            gwt_core::usage::detect_provider_limit_notice(
                screen,
                &now.with_timezone(&chrono::Local),
            )
        });
        let Some(notice) = notice else {
            self.observation.quota_candidates.remove(window_id);
            self.observation.quota_deadlines.remove(window_id);
            self.observation.released_quota_notices.remove(window_id);
            return Vec::new();
        };
        if self.observation.released_quota_notices.get(window_id) == Some(&notice) {
            return Vec::new();
        }
        self.observation.released_quota_notices.remove(window_id);
        let agent_id = self.pane_agent_id(window_id);
        if !self.observation.quota_candidates.contains_key(window_id) {
            if let Some(pane) = self.panes.get(window_id) {
                self.observation.quota_deadlines.insert(window_id.into(), (std::time::Instant::now() + std::time::Duration::from_secs(PROVIDER_QUOTA_SETTLE_SECS as u64), pane.incarnation));
            }
        }
        let first_seen = self.observation
            .quota_candidates
            .entry(window_id.to_string())
            .or_insert_with(|| ProviderQuotaCandidate { first_seen: now })
            .first_seen;
        // Issue #3923 AC-3: the poller reading the account as usable
        // contradicts the screen, so the settle window alone must not promote
        // the notice. The candidate stays pending: a later poller reading can
        // still corroborate it, and the notice leaving the screen abandons it.
        if self.provider_reports_healthy_for_pane(agent_id.as_deref(), window_id) {
            // The existing poller may go away with the GUI. Reconsider this
            // pending screen at the same freshness limit, without fetching.
            if let (Some(received), Some(pane)) = (self.observation.usage_received_at, self.panes.get(window_id)) {
                self.observation.quota_deadlines.insert(window_id.into(), (received + std::time::Duration::from_secs(gwt_core::usage::state::DEFAULT_STALE_AFTER_SECS as u64 + 1), pane.incarnation));
            }
            return Vec::new();
        }
        let corroborated = agent_id.as_deref().is_some_and(|agent_id| {
            crate::issue_monitor::provider_limit_reached_for_agent(
                agent_id,
                &self.current_usage_accounts(now),
            )
        });
        let settled = now
            .signed_duration_since(first_seen)
            .num_seconds()
            .ge(&PROVIDER_QUOTA_SETTLE_SECS);
        if !corroborated && !settled {
            return Vec::new();
        }
        self.observation.quota_candidates.remove(window_id);
            self.observation.quota_deadlines.remove(window_id);
        // Millisecond precision so a hold formed right after an operator's
        // clear is ordered after that release instead of sharing its second.
        let evidence = crate::IssueMonitorProviderQuotaHoldEvidence::screen_notice(
            &now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            window_id,
            screen.unwrap_or_default(),
        )
        .with_poller(agent_id.as_deref(), &self.observation.usage_accounts);
        self.commit_provider_quota_hold(window_id, &notice, agent_id.as_deref(), evidence)
    }

    /// Issue #3923 AC-3: whether the usage poller currently contradicts a
    /// quota notice on `window_id`'s screen. Logged when it does, because the
    /// suppressed hold is itself the diagnosis of a stale notice.
    fn current_usage_accounts(&self, now: chrono::DateTime<chrono::Utc>) -> Vec<gwt_core::usage::ProviderUsage> {
        use gwt_core::usage::{state::{apply_staleness, DEFAULT_STALE_AFTER_SECS}, UsageState};
        let receipt_expired = self.observation.usage_received_at.is_some_and(|received| received.elapsed().as_secs() > DEFAULT_STALE_AFTER_SECS as u64);
        self.observation.usage_accounts.iter().cloned().map(|mut account| {
            account.state = apply_staleness(account.state, account.fetched_at, now, DEFAULT_STALE_AFTER_SECS);
            if receipt_expired && account.state == UsageState::Ok { account.state = UsageState::Stale { age_secs: DEFAULT_STALE_AFTER_SECS as u64 + 1 }; }
            account
        }).collect()
    }

    fn provider_reports_healthy_for_pane(&self, agent_id: Option<&str>, window_id: &str) -> bool {
        let healthy = agent_id.is_some_and(|agent_id| {
            crate::issue_monitor::provider_reports_healthy_for_agent(
                agent_id,
                &self.current_usage_accounts(chrono::Utc::now()),
            )
        });
        if healthy {
            tracing::info!(
                window_id = %window_id,
                agent_id = ?agent_id,
                "provider limit notice on screen but the usage poller reads the account as usable; not holding (Issue #3923)"
            );
        }
        healthy
    }

    /// Latch the block, project the pane as waiting, and tell the Monitor the
    /// slot is free.
    ///
    /// The slot is released even though the process may still be alive: the
    /// account is out for as long as the provider says, and holding a slot for
    /// days stops the whole queue at the default `max_active = 1`. The pane
    /// stays on screen with its session intact so the same conversation can be
    /// resumed after the reset.
    fn commit_provider_quota_hold(
        &mut self,
        window_id: &str,
        notice: &gwt_core::usage::ProviderLimitNotice,
        agent_id: Option<&str>,
        evidence: crate::IssueMonitorProviderQuotaHoldEvidence,
    ) -> Vec<OutboundEvent> {
        tracing::warn!(
            window_id = %window_id,
            agent_id = ?agent_id,
            screen_text = ?evidence.screen_text,
            poller_state = ?evidence.poller_state,
            poller_limit_reached = ?evidence.poller_limit_reached,
            poller_windows = ?evidence.poller_windows,
            "provider quota hold committed from the pane screen (Issue #3923)"
        );
        let failure = provider_usage_limit_failure(notice, agent_id, Some(evidence));
        let detail = gwt_core::usage::describe_provider_limit_notice(
            notice,
            Some(provider_label(notice, agent_id).as_str()),
        );
        self.observation.quota_holds
            .insert(window_id.to_string(), failure);
        self.window_details
            .insert(window_id.to_string(), detail.clone());
        let mut events = Vec::new();
        if let Err(error) = self.monitor_runtime_failure(window_id, &detail, self.observation.quota_holds.get(window_id).cloned()) {
            tracing::warn!(pane_id = %window_id, %error, "could not record provider quota hold");
        }
        if let Some(composed) = self.window_status(window_id) {
            events.extend(self.status_events(window_id.to_string(), composed, Some(detail)));
        }
        events
    }

    /// Issue #4584: fold one live-screen observation into the API-error state
    /// for `window_id`.
    ///
    /// Both directions matter and both are immediate. An error that has just
    /// appeared stops the pane reading as `running` on this call, because the
    /// twenty minutes this Issue reports were spent waiting for some other
    /// mechanism to notice. An error that has left the screen releases the
    /// hold on this call, because output resuming is proof the agent is back
    /// — and that release is what keeps a momentary false reading from
    /// outliving the chunk that caused it.
    pub(super) fn observe_provider_api_error(
        &mut self,
        window_id: &str,
        screen: Option<&str>,
    ) -> Vec<OutboundEvent> {
        if self.pane_agent_id(window_id).is_none() {
            return Vec::new();
        }
        // Issue #3616 owns this pane already, with a corroborated account and
        // a reset instant this reading does not have. Two holds for one pane
        // would only fight over its detail. An earlier API-error hold is
        // dropped rather than left behind: the quota hold now explains the
        // pane, and a stale entry would outlive it at teardown.
        if self.observation.quota_holds.contains_key(window_id) {
            self.observation.api_error_holds.remove(window_id);
            return Vec::new();
        }
        let detected = screen.and_then(gwt_core::usage::detect_provider_api_error);
        match detected {
            Some(error) => {
                if self.observation.api_error_holds.get(window_id) == Some(&error) {
                    return Vec::new();
                }
                let detail = gwt_core::usage::describe_provider_api_error(
                    &error,
                    self.pane_agent_id(window_id).as_deref(),
                );
                tracing::warn!(
                    window_id = %window_id,
                    http_status = ?error.http_status,
                    transient = error.transient,
                    summary = %error.summary,
                    "a provider API error ended this pane's turn; projecting it as waiting (Issue #4584)"
                );
                self.observation.api_error_holds
                    .insert(window_id.to_string(), error);
                self.window_details
                    .insert(window_id.to_string(), detail.clone());
                let mut events = Vec::new();
                if let Some(composed) = self.window_status(window_id) {
                    events.extend(self.status_events(
                        window_id.to_string(),
                        composed,
                        Some(detail),
                    ));
                }
                events
            }
            None => {
                if self.observation.api_error_holds.remove(window_id).is_none() {
                    return Vec::new();
                }
                self.window_details.remove(window_id);
                let mut events = Vec::new();
                if let Some(composed) = self.window_status(window_id) {
                    events.extend(self.status_events(window_id.to_string(), composed, None));
                }
                events
            }
        }
    }

    /// Issue #4584: classify this pane's own live screen, the same way the
    /// quota path does, so a test exercises the read a real pty feeds.
    ///
    /// A wider tail than the quota notice needs: the CLI writes its own "done"
    /// line plus four lines of prompt furniture underneath the error, so an
    /// eight-line window would only just reach it.
    pub(super) fn observe_provider_api_error_from_screen(
        &mut self,
        window_id: &str,
    ) -> Vec<OutboundEvent> {
        let screen = self.screen_tail(window_id, API_ERROR_TAIL_LINES, "\n");
        self.observe_provider_api_error(window_id, screen.as_deref())
    }

    /// Issue #3616: classify this pane's own live screen. The production entry
    /// point — the output path and the poller sweep both go through here, so a
    /// test can exercise the same read a real pty feeds.
    pub(super) fn observe_provider_quota_notice_from_screen(
        &mut self,
        window_id: &str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<OutboundEvent> {
        let screen = self.screen_tail(window_id, QUOTA_NOTICE_TAIL_LINES, "\n");
        self.observe_provider_quota_notice(window_id, screen.as_deref(), now)
    }

    /// Issue #3616: re-check every pending candidate against its pane's current
    /// screen.
    ///
    /// A blocked pane emits no further output, so the output path alone would
    /// never reach the settle deadline. This runs on the usage-poller tick,
    /// which is also where fresh corroboration arrives.
    pub(super) fn sweep_provider_quota_candidates(
        &mut self,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<OutboundEvent> {
        let pending: Vec<String> = self.observation.quota_candidates.keys().cloned().collect();
        let mut events = Vec::new();
        for window_id in pending {
            events.extend(self.observe_provider_quota_notice_from_screen(&window_id, now));
        }
        events
    }

}

fn marker_is_inside_double_quotes(line: &str, marker_offset: usize) -> bool {
    let mut quoted = false;
    let mut escaped = false;
    for byte in line[..marker_offset].bytes() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' => escaped = true,
            b'"' => quoted = !quoted,
            _ => {}
        }
    }
    quoted
}

fn resume_writer_conflict_outer_offset(line: &str) -> Option<usize> {
    let anchored_provider_output = |offset: usize| {
        let output = &line[offset..];
        if output.starts_with(RESUME_WRITER_CONFLICT_OUTER_PREFIX) {
            Some(offset)
        } else {
            output
                .strip_prefix(PROVIDER_ERROR_PREFIX)
                .filter(|detail| detail.starts_with(RESUME_WRITER_CONFLICT_OUTER_PREFIX))
                .map(|_| offset + PROVIDER_ERROR_PREFIX.len())
        }
    };

    let trimmed = line.trim_start();
    let leading_whitespace = line.len() - trimmed.len();
    anchored_provider_output(leading_whitespace).or_else(|| {
        let last_output = " — last output: ";
        let output_offset = line.find(last_output)? + last_output.len();
        anchored_provider_output(output_offset)
    })
}

/// Classify a typed failure out of an agent's exit detail.
///
/// The two exit-detail causes are checked in this order because they answer
/// different questions. A provider quota block is a property of the account
/// and applies to any session mode, so it is tested first; the late-resume
/// writer race can only happen while resuming. Screen-only onboarding prompts
/// are classified separately from this exit-detail path.
#[doc(hidden)]
pub fn classify_issue_monitor_failure(
    detail: &str,
    session_mode: gwt_agent::SessionMode,
) -> Option<crate::IssueMonitorFailure> {
    if let Some(failure) = classify_provider_usage_limit(detail) {
        return Some(failure);
    }
    classify_resume_writer_conflict(detail, session_mode)
}

/// Issue #3616: the provider stated it is out of quota.
///
/// Detection lives in `gwt_core::usage` because the message formats and their
/// reset clauses are provider domain knowledge, not runtime-event knowledge.
/// `Local::now()` is the reference zone on purpose: both providers print a
/// local wall clock with no offset, so the machine running the agent is the
/// only anchor available.
#[doc(hidden)]
pub fn classify_provider_usage_limit(detail: &str) -> Option<crate::IssueMonitorFailure> {
    let notice = gwt_core::usage::detect_provider_limit_notice(detail, &chrono::Local::now())?;
    Some(provider_usage_limit_failure(&notice, None, None))
}

/// `pane_agent_id` is the agent the pane is actually running, and it wins over
/// the notice's own wording: Claude's weekly-limit text names no provider at
/// all, and mis-attributing the block would tell the PM the wrong account is
/// out.
#[doc(hidden)]
pub fn provider_usage_limit_failure(
    notice: &gwt_core::usage::ProviderLimitNotice,
    pane_agent_id: Option<&str>,
    evidence: Option<crate::IssueMonitorProviderQuotaHoldEvidence>,
) -> crate::IssueMonitorFailure {
    crate::IssueMonitorFailure::ProviderUsageLimit {
        provider: provider_label(notice, pane_agent_id),
        resets_at: notice
            .resets_at
            .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
        evidence: evidence.map(Box::new),
    }
}

/// The agent id to report as the exhausted account, falling back to the
/// notice's hint and finally to `unknown` — never to a guess.
#[doc(hidden)]
pub fn provider_label(
    notice: &gwt_core::usage::ProviderLimitNotice,
    pane_agent_id: Option<&str>,
) -> String {
    if let Some(agent_id) = pane_agent_id
        .map(str::trim)
        .filter(|agent_id| !agent_id.is_empty())
    {
        return agent_id.to_string();
    }
    match notice.provider {
        Some(gwt_core::usage::UsageProvider::Codex) => "codex".to_string(),
        Some(gwt_core::usage::UsageProvider::ClaudeCode) => "claude".to_string(),
        None => "unknown".to_string(),
    }
}

/// Classify the provider's exact late-resume writer race without promoting
/// unrelated launch failures that happen to mention a writer.
fn classify_resume_writer_conflict(
    detail: &str,
    session_mode: gwt_agent::SessionMode,
) -> Option<crate::IssueMonitorFailure> {
    if session_mode != gwt_agent::SessionMode::Resume {
        return None;
    }
    detail.lines().find_map(|line| {
        let outer_offset = resume_writer_conflict_outer_offset(line)?;
        let prefix_offset =
            outer_offset + line[outer_offset..].find(RESUME_WRITER_CONFLICT_PREFIX)?;
        if marker_is_inside_double_quotes(line, prefix_offset) {
            return None;
        }
        let after_prefix = prefix_offset + RESUME_WRITER_CONFLICT_PREFIX.len();
        let writer_offset =
            after_prefix + line[after_prefix..].find(RESUME_WRITER_CONFLICT_SUFFIX)?;
        if marker_is_inside_double_quotes(line, writer_offset) {
            return None;
        }
        let after_writer = writer_offset + RESUME_WRITER_CONFLICT_SUFFIX.len();
        let code_offset = after_writer + line[after_writer..].find(RESUME_WRITER_CONFLICT_CODE)?;
        if marker_is_inside_double_quotes(line, code_offset) {
            return None;
        }
        Some(crate::IssueMonitorFailure::ResumeWriterConflict {
            holder_window_id: None,
        })
    })
}

/// Compose the persistent window detail for an errored agent process from the
/// plain exit detail and the final screen tail. Pure so the classification is
/// unit-testable without a PTY.
#[doc(hidden)]
pub fn compose_agent_error_detail(base: Option<String>, tail: Option<&str>) -> Option<String> {
    let tail = tail.map(str::trim).filter(|tail| !tail.is_empty());
    let Some(tail) = tail else {
        return base;
    };
    // Issue #3490: several Codex agents initializing the shared `~/.codex`
    // state directory at once lose the SQLite race, and the provider's answer
    // is a nested stack trace that tells the operator nothing actionable.
    // Checked before truncation because the lock refusal is the tail of a long
    // path-heavy message and would be cut off. The replacement carries the
    // transient-retry hint, so the Issue Monitor requeues without spending an
    // attempt on host contention.
    if gwt_agent::is_codex_shared_state_lock_failure(tail) {
        return Some(gwt_agent::codex_shared_state_lock_detail());
    }
    // Issue #4445: an npm shim whose target executable was renamed away by the
    // provider's auto-update reports a localized shell message and a bare exit
    // status. The path it could not find is the whole diagnosis, and it is at
    // the head of the tail, so it is named before truncation can drop it.
    if let Some(named) = gwt_agent::missing_launcher_binary_detail(tail) {
        return Some(named);
    }
    let tail: String = if tail.chars().count() > AGENT_ERROR_TAIL_MAX_CHARS {
        let mut truncated: String = tail.chars().take(AGENT_ERROR_TAIL_MAX_CHARS).collect();
        truncated.push('…');
        truncated
    } else {
        tail.to_string()
    };
    if tail.contains(EXACT_RESUME_FAILURE_SIGNATURE) {
        return Some(
            "Exact session restore failed. The agent no longer has this conversation; \
             use Continue work to start a new conversation with handoff context."
                .to_string(),
        );
    }
    match base {
        Some(base) if !base.is_empty() => Some(format!("{base} — last output: {tail}")),
        _ => Some(format!("Agent exited — last output: {tail}")),
    }
}


impl ProjectRuntime {
    pub(super) fn input_exact(
        &mut self,
        request: super::owner::InputRequest,
        reply: tokio::sync::oneshot::Sender<Result<(), String>>,
    ) {
        let pty = self.panes.get(&request.target.pane_id)
            .filter(|runtime| runtime.incarnation == request.target.incarnation
                && runtime.session.as_ref().map(|session| session.id.as_str()) == request.target.session_id.as_deref()
                && runtime.identity == request.target.identity)
            .ok_or_else(|| "pane or exact Session changed before input".to_string())
            .and_then(|runtime| runtime.pane.lock().map(|pane| pane.shared_pty()).map_err(|error| error.to_string()));
        let pty = match pty {
            Ok(pty) => pty,
            Err(error) => { let _ = reply.send(Err(error)); return; }
        };
        let resolves_approval = crate::window_state::is_approval_resolution_input(&request.data);
        if resolves_approval { self.begin_runtime_approval_resolution(&request.target.pane_id); }
        let input_id = request.target.pane_id.clone();
        let target = request.target.clone();
        let sender = self.sender.clone();
        let reply = Arc::new(Mutex::new(Some(reply)));
        let worker_reply = reply.clone();
        let spawn = std::thread::Builder::new().name("project-pane-input".into()).spawn(move || {
            let result = (|| {
                if !request.submit {
                    return pty.write_input(request.data.as_bytes()).map_err(|error| error.to_string());
                }
                let reservation = pty.reserve_input_transaction().map_err(|error| error.to_string())?;
                let (body, submit) = ["\r\n", "\r", "\n"].iter().find_map(|ending| {
                    request.data.strip_suffix(ending).map(|body| (body, Some(*ending)))
                }).unwrap_or((&request.data, None));
                if !body.is_empty() { reservation.write_input(body.as_bytes()).map_err(|error| error.to_string())?; }
                if let Some(submit) = submit {
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    reservation.write_input(submit.as_bytes()).map_err(|error| error.to_string())?;
                }
                Ok(())
            })();
            if let Some(reply) = worker_reply.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                let _ = sender.send(ProjectRuntimeCommand::InputCompleted { target, resolves_approval, result, reply });
            }
        });
        match spawn {
            Ok(worker) => {
                self.input_workers.retain(|worker| !worker.is_finished());
                self.input_workers.push(worker);
            }
            Err(error) => {
                if resolves_approval { self.cancel_runtime_approval_resolution(&input_id); }
                if let Some(reply) = reply.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                    let _ = reply.send(Err(error.to_string()));
                }
            }
        }
    }
    pub(super) fn stop_exact(&mut self, request: CloseExactRequest) -> Result<(), String> {
        let runtime = self.panes.get(&request.pane_id).ok_or("pane is no longer owned")?;
        if runtime.incarnation != request.incarnation || runtime.identity != request.identity
            || runtime.session.as_ref().map(|session| session.id.as_str()) != request.session_id.as_deref() {
            return Err("pane or exact Session changed before stop".into());
        }
        let pty = runtime.pane.lock().map_err(|error| error.to_string())?.shared_pty();
        if let Some(identity) = runtime.identity.as_ref() {
            let capability = self.agent_capability_issuer.clone().zip(self.agent_capability_tokens.get(&request.pane_id).cloned());
            crate::session_finalizer::stop_exact_runtime(&self.sessions_dir, identity, runtime.incarnation,
                &pty, &request.pane_id, capability, false)?;
        } else {
            pty.kill().map_err(|error| error.to_string())?;
        }
        pty.revoke_input_generation();
        self.clear_pane_observations(&request.pane_id);
        self.retained_stopped_panes.insert(request.pane_id.clone());
        self.revoke_agent_capability_for_window(&request.pane_id);
        self.window_pty_statuses.insert(request.pane_id.clone(), WindowProcessStatus::Stopped);
        self.publish(self.status_events(request.pane_id, WindowProcessStatus::Stopped, None));
        Ok(())
    }
    pub(super) fn handle_transport(&mut self, event: crate::project_transport::TransportEvent) {
        use crate::{project_transport::TransportEvent, FrontendEvent};
        match event {
            TransportEvent::AgentFrontend { client_id, grant, request } => self.handle_agent_frontend(client_id, grant, request),
            TransportEvent::RuntimeHook(event) => self.handle_runtime_hook(event),
            TransportEvent::FreshExecutionReadyResend { grant, request, reply } => {
                let (result, events) = self.resend_fresh_execution_ready(&grant, &request);
                self.publish(events);
                let _ = reply.send(result);
            }
            TransportEvent::WorkspaceProjectionChanged { project_root } => {
                if gwt_core::repo_hash::detect_repo_hash(&project_root).as_ref() == Some(&self.project_key) {
                    self.publish_workspace_changed(&project_root);
                }
            }
            TransportEvent::BrowserFrontend { client_id, input_seq, received_at, event: FrontendEvent::TerminalInput { id, data } } => {
                let _perf_route = (data.contains('\n') || data.contains('\r')).then(|| crate::perf::RouteTimer::start(crate::perf::PerfRoute::PromptSend));
                let seq = input_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let write_started = std::time::Instant::now();
                let resolves_approval = crate::window_state::is_approval_resolution_input(&data);
                if resolves_approval { self.begin_runtime_approval_resolution(&id); }
                let result = self.panes.get(&id).ok_or_else(|| "pane is no longer owned".to_string())
                    .and_then(|runtime| runtime.pane.lock().map_err(|error| error.to_string()))
                    .and_then(|pane| pane.write_input(data.as_bytes()).map_err(|error| error.to_string()));
                if let Err(error) = result {
                    if resolves_approval { self.cancel_runtime_approval_resolution(&id); }
                    tracing::warn!(pane_id = %id, %error, "project pane input failed");
                } else {
                    let completed = std::time::Instant::now();
                    log_terminal_input_completion(&client_id, seq, &id,
                        completed.duration_since(write_started).as_micros() as u64,
                        completed.duration_since(received_at).as_millis() as u64, self.panes.len());
                    self.flush_pending_pm_wake(&id);
                }
            }
            TransportEvent::BrowserFrontend { event: FrontendEvent::UpdateTerminalGrid { id, cols, rows }, .. } => {
                if let Some(runtime) = self.panes.get(&id) {
                    if let Ok(mut pane) = runtime.pane.lock() {
                        if let Err(error) = pane.resize(cols, rows) {
                            tracing::warn!(pane_id = %id, %error, "project pane resize failed");
                        }
                    }
                }
            }
            TransportEvent::BrowserFrontend { client_id, event: FrontendEvent::FrontendReady, .. } => {
                let pane_ids = self.panes.keys().cloned().collect::<Vec<_>>();
                self.publish(self.client_pane_snapshot_repair_events(&client_id, &pane_ids));
            }
            TransportEvent::ClientPaneSnapshotRepair { client_id, pane_ids } => {
                self.publish(self.client_pane_snapshot_repair_events(&client_id, &pane_ids));
            }
            _ => {}
        }
    }

    pub(super) fn client_pane_snapshot_repair_events(&self, client_id: &str, pane_ids: &[String]) -> Vec<OutboundEvent> {
        pane_ids.iter().filter_map(|id| {
            let runtime = self.panes.get(id)?;
            let (snapshot, seq) = runtime.pane.lock().map(|pane| (pane.snapshot_bytes(), pane.output_seq())).unwrap_or_default();
            (!snapshot.is_empty()).then(|| {
                OutboundEvent::reply(client_id, BackendEvent::TerminalSnapshot {
                    id: id.clone(), data_base64: base64::engine::general_purpose::STANDARD.encode(snapshot),
                }).with_terminal_stream_seq(Some(seq))
            })
        }).collect()
    }

    pub(super) fn revoke_unbound_agent_capability(&self, token: Option<&str>) {
        if let (Some(issuer), Some(token)) = (&self.agent_capability_issuer, token) { issuer.revoke_token(token); }
    }
    pub(super) fn revoke_agent_capability_for_window(&mut self, id: &str) {
        if let Some(token) = self.agent_capability_tokens.remove(id) { self.revoke_unbound_agent_capability(Some(&token)); }
    }
    pub(super) fn status_events(&self, id: String, status: WindowProcessStatus, detail: Option<String>) -> Vec<OutboundEvent> {
        vec![
            OutboundEvent::project(self.project_key.clone(), BackendEvent::WindowState { window_id: id.clone(), state: status }),
            OutboundEvent::project(self.project_key.clone(), BackendEvent::TerminalStatus { id, status, detail }),
        ]
    }
    pub(super) fn publish(&self, events: Vec<OutboundEvent>) {
        for event in events { let _ = self.outbound.send(ProjectRuntimeOutput::Frontend(event)); }
    }
    pub(super) fn handle_runtime_hook(&mut self, event: crate::RuntimeHookEvent) {
        if event.project_root.as_deref().and_then(|root| gwt_core::repo_hash::detect_repo_hash(std::path::Path::new(root))).as_ref() != Some(&self.project_key) { return; }
        if event.kind != crate::RuntimeHookEventKind::RuntimeState {
            let mut public_event = event.clone();
            public_event.continuation_readiness_nonce = None;
            self.publish(vec![OutboundEvent::project(self.project_key.clone(), BackendEvent::RuntimeHookEvent { event: public_event })]);
        }
        // Coordination notifications belong to the project even without a
        // live pane. Only non-readiness events retain the legacy ID fallback.
        let candidates = [event.gwt_session_id.as_deref(),
            if event.source_event.as_deref() == Some("SessionStart") { None }
            else { event.agent_session_id.as_deref() }];
        let Some(id) = candidates.into_iter().flatten().find_map(|session_id|
            self.active_agent_sessions.iter().find_map(|(id, active)|
                (active.session_id == session_id).then(|| id.clone()))) else { return; };
        if self.pending_closes.contains_key(&id) { return; }
        self.issue_monitor_heartbeat(&id);
        let previous = self.window_status(&id);
        self.observation.approval.remove(&id);
        self.observation.approval_deadlines.remove(&id);
        if event.source_event.as_deref() == Some("SessionStart") {
            if let Some(pending) = self.pending_tool_runtime_migrations.remove(&id) {
                if let Err(error) = super::launch::persist_lazy_tool_runtime_provenance_migration(&self.sessions_dir, &pending) {
                    let events = self.launch_error_events_with_continue_work(id, error, None);
                    self.publish(events);
                    return;
                }
            }
            let events = self.finalize_fresh_execution_launch_session_start(&id, event.continuation_readiness_nonce.as_deref());
            self.publish(events);
            let events = self.finalize_continue_work_session_start(&id, event.continuation_readiness_nonce.as_deref());
            self.publish(events);
        }
        if let Some(status) = crate::window_state::runtime_hook_window_state(&event) {
            self.observation.quota_holds.remove(&id);
            self.observation.quota_candidates.remove(&id);
            self.observation.quota_deadlines.remove(&id);
            self.observation.released_quota_notices.remove(&id);
            self.window_hook_states.insert(id.clone(), status);
            let detail = event.message.as_deref().map(str::trim).filter(|message| !message.is_empty()).map(str::to_owned);
            if crate::window_state::is_live_agent_hook_state(status) { self.window_details.remove(&id); }
            else if let Some(detail) = detail.as_ref() { self.window_details.insert(id.clone(), detail.clone()); }
            if let Some(composed) = self.window_status(&id) {
                if previous != Some(composed) {
                    self.publish(self.status_events(id, composed, detail));
                }
            }
        } else if self.window_status(&id) != previous {
            if let Some(status) = self.window_status(&id) { self.publish(self.status_events(id, status, None)); }
        }
    }
    pub(super) fn handle_pane_event(&mut self, event: crate::pane_runtime::PaneRuntimeEvent) {
        match event {
            crate::pane_runtime::PaneRuntimeEvent::Output { id, incarnation, data, seq } => {
                if self.panes.get(&id).is_none_or(|pane| pane.incarnation != incarnation) { return; }
                let observed = self.window_output_bytes.entry(id.clone()).or_default();
                *observed = observed.saturating_add(data.len() as u64);
                if !data.is_empty() { self.observation.last_output_at.insert(id.clone(), chrono::Utc::now()); self.issue_monitor_heartbeat(&id); }
                let event = OutboundEvent::project(self.project_key.clone(), BackendEvent::TerminalOutput { id: id.clone(), data_base64: base64::engine::general_purpose::STANDARD.encode(data) }).with_terminal_stream_seq(Some(seq));
                self.publish(vec![event]);
                // Stop retains the terminal for snapshot replay, so already
                // queued output may still arrive. It is display data only.
                if self.retained_stopped_panes.contains(&id) { return; }
                self.observe_codex_directory_trust_prompt_from_screen(&id);
                let prompt = self.current_screen_approval_prompt(&id);
                self.observe_permission_prompt_regression(&id, prompt);
                let mut events = self.observe_runtime_approval_prompt(&id, prompt);
                events.extend(self.observe_provider_quota_notice_from_screen(&id, chrono::Utc::now()));
                events.extend(self.observe_provider_api_error_from_screen(&id));
                self.publish(events);
            }
            crate::pane_runtime::PaneRuntimeEvent::Status { id, incarnation, status, detail, exit_confirmed } => {
                if self.panes.get(&id).is_none_or(|pane| pane.incarnation != incarnation) { return; }
                let (status, detail) = if self.retained_stopped_panes.contains(&id) {
                    (WindowProcessStatus::Stopped, None)
                } else if exit_confirmed && status == WindowProcessStatus::Running {
                    // PTY state and exit are sampled separately. A confirmed
                    // exit supersedes a Running sample taken just before it.
                    (WindowProcessStatus::Stopped, detail)
                } else { (status, detail) };
                if status == WindowProcessStatus::Running { self.issue_monitor_heartbeat(&id); }
                let detail = self.observe_terminal_status(&id, status, exit_confirmed, detail);
                if status == WindowProcessStatus::Error { self.window_hook_states.remove(&id); }
                self.window_pty_statuses.insert(id.clone(), status);
                let projected = self.window_status(&id).unwrap_or(status);
                self.publish(self.status_events(id.clone(), projected, detail));
                if exit_confirmed {
                    if let Err(error) = self.finalize_observed_exit(&id, incarnation, projected) {
                        tracing::error!(pane_id = %id, %error, "owner could not finalize exact process exit");
                    }
                }
            }
        }
    }
    fn finalize_observed_exit(&mut self, id: &str, incarnation: u64, status: WindowProcessStatus) -> Result<(), String> {
        let runtime = self.panes.get(id).ok_or("exited pane is no longer owned")?;
        if runtime.incarnation != incarnation { return Err("exited pane incarnation changed".into()); }
        let target = CloseExactRequest { pane_id: id.into(), incarnation,
            session_id: runtime.session.as_ref().map(|session| session.id.clone()), identity: runtime.identity.clone() };
        let monitor = self.capture_monitor_pane_close(&target)?;
        let (pty, exit) = {
            let pane = runtime.pane.lock().map_err(|error| error.to_string())?;
            (pane.shared_pty(), pane.last_exit().cloned())
        };
        if pty.try_wait().map_err(|error| error.to_string())?.is_none() {
            return Err("process exit has not been proven".into());
        }
        pty.revoke_input_generation();
        let receipt = exit.map(|exit| gwt_agent::SessionExitReceipt {
            exit_code: exit.exit_code, signal: exit.signal, exited_at: exit.observed_at.into(),
        });
        if let Some(identity) = runtime.identity.as_ref() {
            if !gwt_agent::persist_session_terminal_status_if_execution_identity_matches(
                &self.sessions_dir, identity, incarnation, gwt_agent::AgentStatus::Stopped,
            ).map_err(|error| error.to_string())? { return Err("terminal Session identity changed".into()); }
            if let Some(receipt) = receipt.as_ref() {
                gwt_agent::update_session(&self.sessions_dir, &identity.session_id, |session| {
                    if gwt_agent::SessionExecutionIdentity::from_session(session).map_err(std::io::Error::other)?.as_ref() != Some(identity) {
                        return Err(std::io::Error::other("exit receipt Session identity changed"));
                    }
                    session.record_process_exit(receipt);
                    Ok(())
                }).map_err(|error| error.to_string())?;
            }
        } else if runtime.session.is_some() {
            let stopped = self.finalize_unbound_session(id, false, receipt.as_ref())?;
            self.panes.get_mut(id).expect("owned pane").session = Some(stopped);
        }
        self.revoke_agent_capability_for_window(id);
        let remove_window = status == WindowProcessStatus::Stopped && self.active_agent_sessions.contains_key(id)
            && !self.retained_stopped_panes.contains(id);
        if remove_window {
            self.close_exact_with_monitor(target.clone(), monitor)?;
        } else {
            self.finalize_stopped_workspace(id)?;
            // Error/quota outcomes were already handed to the existing Monitor
            // failure transition; a window_closed control must not replace them.
            if status == WindowProcessStatus::Stopped {
                if let Some(monitor) = monitor { super::monitor::finalize_monitor_pane_close(monitor)?; }
            }
        }
        if status == WindowProcessStatus::Error { self.record_owned_pm_crash(&target); }
        // A retained diagnostic terminal is no longer a live agent after
        // exact process exit and durable finalization have both succeeded.
        self.active_agent_sessions.remove(id);
        let _ = self.outbound.send(ProjectRuntimeOutput::PaneFinalized { target, remove_window, status });
        Ok(())
    }

    fn finalize_stopped_workspace(&self, id: &str) -> Result<(), String> {
        let Some(active) = self.active_agent_sessions.get(id) else { return Ok(()); };
        let root = self.panes.get(id).and_then(|runtime| runtime.session.as_ref())
            .and_then(|session| session.project_state_root.as_deref()).unwrap_or(&self.project_root);
        finalize_close_workspace(root, active, id)?;
        self.publish_workspace_changed(root);
        Ok(())
    }

    pub(super) fn teardown_owned_pane(&mut self, id: &str) -> Result<(), String> {
        self.pending_pm_wakes.remove(id);
        let Some(mut runtime) = self.panes.remove(id) else { return Ok(()); };
        self.pty_writers.write().unwrap_or_else(std::sync::PoisonError::into_inner).remove(id);
        let pty = runtime.pane.lock().unwrap_or_else(std::sync::PoisonError::into_inner).shared_pty();
        teardown_captured_pane(&mut runtime, &pty, id)
    }
    pub(super) fn stop_window_runtime_without_session_projection(&mut self, id: &str) {
        if let Err(error) = self.teardown_owned_pane(id) {
            tracing::warn!(pane_id = id, %error, "owner pane teardown failed");
        }
    }
    pub(super) fn close_window_events(&mut self, id: &str) -> Vec<OutboundEvent> {
        self.stop_window_runtime_without_session_projection(id);
        self.active_agent_sessions.remove(id);
        self.revoke_agent_capability_for_window(id);
        self.status_events(id.into(), WindowProcessStatus::Stopped, None)
    }
    pub(super) fn launch_error_events_with_continue_work(&mut self, id: String, detail: String, _feedback: Option<super::owner::LaunchFeedbackContext>) -> Vec<OutboundEvent> {
        self.pending_tool_runtime_migrations.remove(&id);
        if self.pending_continue_work.contains_key(&id) {
            return self.continue_work_launch_failed_events(&id, &detail);
        }
        self.fresh_execution_launch_failed_events(&id, &detail)
    }
    pub(super) fn close_exact(&mut self, request: CloseExactRequest) -> Result<(), String> {
        self.close_exact_with_ticket(request, None)
    }

    pub(super) fn close_exact_with_ticket(&mut self, request: CloseExactRequest, ticket: Option<&crate::agent_capability::AgentSelfCloseCapabilityTicket>) -> Result<(), String> {
        if !self.panes.contains_key(&request.pane_id) && self.closed_receipts.get(&request.pane_id) == Some(&request) { return Ok(()); }
        let monitor = self.capture_monitor_pane_close(&request)?;
        self.close_exact_with_monitor_and_ticket(request, monitor, ticket)
    }

    fn close_exact_with_monitor(&mut self, request: CloseExactRequest, monitor: Option<super::monitor::MonitorPaneClose>) -> Result<(), String> {
        self.close_exact_with_monitor_and_ticket(request, monitor, None)
    }

    fn close_exact_with_monitor_and_ticket(&mut self, request: CloseExactRequest, monitor: Option<super::monitor::MonitorPaneClose>, ticket: Option<&crate::agent_capability::AgentSelfCloseCapabilityTicket>) -> Result<(), String> {
        let (pty, mut handoff) = self.reserve_close_handoff(&request, ticket)?;
        let result = self.close_exact_reserved(request, monitor);
        settle_close_handoff(&pty, &mut handoff, result)
    }

    fn reserve_close_handoff(&self, request: &CloseExactRequest,
        ticket: Option<&crate::agent_capability::AgentSelfCloseCapabilityTicket>,
    ) -> Result<(Arc<gwt_terminal::PtyHandle>, Option<crate::session_finalizer::CloseHandoffReservation>), String> {
        let runtime = self.panes.get(&request.pane_id).ok_or("pane is no longer owned")?;
        if runtime.incarnation != request.incarnation || runtime.identity != request.identity || runtime.session.as_ref().map(|session| session.id.as_str()) != request.session_id.as_deref() {
            return Err("pane or exact Session changed before close handoff".into());
        }
        let pty = self.pty_writers.read().map_err(|error| error.to_string())?.get(&request.pane_id).cloned().ok_or("PTY is no longer owned")?;
        // A separately accepted Stop can revoke the ticket after the direct
        // self-close ACK. Only the same already-dead terminal runtime may
        // finish without another bearer reservation. The common finalizer
        // rechecks this proof under the exact Session lease before mutation.
        let already_terminal = runtime.identity.as_ref().is_some_and(|identity| {
            gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path_for_pid(
                &self.sessions_dir, std::process::id(), &identity.session_id,
            )).ok().is_some_and(|state| {
                state.execution_identity.as_ref() == Some(identity)
                    && state.runtime_incarnation == Some(runtime.incarnation)
                    && state.host_started_at == crate::process::host_process_start_time(std::process::id())
                    && matches!(state.status, gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted)
                    && pty.try_wait().ok().flatten().is_some()
            })
        });
        let handoff = match (self.agent_capability_issuer.clone(), runtime.identity.as_ref()) {
            (Some(issuer), Some(identity)) => {
                let reservation = match (ticket, self.agent_capability_tokens.get(&request.pane_id)) {
                    (Some(_), _) if already_terminal => None,
                    (Some(ticket), _) => Some(issuer.begin_self_close_manual_execution_handoff(ticket, &identity.execution_binding)?),
                    (None, Some(token)) if issuer.active_execution_binding_for_token(token).is_some() => Some(issuer.begin_manual_execution_handoff(token, &identity.execution_binding)?),
                    _ => None,
                };
                reservation.map(|reservation| crate::session_finalizer::CloseHandoffReservation::new(issuer, reservation))
            }
            _ => None,
        };
        Ok((pty, handoff))
    }

    fn close_exact_reserved(&mut self, request: CloseExactRequest, monitor: Option<super::monitor::MonitorPaneClose>) -> Result<(), String> {
        let runtime = self.panes.get(&request.pane_id).ok_or_else(|| "pane is no longer owned".to_string())?;
        if runtime.incarnation != request.incarnation || request.session_id.as_deref() != runtime.session.as_ref().map(|session| session.id.as_str()) || runtime.identity != request.identity {
            return Err("pane or exact Session changed before close".into());
        }
        let pty = self.pty_writers.read().map_err(|error| error.to_string())?.get(&request.pane_id).cloned().ok_or("PTY is no longer owned")?;
        let close_root = runtime.session.as_ref().and_then(|session| session.project_state_root.clone())
            .unwrap_or_else(|| self.project_root.clone());
        finalize_close_session(&self.sessions_dir, &self.project_key,
            self.panes.get_mut(&request.pane_id).expect("validated pane"), &pty, &request)?;
        self.finalize_stopped_workspace(&request.pane_id)?;
        if let Some(monitor) = monitor { super::monitor::finalize_monitor_pane_close(monitor)?; }
        self.teardown_owned_pane(&request.pane_id)?;
        self.complete_close_metadata(request, &close_root);
        Ok(())
    }

    fn complete_close_metadata(&mut self, request: CloseExactRequest, close_root: &std::path::Path) {
        if let Some(session_id) = request.session_id.as_deref() {
            let (_, status) = deregister_pm_for_closed_window_in_background(&close_root, session_id);
            if let Some(status) = status { self.publish(vec![OutboundEvent::project(self.project_key.clone(), status)]); }
        }
        self.active_agent_sessions.remove(&request.pane_id);
        self.revoke_agent_capability_for_window(&request.pane_id);
        self.window_hook_states.remove(&request.pane_id);
        self.window_pty_statuses.remove(&request.pane_id);
        self.window_details.remove(&request.pane_id);
        self.publish(self.status_events(request.pane_id.clone(), WindowProcessStatus::Stopped, None));
        self.retained_stopped_panes.remove(&request.pane_id);
        self.clear_pane_observations(&request.pane_id);
        self.closed_receipts.insert(request.pane_id.clone(), request);
    }
    pub(super) fn install_owned_pane(&mut self, id: &str, incarnation: u64, pane: gwt_terminal::Pane, session: Option<gwt_agent::Session>, identity: Option<gwt_agent::SessionExecutionIdentity>) {
        self.clear_pane_observations(id);
        self.retained_stopped_panes.remove(id);
        self.closed_receipts.remove(id);
        self.pty_writers.write().unwrap_or_else(std::sync::PoisonError::into_inner).insert(id.into(), pane.shared_pty());
        let child_identity = pane.pty().process_id().and_then(|pid| {
            crate::process::host_process_start_time(pid).or_else(|| {
                let session = session.as_ref()?;
                let proof = gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path(&self.sessions_dir, &session.id)).ok()?;
                (proof.child_pid == Some(pid) && proof.runtime_incarnation == Some(incarnation)
                    && proof.host_started_at == crate::process::host_process_start_time(std::process::id()))
                    .then_some(proof.child_started_at).flatten()
            }).map(|birth| (pid, birth))
        });
        let pane = Arc::new(Mutex::new(pane));
        let sender = self.sender.clone();
        let output = crate::pane_runtime::spawn_output_thread(id.into(), incarnation, pane.clone(), move |event| { let _ = sender.send(ProjectRuntimeCommand::Pane(event)); });
        let sender = self.sender.clone();
        let status = crate::pane_runtime::spawn_status_thread(id.into(), incarnation, pane.clone(), move |event| { let _ = sender.send(ProjectRuntimeCommand::Pane(event)); });
        self.panes.insert(id.into(), super::owner::OwnedPane { child_identity, started_at_ms: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64, incarnation, pane, output: Some(output), status: Some(status), identity, session });
    }
}

#[doc(hidden)]
pub fn log_terminal_input_completion(
    client_id: &str,
    seq: u64,
    window_id: &str,
    write_us: u64,
    elapsed_ms: u64,
    pty_writer_count: usize,
) {
    if elapsed_ms >= 30 {
        tracing::warn!(
            target: "gwt_input_trace",
            stage = "fast_path_write",
            client_id,
            seq,
            window_id,
            write_us,
            elapsed_ms,
            pty_writer_count,
            "terminal_input receive-to-PTY latency exceeded budget"
        );
    } else {
        tracing::debug!(
            target: "gwt_input_trace",
            stage = "fast_path_write",
            client_id,
            seq,
            window_id,
            write_us,
            elapsed_ms,
            pty_writer_count,
            "terminal_input written to PTY via WS fast-path"
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use super::super::owner::{InputRequest, ProjectRuntimeConfig};
    use std::{collections::HashMap, time::Duration};

    #[test]
    fn issue_monitor_heartbeat_throttle_counts_from_the_last_publication() {
        let mut observations = RuntimeObservations::default();
        let at = |secs| chrono::DateTime::parse_from_rfc3339("2026-09-22T07:58:46Z").unwrap().with_timezone(&chrono::Utc) + chrono::Duration::seconds(secs);
        let due = [0, 30, 59, 61, 90, 121].map(|secs| observations.take_monitor_heartbeat_slot("agent", at(secs)));
        assert_eq!(due, [true, false, false, true, false, true]);
        assert_eq!(observations.last_agent_activity.get("agent"), Some(&at(121)), "every arrival remains activity");
    }

    #[test]
    fn owner_output_observations_preserve_waiting_and_recovery() {
        let _env = gwt_core::test_support::env_lock().lock().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        assert!(std::process::Command::new("git").args(["init", "-q"]).arg(temp.path()).status().unwrap().success());
        assert!(std::process::Command::new("git").args(["remote", "add", "origin", "https://github.com/example/owner-observation.git"]).current_dir(temp.path()).status().unwrap().success());
        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1/hook", "ws://127.0.0.1/ws", "ws://127.0.0.1/agent");
        let (output, _events) = tokio::sync::mpsc::unbounded_channel();
        let (mut owner, _commands) = ProjectRuntime::initialize(ProjectRuntimeConfig {
            project_root: temp.path().into(), sessions_dir: temp.path().join("sessions"), profile_config_path: temp.path().join("config.toml"),
        }, issuer, output).unwrap();
        let pane = gwt_terminal::Pane::new("agent".into(), "/bin/sh".into(), vec!["-c".into(), "exec cat".into()], 100, 30, HashMap::new(), Some(temp.path().into())).unwrap();
        struct KillOnDrop(Arc<gwt_terminal::PtyHandle>);
        impl Drop for KillOnDrop { fn drop(&mut self) { let _ = self.0.kill(); self.0.release_descriptors(); } }
        let _cleanup = KillOnDrop(pane.shared_pty());
        let session = gwt_agent::Session::new(temp.path(), "work/issue-4735", gwt_agent::AgentId::ClaudeCode);
        owner.active_agent_sessions.insert("agent".into(), super::super::workspace::ActiveAgentSession { window_id: "agent".into(), session_id: session.id.clone(), agent_id: "claude".into(), branch_name: "work/issue-4735".into(), display_name: "agent".into(), worktree_path: temp.path().into(), agent_project_root: temp.path().display().to_string(), runtime_target: gwt_agent::LaunchRuntimeTarget::default(), tab_id: "tab".into() });
        owner.install_owned_pane("agent", 9, pane, Some(session), None);
        owner.window_hook_states.insert("agent".into(), WindowProcessStatus::Running);
        owner.handle_runtime_hook(crate::RuntimeHookEvent {
            kind: crate::RuntimeHookEventKind::RuntimeState, source_event: Some("PostToolUse".into()),
            gwt_session_id: owner.panes["agent"].session.as_ref().map(|session| session.id.clone()),
            continuation_readiness_nonce: None, agent_session_id: None, project_root: Some(temp.path().display().to_string()),
            branch: None, status: Some("Running".into()), tool_name: None, message: None, occurred_at: chrono::Utc::now().to_rfc3339(),
        });
        assert!(owner.observation.last_agent_activity.contains_key("agent"), "hook arrival refreshes the owner activity clock");
        assert!(!owner.observation.last_output_at.contains_key("agent"), "no terminal output remains unknown");
        owner.observation.last_agent_activity.remove("agent");
        let before_output = chrono::Utc::now() - chrono::Duration::seconds(1);

        let observe = |owner: &mut ProjectRuntime, bytes: &[u8]| {
            owner.panes["agent"].pane.lock().unwrap().process_bytes(bytes);
            owner.handle_pane_event(crate::pane_runtime::PaneRuntimeEvent::Output { id: "agent".into(), incarnation: 9, data: bytes.to_vec(), seq: 1 });
        };
        assert_eq!(owner.window_status("agent"), Some(WindowProcessStatus::Running));
        observe(&mut owner, b"API Error: 529 {\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\r\n");
        assert_eq!(owner.window_status("agent"), Some(WindowProcessStatus::Waiting), "provider API error must be observed by the owner output path");
        assert!(owner.window_details["agent"].contains("529"));
        let target = CloseExactRequest { pane_id: "agent".into(), incarnation: 9,
            session_id: owner.panes["agent"].session.as_ref().map(|session| session.id.clone()), identity: None };
        let canvas = crate::IssueMonitorWindowSnapshot { project_tab_id: "tab".into(), observed_at: chrono::Utc::now().to_rfc3339(),
            windows: vec![crate::IssueMonitorWindowObservation { monitor_owned: true, window_id: "agent".into(), issue_number: Some(4735), status: WindowProcessStatus::Running, review_dispatch: false, hold_reason: None, last_output_at: None },
                crate::IssueMonitorWindowObservation { monitor_owned: false, window_id: "dormant".into(), issue_number: None, status: WindowProcessStatus::Stopped, review_dispatch: false, hold_reason: None, last_output_at: None }] };
        let enriched = owner.enrich_monitor_window_snapshot(super::super::monitor_usage::MonitorWindowSnapshotRequest { snapshot: canvas.clone(), targets: vec![target.clone()] });
        assert_eq!(enriched.windows.len(), 2, "the complete GUI canvas must be retained");
        assert_eq!(enriched.windows[0].status, WindowProcessStatus::Waiting);
        assert!(enriched.windows[0].hold_reason.as_deref().is_some_and(|reason| reason.contains("529")));
        let last_output = chrono::DateTime::parse_from_rfc3339(enriched.windows[0].last_output_at.as_deref().expect("output time recorded")).unwrap().with_timezone(&chrono::Utc);
        assert!(last_output >= before_output);
        assert!(owner.observation.last_agent_activity.contains_key("agent"), "terminal output refreshes activity even within the heartbeat throttle");
        let mut stale = target; stale.incarnation -= 1;
        let untouched = owner.enrich_monitor_window_snapshot(super::super::monitor_usage::MonitorWindowSnapshotRequest { snapshot: canvas.clone(), targets: vec![stale] });
        assert_eq!(untouched, canvas, "an older GUI receipt must not observe a replacement runtime");
        observe(&mut owner, b"\x1b[2J\x1b[HResuming work\r\n");
        assert_eq!(owner.window_status("agent"), Some(WindowProcessStatus::Running));
        assert!(!owner.window_details.contains_key("agent"));
        // The same owner keeps the former GUI approval settle semantics.
        owner.active_agent_sessions.get_mut("agent").unwrap().agent_id = "codex".into();
        observe(&mut owner, b"\x1b[2J\x1b[HWould you like to run the following command?\r\n command\r\n> 1. Yes, proceed\r\n 2. No, and tell Codex what to do differently\r\nPress enter to confirm or esc to cancel\r\n");
        assert_eq!(owner.window_status("agent"), Some(WindowProcessStatus::Waiting));
        owner.begin_runtime_approval_resolution("agent");
        observe(&mut owner, b"\x1b[2J\x1b[HWorking\r\n");
        let token = owner.observation.approval["agent"].pending_settle_token.unwrap();
        owner.handle_runtime_approval_settle("agent", token);
        assert_eq!(owner.window_status("agent"), Some(WindowProcessStatus::Running));
        // Preserve the existing account-switch/no-relatch contract on the owner.
        let notice = "You've hit your usage limit. Visit https://chatgpt.com/codex/settings/usage to purchase more credits or try again at Aug 22nd, 2026 12:46 PM.";
        let now = chrono::DateTime::parse_from_rfc3339("2026-09-02T09:00:00Z").unwrap().with_timezone(&chrono::Utc);
        let mut account = gwt_core::usage::ProviderUsage::degraded(gwt_core::usage::UsageProvider::Codex, gwt_core::usage::UsageState::Ok);
        account.account_id = Some("account-a".into()); account.limit_reached = true;
        owner.observation.usage_accounts = vec![account];
        owner.observe_provider_quota_notice("agent", Some(notice), now);
        assert!(owner.observation.quota_holds.contains_key("agent"));
        let mut switched = gwt_core::usage::ProviderUsage::degraded(gwt_core::usage::UsageProvider::Codex, gwt_core::usage::UsageState::NoData);
        switched.account_id = Some("account-b".into());
        owner.handle_provider_usage_snapshot(vec![switched], now + chrono::Duration::minutes(2));
        assert!(!owner.observation.quota_holds.contains_key("agent"));
        owner.observe_provider_quota_notice("agent", Some(notice), now + chrono::Duration::minutes(3));
        owner.observe_provider_quota_notice("agent", Some(notice), now + chrono::Duration::minutes(5));
        owner.observe_terminal_status("agent", WindowProcessStatus::Stopped, true, Some(notice.into()));
        assert!(!owner.observation.quota_holds.contains_key("agent"));
        owner.observation.quota_candidates.insert("agent".into(), ProviderQuotaCandidate { first_seen: now });
        owner.handle_provider_usage_snapshot(Vec::new(), now + chrono::Duration::minutes(5));
        assert!(!owner.observation.quota_candidates.contains_key("agent"), "an unreadable notice must not survive the usage sweep");
        let stopped_target = CloseExactRequest { pane_id: "agent".into(), incarnation: 9,
            session_id: owner.panes["agent"].session.as_ref().map(|session| session.id.clone()), identity: None };
        owner.stop_exact(stopped_target).unwrap();
        let mut blocked = gwt_core::usage::ProviderUsage::degraded(gwt_core::usage::UsageProvider::Codex, gwt_core::usage::UsageState::Ok);
        blocked.limit_reached = true;
        owner.observation.usage_accounts = vec![blocked];
        observe(&mut owner, format!("\x1b[2J\x1b[H{notice}\r\n").as_bytes());
        assert_eq!(owner.window_status("agent"), Some(WindowProcessStatus::Stopped), "buffered output after exact Stop must not reapply a provider hold");
        assert!(!owner.observation.last_agent_activity.contains_key("agent"), "a stopped pane cannot publish new activity");
        owner.teardown_owned_pane("agent").unwrap();
    }

    #[test]
    fn shell_input_is_exact_and_stop_preserves_snapshot_until_close() {
        let _env = gwt_core::test_support::env_lock().lock().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        assert!(std::process::Command::new("git").args(["init", "-q"])
            .arg(temp.path()).status().unwrap().success());
        assert!(std::process::Command::new("git").args(["remote", "add", "origin", "https://github.com/example/owner-input.git"])
            .current_dir(temp.path()).status().unwrap().success());
        let issuer = crate::agent_capability::AgentCapabilityIssuer::new(
            "http://127.0.0.1/hook".into(), "ws://127.0.0.1/ws".into(),
            "ws://127.0.0.1/agent".into(), Default::default(),
        );
        let (outbound, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (mut owner, commands) = ProjectRuntime::initialize(ProjectRuntimeConfig {
            project_root: temp.path().into(), sessions_dir: temp.path().join("sessions"),
            profile_config_path: temp.path().join("config.toml"),
        }, issuer, outbound).unwrap();
        let marker = temp.path().join("input");
        let pane = gwt_terminal::Pane::new("shell".into(), "/bin/sh".into(),
            vec!["-c".into(), "IFS= read -r line; printf '%s' \"$line\" > \"$INPUT_CAPTURE\"; exec cat".into()],
            80, 24, HashMap::from([("INPUT_CAPTURE".into(), marker.display().to_string())]),
            Some(temp.path().into())).unwrap();
        struct KillOnDrop(Arc<gwt_terminal::PtyHandle>);
        impl Drop for KillOnDrop {
            fn drop(&mut self) { let _ = self.0.kill(); self.0.release_descriptors(); }
        }
        let _cleanup = KillOnDrop(pane.shared_pty());
        owner.install_owned_pane("shell", 42, pane, None, None);
        let target = CloseExactRequest { pane_id: "shell".into(), incarnation: 42, session_id: None, identity: None };
        let (reply, received) = tokio::sync::oneshot::channel();
        let mut stale = target.clone(); stale.incarnation = 41;
        owner.input_exact(InputRequest { target: stale, data: "stale\r".into(), submit: true }, reply);
        assert!(received.blocking_recv().unwrap().is_err());
        assert!(!marker.exists());
        let (reply, received) = tokio::sync::oneshot::channel();
        owner.input_exact(InputRequest { target: target.clone(), data: "accepted\r".into(), submit: true }, reply);
        loop {
            match commands.recv_timeout(Duration::from_secs(10)).unwrap() {
                ProjectRuntimeCommand::InputCompleted { target, resolves_approval, result, reply } => { owner.complete_input(target, resolves_approval, result, reply); break; },
                ProjectRuntimeCommand::Pane(event) => owner.handle_pane_event(event),
                _ => {},
            }
        }
        received.blocking_recv().unwrap().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::fs::read_to_string(&marker).ok().as_deref() != Some("accepted") {
            assert!(std::time::Instant::now() < deadline, "owner input was not delivered");
            std::thread::sleep(Duration::from_millis(100));
        }
        owner.stop_exact(target.clone()).unwrap();
        assert!(owner.panes.contains_key("shell"), "stop must retain the pane snapshot");
        let mut deferred = Vec::new();
        let (reply, received) = tokio::sync::oneshot::channel();
        owner.input_exact(InputRequest { target: target.clone(), data: "after stop".into(), submit: false }, reply);
        loop {
            match commands.recv_timeout(Duration::from_secs(10)).unwrap() {
                ProjectRuntimeCommand::InputCompleted { target, resolves_approval, result, reply } => { owner.complete_input(target, resolves_approval, result, reply); break; },
                ProjectRuntimeCommand::Pane(event) => deferred.push(event),
                _ => {},
            }
        }
        assert!(received.blocking_recv().unwrap().is_err());
        let mut deferred = deferred.into_iter();
        loop {
            let command = deferred.next().map(ProjectRuntimeCommand::Pane)
                .unwrap_or_else(|| commands.recv_timeout(Duration::from_secs(10)).unwrap());
            if let ProjectRuntimeCommand::Pane(event) = command {
                let terminal = matches!(&event, crate::pane_runtime::PaneRuntimeEvent::Status { exit_confirmed: true, .. });
                owner.handle_pane_event(event);
                if terminal { break; }
            }
        }
        owner.handle_pane_event(crate::pane_runtime::PaneRuntimeEvent::Status {
            id: "shell".into(), incarnation: 42, status: WindowProcessStatus::Error,
            detail: Some("late reader close error".into()), exit_confirmed: false,
        });
        assert_eq!(owner.window_status("shell"), Some(WindowProcessStatus::Stopped), "a late reader error cannot overwrite an acknowledged Stop");
        owner.handle_transport(crate::project_transport::TransportEvent::BrowserFrontend {
            client_id: "reload".into(), input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            event: crate::FrontendEvent::FrontendReady, received_at: std::time::Instant::now(),
        });
        let mut snapshot = false;
        let mut finalized = false;
        while let Ok(event) = events.try_recv() {
            if let ProjectRuntimeOutput::Frontend(ref event) = event {
                if matches!(event.event, BackendEvent::TerminalSnapshot { .. }) {
                    assert_eq!(event.target, crate::project_transport::DispatchTarget::Client("reload".into()));
                    assert!(event.terminal_stream_seq.is_some());
                    snapshot = true;
                }
            }
            if let ProjectRuntimeOutput::PaneFinalized { target: observed, remove_window, status } = event {
                assert_eq!(observed, target);
                assert_eq!(status, WindowProcessStatus::Stopped, "an explicit stop must not become an error when its child exits");
                assert!(!remove_window, "a stopped shell stays on the canvas");
                finalized = true;
            }
        }
        assert!(finalized, "only owner exit proof can publish the GUI completion");
        assert!(snapshot, "browser reload must receive the retained owner snapshot");
        owner.close_exact(target.clone()).unwrap();
        assert!(!owner.panes.contains_key("shell"));
        owner.close_exact(target).unwrap();
        for worker in owner.input_workers.drain(..) { worker.join().unwrap(); }
    }
}

pub fn pm_agent_options(configured: &str) -> Vec<crate::PmAgentOption> {
    crate::pm_registry::PM_SUPPORTED_AGENTS
        .iter()
        .filter(|id| **id == configured || which::which(id).is_ok())
        .map(|id| crate::PmAgentOption {
            id: (*id).to_string(),
            name: gwt_agent::builtin_agent_descriptor_for_command(id)
                .map_or_else(|| (*id).to_string(), |d| d.id.display_name().to_string()),
        })
        .collect()
}

pub fn cleanup_pm_worktree(project_root: &std::path::Path) {
    let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(project_root);
    match crate::pm_registry::cleanup_pm_worktree_for_repo_path(project_root, |worktree, entry| {
        super::paths::intake_hook_config_is_disposable(worktree, entry)
    }) {
        Ok(crate::pm_registry::PmWorktreeCleanupOutcome::Absent) => {}
        Ok(crate::pm_registry::PmWorktreeCleanupOutcome::Removed) => {
            tracing::info!(
                worktree = %worktree.display(),
                "clean PM worktree removed"
            );
        }
        Ok(crate::pm_registry::PmWorktreeCleanupOutcome::RetainedLocalWork) => {
            tracing::info!(
                worktree = %worktree.display(),
                "PM worktree has local work; keeping it for reuse"
            );
        }
        Err(error) => {
            tracing::warn!(
                %error,
                worktree = %worktree.display(),
                "PM worktree cleanup failed closed; keeping it"
            );
        }
    }
}

pub fn deregister_pm_for_closed_window_in_background(
    project_root: &std::path::Path,
    session_id: &str,
) -> (bool, Option<BackendEvent>) {
    let prefs_path = crate::pm_registry::pm_prefs_path_for_repo_path(project_root);
    match crate::pm_registry::deregister_pm(&prefs_path, session_id) {
        Ok((prefs, true)) => {
            tracing::info!(%session_id, "PM pane closed; registration cleared");
            cleanup_pm_worktree(project_root);
            let configured = prefs.settings.launch_profile_or_default();
            let loop_interval_secs = prefs.settings.loop_interval_secs_clamped();
            let status = BackendEvent::PmStatus {
                available: true,
                auto_start: prefs.settings.auto_start,
                loop_interval_secs,
                loop_interval_secs_decimal: loop_interval_secs.to_string(),
                agent_options: pm_agent_options(&configured.agent_id),
                configured_agent_id: configured.agent_id,
                configured_model: configured.model,
                configured_reasoning: configured.reasoning,
                running_agent_id: None,
                running_model: None,
                running_reasoning: None,
                is_running: false,
            };
            (true, Some(status))
        }
        Ok((_, false)) => (false, None),
        Err(error) => {
            tracing::warn!(%error, "failed to deregister PM on window close");
            (false, None)
        }
    }
}

#[cfg(test)]
mod finalizer_tests {
use super::*;
use super::super::workspace::ActiveAgentSession;
use std::{fs, path::{Path, PathBuf}};
use tempfile::tempdir;
use gwt_core::test_support::{env_lock as env_test_lock, ScopedEnvVar};
fn run_git(root: &Path, args: &[&str]) {
    let output = gwt_core::process::hidden_command("git").args(args).current_dir(root).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}
fn init_repo(root: &Path) {
    run_git(root, &["init", "-q"]);
    run_git(root, &["remote", "add", "origin", "https://github.com/example/finalizer.git"]);
}
fn init_repo_with_initial_commit(root: &Path) {
    init_repo(root);
    run_git(root, &["config", "user.email", "test@example.com"]);
    run_git(root, &["config", "user.name", "Test User"]);
    run_git(root, &["commit", "--allow-empty", "-m", "init"]);
}
fn finalizer_owner(home: &Path, root: &Path) -> ProjectRuntime {
    let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1/hook", "ws://127.0.0.1/ws", "ws://127.0.0.1/agent");
    let (outbound, _events) = tokio::sync::mpsc::unbounded_channel();
    ProjectRuntime::initialize(super::super::owner::ProjectRuntimeConfig {
        project_root: root.into(), sessions_dir: home.join("sessions"), profile_config_path: home.join("config.toml"),
    }, issuer, outbound).unwrap().0
}
fn sample_active_agent_session(tab_id: &str, window_id: &str) -> ActiveAgentSession {
    ActiveAgentSession {
        window_id: window_id.to_string(),
        session_id: "session-1".to_string(),
        agent_id: "codex".to_string(),
        branch_name: "feature/test".to_string(),
        display_name: "Codex".to_string(),
        worktree_path: PathBuf::from("E:/gwt/test-repo"),
        agent_project_root: "E:/gwt/test-repo".to_string(),
        runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
        tab_id: tab_id.to_string(),
    }
}

fn seed_codex_project_trust_for_cleanup(worktree: &Path, home: &Path) -> (PathBuf, String) {
    let config_path = home.join(".codex/config.toml");
    let report = gwt_skills::register_codex_managed_project_trust(worktree, &config_path)
        .expect("seed Codex project trust");
    (
        config_path,
        report
            .project_path
            .to_str()
            .expect("project path UTF-8")
            .to_string(),
    )
}

fn codex_project_trust_level(config_path: &Path, project_key: &str) -> Option<String> {
    let root = fs::read_to_string(config_path)
        .ok()
        .and_then(|content| toml::from_str::<toml::Value>(&content).ok())?;
    root.get("projects")?
        .as_table()?
        .get(project_key)?
        .as_table()?
        .get("trust_level")?
        .as_str()
        .map(str::to_string)
}

fn workspace_agent_summary_for_test(
    session_id: &str,
    workspace_id: Option<&str>,
) -> gwt_core::workspace_projection::WorkspaceAgentSummary {
    gwt_core::workspace_projection::WorkspaceAgentSummary {
        session_id: session_id.to_string(),
        window_id: None,
        agent_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
        current_focus: Some("Board audience follow-up".to_string()),
        title_summary: Some("Board audience follow-up".to_string()),
        worktree_path: None,
        branch: Some("work/test".to_string()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status:
            gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
        workspace_id: workspace_id.map(str::to_string),
        updated_at: chrono::Utc::now(),
    }
}

#[test]
fn ephemeral_intake_session_stop_removes_clean_worktree_and_emits_no_paused_work() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let _codex_home = ScopedEnvVar::set("CODEX_HOME", temp.path().join(".codex"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    run_git(&repo, &["config", "user.email", "test@example.com"]);
    run_git(&repo, &["config", "user.name", "Test User"]);
    run_git(&repo, &["commit", "--allow-empty", "-m", "init"]);

    let intake = temp.path().join(".intake-clean");
    gwt_git::WorktreeManager::new(&repo)
        .create_detached("HEAD", &intake)
        .expect("intake worktree");
    assert!(intake.exists());
    let (codex_config_path, codex_project_key) =
        seed_codex_project_trust_for_cleanup(&intake, temp.path());

    let mut runtime = finalizer_owner(temp.path(), &repo);
    let mut session = sample_active_agent_session("tab-1", "tab-1::intake");
    session.session_id = "session-intake".to_string();
    session.branch_name = String::new();
    session.worktree_path = intake.clone();
    session.window_id = "tab-1::intake".to_string();
    runtime
        .active_agent_sessions
        .insert("tab-1::intake".to_string(), session);

    runtime.finalize_stopped_workspace("tab-1::intake").unwrap();
    runtime.close_window_events("tab-1::intake");

    assert!(!runtime.active_agent_sessions.contains_key("tab-1::intake"));
    assert!(
        !intake.exists(),
        "clean intake worktree is removed when the session ends"
    );
    assert_eq!(
        codex_project_trust_level(&codex_config_path, &codex_project_key),
        None,
        "removing the managed worktree must revoke its Codex project trust"
    );
    let recorded = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .ok()
        .flatten();
    assert!(
        recorded.is_none_or(|projection| projection.work_items.is_empty()),
        "no Work event is recorded for an ephemeral intake session"
    );
}

#[test]
fn ephemeral_intake_session_stop_keeps_dirty_worktree() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let _codex_home = ScopedEnvVar::set("CODEX_HOME", temp.path().join(".codex"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    run_git(&repo, &["config", "user.email", "test@example.com"]);
    run_git(&repo, &["config", "user.name", "Test User"]);
    run_git(&repo, &["commit", "--allow-empty", "-m", "init"]);

    let intake = temp.path().join(".intake-dirty");
    gwt_git::WorktreeManager::new(&repo)
        .create_detached("HEAD", &intake)
        .expect("intake worktree");
    // Uncommitted work must not be destroyed.
    fs::write(intake.join("wip.txt"), "unsaved intake work").expect("write wip");
    let (codex_config_path, codex_project_key) =
        seed_codex_project_trust_for_cleanup(&intake, temp.path());

    let mut runtime = finalizer_owner(temp.path(), &repo);
    let mut session = sample_active_agent_session("tab-1", "tab-1::intake");
    session.session_id = "session-intake-dirty".to_string();
    session.branch_name = String::new();
    session.worktree_path = intake.clone();
    session.window_id = "tab-1::intake".to_string();
    runtime
        .active_agent_sessions
        .insert("tab-1::intake".to_string(), session);

    runtime.finalize_stopped_workspace("tab-1::intake").unwrap();
    runtime.close_window_events("tab-1::intake");

    assert!(
        intake.exists() && intake.join("wip.txt").exists(),
        "a dirty intake worktree is kept so uncommitted work is never lost"
    );
    assert_eq!(
        codex_project_trust_level(&codex_config_path, &codex_project_key).as_deref(),
        Some("trusted"),
        "retaining the worktree must retain its Codex project trust"
    );
}

#[test]
fn ephemeral_intake_cleanup_keeps_worktree_when_codex_trust_cannot_be_revoked() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let _codex_home = ScopedEnvVar::set("CODEX_HOME", temp.path().join(".codex"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);

    let intake = temp.path().join(".intake-invalid-codex-config");
    gwt_git::WorktreeManager::new(&repo)
        .create_detached("HEAD", &intake)
        .expect("intake worktree");
    let config_path = temp.path().join(".codex/config.toml");
    fs::create_dir_all(config_path.parent().expect("Codex config parent"))
        .expect("create Codex config parent");
    fs::write(&config_path, "projects = [\n").expect("write malformed Codex config");

    let mut runtime = finalizer_owner(temp.path(), &repo);
    let mut session = sample_active_agent_session("tab-1", "tab-1::intake");
    session.session_id = "session-intake-invalid-codex-config".to_string();
    session.branch_name = String::new();
    session.worktree_path = intake.clone();
    session.window_id = "tab-1::intake".to_string();
    runtime
        .active_agent_sessions
        .insert("tab-1::intake".to_string(), session);

    runtime.finalize_stopped_workspace("tab-1::intake").unwrap();
    runtime.close_window_events("tab-1::intake");

    assert!(
        intake.exists(),
        "Codex config parse failure must prevent filesystem deletion"
    );
    assert_eq!(
        fs::read_to_string(config_path).expect("malformed config remains"),
        "projects = [\n"
    );
}

#[test]
fn docker_ephemeral_intake_cleanup_removes_exact_host_trust_and_preserves_unrelated_state() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let _codex_home = ScopedEnvVar::set("CODEX_HOME", temp.path().join(".codex"));
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo_with_initial_commit(&repo);

    let intake = temp.path().join(".intake-docker");
    gwt_git::WorktreeManager::new(&repo)
        .create_detached("HEAD", &intake)
        .expect("intake worktree");
    let config_path = temp.path().join(".codex/config.toml");
    let project_key = gwt_skills::register_codex_managed_project_trust(&intake, &config_path)
        .expect("seed exact Host Codex trust from an earlier Host launch")
        .project_path
        .to_string_lossy()
        .into_owned();
    let mut host_config: toml::Value =
        toml::from_str(&fs::read_to_string(&config_path).expect("read seeded config"))
            .expect("parse seeded config");
    host_config.as_table_mut().expect("config table").insert(
        "model".to_string(),
        toml::Value::String("user-owned".to_string()),
    );
    fs::write(
        &config_path,
        toml::to_string_pretty(&host_config).expect("render host config"),
    )
    .expect("write host Codex sentinel");

    let mut runtime = finalizer_owner(temp.path(), &repo);
    let mut session = sample_active_agent_session("tab-1", "tab-1::intake");
    session.session_id = "session-intake-docker".to_string();
    session.branch_name = String::new();
    session.worktree_path = intake.clone();
    session.window_id = "tab-1::intake".to_string();
    session.runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
    runtime
        .active_agent_sessions
        .insert("tab-1::intake".to_string(), session);

    runtime.finalize_stopped_workspace("tab-1::intake").unwrap();
    runtime.close_window_events("tab-1::intake");

    assert!(!intake.exists(), "clean Docker intake worktree is removed");
    assert_eq!(
        codex_project_trust_level(&config_path, &project_key),
        None,
        "deleting the Host path must remove exact stale Host trust even when the final session used Docker"
    );
    let remaining: toml::Value =
        toml::from_str(&fs::read_to_string(config_path).expect("read host Codex sentinel"))
            .expect("parse remaining Host config");
    assert_eq!(
        remaining["model"].as_str(),
        Some("user-owned"),
        "Docker-local lifecycle must not disturb unrelated Host Codex state"
    );
}

#[test]
fn branch_worktree_named_intake_is_not_treated_as_ephemeral() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);
    run_git(&repo, &["config", "user.email", "test@example.com"]);
    run_git(&repo, &["config", "user.name", "Test User"]);
    run_git(&repo, &["commit", "--allow-empty", "-m", "init"]);

    // A real BRANCH worktree that merely happens to be named `.intake-real`.
    let branch_wt = temp.path().join(".intake-real");
    gwt_git::WorktreeManager::new(&repo)
        .create_from_base("HEAD", "feature/real", &branch_wt)
        .expect("branch worktree");
    assert!(branch_wt.exists());

    let mut runtime = finalizer_owner(temp.path(), &repo);
    let mut session = sample_active_agent_session("tab-1", "tab-1::real");
    session.session_id = "session-real".to_string();
    session.branch_name = "feature/real".to_string();
    session.worktree_path = branch_wt.clone();
    session.window_id = "tab-1::real".to_string();
    runtime
        .active_agent_sessions
        .insert("tab-1::real".to_string(), session);

    runtime.finalize_stopped_workspace("tab-1::real").unwrap();
    runtime.close_window_events("tab-1::real");

    assert!(
        branch_wt.exists(),
        "a real branch worktree named .intake-* must not be removed as ephemeral"
    );
    let works = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .ok()
        .flatten();
    assert!(
        works.is_some_and(|projection| !projection.work_items.is_empty()),
        "a real branch session still records a Paused Work"
    );
}

#[test]
fn paused_work_does_not_inherit_shared_projection_owner() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    init_repo(&repo);

    // Shared projection poisoned with a foreign Work's identity. The agent
    // summary carries no title of its own, so the old code fell back to the
    // shared title and copied the shared owner verbatim.
    let mut projection =
        gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
    projection.id = "work-foreign-99999999".to_string();
    projection.title = "gwt-manage-pr".to_string();
    projection.owner = Some("SPEC-2359".to_string());
    projection.summary = Some("foreign summary".to_string());
    projection.agents.push({
        let mut agent = workspace_agent_summary_for_test("session-paused", Some("work-paused"));
        agent.window_id = Some("tab-1::agent-paused".to_string());
        agent.branch = Some("work/paused".to_string());
        agent.title_summary = None;
        agent.current_focus = None;
        agent
    });
    gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
        .expect("save projection");

    // The session's own Work item with its own identity.
    let now = chrono::Utc::now();
    let work_id =
        gwt_core::workspace_projection::canonical_work_id(&repo, Some("work/paused"), None)
            .expect("canonical id");
    let mut event = gwt_core::workspace_projection::WorkEvent::new(
        gwt_core::workspace_projection::WorkEventKind::Start,
        work_id,
        now,
    );
    event.title = Some("own work title".to_string());
    event.owner = Some("Issue #7".to_string());
    event.execution_container = Some(
        gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
            branch: Some("work/paused".to_string()),
            worktree_path: Some(repo.join("work/paused")),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        },
    );
    gwt_core::workspace_projection::record_workspace_work_event(&repo, event)
        .expect("record work event");

    let mut runtime = finalizer_owner(temp.path(), &repo);
    let mut session = sample_active_agent_session("tab-1", "tab-1::agent-paused");
    session.session_id = "session-paused".to_string();
    session.branch_name = "work/paused".to_string();
    session.worktree_path = repo.join("work/paused");
    session.window_id = "tab-1::agent-paused".to_string();
    runtime
        .active_agent_sessions
        .insert("tab-1::agent-paused".to_string(), session);

    runtime.finalize_stopped_workspace("tab-1::agent-paused").unwrap();
    runtime.close_window_events("tab-1::agent-paused");

    let works = gwt_core::workspace_projection::load_workspace_work_items(&repo)
        .expect("load works")
        .expect("works projection");
    let paused = works
        .work_items
        .iter()
        .find(|item| item.id == "work-session-session-paused")
        .expect("paused session work item");
    assert_eq!(
        paused.owner.as_deref(),
        Some("Issue #7"),
        "pause must carry the session's own work owner, not the shared projection's"
    );
    assert_eq!(
        paused.title, "own work title",
        "pause title falls back to the session's own work item, not the shared projection"
    );
}

#[test]
fn owner_stop_revokes_issue_time_capability_after_project_deletion() {
    let temp = tempdir().unwrap();
    let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let repo = temp.path().join("repo"); fs::create_dir_all(&repo).unwrap(); init_repo(&repo);
    let mut owner = finalizer_owner(temp.path(), &repo);
    let issuer = owner.agent_capability_issuer.clone().unwrap();
    let target = issuer.issue(&repo, "session-1").unwrap();
    owner.agent_capability_tokens.insert("tab-1::agent-1".into(), target.token.clone());
    fs::remove_dir_all(&repo).unwrap();
    owner.revoke_agent_capability_for_window("tab-1::agent-1");
    assert!(!issuer.authenticates_token(&target.token));
    assert!(!owner.agent_capability_tokens.contains_key("tab-1::agent-1"));
}

}

#[cfg(test)]
mod observer_tests {
    use super::*;
    use super::super::owner::ProjectRuntimeConfig;
    use gwt_core::test_support::{env_lock as env_test_lock, ScopedEnvVar};
    use std::{collections::HashMap, path::Path};
    use tempfile::tempdir;

    struct ObservedRuntime(ProjectRuntime);
    impl std::ops::Deref for ObservedRuntime {
        type Target = ProjectRuntime;
        fn deref(&self) -> &Self::Target { &self.0 }
    }
    impl std::ops::DerefMut for ObservedRuntime {
        fn deref_mut(&mut self) -> &mut Self::Target { &mut self.0 }
    }
    impl Drop for ObservedRuntime {
        fn drop(&mut self) { let _ = self.0.teardown_owned_pane("agent"); }
    }
    fn observation_runtime(temp: &Path, agent_id: &str, status: WindowProcessStatus) -> (ObservedRuntime, String) {
        assert!(std::process::Command::new("git").args(["init", "-q"]).arg(temp).status().unwrap().success());
        assert!(std::process::Command::new("git").args(["remote", "add", "origin", "https://github.com/example/observer.git"]).current_dir(temp).status().unwrap().success());
        let issuer = crate::agent_capability::AgentCapabilityIssuer::for_test("http://127.0.0.1/hook", "ws://127.0.0.1/ws", "ws://127.0.0.1/agent");
        let (output, _) = tokio::sync::mpsc::unbounded_channel();
        let (mut owner, _) = ProjectRuntime::initialize(ProjectRuntimeConfig {
            project_root: temp.into(), sessions_dir: temp.join("sessions"), profile_config_path: temp.join("config.toml"),
        }, issuer, output).unwrap();
        #[cfg(unix)]
        let (program, args) = ("/bin/sh", vec!["-c".into(), "exec cat".into()]);
        #[cfg(windows)]
        let (program, args) = ("cmd.exe", vec!["/Q".into()]);
        let pane = gwt_terminal::Pane::new("agent".into(), program.into(), args, 100, 30, HashMap::new(), Some(temp.into())).unwrap();
        let mut session = gwt_agent::Session::new(temp, "work/observer", gwt_agent::resolve_agent_id(agent_id).unwrap());
        session.id = "session-1".into();
        owner.active_agent_sessions.insert("agent".into(), super::super::workspace::ActiveAgentSession {
            window_id: "agent".into(), session_id: session.id.clone(), agent_id: agent_id.into(), branch_name: "work/observer".into(), display_name: "agent".into(), worktree_path: temp.into(), agent_project_root: temp.display().to_string(), runtime_target: gwt_agent::LaunchRuntimeTarget::default(), tab_id: "tab".into(),
        });
        owner.install_owned_pane("agent", 1, pane, Some(session), None);
        owner.window_hook_states.insert("agent".into(), status);
        (ObservedRuntime(owner), "agent".into())
    }
    fn api_error_live_runtime(temp: &Path) -> (ObservedRuntime, String) { observation_runtime(temp, "claude", WindowProcessStatus::Running) }
    fn quota_live_runtime(temp: &Path, agent: &str) -> (ObservedRuntime, String) { observation_runtime(temp, agent, WindowProcessStatus::Idle) }
    fn instant(text: &str) -> chrono::DateTime<chrono::Utc> { chrono::DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&chrono::Utc) }
    fn runtime_hook_state_for_event(status: &str, source: &str, session: &str) -> crate::RuntimeHookEvent {
        crate::RuntimeHookEvent {
            kind: crate::RuntimeHookEventKind::RuntimeState, source_event: Some(source.into()), gwt_session_id: Some(session.into()), continuation_readiness_nonce: None, agent_session_id: None, project_root: None, branch: None, status: Some(status.into()), tool_name: None, message: None, occurred_at: chrono::Utc::now().to_rfc3339(),
        }
    }
    fn runtime_hook_state(status: &str, session: &str) -> crate::RuntimeHookEvent {
        runtime_hook_state_for_event(status, "Stop", session)
    }
    fn collect_hook_events(runtime: &mut ProjectRuntime, mut event: crate::RuntimeHookEvent) -> Vec<OutboundEvent> {
        event.project_root = Some(runtime.project_root.display().to_string());
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        runtime.outbound = sent;
        runtime.handle_runtime_hook(event);
        std::iter::from_fn(|| received.try_recv().ok()).filter_map(|event| match event {
            super::super::owner::ProjectRuntimeOutput::Frontend(event) => Some(event), _ => None,
        }).collect()
    }
fn runtime_hook_coordination_event(session_id: &str) -> crate::RuntimeHookEvent {
    crate::RuntimeHookEvent {
        kind: crate::RuntimeHookEventKind::CoordinationEvent,
        source_event: Some("PostToolUse".to_string()),
        gwt_session_id: Some(session_id.to_string()),
        continuation_readiness_nonce: None,
        agent_session_id: Some("agent-session-1".to_string()),
        project_root: Some("E:/gwt/test-repo".to_string()),
        branch: Some("feature/test".to_string()),
        status: None,
        tool_name: Some("TodoWrite".to_string()),
        message: Some("coordination:PostToolUse".to_string()),
        occurred_at: "2026-04-25T00:00:00Z".to_string(),
    }
}

#[test]
fn app_runtime_runtime_hook_stopped_keeps_active_agent_window_for_host_close() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);


    let events = collect_hook_events(&mut runtime, runtime_hook_state("Stopped", "session-1"));

    assert!(events.iter().any(|event| matches!(
        event.event,
        BackendEvent::WindowState {
            state: WindowProcessStatus::Stopped,
            ..
        }
    )));
    assert!(runtime.active_agent_sessions.contains_key(&window_id));
    assert!(runtime.panes.contains_key(&window_id));
}

#[test]
fn app_runtime_runtime_state_hooks_use_status_events_without_browser_hook_event() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);


    let events = collect_hook_events(&mut runtime, runtime_hook_state("Waiting", "session-1"));

    assert!(
            !events
                .iter()
                .any(|event| matches!(event.event, BackendEvent::RuntimeHookEvent { .. })),
            "runtime_state hooks are browser-internal noise; status events carry the visible chrome state"
        );
    assert!(events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::WindowState { .. })));
    assert!(events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::TerminalStatus { .. })));
}

#[test]
fn app_runtime_non_session_start_hook_keeps_agent_session_id_fallback() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);

    let mut event = runtime_hook_state("Waiting", "foreign-gwt-session");
    event.agent_session_id = Some("session-1".to_string());

    let events = collect_hook_events(&mut runtime, event);

    assert!(events.iter().any(|outbound| matches!(
        &outbound.event,
        BackendEvent::WindowState { window_id: id, .. } if id == &window_id
    )));
}

#[test]
fn app_runtime_coordination_hooks_still_emit_browser_hook_event() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, _window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);
    runtime.active_agent_sessions.clear();

    let events = collect_hook_events(&mut runtime, runtime_hook_coordination_event("session-1"));

    assert_eq!(events.len(), 1);
    assert!(matches!(
        events[0].event,
        BackendEvent::RuntimeHookEvent { .. }
    ));
}

#[test]
fn app_runtime_browser_hook_event_strips_continue_work_readiness_nonce() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, _window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);
    runtime.active_agent_sessions.clear();
    let mut event = runtime_hook_coordination_event("session-1");
    event.continuation_readiness_nonce = Some("private-ready-nonce".to_string());

    let events = collect_hook_events(&mut runtime, event);

    assert!(events.iter().any(|event| matches!(
        &event.event,
        BackendEvent::RuntimeHookEvent { event }
            if event.continuation_readiness_nonce.is_none()
    )));
    let encoded =
        serde_json::to_string(&events.iter().map(|event| &event.event).collect::<Vec<_>>())
            .expect("serialize browser events");
    assert!(!encoded.contains("private-ready-nonce"));
}

#[test]
fn app_runtime_runtime_state_bursts_emit_no_browser_hook_events() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);


    let browser_hook_events = (0..1_000)
        .flat_map(|_| collect_hook_events(&mut runtime, runtime_hook_state("Waiting", "session-1")))
        .filter(|event| matches!(event.event, BackendEvent::RuntimeHookEvent { .. }))
        .count();

    assert_eq!(browser_hook_events, 0);
}


#[test]
fn app_runtime_approval_wait_overlay_enters_once_and_restores_hook_state() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);

    runtime
        .window_hook_states
        .insert(window_id.clone(), WindowProcessStatus::Running);

    let entered = runtime.set_runtime_approval_latch(&window_id, Some(ApprovalPromptLatch::default()), true, false);
    let duplicate = runtime.set_runtime_approval_latch(&window_id, Some(ApprovalPromptLatch::default()), true, false);
    let cleared = runtime.set_runtime_approval_latch(&window_id, None, true, false);

    assert!(entered.iter().any(|event| matches!(
        event.event,
        BackendEvent::WindowState {
            state: WindowProcessStatus::Waiting,
            ..
        }
    )));
    assert!(
        duplicate.is_empty(),
        "a prompt redraw must not re-emit waiting"
    );
    assert!(cleared.iter().any(|event| matches!(
        event.event,
        BackendEvent::TerminalStatus {
            status: WindowProcessStatus::Running,
            ..
        }
    )));
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Running)
    );
}

#[test]
fn app_runtime_approval_overlay_dedupes_when_hook_state_is_already_waiting() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);
    runtime
        .window_hook_states
        .insert(window_id.clone(), WindowProcessStatus::Waiting);
    runtime.window_status(&window_id);

    let entered = runtime.set_runtime_approval_latch(&window_id, Some(ApprovalPromptLatch::default()), true, false);
    let cleared = runtime.set_runtime_approval_latch(&window_id, None, true, false);

    assert!(entered.is_empty());
    assert!(cleared.is_empty());
    assert!(!runtime.observation.approval.contains_key(&window_id));
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Waiting)
    );
}

#[test]
fn app_runtime_progress_hook_clears_approval_wait_even_when_hook_state_is_unchanged() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);

    runtime
        .window_hook_states
        .insert(window_id.clone(), WindowProcessStatus::Running);
    runtime.set_runtime_approval_latch(&window_id, Some(ApprovalPromptLatch::default()), true, false);

    let cleared = collect_hook_events(&mut runtime, runtime_hook_state("Running", "session-1"));

    assert!(cleared.iter().any(|event| matches!(
        event.event,
        BackendEvent::WindowState {
            state: WindowProcessStatus::Running,
            ..
        }
    )));
    assert!(!runtime.observation.approval.contains_key(&window_id));
}

#[test]
fn app_runtime_runtime_state_change_after_duplicate_burst_emits_status_events() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);


    let first_events =
        collect_hook_events(&mut runtime, runtime_hook_state("Waiting", "session-1"));
    let duplicate_events =
        collect_hook_events(&mut runtime, runtime_hook_state("Waiting", "session-1"));
    let changed_events =
        collect_hook_events(&mut runtime, runtime_hook_state("Running", "session-1"));

    assert!(first_events
        .iter()
        .any(|event| matches!(event.event, BackendEvent::TerminalStatus { .. })));
    assert!(
        duplicate_events.is_empty(),
        "unchanged RuntimeState hooks should not fan out status events"
    );
    assert!(changed_events.iter().any(|event| matches!(
        event.event,
        BackendEvent::WindowState {
            state: WindowProcessStatus::Running,
            ..
        }
    )));
    assert!(changed_events.iter().any(|event| matches!(
        event.event,
        BackendEvent::TerminalStatus {
            status: WindowProcessStatus::Running,
            ..
        }
    )));
}

    fn collect_status_events(runtime: &mut ProjectRuntime, id: String, status: WindowProcessStatus, detail: Option<String>) -> Vec<OutboundEvent> {
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        runtime.outbound = sent;
        runtime.handle_pane_event(crate::pane_runtime::PaneRuntimeEvent::Status {
            incarnation: runtime.panes[&id].incarnation, id, status, detail, exit_confirmed: false,
        });
        std::iter::from_fn(|| received.try_recv().ok()).filter_map(|event| match event {
            super::super::owner::ProjectRuntimeOutput::Frontend(event) => Some(event), _ => None,
        }).collect()
    }

#[test]
fn app_runtime_approval_error_beats_live_hook_and_redacts_prompt_tail_everywhere() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);

    runtime
        .window_hook_states
        .insert(window_id.clone(), WindowProcessStatus::Running);
    runtime.set_runtime_approval_latch(&window_id, Some(ApprovalPromptLatch::default()), true, false);
    runtime
        .panes
        .get(&window_id)
        .expect("runtime")
        .pane
        .lock()
        .expect("pane")
        .process_bytes(b"SECRET_TOKEN=/private/path command --token sentinel\r\n");

    let events = collect_status_events(&mut runtime, 
        window_id.clone(),
        WindowProcessStatus::Error,
        Some("failed SECRET_TOKEN=/private/path".to_string()),
    );
    let serialized = format!("{events:?}");

    assert!(events.iter().any(|event| matches!(
        event.event,
        BackendEvent::TerminalStatus {
            status: WindowProcessStatus::Error,
            ..
        }
    )));
    assert!(!serialized.contains("SECRET_TOKEN"));
    assert!(!serialized.contains("/private/path"));
    assert!(!serialized.contains("--token"));
    assert_eq!(
        runtime.window_details.get(&window_id).map(String::as_str),
        Some("Agent approval prompt ended unexpectedly")
    );
    assert!(!runtime.observation.approval.contains_key(&window_id));
}

#[test]
fn app_runtime_approval_error_redacts_screen_before_output_event_sets_latch() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);

    let prompt = b"Would you like to run the following command?\r\n\
        SECRET_TOKEN=/private/path command --token sentinel\r\n\
        > 1. Yes, proceed\r\n 2. No, and tell Codex what to do differently\r\n\
        Press enter to confirm or esc to cancel\r\n";
    runtime
        .panes
        .get(&window_id)
        .expect("runtime")
        .pane
        .lock()
        .expect("pane")
        .process_bytes(prompt);
    assert!(!runtime.observation.approval.contains_key(&window_id));

    let events = collect_status_events(&mut runtime, 
        window_id.clone(),
        WindowProcessStatus::Error,
        Some("failed SECRET_TOKEN=/private/path".to_string()),
    );
    let serialized = format!("{events:?}");

    assert!(!serialized.contains("SECRET_TOKEN"));
    assert!(!serialized.contains("/private/path"));
    assert!(!serialized.contains("--token"));
    assert_eq!(
        runtime.window_details.get(&window_id).map(String::as_str),
        Some("Agent approval prompt ended unexpectedly")
    );
}

#[test]
fn app_runtime_terminal_state_clears_approval_wait_tracking() {
    let temp = tempdir().expect("tempdir");
    let _gwt_home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);

    runtime.set_runtime_approval_latch(&window_id, Some(ApprovalPromptLatch::default()), true, false);

    let events =
        collect_status_events(&mut runtime, window_id.clone(), WindowProcessStatus::Stopped, None);

    assert!(events.iter().any(|event| matches!(
        event.event,
        BackendEvent::TerminalStatus {
            status: WindowProcessStatus::Stopped,
            ..
        }
    )));
    assert!(!runtime.observation.approval.contains_key(&window_id));
}


#[test]
fn app_runtime_runtime_hook_running_recovers_active_agent_after_pty_error() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);

    let _ = collect_hook_events(&mut runtime, runtime_hook_state_for_event(
        "Running",
        "PreToolUse",
        "session-1",
    ));

    let error_events = collect_status_events(&mut runtime, 
        window_id.clone(),
        WindowProcessStatus::Error,
        Some("pty stream interrupted".to_string()),
    );

    assert!(runtime.active_agent_sessions.contains_key(&window_id));
    assert_eq!(
        runtime.window_details.get(&window_id).map(String::as_str),
        Some("pty stream interrupted")
    );
    assert!(error_events.iter().any(|event| matches!(
        event.event,
        BackendEvent::WindowState {
            state: WindowProcessStatus::Error,
            ..
        }
    )));

    let recovered_events = collect_hook_events(&mut runtime, runtime_hook_state_for_event(
        "Running",
        "PreToolUse",
        "session-1",
    ));

    assert!(runtime.active_agent_sessions.contains_key(&window_id));
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Running)
    );
    assert!(
        !runtime.window_details.contains_key(&window_id),
        "live hook recovery clears the stale PTY error detail"
    );
    assert!(recovered_events.iter().any(|event| matches!(
        event.event,
        BackendEvent::WindowState {
            state: WindowProcessStatus::Running,
            ..
        }
    )));
}

#[test]
fn app_runtime_unconfirmed_status_error_without_live_hook_keeps_active_agent() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);


    runtime.window_hook_states.remove(&window_id);
    let error_events = collect_status_events(&mut runtime, 
        window_id.clone(),
        WindowProcessStatus::Error,
        Some("process failed".to_string()),
    );

    assert!(runtime.active_agent_sessions.contains_key(&window_id));
    assert_eq!(
        runtime.window_details.get(&window_id).map(String::as_str),
        Some("process failed")
    );
    assert!(error_events.iter().any(|event| matches!(
        event.event,
        BackendEvent::WindowState {
            state: WindowProcessStatus::Error,
            ..
        }
    )));
}

#[test]
fn app_runtime_duplicate_pty_error_after_live_hook_keeps_active_agent_for_recovery() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);

    let _ = collect_hook_events(&mut runtime, runtime_hook_state_for_event(
        "Running",
        "PreToolUse",
        "session-1",
    ));

    let _ = collect_status_events(&mut runtime, 
        window_id.clone(),
        WindowProcessStatus::Error,
        Some("transient pty error".to_string()),
    );
    assert!(runtime.active_agent_sessions.contains_key(&window_id));

    let duplicate_error_events = collect_status_events(&mut runtime, 
        window_id.clone(),
        WindowProcessStatus::Error,
        Some("transient pty error".to_string()),
    );

    assert!(runtime.active_agent_sessions.contains_key(&window_id));
    assert!(duplicate_error_events.iter().any(|event| matches!(
        event.event,
        BackendEvent::WindowState {
            state: WindowProcessStatus::Error,
            ..
        }
    )));
}

const CLAUDE_API_ERROR_SCREEN: &str = concat!(
    "⏺ Running the verification matrix now.\n",
    "API Error: 529 Overloaded. This is a server-side issue, usually temporary\n",
    "✻ Sautéed for 1h 40m 43s · done 9:56 AM\n",
    "───────────────────────────────────────────\n",
    "❯\n",
    "───────────────────────────────────────────\n",
    "⏵⏵ bypass permissions on\n",
);

const CLAUDE_USAGE_LIMIT_SCREEN: &str = "\
You've hit your weekly limit · resets Aug 20 at 6am (Asia/Tokyo)
/usage-credits to finish what you're working on.";

const CODEX_USAGE_LIMIT_SCREEN: &str = "\
■ You've hit your usage limit. Visit https://chatgpt.com/codex/settings/usage
  to purchase more credits or try again at Aug 22nd, 2026 12:46 PM.";

#[test]
fn a_provider_api_error_stops_the_pane_reading_as_running() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = api_error_live_runtime(temp.path());

    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Running),
        "precondition: the pane reads as working before the error"
    );

    let _ = runtime.observe_provider_api_error(&window_id, Some(CLAUDE_API_ERROR_SCREEN));

    assert_ne!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Running),
        "a pane whose turn died on an API error must not read as working"
    );
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Waiting),
        "it is waiting for something from outside, like a quota-blocked pane"
    );
}

#[test]
fn the_api_error_hold_carries_the_status_and_the_message() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = api_error_live_runtime(temp.path());

    let _ = runtime.observe_provider_api_error(&window_id, Some(CLAUDE_API_ERROR_SCREEN));

    let hold = runtime
        .observation.api_error_holds
        .get(&window_id)
        .expect("the hold records what stopped the pane");
    assert_eq!(hold.http_status, Some(529));
    assert!(hold.summary.contains("Overloaded"));

    let detail = runtime
        .window_details
        .get(&window_id)
        .expect("the pane must say why it is waiting");
    assert!(
        detail.contains("529"),
        "detail carries the status: {detail}"
    );
    assert!(
        detail.contains("Overloaded"),
        "detail carries the message: {detail}"
    );
}

#[test]
fn resumed_output_releases_the_api_error_hold() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = api_error_live_runtime(temp.path());

    let _ = runtime.observe_provider_api_error(&window_id, Some(CLAUDE_API_ERROR_SCREEN));
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Waiting)
    );

    let _ = runtime.observe_provider_api_error(
        &window_id,
        Some("⏺ Resuming. Re-running the failing test now.\n❯\n"),
    );

    assert!(!runtime.observation.api_error_holds.contains_key(&window_id));
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Running),
        "the pane must go back to reporting the work it resumed"
    );
    assert!(
        !runtime
            .window_details
            .get(&window_id)
            .is_some_and(|detail| detail.contains("529")),
        "a released hold must not leave its reason behind"
    );
}

#[test]
fn a_quota_hold_outranks_an_api_error_on_the_same_pane() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "claude");

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );
    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:25:00Z"),
    );
    assert!(runtime.observation.quota_holds.contains_key(&window_id));

    let _ = runtime.observe_provider_api_error(&window_id, Some(CLAUDE_API_ERROR_SCREEN));

    assert!(
        !runtime.observation.api_error_holds.contains_key(&window_id),
        "the quota hold already explains this pane"
    );
    assert!(
        runtime
            .window_details
            .get(&window_id)
            .is_some_and(|detail| detail.contains("usage limit")),
        "the quota reason must survive"
    );
}

#[test]
fn a_live_quota_notice_becomes_a_hold_only_after_the_settle_window() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "claude");

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );
    assert!(
        !runtime.observation.quota_holds.contains_key(&window_id),
        "a freshly rendered notice must not release a live launch"
    );
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Idle),
        "the pane keeps its own state until the block is confirmed"
    );

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:25:00Z"),
    );

    assert!(
        runtime.observation.quota_holds.contains_key(&window_id),
        "a notice that persists without any agent activity is a block"
    );
    assert_eq!(
        runtime.window_status(&window_id),
        Some(WindowProcessStatus::Waiting),
        "a live but quota-blocked pane must not read as a healthy idle agent"
    );
}

#[test]
fn agent_activity_abandons_a_pending_quota_candidate() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "claude");

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );
    runtime.observation.released_quota_notices.insert(
        window_id.clone(),
        gwt_core::usage::detect_provider_limit_notice(
            CLAUDE_USAGE_LIMIT_SCREEN,
            &chrono::Local::now(),
        )
        .unwrap(),
    );

    let mut hook = runtime_hook_state_for_event("Running", "PreToolUse", "session-1");
    hook.project_root = Some(runtime.project_root.display().to_string());
    runtime.handle_runtime_hook(hook);
    assert!(!runtime
        .observation.released_quota_notices
        .contains_key(&window_id));
    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:25:00Z"),
    );

    assert!(
        !runtime.observation.quota_holds.contains_key(&window_id),
        "the agent ran a tool after the notice appeared, so it is not blocked"
    );
}

#[test]
fn a_redrawn_screen_abandons_a_pending_quota_candidate() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "claude");

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );
    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some("> running cargo test\ncompiling gwt v9.81.0"),
        instant("2026-08-17T09:21:00Z"),
    );
    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:25:00Z"),
    );

    assert!(
        !runtime.observation.quota_holds.contains_key(&window_id),
        "the settle clock restarts when the notice leaves the screen"
    );
}

#[test]
fn a_corroborated_quota_notice_holds_immediately() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "claude");
    runtime.observation.usage_accounts = vec![gwt_core::usage::ProviderUsage {
        provider: gwt_core::usage::UsageProvider::ClaudeCode,
        account_id: None,
        account_label: None,
        plan: None,
        windows: vec![gwt_core::usage::UsageWindow::new(
            gwt_core::usage::WindowKind::Weekly,
            100.0,
            Some(instant("2026-08-19T21:00:00Z")),
        )],
        limit_reached: true,
        state: gwt_core::usage::UsageState::Ok,
        fetched_at: None,
    }];

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CLAUDE_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );

    assert!(
        runtime.observation.quota_holds.contains_key(&window_id),
        "the poller already confirmed the account is out; no settle window is needed"
    );
}

#[test]
fn a_different_providers_exhaustion_does_not_corroborate_this_pane() {
    let _env_lock = env_test_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempdir().expect("tempdir");
    let _home = ScopedEnvVar::set("HOME", temp.path());
    let _userprofile = ScopedEnvVar::set("USERPROFILE", temp.path());
    let (mut runtime, window_id) = quota_live_runtime(temp.path(), "codex");
    runtime.observation.usage_accounts = vec![gwt_core::usage::ProviderUsage {
        provider: gwt_core::usage::UsageProvider::ClaudeCode,
        account_id: None,
        account_label: None,
        plan: None,
        windows: Vec::new(),
        limit_reached: true,
        state: gwt_core::usage::UsageState::Ok,
        fetched_at: None,
    }];

    let _ = runtime.observe_provider_quota_notice(
        &window_id,
        Some(CODEX_USAGE_LIMIT_SCREEN),
        instant("2026-08-17T09:20:00Z"),
    );

    assert!(
        runtime.observation.quota_candidates.contains_key(&window_id),
        "precondition: the Codex notice was recognized, so this is the scoping check"
    );
    assert!(
        !runtime.observation.quota_holds.contains_key(&window_id),
        "Claude running out says nothing about this Codex pane, so the settle \
         window must still apply"
    );
}

    fn approval_settle_runtime() -> (tempfile::TempDir, ObservedRuntime, String, Vec<u8>) {
        let temp = tempdir().unwrap();
        let (mut owner, id) = observation_runtime(temp.path(), "codex", WindowProcessStatus::Running);
        let prompt = b"Would you like to run the following command?\r\n command\r\n> 1. Yes, proceed\r\n 2. No, and tell Codex what to do differently\r\nPress enter to confirm or esc to cancel\r\n".to_vec();
        owner.panes[&id].pane.lock().unwrap().process_bytes(&prompt);
        owner.handle_pane_event(crate::pane_runtime::PaneRuntimeEvent::Output {
            id: id.clone(), incarnation: 1, data: prompt.clone(), seq: 1,
        });
        owner.handle_transport(crate::project_transport::TransportEvent::BrowserFrontend {
            client_id: "browser".into(), input_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            received_at: std::time::Instant::now(),
            event: crate::FrontendEvent::TerminalInput { id: id.clone(), data: "1\r".into() },
        });
        (temp, owner, id, prompt)
    }
#[test]
fn app_runtime_approval_settle_same_prompt_cancels_resolution_without_frames() {
    let _env = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_temp, mut runtime, window_id, _prompt) = approval_settle_runtime();
    assert!(runtime
        .observe_runtime_approval_prompt(&window_id, None)
        .is_empty());
    let token = runtime.observation.approval[&window_id]
        .pending_settle_token
        .expect("settle token");
    let fingerprint = runtime.observation.approval[&window_id]
        .active_fingerprint
        .expect("active fingerprint");

    let redraw = runtime.observe_runtime_approval_prompt(&window_id, Some(fingerprint));
    assert!(redraw.is_empty());

    let events = runtime.handle_runtime_approval_settle(&window_id, token);

    assert!(events.is_empty());
    let latch = &runtime.observation.approval[&window_id];
    assert!(!latch.resolution_started);
    assert!(latch.pending_settle_token.is_none());
}

#[test]
fn app_runtime_approval_settle_stable_progress_clears_waiting() {
    let _env = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_temp, mut runtime, window_id, _prompt) = approval_settle_runtime();
    runtime.observe_runtime_approval_prompt(&window_id, None);
    let token = runtime.observation.approval[&window_id]
        .pending_settle_token
        .expect("settle token");
    runtime
        .panes
        .get(&window_id)
        .expect("runtime")
        .pane
        .lock()
        .expect("pane")
        .process_bytes(b"\x1b[2J\x1b[HWorking\r\n");

    let events = runtime.handle_runtime_approval_settle(&window_id, token);

    assert!(events.iter().any(|event| matches!(
        event.event,
        BackendEvent::WindowState {
            state: WindowProcessStatus::Running,
            ..
        }
    )));
    assert!(!runtime.observation.approval.contains_key(&window_id));
}

#[test]
fn app_runtime_approval_settle_partial_provider_evidence_keeps_waiting() {
    let _env = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_temp, mut runtime, window_id, _prompt) = approval_settle_runtime();
    runtime.observe_runtime_approval_prompt(&window_id, None);
    let token = runtime.observation.approval[&window_id]
        .pending_settle_token
        .expect("settle token");
    runtime
        .panes
        .get(&window_id)
        .expect("runtime")
        .pane
        .lock()
        .expect("pane")
        .process_bytes(b"\x1b[2J\x1b[HWould you like to run the following command?\r\n");

    let events = runtime.handle_runtime_approval_settle(&window_id, token);

    assert!(events.is_empty());
    let latch = &runtime.observation.approval[&window_id];
    assert!(latch.resolution_started);
    assert!(latch.pending_settle_token.is_none());
}

#[test]
fn app_runtime_approval_settle_ignores_complete_prompt_in_scrollback_above_progress() {
    let _env = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_temp, mut runtime, window_id, _prompt) = approval_settle_runtime();
    runtime.observe_runtime_approval_prompt(&window_id, None);
    let token = runtime.observation.approval[&window_id]
        .pending_settle_token
        .expect("settle token");
    runtime
        .panes
        .get(&window_id)
        .expect("runtime")
        .pane
        .lock()
        .expect("pane")
        .process_bytes(b"\r\nRunning tests...\r\n");

    let events = runtime.handle_runtime_approval_settle(&window_id, token);

    assert!(events.iter().any(|event| matches!(
        event.event,
        BackendEvent::WindowState {
            state: WindowProcessStatus::Running,
            ..
        }
    )));
    assert!(!runtime.observation.approval.contains_key(&window_id));
}

#[test]
fn app_runtime_approval_settle_stale_token_is_noop() {
    let _env = env_test_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_temp, mut runtime, window_id, _prompt) = approval_settle_runtime();
    runtime.observe_runtime_approval_prompt(&window_id, None);
    let token = runtime.observation.approval[&window_id]
        .pending_settle_token
        .expect("settle token");

    let events = runtime.handle_runtime_approval_settle(&window_id, token.wrapping_add(1));

    assert!(events.is_empty());
    assert_eq!(
        runtime.observation.approval[&window_id].pending_settle_token,
        Some(token)
    );
}

}

fn finalize_close_session(sessions_dir: &std::path::Path, project_key: &gwt_core::repo_hash::ProjectKey,
    runtime: &mut super::owner::OwnedPane, pty: &gwt_terminal::PtyHandle, request: &CloseExactRequest,
) -> Result<(), String> {
        if let Some(identity) = runtime.identity.as_ref() {
            let sidecar_path = gwt_agent::runtime_state_path_for_pid(sessions_dir, std::process::id(), &identity.session_id);
            let terminal = gwt_agent::SessionRuntimeState::load(&sidecar_path).ok().is_some_and(|state|
                state.execution_identity.as_ref() == Some(identity) && state.runtime_incarnation == Some(runtime.incarnation)
                && matches!(state.status, gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted));
            if terminal {
                let closed = crate::cli::execution_state::with_current_active_session_execution_identity_lease(
                    sessions_dir, identity, || {
                        let state = gwt_agent::SessionRuntimeState::load(&sidecar_path)?;
                        if state.execution_identity.as_ref() != Some(identity)
                            || state.runtime_incarnation != Some(runtime.incarnation)
                            || state.host_started_at != crate::process::host_process_start_time(std::process::id())
                            || !matches!(state.status, gwt_agent::AgentStatus::Stopped | gwt_agent::AgentStatus::Interrupted)
                            || pty.try_wait().map_err(|error| std::io::Error::other(error.to_string()))?.is_none() {
                            return Err(std::io::Error::other("terminal runtime proof changed before close"));
                        }
                        gwt_agent::persist_session_restore_window_on_startup_if_execution_identity_matches_under_lease(
                            sessions_dir, identity, false,
                        )
                    },
                ).map_err(|error| error.to_string())?;
                if closed.transpose().map_err(|error| error.to_string())? != Some(true) { return Err("terminal Session changed before close finalization".into()); }
            } else if crate::session_finalizer::finalize_exact_close(sessions_dir, identity, runtime.incarnation, pty, &request.pane_id).map_err(|error| error.to_string())?.is_none() {
                return Err("exact Session changed before close finalization".into());
            }
        } else {
            if !crate::session_finalizer::kill_and_reap(pty, &request.pane_id).map_err(|error| error.to_string())? { return Err("child exit was not confirmed".into()); }
            if runtime.session.is_some() {
                runtime.session = Some(super::owner::finalize_unbound_session(sessions_dir, project_key,
                    runtime.session.as_ref().expect("unbound Session"), runtime.incarnation,
                    runtime.child_identity.ok_or("unbound child observation is unavailable")?, pty, true, None)?);
            }
        }
    Ok(())
}

fn finalize_close_workspace(root: &std::path::Path, active: &super::workspace::ActiveAgentSession, id: &str) -> Result<(), String> {
        if super::workspace::session_uses_ephemeral_worktree_for_project(Some(root), active) {
            super::workspace::finalize_ephemeral_worktree_for_project(Some(root), active);
        } else {
            if let Some(task) = super::workspace::paused_work_record_task(root, active, chrono::Utc::now()) { task(); }
            gwt_core::workspace_projection::mark_workspace_agent_stopped(root, &active.session_id, Some(id))
                .map_err(|error| error.to_string())?;
        }
    Ok(())
}

fn teardown_captured_pane(runtime: &mut super::owner::OwnedPane, pty: &gwt_terminal::PtyHandle, id: &str) -> Result<(), String> {
        pty.revoke_input_generation();
        let exited = crate::session_finalizer::kill_and_reap(pty, id).map_err(|error| error.to_string());
        // Windows ConPTY readers retain the Pane. Release descriptors after
        // kill/reap and before joining, otherwise the reader cannot see EOF.
        pty.release_descriptors();
        let output = runtime.output.take().map(|worker| worker.join()).transpose();
        let status = runtime.status.take().map(|worker| worker.join()).transpose();
        if !exited? { return Err("child exit was not confirmed".into()); }
        output.map_err(|_| "pane output worker panicked")?;
        status.map_err(|_| "pane status worker panicked")?;
        Ok(())

}

pub(super) enum CloseResponse {
    Control(tokio::sync::oneshot::Sender<Result<(), String>>),
    Peer(String),
    SelfClose(crate::agent_capability::AgentSelfCloseCapabilityTicket),
}
pub(super) struct PendingClose {
    target: CloseExactRequest,
    response: CloseResponse,
}
pub struct CloseCompleted {
    target: CloseExactRequest,
    runtime: super::owner::OwnedPane,
    pty: Arc<gwt_terminal::PtyHandle>,
    project_root: std::path::PathBuf,
    pub(super) result: Result<(), String>,
}

fn settle_close_handoff(pty: &gwt_terminal::PtyHandle,
    handoff: &mut Option<crate::session_finalizer::CloseHandoffReservation>, result: Result<(), String>,
) -> Result<(), String> {
    if pty.try_wait().ok().flatten().is_some() {
        if let Some(handoff) = handoff.as_mut() {
            if !handoff.commit_and_hold() { return Err("close handoff commit was not confirmed".into()); }
            if !handoff.release_committed() { return Err("close handoff release was not confirmed".into()); }
        }
    }
    result
}

impl ProjectRuntime {
    pub(super) fn begin_close(&mut self, target: CloseExactRequest, response: CloseResponse) {
        let preparation = (|| {
            if self.pending_closes.contains_key(&target.pane_id) { return Err("pane close is already in progress".into()); }
            let monitor = self.capture_monitor_pane_close(&target)?;
            let ticket = match &response { CloseResponse::SelfClose(ticket) => Some(ticket), _ => None };
            let (pty, handoff) = self.reserve_close_handoff(&target, ticket)?;
            Ok((monitor, pty, handoff))
        })();
        let (monitor, pty, mut handoff) = match preparation {
            Ok(prepared) => prepared,
            Err(error) => {
                let result = if !self.panes.contains_key(&target.pane_id)
                    && self.closed_receipts.get(&target.pane_id) == Some(&target) { Ok(()) } else { Err(error) };
                self.close_response(target, response, result);
                return;
            }
        };
        let mut runtime = self.panes.remove(&target.pane_id).expect("validated exact pane");
        self.pty_writers.write().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&target.pane_id);
        self.pending_pm_wakes.remove(&target.pane_id);
        let root = runtime.session.as_ref().and_then(|session| session.project_state_root.clone()).unwrap_or_else(|| self.project_root.clone());
        let active = self.active_agent_sessions.get(&target.pane_id).cloned();
        let sessions_dir = self.sessions_dir.clone();
        let project_key = self.project_key.clone();
        let sender = self.sender.clone();
        self.pending_closes.insert(target.pane_id.clone(), PendingClose {target:target.clone(), response});
        #[cfg(test)]
        let test_home = gwt_core::test_support::gwt_home_override();
        self.close_workers.push(std::thread::spawn(move || {
            #[cfg(test)]
            let _home = test_home.map(gwt_core::test_support::ScopedGwtHome::set);
            let result = (|| {
                finalize_close_session(&sessions_dir, &project_key, &mut runtime, &pty, &target)?;
                if let Some(active) = active.as_ref() { finalize_close_workspace(&root, active, &target.pane_id)?; }
                if let Some(monitor) = monitor { super::monitor::finalize_monitor_pane_close(monitor)?; }
                teardown_captured_pane(&mut runtime, &pty, &target.pane_id)
            })();
            let result = settle_close_handoff(&pty, &mut handoff, result);
            let _ = sender.send(ProjectRuntimeCommand::CloseCompleted(Box::new(CloseCompleted {
                target, runtime, pty, project_root:root, result,
            })));
        }));
    }

    pub(super) fn complete_close(&mut self, completion: CloseCompleted) {
        let CloseCompleted {target, runtime, pty, project_root, result} = completion;
        let Some(pending) = self.pending_closes.remove(&target.pane_id) else { return; };
        if pending.target != target { return; }
        if result.is_ok() {
            self.complete_close_metadata(target.clone(), &project_root);
            self.publish_workspace_changed(&project_root);
        } else {
            // The same incarnation remains diagnosable and retryable. Admission
            // cannot replace it while the captured finalizer owns its workers.
            self.pty_writers.write().unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(target.pane_id.clone(), pty);
            self.panes.insert(target.pane_id.clone(), runtime);
        }
        self.close_response(target, pending.response, result);
    }

    fn close_response(&mut self, target: CloseExactRequest, response: CloseResponse, result: Result<(), String>) {
        if result.is_ok() && !matches!(&response, CloseResponse::Control(_)) {
            let _ = self.outbound.send(ProjectRuntimeOutput::PaneFinalized {target:target.clone(),remove_window:true,status:WindowProcessStatus::Stopped});
        }
        match response {
            CloseResponse::Control(reply) => { let _ = reply.send(result); },
            CloseResponse::Peer(client_id) => self.agent_close_reply(client_id, target.pane_id, result),
            CloseResponse::SelfClose(ticket) => {
                if let Err(error) = result { tracing::warn!(%error,"accepted agent self-close did not match its exact pane"); }
                if let Some(issuer) = self.agent_capability_issuer.as_ref() { issuer.finish_self_close(&ticket); }
            }
        }
    }
}
