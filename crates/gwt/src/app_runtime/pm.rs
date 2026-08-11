//! Resident PM pane lifecycle (SPEC-3431): the GUI-side singleton gate.
//!
//! The durable half of the singleton (project-state `pm.json`) lives in
//! `gwt::pm_registry`; this module supplies the authoritative liveness
//! answer from the in-memory pane registry and drives the ensure flow:
//! live PM → focus, stale registration → resume the same conversation,
//! nothing registered → fresh silent spawn (branchless, explicit PM
//! worktree, `$gwt-pm` bootstrap prompt).
//!
//! The gwt-pm guidance skill that prompt resolves against is written by
//! `managed_assets::materialize_managed_gwt_assets_for_targets` — the single
//! writer, keyed on the canonical PM worktree path. Fresh spawn, resume,
//! crash respawn, and every later refresh funnel through it, so this module
//! never materializes the skill itself.
//!
//! Fresh spawns read the project's own `PmSettings::launch_profile` and fall
//! back to a fixed default. They deliberately avoid the Launch Wizard profile
//! machinery: those profiles are derived from unrelated launches and do not
//! exist at all on a fresh project (the Issue Monitor bootstrap trap), and the
//! PM must come up regardless.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gwt::persistence::{WindowGeometry, WindowProcessStatus};
use gwt::pm_registry::{self, PmLaunchProfile, PmRegistration};
use gwt::PmAgentOption;

use crate::{same_worktree_path, AgentCapabilityGrant, AgentSessionPrincipal};

use super::{AppRuntime, BackendEvent, OutboundEvent, UserEvent};

/// Fixed geometry for a freshly spawned PM pane.
const PM_WINDOW_GEOMETRY: WindowGeometry = WindowGeometry {
    x: 96.0,
    y: 96.0,
    width: 860.0,
    height: 520.0,
};

/// Bootstrap prompt: invokes the materialized gwt-pm guidance skill.
const PM_BOOTSTRAP_PROMPT: &str = "$gwt-pm";

/// A wake gets one initial submit plus one CR-only retry. The prompt body is
/// never written again: duplicating it is the failure mode FR-108c corrects.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const PM_SUBMIT_MAX_ATTEMPTS: u8 = 2;

/// Claude Code needs a render gap between inserting text and submitting it.
/// The driver receives `wait` as a dependency so this policy stays free of
/// sleeps and can later be wired to the GUI event loop without blocking it.
#[cfg_attr(not(test), allow(dead_code))]
const PM_CLAUDE_SUBMIT_RENDER_DELAY: std::time::Duration = std::time::Duration::from_millis(100);

/// Codex also drops an Enter that arrives in the same PTY burst as the text.
/// It needs a smaller, but still positive, event boundary.
const PM_CODEX_SUBMIT_RENDER_DELAY: Duration = Duration::from_millis(50);

/// The hook + screen projection arrives asynchronously after Enter. Poll for
/// at most 1.5s before deciding whether a CR-only retry is warranted.
const PM_SUBMIT_OBSERVATION_DELAY: Duration = Duration::from_millis(100);
const PM_SUBMIT_OBSERVATION_POLLS: u8 = 15;
const PM_MESSAGE_MAX_BYTES: usize = 8 * 1024;
const PM_WAKE_RESERVATION_TTL: Duration = Duration::from_secs(5 * 60);

/// Runtime-specific composer semantics used by the shared PM submit driver.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PmSubmitRuntime {
    Claude,
    Codex,
    Generic,
}

impl PmSubmitRuntime {
    fn from_agent_id(agent_id: &str) -> Self {
        let agent_id = agent_id.to_ascii_lowercase();
        if agent_id.contains("claude") {
            Self::Claude
        } else if agent_id.contains("codex") {
            Self::Codex
        } else {
            Self::Generic
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Generic => "generic",
        }
    }

    fn render_delay(self) -> Duration {
        match self {
            Self::Claude => PM_CLAUDE_SUBMIT_RENDER_DELAY,
            Self::Codex | Self::Generic => PM_CODEX_SUBMIT_RENDER_DELAY,
        }
    }
}

/// Evidence sampled after one CR write.
///
/// A PTY write acknowledgement is deliberately absent: delivery is verified
/// only when the exact runtime turn started and the marker left the composer.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PmSubmitObservation {
    pub(crate) exact_turn_started: bool,
    pub(crate) marker_in_composer: bool,
}

/// Bounded result returned to the future production wake wiring.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PmSubmitOutcome {
    pub(crate) verified: bool,
    pub(crate) retryable: bool,
    pub(crate) submit_attempts: u8,
    pub(crate) error: Option<String>,
}

#[cfg_attr(not(test), allow(dead_code))]
impl PmSubmitOutcome {
    fn verified(submit_attempts: u8) -> Self {
        Self {
            verified: true,
            retryable: false,
            submit_attempts,
            error: None,
        }
    }

    fn retryable(submit_attempts: u8, error: impl Into<String>) -> Self {
        Self {
            verified: false,
            retryable: true,
            submit_attempts,
            error: Some(error.into()),
        }
    }
}

/// Write a PM message once, then drive runtime-specific submit verification.
///
/// Text and CR are always separate transport writes. Claude additionally gets
/// a positive render delay before its first CR. Each successful CR is followed
/// by a fresh observation; an unverified delivery receives at most one CR-only
/// retry and remains retryable for the caller's next tick.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn drive_pm_submit<Write, Observe, Wait>(
    runtime: PmSubmitRuntime,
    text: &str,
    mut write: Write,
    mut observe: Observe,
    mut wait: Wait,
) -> PmSubmitOutcome
where
    Write: FnMut(&[u8]) -> Result<(), String>,
    Observe: FnMut() -> PmSubmitObservation,
    Wait: FnMut(std::time::Duration),
{
    if let Err(error) = write(text.as_bytes()) {
        return PmSubmitOutcome::retryable(0, format!("PM prompt write failed: {error}"));
    }

    if runtime == PmSubmitRuntime::Claude {
        wait(PM_CLAUDE_SUBMIT_RENDER_DELAY);
    }

    for submit_attempt in 1..=PM_SUBMIT_MAX_ATTEMPTS {
        if let Err(error) = write(b"\r") {
            return PmSubmitOutcome::retryable(
                submit_attempt,
                format!("PM submit write failed on attempt {submit_attempt}: {error}"),
            );
        }

        let observation = observe();
        if observation.exact_turn_started && !observation.marker_in_composer {
            return PmSubmitOutcome::verified(submit_attempt);
        }
    }

    PmSubmitOutcome::retryable(
        PM_SUBMIT_MAX_ATTEMPTS,
        format!("PM submit was not verified after {PM_SUBMIT_MAX_ATTEMPTS} attempts"),
    )
}

#[derive(Clone)]
pub(crate) enum PmDeliverySource {
    Message {
        client_id: String,
        grant: AgentCapabilityGrant,
    },
    SignalWake {
        signals: BTreeSet<String>,
        now: String,
    },
    PeriodicWake {
        now: String,
    },
}

impl PmDeliverySource {
    pub(crate) fn is_wake(&self) -> bool {
        matches!(self, Self::SignalWake { .. } | Self::PeriodicWake { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PmDeliveryPhase {
    AwaitingSubmit,
    AwaitingObservation,
    RetryWaiting,
}

#[derive(Clone)]
pub(crate) struct PendingPmDelivery {
    pub(crate) operation_id: String,
    pub(crate) source: PmDeliverySource,
    pub(crate) project_root: PathBuf,
    pub(crate) registration: PmRegistration,
    pub(crate) window_id: String,
    pub(crate) target_session_id: String,
    pub(crate) runtime: PmSubmitRuntime,
    pub(crate) audit_context: pm_registry::PmDeliveryAuditContext,
    pub(crate) marker: String,
    pub(crate) text: String,
    pub(crate) started_at: chrono::DateTime<chrono::Utc>,
    pub(crate) phase: PmDeliveryPhase,
    pub(crate) submit_attempts: u8,
    pub(crate) observation_polls: u8,
    pub(crate) exact_turn_started: bool,
}

impl PendingPmDelivery {
    fn result_event(
        &self,
        ok: bool,
        verified: bool,
        error: Option<String>,
    ) -> Option<OutboundEvent> {
        let PmDeliverySource::Message { client_id, .. } = &self.source else {
            return None;
        };
        Some(OutboundEvent::reply(
            client_id.clone(),
            BackendEvent::PmMessageSendResult {
                operation_id: self.operation_id.clone(),
                ok,
                window_id: Some(self.window_id.clone()),
                runtime: Some(self.runtime.as_str().to_string()),
                submit_attempts: self.submit_attempts,
                verified,
                error,
            },
        ))
    }
}

/// SPEC-3431 T-093 (FR-012): a wake the monitor-event path decided on — which
/// pane receives the prompt and what it says. The window id is only ever the
/// registered PM session's live pane, resolved inside the decision; no caller
/// can point the wake anywhere else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PmWakeDecision {
    pub(crate) window_id: String,
    pub(crate) prompt: String,
    project_root: PathBuf,
    registration: PmRegistration,
    source: PmWakeSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PmWakeSource {
    Signal {
        signals: BTreeSet<String>,
        now: String,
    },
    Periodic {
        now: String,
    },
}

/// What one monitor inbox snapshot contributes to the wake decision: every
/// issue the monitor is holding, plus an extra marker for the rows a human
/// must look at. A signal string appearing for the first time is "new
/// activity"; the sets are compared, never interpreted.
fn pm_wake_signals(inbox: &[gwt::IssueMonitorInboxItem]) -> std::collections::BTreeSet<String> {
    let mut signals = std::collections::BTreeSet::new();
    for item in inbox {
        signals.insert(format!("issue:{}", item.issue.number));
        if item.state == gwt::MonitorInboxState::NeedsHuman {
            signals.insert(format!("needs_human:{}", item.issue.number));
        }
    }
    signals
}

/// An actively-looping PM picks new events up in its own next cycle, and a PM
/// a human just prompted is busy with that conversation — the wake is only
/// for a loop quiet on both clocks (parked on the budget cap, or dead after a
/// within-floor stop, with no recent user contact). Same interval knob as the
/// Stop-gate driver.
fn pm_wake_loop_is_quiet(state: &pm_registry::PmLoopState, interval_secs: u64, now: &str) -> bool {
    let instant_is_quiet = |instant: Option<&str>| {
        let Some(instant) = instant else {
            return true;
        };
        match (
            chrono::DateTime::parse_from_rfc3339(now),
            chrono::DateTime::parse_from_rfc3339(instant),
        ) {
            (Ok(now_t), Ok(instant_t)) => {
                (now_t - instant_t).num_seconds()
                    >= i64::try_from(interval_secs).unwrap_or(i64::MAX)
            }
            _ => true,
        }
    };
    instant_is_quiet(state.last_continued_at.as_deref())
        && instant_is_quiet(state.last_user_prompt_at.as_deref())
        && instant_is_quiet(state.last_wake_at.as_deref())
}

/// Who asked for the PM.
///
/// SPEC-3431 FR-002's `auto_start` opt-out scopes to "opening a project starts
/// the PM automatically". It is not a lock on the user: FR-021 requires the PM
/// launcher to start a stopped PM when clicked, and FR-003 promises a crash
/// resumes. Collapsing both into one gate leaves the launcher and the Restart
/// button silently dead with no way back short of editing pm.json by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PmEnsureTrigger {
    /// Project open / startup restore. Honours the opt-out.
    Automatic,
    /// Launcher click, Restart, crash recovery. Ignores the opt-out.
    Explicit,
}

#[cfg(test)]
type PmRegistrationCommitHook = Box<dyn FnOnce() -> Result<(), String> + 'static>;

#[cfg(test)]
thread_local! {
    static PM_REGISTRATION_COMMIT_HOOK:
        std::cell::RefCell<Option<PmRegistrationCommitHook>> = const {
            std::cell::RefCell::new(None)
        };
}

#[cfg(test)]
pub(crate) fn set_pm_registration_commit_hook_for_test(
    hook: impl FnOnce() -> Result<(), String> + 'static,
) {
    PM_REGISTRATION_COMMIT_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

#[cfg(test)]
fn invoke_pm_registration_commit_hook() -> Result<(), String> {
    PM_REGISTRATION_COMMIT_HOOK.with(|slot| slot.borrow_mut().take().map_or(Ok(()), |hook| hook()))
}

#[cfg(not(test))]
fn invoke_pm_registration_commit_hook() -> Result<(), String> {
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedPmRegistration {
    project_root: PathBuf,
    work_event_root: PathBuf,
    prefs_path: PathBuf,
    candidate: PmRegistration,
    commit_mode: PmRegistrationCommitMode,
    operation_id: String,
}

#[derive(Debug, Clone)]
enum PmRegistrationCommitMode {
    ReplaceStaleOrEmpty,
    ReplaceExact(PmRegistration),
}

impl PreparedPmRegistration {
    pub(crate) fn project_root(&self) -> &Path {
        &self.project_root
    }

    pub(crate) fn work_event_root(&self) -> &Path {
        &self.work_event_root
    }

    pub(crate) fn operation_id(&self) -> &str {
        &self.operation_id
    }
}

impl AppRuntime {
    /// SPEC-3431 FR-001/FR-002: ensure the resident PM pane for `tab_id`.
    ///
    /// Focuses a live PM instead of spawning a duplicate, resumes a stale
    /// registration's conversation when the durable session is still
    /// materializable, and otherwise performs a fresh silent spawn. Never
    /// spawns implementation agents.
    pub(crate) fn ensure_pm_agent_for_tab(
        &mut self,
        tab_id: &str,
        trigger: PmEnsureTrigger,
    ) -> Vec<OutboundEvent> {
        self.ensure_pm_agent_for_tab_with_bounds(tab_id, None, trigger)
    }

    /// [`Self::ensure_pm_agent_for_tab`] with the caller's visible canvas
    /// bounds, so an existing PM is framed in the viewport (FR-019).
    pub(crate) fn ensure_pm_agent_for_tab_with_bounds(
        &mut self,
        tab_id: &str,
        canvas_bounds: Option<WindowGeometry>,
        trigger: PmEnsureTrigger,
    ) -> Vec<OutboundEvent> {
        #[cfg(test)]
        if !test_gate::PM_ENSURE_ENABLED.with(|cell| cell.get()) {
            return Vec::new();
        }
        let mut events = self.ensure_pm_agent_events(tab_id, canvas_bounds, trigger);
        // FR-026: the ensure gate is where the PM's live state changes, so it
        // is also where the settings panel learns about it. Skipped ensures
        // (opt-out, non-Git tab, backoff floor) still report — "not running"
        // is exactly the state the panel has to show.
        if self.active_tab_id.as_deref() == Some(tab_id) {
            events.extend(self.pm_status_broadcast_events());
        }
        events
    }

    fn ensure_pm_agent_events(
        &mut self,
        tab_id: &str,
        canvas_bounds: Option<WindowGeometry>,
        trigger: PmEnsureTrigger,
    ) -> Vec<OutboundEvent> {
        let Some(tab) = self.tab(tab_id) else {
            tracing::info!(tab_id, "PM ensure skipped: no such tab");
            return Vec::new();
        };
        if tab.kind != gwt::ProjectKind::Git || tab.migration_pending {
            tracing::info!(
                tab_id,
                migration_pending = tab.migration_pending,
                "PM ensure skipped: tab is not a migration-clear Git project"
            );
            return Vec::new();
        }
        let project_root = tab.project_root.clone();
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        let prefs = match pm_registry::load_pm_prefs(&prefs_path) {
            Ok(prefs) => prefs,
            Err(error) => {
                tracing::warn!(
                    path = %prefs_path.display(),
                    %error,
                    "failed to load PM prefs; skipping PM ensure"
                );
                return Vec::new();
            }
        };
        self.sync_pm_session_cache(&project_root, prefs.registration.as_ref());
        if trigger == PmEnsureTrigger::Automatic && !prefs.settings.auto_start {
            tracing::info!(
                project_root = %project_root.display(),
                "PM ensure skipped: auto_start is opted out for this project"
            );
            return Vec::new();
        }
        let Some(registration) = prefs.registration else {
            tracing::info!(
                project_root = %project_root.display(),
                "PM ensure: no registration yet, spawning the resident PM"
            );
            return self.spawn_pm_agent(tab_id, &project_root);
        };
        if let Some(window_id) = self.live_pm_window_id(&registration.session_id) {
            // FR-019: the PM launcher must always land the user on the PM, so
            // focusing frames it in the viewport rather than only raising it.
            return self.focus_existing_live_work_agent_events(&window_id, canvas_bounds);
        }
        // FR-003 crash-loop damper: while the backoff floor is in the future
        // the automatic ladder must not respawn. Scoped to `Automatic` for the
        // same reason as the auto_start opt-out above — FR-021 requires the
        // explicit launcher/Restart click to start a stopped PM regardless.
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        if trigger == PmEnsureTrigger::Automatic
            && !pm_registry::pm_respawn_allowed(&registration, &now)
        {
            return Vec::new();
        }
        // Stale registration (FR-003): resume the same conversation when the
        // durable session is still materializable; otherwise fall back to a
        // fresh spawn whose completion replaces the stale registration.
        let session_path = self
            .sessions_dir
            .join(format!("{}.toml", registration.session_id));
        if let Ok(session) = gwt_agent::Session::load_and_migrate(&session_path) {
            if session.worktree_path.exists() {
                let before = self.pm_window_ids(tab_id);
                let events =
                    self.spawn_registered_agent_session(tab_id, session, None, PM_WINDOW_GEOMETRY);
                self.mark_new_pm_windows(tab_id, &before, &project_root);
                return events;
            }
        }
        self.spawn_pm_agent(tab_id, &project_root)
    }

    /// SPEC-3431 FR-026: the PM settings snapshot for the active project tab.
    ///
    /// `None` when there is no Git project to configure — the panel then keeps
    /// showing whatever it last had rather than being fed an empty project's
    /// defaults as if they were this one's.
    pub(crate) fn pm_status_event(&self) -> Option<BackendEvent> {
        let project_root = self.active_pm_project_root()?;
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        let prefs = pm_registry::load_pm_prefs(&prefs_path).unwrap_or_default();
        let configured = prefs.settings.launch_profile_or_default();
        // Liveness is the pane registry's answer, not the file's: a
        // registration whose pane is gone is a stale record, and reporting it
        // as running would make the panel offer a restart for nothing.
        let running = prefs
            .registration
            .as_ref()
            .filter(|registration| self.pm_registration_is_live(registration));
        Some(BackendEvent::PmStatus {
            auto_start: prefs.settings.auto_start,
            agent_options: Self::pm_agent_options(&configured.agent_id),
            configured_agent_id: configured.agent_id,
            configured_model: configured.model,
            running_agent_id: running.map(|registration| registration.agent_id.clone()),
            is_running: running.is_some(),
        })
    }

    /// The PM settings snapshot as a broadcast, for the call sites that change
    /// PM state. Every PM state transition must pass through here — the panel
    /// has no other source of truth, so a silent transition leaves it stale.
    pub(crate) fn pm_status_broadcast_events(&self) -> Vec<OutboundEvent> {
        self.pm_status_event()
            .map(OutboundEvent::broadcast)
            .into_iter()
            .collect()
    }

    /// Selectable PM agents: the ones that can resolve `$gwt-pm`, narrowed to
    /// what is actually installed.
    ///
    /// `configured` is always offered even when it is not on PATH, so the
    /// picker can still show (and keep) the project's current choice instead of
    /// silently presenting a different agent as the configured one.
    fn pm_agent_options(configured: &str) -> Vec<PmAgentOption> {
        pm_registry::PM_SUPPORTED_AGENTS
            .iter()
            .filter(|id| **id == configured || which::which(id).is_ok())
            .map(|id| PmAgentOption {
                id: (*id).to_string(),
                name: gwt_agent::builtin_agent_descriptor_for_command(id)
                    .map_or_else(|| (*id).to_string(), |d| d.id.display_name().to_string()),
            })
            .collect()
    }

    fn active_pm_project_root(&self) -> Option<PathBuf> {
        let tab_id = self.active_tab_id.clone()?;
        self.tab(&tab_id).map(|tab| tab.project_root.clone())
    }

    /// SPEC-3431 FR-026/FR-002: persist the auto-start opt-out.
    ///
    /// Deliberately does not touch the running pane. The flag decides whether
    /// opening the project starts a PM; treating it as a stop switch would end
    /// a conversation the user only meant to stop auto-starting next time.
    pub(crate) fn set_pm_auto_start_events(&mut self, enabled: bool) -> Vec<OutboundEvent> {
        let Some(project_root) = self.active_pm_project_root() else {
            return Vec::new();
        };
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        if let Err(error) = pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
            prefs.settings.auto_start = enabled;
        }) {
            tracing::warn!(%error, "failed to persist the PM auto-start setting");
            return Vec::new();
        }
        self.pm_status_broadcast_events()
    }

    /// SPEC-3431 FR-026: persist what the next PM start runs as.
    ///
    /// An agent without a managed `gwt-pm` skills mirror is refused rather than
    /// stored: `PmSettings::launch_profile_or_default` would silently fall back
    /// at launch time, leaving the panel claiming a configuration the PM never
    /// actually uses. The running pane is untouched — applying the change is
    /// [`Self::restart_pm_agent_events`].
    pub(crate) fn set_pm_launch_profile_events(
        &mut self,
        agent_id: &str,
        model: Option<String>,
        reasoning: Option<String>,
    ) -> Vec<OutboundEvent> {
        let Some(project_root) = self.active_pm_project_root() else {
            return Vec::new();
        };
        if !pm_registry::pm_agent_is_supported(agent_id) {
            tracing::warn!(
                agent_id,
                "rejected PM launch profile: the agent cannot resolve the gwt-pm skill"
            );
            return Vec::new();
        }
        let empty_to_none = |value: Option<String>| value.filter(|value| !value.trim().is_empty());
        let profile = PmLaunchProfile {
            agent_id: agent_id.to_string(),
            model: empty_to_none(model),
            reasoning: empty_to_none(reasoning),
            version: None,
        };
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        if let Err(error) = pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
            prefs.settings.launch_profile = Some(profile.clone());
        }) {
            tracing::warn!(%error, "failed to persist the PM launch profile");
            return Vec::new();
        }
        self.pm_status_broadcast_events()
    }

    /// SPEC-3431 FR-026: apply the configured profile by restarting the PM.
    ///
    /// Deregisters first, on purpose: the close path treats a registered PM's
    /// close as an intentional stop and reaps a clean PM worktree with it
    /// (T-016). A restart is not a stop — the worktree holds the PM's own
    /// notes — so clearing the registration up front makes that reap a no-op
    /// and leaves the worktree for the successor.
    pub(crate) fn restart_pm_agent_events(&mut self) -> Vec<OutboundEvent> {
        let Some(tab_id) = self.active_tab_id.clone() else {
            return Vec::new();
        };
        let Some(project_root) = self.tab(&tab_id).map(|tab| tab.project_root.clone()) else {
            return Vec::new();
        };
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        let registration = pm_registry::load_pm_prefs(&prefs_path)
            .ok()
            .and_then(|prefs| prefs.registration);
        let mut events = Vec::new();
        if let Some(registration) = registration {
            match pm_registry::deregister_pm(&prefs_path, &registration.session_id) {
                Ok(_) => self.sync_pm_session_cache(&project_root, None),
                Err(error) => {
                    tracing::warn!(%error, "failed to clear the PM registration for a restart");
                    return Vec::new();
                }
            }
            if let Some(window_id) = self.live_pm_window_id(&registration.session_id) {
                events.extend(self.close_window_events(&window_id));
            }
        }
        // The ensure gate broadcasts the post-restart pm_status itself, so the
        // panel is refreshed exactly once rather than twice per restart.
        events.extend(self.ensure_pm_agent_for_tab(&tab_id, PmEnsureTrigger::Explicit));
        events
    }

    /// SPEC-3431 T-093 (FR-012): decide whether this inbox snapshot must wake
    /// the resident PM, using `now` as the quiet-loop clock.
    ///
    /// The first snapshot per project is a baseline — GUI startup must not
    /// replay a long-lived backlog as if it just happened. After that, a
    /// signal never seen before wakes the PM iff the Monitor is enabled, a
    /// registered PM pane is live, and the resident loop has gone quiet.
    /// A delta suppressed only by an active loop is retained (not consumed),
    /// so a loop that dies inside its floor is still revived by the next
    /// snapshot; every other outcome consumes the delta.
    pub(crate) fn pm_wake_decision_at(
        &mut self,
        project_root: &Path,
        inbox: &[gwt::IssueMonitorInboxItem],
        now: &str,
    ) -> Option<PmWakeDecision> {
        let signals = pm_wake_signals(inbox);
        let Some(seen) = self.pm_wake_seen.get(project_root) else {
            self.pm_wake_seen
                .insert(project_root.to_path_buf(), signals);
            return None;
        };
        let fresh: Vec<String> = signals.difference(seen).cloned().collect();
        if fresh.is_empty() {
            self.pm_wake_seen
                .insert(project_root.to_path_buf(), signals);
            return None;
        }
        if self.pm_wake_has_reservation(project_root) {
            return None;
        }
        // Monitor off = the user parked the project (the Stop-gate driver's
        // rule). Consume the delta: re-enabling is a GUI action with a human
        // present, not a moment to replay stale news.
        let monitor_prefs_path = gwt::issue_monitor_prefs_path_for_repo_path(project_root);
        let monitor_enabled = gwt::load_issue_monitor_prefs(&monitor_prefs_path)
            .map(|prefs| prefs.enabled)
            .unwrap_or(false);
        if !monitor_enabled {
            self.pm_wake_seen
                .insert(project_root.to_path_buf(), signals);
            return None;
        }
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        let prefs = match pm_registry::load_pm_prefs(&prefs_path) {
            Ok(prefs) => prefs,
            Err(error) => {
                tracing::warn!(%error, "PM wake skipped: pm prefs unreadable");
                return None;
            }
        };
        let Some(registration) = prefs.registration else {
            // No PM to wake; a later PM start reads status in its bootstrap.
            self.pm_wake_seen
                .insert(project_root.to_path_buf(), signals);
            return None;
        };
        let Some(window_id) = self.live_pm_window_id(&registration.session_id) else {
            // A dead PM is the crash-resume path's job, never the wake's.
            self.pm_wake_seen
                .insert(project_root.to_path_buf(), signals);
            return None;
        };
        let interval_secs = prefs.settings.loop_interval_secs_clamped();
        let loop_path = pm_registry::pm_loop_state_path_for_repo_path(project_root);
        let loop_state = pm_registry::load_pm_loop_state(&loop_path).unwrap_or_default();
        if !pm_wake_loop_is_quiet(&loop_state, interval_secs, now) {
            // Actively looping: its own next cycle reconciles this. Keep the
            // delta so a floor-stopped loop is revived by the next snapshot.
            return None;
        }
        // Eligibility is only a process-local reservation. Durable dedupe and
        // the loop wake clock advance after an exact turn-start receipt.
        self.pm_wake_reservations
            .insert(project_root.to_path_buf(), Instant::now());
        let mut reasons = fresh;
        reasons.truncate(5);
        Some(PmWakeDecision {
            window_id,
            prompt: format!(
                "[gwt] Issue Monitor activity while the resident PM loop was idle ({}). \
                 Run one reconcile cycle now: read a fresh `issue.monitor.status` snapshot, \
                 triage the new items, and report the milestone digest.",
                reasons.join(", ")
            ),
            project_root: project_root.to_path_buf(),
            registration,
            source: PmWakeSource::Signal {
                signals,
                now: now.to_string(),
            },
        })
    }

    /// FR-108(b) (T-201, Issue #3505): the periodic wake — re-arm a quiet
    /// resident PM on the scheduled tick even when no new monitor signal
    /// arrived, as long as there is standing supervision work (running
    /// launches or a non-empty queue). The delta wake (T-093) covers "new
    /// things happened"; this covers "old things still need watching".
    ///
    /// The same quiet gate as the delta wake keeps the two from double-firing:
    /// an actively-looping or freshly-prompted PM is never interrupted, and a
    /// wake re-arms the loop so the next tick inside the interval is quiet-
    /// gated out.
    pub(crate) fn pm_periodic_wake_decision_at(
        &mut self,
        project_root: &Path,
        now: &str,
    ) -> Option<PmWakeDecision> {
        if self.pm_wake_has_reservation(project_root) {
            return None;
        }
        let monitor_prefs_path = gwt::issue_monitor_prefs_path_for_repo_path(project_root);
        let monitor_prefs = gwt::load_issue_monitor_prefs(&monitor_prefs_path).ok()?;
        if !monitor_prefs.enabled {
            return None;
        }
        let status =
            gwt::IssueMonitorState::with_prefs(gwt::IssueMonitorConfig::default(), monitor_prefs)
                .agent_status();
        if status.active_launches.is_empty()
            && status.queue.is_empty()
            && status.needs_human.is_empty()
        {
            return None;
        }
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        let prefs = pm_registry::load_pm_prefs(&prefs_path).ok()?;
        let registration = prefs.registration?;
        let window_id = self.live_pm_window_id(&registration.session_id)?;
        let interval_secs = prefs.settings.loop_interval_secs_clamped();
        let loop_path = pm_registry::pm_loop_state_path_for_repo_path(project_root);
        let loop_state = pm_registry::load_pm_loop_state(&loop_path).unwrap_or_default();
        if !pm_wake_loop_is_quiet(&loop_state, interval_secs, now) {
            return None;
        }
        self.pm_wake_reservations
            .insert(project_root.to_path_buf(), Instant::now());
        Some(PmWakeDecision {
            window_id,
            prompt: "[gwt] Scheduled supervision tick: run one PM reconcile cycle now — read a \
                     fresh `issue.monitor.status` snapshot, check the running agents' \
                     `last_activity_at` and any NeedsHuman rows, and report the milestone \
                     digest."
                .to_string(),
            project_root: project_root.to_path_buf(),
            registration,
            source: PmWakeSource::Periodic {
                now: now.to_string(),
            },
        })
    }

    /// Execute the periodic wake against the resolved PM pane.
    pub(crate) fn pm_periodic_wake_events_at(
        &mut self,
        project_root: &Path,
        now: &str,
    ) -> Vec<OutboundEvent> {
        if self.resume_pending_pm_wake(project_root) {
            return Vec::new();
        }
        let Some(decision) = self.pm_periodic_wake_decision_at(project_root, now) else {
            return Vec::new();
        };
        self.begin_pm_wake_delivery(decision);
        Vec::new()
    }

    fn pm_wake_has_reservation(&mut self, project_root: &Path) -> bool {
        let Some(created_at) = self.pm_wake_reservations.get(project_root).copied() else {
            return false;
        };
        if created_at.elapsed() < PM_WAKE_RESERVATION_TTL {
            true
        } else {
            self.pm_wake_reservations.remove(project_root);
            false
        }
    }

    fn resume_pending_pm_wake(&mut self, project_root: &Path) -> bool {
        let Some(operation_id) =
            self.pending_pm_deliveries
                .iter()
                .find_map(|(operation_id, delivery)| {
                    (delivery.source.is_wake()
                        && same_worktree_path(&delivery.project_root, project_root))
                    .then(|| operation_id.clone())
                })
        else {
            return false;
        };
        let retry_delivery = self
            .pending_pm_deliveries
            .get(&operation_id)
            .filter(|delivery| delivery.phase == PmDeliveryPhase::RetryWaiting)
            .cloned();
        if let Some(retry_delivery) = retry_delivery {
            let prepared = pm_registry::PmDeliveryReceipt::prepared(
                retry_delivery.audit_context.clone(),
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            );
            let path =
                pm_registry::pm_delivery_receipts_path_for_repo_path(&retry_delivery.project_root);
            if let Err(error) = pm_registry::with_pm_delivery_prepared_receipt_wait(
                &path,
                &prepared,
                Duration::ZERO,
                || Ok(()),
            ) {
                tracing::error!(%error, "PM wake retry Prepared receipt could not be persisted");
                return true;
            }
        }
        let delay = self
            .pending_pm_deliveries
            .get_mut(&operation_id)
            .and_then(|delivery| {
                if delivery.phase != PmDeliveryPhase::RetryWaiting {
                    return None;
                }
                delivery.phase = PmDeliveryPhase::AwaitingSubmit;
                delivery.submit_attempts = 0;
                delivery.observation_polls = 0;
                delivery.exact_turn_started = false;
                Some(delivery.runtime.render_delay())
            });
        if let Some(delay) = delay {
            self.schedule_pm_delivery_advance(operation_id, delay);
        }
        true
    }

    pub(crate) fn begin_pm_wake_delivery(&mut self, decision: PmWakeDecision) {
        let Some(target) = self.active_agent_sessions.get(&decision.window_id).cloned() else {
            self.pm_wake_reservations.remove(&decision.project_root);
            tracing::warn!(
                window_id = %decision.window_id,
                "PM wake target disappeared before delivery"
            );
            return;
        };
        let runtime = PmSubmitRuntime::from_agent_id(&target.agent_id);
        if runtime == PmSubmitRuntime::Generic {
            self.pm_wake_reservations.remove(&decision.project_root);
            tracing::warn!(
                window_id = %decision.window_id,
                "PM wake target does not support verified submit"
            );
            return;
        }
        let operation_id = uuid::Uuid::new_v4().hyphenated().to_string();
        let marker = format!("[gwt-delivery:{operation_id}]");
        let source = match decision.source {
            PmWakeSource::Signal { signals, now } => PmDeliverySource::SignalWake { signals, now },
            PmWakeSource::Periodic { now } => PmDeliverySource::PeriodicWake { now },
        };
        let audit_context = pm_registry::PmDeliveryAuditContext::from_registration(
            operation_id.clone(),
            &decision.registration,
            decision.window_id.clone(),
            target.session_id.clone(),
            target.agent_id.clone(),
            runtime.as_str(),
        );
        let delivery = PendingPmDelivery {
            operation_id: operation_id.clone(),
            source,
            project_root: decision.project_root.clone(),
            registration: decision.registration.clone(),
            window_id: decision.window_id.clone(),
            target_session_id: target.session_id.clone(),
            runtime,
            audit_context,
            text: format!("{} {marker}", decision.prompt),
            marker,
            started_at: chrono::Utc::now(),
            phase: PmDeliveryPhase::AwaitingSubmit,
            submit_attempts: 0,
            observation_polls: 0,
            exact_turn_started: false,
        };
        if let Err(error) = self.start_pm_delivery(delivery) {
            self.pm_wake_reservations.remove(&decision.project_root);
            tracing::warn!(%error, "PM wake prompt delivery could not start");
        }
    }

    pub(crate) fn accept_pm_message_send(
        &mut self,
        grant: AgentCapabilityGrant,
        client_id: String,
        operation_id: String,
        window_id: String,
        text: String,
    ) -> Vec<OutboundEvent> {
        let principal: AgentSessionPrincipal = grant.principal().clone();
        let project_root = principal.canonical_project_root().to_path_buf();
        if uuid::Uuid::parse_str(&operation_id)
            .ok()
            .is_none_or(|parsed| parsed.hyphenated().to_string() != operation_id)
        {
            return self.pm_message_refusal_events(
                &project_root,
                principal.session_id(),
                &client_id,
                &operation_id,
                &window_id,
                "invalid_operation_id",
                "operation_id must be a canonical UUID",
            );
        }
        if text.trim().is_empty()
            || text.len() > PM_MESSAGE_MAX_BYTES
            || text.contains(['\r', '\n'])
        {
            return self.pm_message_refusal_events(
                &project_root,
                principal.session_id(),
                &client_id,
                &operation_id,
                &window_id,
                "invalid_message",
                "PM message must be one non-empty line within 8192 bytes",
            );
        }
        if self.pending_pm_deliveries.contains_key(&operation_id) {
            return self.pm_message_refusal_events(
                &project_root,
                principal.session_id(),
                &client_id,
                &operation_id,
                &window_id,
                "operation_in_progress",
                "PM delivery operation is already in progress",
            );
        }

        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&project_root);
        let registration = match pm_registry::load_pm_prefs(&prefs_path)
            .ok()
            .and_then(|prefs| prefs.registration)
        {
            Some(registration) if registration.session_id == principal.session_id() => registration,
            _ => {
                return self.pm_message_refusal_events(
                    &project_root,
                    principal.session_id(),
                    &client_id,
                    &operation_id,
                    &window_id,
                    "registered_pm_required",
                    "registered PM authority is required",
                )
            }
        };
        if self.live_pm_window_id(&registration.session_id).is_none() {
            return self.pm_message_refusal_events(
                &project_root,
                principal.session_id(),
                &client_id,
                &operation_id,
                &window_id,
                "registered_pm_not_live",
                "registered PM pane is not live",
            );
        }
        let Some(target) = self.resolve_pm_delivery_target(&project_root, &window_id) else {
            return self.pm_message_refusal_events(
                &project_root,
                principal.session_id(),
                &client_id,
                &operation_id,
                &window_id,
                "target_not_current",
                "target pane is not a live agent in the PM project",
            );
        };
        let runtime = PmSubmitRuntime::from_agent_id(&target.agent_id);
        if runtime == PmSubmitRuntime::Generic {
            return self.pm_message_refusal_events(
                &project_root,
                principal.session_id(),
                &client_id,
                &operation_id,
                &window_id,
                "unsupported_target_runtime",
                "target runtime does not support verified PM delivery",
            );
        }

        let marker = format!("[gwt-delivery:{operation_id}]");
        let audit_context = pm_registry::PmDeliveryAuditContext::from_principal_and_registration(
            operation_id.clone(),
            principal.session_id().to_string(),
            &registration,
            window_id.clone(),
            target.session_id.clone(),
            target.agent_id.clone(),
            runtime.as_str(),
        );
        let delivery = PendingPmDelivery {
            operation_id: operation_id.clone(),
            source: PmDeliverySource::Message {
                client_id: client_id.clone(),
                grant,
            },
            project_root,
            registration: registration.clone(),
            window_id: window_id.clone(),
            target_session_id: target.session_id.clone(),
            runtime,
            audit_context,
            text: format!("{text} {marker}"),
            marker,
            started_at: chrono::Utc::now(),
            phase: PmDeliveryPhase::AwaitingSubmit,
            submit_attempts: 0,
            observation_polls: 0,
            exact_turn_started: false,
        };
        match self.start_pm_delivery(delivery) {
            Ok(()) => Vec::new(),
            Err(error) => {
                tracing::warn!(target: "gwt_security", %error, "PM message delivery rejected");
                vec![OutboundEvent::reply(
                    client_id,
                    BackendEvent::PmMessageSendResult {
                        operation_id,
                        ok: false,
                        window_id: Some(window_id),
                        runtime: Some(runtime.as_str().to_string()),
                        submit_attempts: 0,
                        verified: false,
                        error: Some("PM delivery could not acquire current authority".to_string()),
                    },
                )]
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn pm_message_refusal_events(
        &self,
        project_root: &Path,
        principal_session_id: &str,
        client_id: &str,
        operation_id: &str,
        window_id: &str,
        error_code: &str,
        message: &str,
    ) -> Vec<OutboundEvent> {
        let context = pm_registry::PmDeliveryAuditContext::for_refusal(
            operation_id,
            principal_session_id,
            window_id,
        );
        let audit_result = pm_registry::PmDeliveryReceipt::terminal(
            context,
            pm_registry::PmDeliveryReceiptState::Refused,
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            0,
            Some(error_code),
        )
        .and_then(|receipt| {
            pm_registry::append_pm_delivery_terminal_receipt_wait(
                &pm_registry::pm_delivery_receipts_path_for_repo_path(project_root),
                &receipt,
                Duration::ZERO,
            )
        });
        if let Err(error) = &audit_result {
            tracing::error!(%error, "PM delivery refusal receipt could not be persisted");
        }
        vec![OutboundEvent::reply(
            client_id.to_string(),
            BackendEvent::PmMessageSendResult {
                operation_id: operation_id.to_string(),
                ok: false,
                // The target has not passed the project/window gate. Echoing
                // it through the scoped socket would either disclose a
                // foreign id or make the outbound filter swallow the refusal.
                window_id: None,
                runtime: None,
                submit_attempts: 0,
                verified: false,
                error: Some(if audit_result.is_ok() {
                    message.to_string()
                } else {
                    "PM delivery was refused and its audit receipt could not be persisted"
                        .to_string()
                }),
            },
        )]
    }

    fn resolve_pm_delivery_target(
        &self,
        project_root: &Path,
        window_id: &str,
    ) -> Option<super::ActiveAgentSession> {
        let address = self.window_lookup.get(window_id)?;
        let tab = self.tab(&address.tab_id)?;
        let canonical_tab_root = dunce::canonicalize(&tab.project_root)
            .map(|path| gwt_core::paths::normalize_windows_child_process_path(&path))
            .ok()?;
        let canonical_delivery_root = dunce::canonicalize(project_root)
            .map(|path| gwt_core::paths::normalize_windows_child_process_path(&path))
            .ok()?;
        if canonical_tab_root != canonical_delivery_root {
            return None;
        }
        let active = self.active_agent_sessions.get(window_id)?.clone();
        let window = tab.workspace.window(&address.raw_id)?;
        if window.session_id.as_deref() != Some(active.session_id.as_str())
            || !self.runtimes.contains_key(window_id)
            || matches!(
                self.window_status(window_id),
                Some(WindowProcessStatus::Stopped | WindowProcessStatus::Error)
            )
        {
            return None;
        }
        Some(active)
    }

    fn start_pm_delivery(&mut self, delivery: PendingPmDelivery) -> Result<(), String> {
        if self
            .pending_pm_deliveries
            .values()
            .any(|pending| pending.window_id == delivery.window_id)
        {
            if let Err(error) = self.append_pm_delivery_terminal_receipt(
                &delivery,
                pm_registry::PmDeliveryReceiptState::Refused,
                Some("target_delivery_in_progress"),
            ) {
                tracing::error!(%error, "PM busy-target refusal receipt failed");
            }
            return Err("target pane already has a pending PM delivery".to_string());
        }
        let receipt_path =
            pm_registry::pm_delivery_receipts_path_for_repo_path(&delivery.project_root);
        let prepared = pm_registry::PmDeliveryReceipt::prepared(
            delivery.audit_context.clone(),
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        );
        let initial_write = pm_registry::with_pm_delivery_prepared_receipt_wait(
            &receipt_path,
            &prepared,
            Duration::ZERO,
            || {
                self.write_pm_delivery_input(&delivery, delivery.text.as_bytes())
                    .map_err(std::io::Error::other)
            },
        );
        if let Err(error) = initial_write {
            let audit_result = self.append_pm_delivery_terminal_receipt(
                &delivery,
                pm_registry::PmDeliveryReceiptState::Refused,
                Some("initial_delivery_not_committed"),
            );
            if let Err(audit_error) = audit_result {
                tracing::error!(%audit_error, "PM initial-delivery refusal receipt failed");
            }
            return Err(error.to_string());
        }
        let operation_id = delivery.operation_id.clone();
        let delay = delivery.runtime.render_delay();
        self.pending_pm_deliveries
            .insert(operation_id.clone(), delivery);
        self.schedule_pm_delivery_advance(operation_id, delay);
        Ok(())
    }

    fn append_pm_delivery_terminal_receipt(
        &self,
        delivery: &PendingPmDelivery,
        state: pm_registry::PmDeliveryReceiptState,
        error_code: Option<&str>,
    ) -> Result<(), String> {
        let receipt = pm_registry::PmDeliveryReceipt::terminal(
            delivery.audit_context.clone(),
            state,
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            u32::from(delivery.submit_attempts),
            error_code,
        )
        .map_err(|error| error.to_string())?;
        let path = pm_registry::pm_delivery_receipts_path_for_repo_path(&delivery.project_root);
        pm_registry::append_pm_delivery_terminal_receipt_wait(&path, &receipt, Duration::ZERO)
            .map_err(|error| error.to_string())
    }

    fn schedule_pm_delivery_advance(&self, operation_id: String, delay: Duration) {
        let proxy = self.proxy.clone();
        self.blocking_tasks.spawn(move || {
            std::thread::sleep(delay);
            proxy.send(UserEvent::PmDeliveryAdvance { operation_id });
        });
    }

    fn pending_pm_delivery_authority_is_current(&self, delivery: &PendingPmDelivery) -> bool {
        let grant_current = match &delivery.source {
            PmDeliverySource::Message { grant, .. } => self
                .agent_capability_issuer
                .as_ref()
                .is_some_and(|issuer| issuer.grant_is_current(grant)),
            PmDeliverySource::SignalWake { .. } | PmDeliverySource::PeriodicWake { .. } => true,
        };
        grant_current
            && self
                .live_pm_window_id(&delivery.registration.session_id)
                .is_some()
            && self.pending_pm_delivery_target_is_current(delivery)
    }

    fn pending_pm_delivery_target_is_current(&self, delivery: &PendingPmDelivery) -> bool {
        self.resolve_pm_delivery_target(&delivery.project_root, &delivery.window_id)
            .is_some_and(|target| {
                target.session_id == delivery.target_session_id
                    && PmSubmitRuntime::from_agent_id(&target.agent_id) == delivery.runtime
            })
    }

    fn write_pm_delivery_input(
        &self,
        delivery: &PendingPmDelivery,
        bytes: &[u8],
    ) -> Result<(), String> {
        if !self.pending_pm_delivery_authority_is_current(delivery) {
            return Err("PM delivery authority changed".to_string());
        }
        let pane = self
            .runtimes
            .get(&delivery.window_id)
            .map(|runtime| runtime.pane.clone())
            .ok_or_else(|| "PM delivery target runtime disappeared".to_string())?;
        let issuer_and_grant = match &delivery.source {
            PmDeliverySource::Message { grant, .. } => self
                .agent_capability_issuer
                .clone()
                .map(|issuer| (issuer, grant.clone())),
            PmDeliverySource::SignalWake { .. } | PmDeliverySource::PeriodicWake { .. } => None,
        };
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&delivery.project_root);
        match pm_registry::with_exact_pm_registration_lease_wait(
            &prefs_path,
            &delivery.registration,
            Duration::ZERO,
            |_| {
                if issuer_and_grant
                    .as_ref()
                    .is_some_and(|(issuer, grant)| !issuer.grant_is_current(grant))
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "agent capability changed",
                    ));
                }
                let pane = pane
                    .lock()
                    .map_err(|_| std::io::Error::other("target pane lock poisoned"))?;
                pane.write_input(bytes).map_err(std::io::Error::other)
            },
        ) {
            Ok(Some(())) => Ok(()),
            Ok(None) => Err("PM registration changed".to_string()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub(crate) fn handle_pm_delivery_advance(
        &mut self,
        operation_id: String,
    ) -> Vec<OutboundEvent> {
        let Some(mut delivery) = self.pending_pm_deliveries.remove(&operation_id) else {
            return Vec::new();
        };
        let current = match delivery.phase {
            PmDeliveryPhase::AwaitingSubmit => {
                self.pending_pm_delivery_authority_is_current(&delivery)
            }
            PmDeliveryPhase::AwaitingObservation | PmDeliveryPhase::RetryWaiting => {
                self.pending_pm_delivery_target_is_current(&delivery)
            }
        };
        if !current {
            return self.finish_pm_delivery_failure(
                delivery,
                "PM delivery authority changed before submit".to_string(),
            );
        }

        match delivery.phase {
            PmDeliveryPhase::AwaitingSubmit => {
                if let Err(error) = self.write_pm_delivery_input(&delivery, b"\r") {
                    return self.finish_pm_delivery_failure(delivery, error);
                }
                delivery.submit_attempts = delivery.submit_attempts.saturating_add(1);
                delivery.phase = PmDeliveryPhase::AwaitingObservation;
                delivery.observation_polls = 0;
                self.pending_pm_deliveries
                    .insert(operation_id.clone(), delivery);
                self.schedule_pm_delivery_advance(operation_id, PM_SUBMIT_OBSERVATION_DELAY);
                Vec::new()
            }
            PmDeliveryPhase::AwaitingObservation => {
                let observation = self.observe_pm_delivery(&delivery);
                delivery.exact_turn_started |= observation.exact_turn_started;
                if delivery.exact_turn_started && !observation.marker_in_composer {
                    return self.finish_pm_delivery_verified(delivery);
                }
                delivery.observation_polls = delivery.observation_polls.saturating_add(1);
                if delivery.observation_polls < PM_SUBMIT_OBSERVATION_POLLS {
                    self.pending_pm_deliveries
                        .insert(operation_id.clone(), delivery);
                    self.schedule_pm_delivery_advance(operation_id, PM_SUBMIT_OBSERVATION_DELAY);
                    return Vec::new();
                }
                if !delivery.exact_turn_started && delivery.submit_attempts < PM_SUBMIT_MAX_ATTEMPTS
                {
                    delivery.phase = PmDeliveryPhase::AwaitingSubmit;
                    delivery.observation_polls = 0;
                    let delay = delivery.runtime.render_delay();
                    self.pending_pm_deliveries
                        .insert(operation_id.clone(), delivery);
                    self.schedule_pm_delivery_advance(operation_id, delay);
                    return Vec::new();
                }
                self.finish_pm_delivery_failure(
                    delivery,
                    "PM submit did not produce an exact turn-start receipt".to_string(),
                )
            }
            PmDeliveryPhase::RetryWaiting => {
                self.pending_pm_deliveries.insert(operation_id, delivery);
                Vec::new()
            }
        }
    }

    fn observe_pm_delivery(&self, delivery: &PendingPmDelivery) -> PmSubmitObservation {
        let session_path = self
            .sessions_dir
            .join(format!("{}.toml", delivery.target_session_id));
        let exact_turn_started = gwt_agent::Session::load(&session_path).is_ok_and(|session| {
            session.last_hook_event.as_deref() == Some("UserPromptSubmit")
                && session
                    .last_hook_event_at
                    .is_some_and(|at| at > delivery.started_at)
        });
        let marker_in_composer = self
            .runtimes
            .get(&delivery.window_id)
            .and_then(|runtime| runtime.pane.lock().ok())
            .is_none_or(|pane| {
                let screen = pane.screen();
                let (row, _) = screen.cursor_position();
                screen
                    .contents()
                    .split('\n')
                    .nth(usize::from(row))
                    .is_some_and(|line| line.contains(&delivery.marker))
            });
        PmSubmitObservation {
            exact_turn_started,
            marker_in_composer,
        }
    }

    fn finish_pm_delivery_verified(&mut self, delivery: PendingPmDelivery) -> Vec<OutboundEvent> {
        let audit_result = self.append_pm_delivery_terminal_receipt(
            &delivery,
            pm_registry::PmDeliveryReceiptState::Verified,
            None,
        );
        match &delivery.source {
            PmDeliverySource::SignalWake { signals, now } => {
                self.pm_wake_seen
                    .insert(delivery.project_root.clone(), signals.clone());
                self.commit_verified_pm_wake(&delivery.project_root, now);
            }
            PmDeliverySource::PeriodicWake { now } => {
                self.commit_verified_pm_wake(&delivery.project_root, now);
            }
            PmDeliverySource::Message { .. } => {}
        }
        match audit_result {
            Ok(()) => delivery
                .result_event(true, true, None)
                .into_iter()
                .collect(),
            Err(error) => {
                tracing::error!(%error, "verified PM delivery terminal receipt failed");
                delivery
                    .result_event(
                        false,
                        true,
                        Some(
                            "PM turn started, but its audit receipt could not be persisted"
                                .to_string(),
                        ),
                    )
                    .into_iter()
                    .collect()
            }
        }
    }

    fn commit_verified_pm_wake(&mut self, project_root: &Path, now: &str) {
        let loop_path = pm_registry::pm_loop_state_path_for_repo_path(project_root);
        let mut state = pm_registry::load_pm_loop_state(&loop_path).unwrap_or_default();
        state.consecutive_continuations = 0;
        state.last_wake_at = Some(now.to_string());
        if let Err(error) = pm_registry::save_pm_loop_state(&loop_path, &state) {
            tracing::warn!(%error, "verified PM wake could not persist its loop clock");
            return;
        }
        self.pm_wake_reservations.remove(project_root);
        tracing::info!("verified PM wake started a runtime turn");
    }

    fn finish_pm_delivery_failure(
        &mut self,
        mut delivery: PendingPmDelivery,
        error: String,
    ) -> Vec<OutboundEvent> {
        tracing::warn!(
            operation_id = %delivery.operation_id,
            window_id = %delivery.window_id,
            submit_attempts = delivery.submit_attempts,
            "PM delivery remains unverified and retryable"
        );
        let (state, error_code) = if delivery.submit_attempts == 0 {
            (
                pm_registry::PmDeliveryReceiptState::Refused,
                "authority_changed_before_submit",
            )
        } else {
            (
                pm_registry::PmDeliveryReceiptState::RetryableFailed,
                "turn_start_not_observed",
            )
        };
        let audit_failed = self
            .append_pm_delivery_terminal_receipt(&delivery, state, Some(error_code))
            .inspect_err(|audit_error| {
                tracing::error!(%audit_error, "PM delivery failure receipt could not be persisted");
            })
            .is_err();
        if delivery.source.is_wake() {
            delivery.phase = PmDeliveryPhase::RetryWaiting;
            self.pending_pm_deliveries
                .insert(delivery.operation_id.clone(), delivery);
            Vec::new()
        } else {
            delivery
                .result_event(
                    false,
                    false,
                    Some(if audit_failed {
                        "PM delivery failed and its audit receipt could not be persisted"
                            .to_string()
                    } else {
                        error
                    }),
                )
                .into_iter()
                .collect()
        }
    }

    /// Execute the wake: inject the prompt into the registered PM's pane. A
    /// write failure is logged and dropped — the retained fingerprint was
    /// already consumed, but the next genuinely new event will retry, and the
    /// crash/resume paths own a dead pane.
    pub(crate) fn pm_wake_events(
        &mut self,
        project_root: &Path,
        inbox: &[gwt::IssueMonitorInboxItem],
    ) -> Vec<OutboundEvent> {
        if self.resume_pending_pm_wake(project_root) {
            return Vec::new();
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let Some(decision) = self.pm_wake_decision_at(project_root, inbox, &now) else {
            return Vec::new();
        };
        self.begin_pm_wake_delivery(decision);
        Vec::new()
    }

    /// Authoritative liveness for a stored PM registration (FR-001): the
    /// registered session must have a live pane right now.
    pub(crate) fn pm_registration_is_live(&self, registration: &PmRegistration) -> bool {
        self.live_pm_window_id(&registration.session_id).is_some()
    }

    /// Window id of the live pane bound to `session_id`, if any: the session
    /// is in the active registry, its window is still on the canvas, and the
    /// composed window status is not terminal.
    pub(crate) fn live_pm_window_id(&self, session_id: &str) -> Option<String> {
        self.active_agent_sessions
            .iter()
            .find_map(|(window_id, session)| {
                if session.session_id != session_id || !self.window_lookup.contains_key(window_id) {
                    return None;
                }
                match self.window_status(window_id) {
                    Some(WindowProcessStatus::Stopped) | Some(WindowProcessStatus::Error) => None,
                    _ => Some(window_id.clone()),
                }
            })
    }

    /// Resolve every fallible PM-registration input before a Work transition
    /// is staged. The actual singleton CAS remains a separate commit so the
    /// Workspace transaction can publish Resume only after both resources
    /// agree on the launch.
    pub(crate) fn prepare_pm_registration_after_launch(
        &self,
        project_root: &Path,
        session_id: &str,
        agent_id: &str,
        worktree_path: &Path,
    ) -> Result<PreparedPmRegistration, String> {
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        let prefs = pm_registry::load_pm_registration_locked(&prefs_path)
            .map_err(|error| format!("PM registration preflight failed: {error}"))?;
        let worktree_path_text = worktree_path.to_string_lossy().into_owned();
        let exact_candidate = prefs.as_ref().is_some_and(|existing| {
            existing.session_id == session_id
                && existing.agent_id == agent_id
                && existing.worktree_path == worktree_path_text
        });
        if let Some(existing) = prefs
            .as_ref()
            .filter(|existing| !exact_candidate && self.pm_registration_is_live(existing))
        {
            tracing::warn!(
                existing_session = %existing.session_id,
                new_session = %session_id,
                "PM launch completed while another live PM is registered; keeping existing"
            );
            return Err("PM registration refused because another live PM owns the project".into());
        }
        let candidate = match prefs {
            Some(existing)
                if existing.session_id == session_id
                    && existing.agent_id == agent_id
                    && existing.worktree_path == worktree_path_text =>
            {
                existing
            }
            _ => PmRegistration {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
                worktree_path: worktree_path_text,
                created_at: Some(
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                ),
                consecutive_crashes: 0,
                next_not_before: None,
            },
        };
        Ok(PreparedPmRegistration {
            project_root: project_root.to_path_buf(),
            work_event_root: worktree_path.to_path_buf(),
            prefs_path,
            candidate,
            commit_mode: PmRegistrationCommitMode::ReplaceStaleOrEmpty,
            operation_id: format!("pm-launch-registration-{session_id}"),
        })
    }

    /// Prepare succession only while the durable PM registration names the
    /// exact source Session (or already names the exact successor after a
    /// response-loss retry). The full predecessor snapshot becomes the CAS
    /// precondition used by the external commit.
    pub(crate) fn prepare_pm_succession_after_launch(
        &self,
        project_root: &Path,
        source_session_id: &str,
        successor_session_id: &str,
        agent_id: &str,
        worktree_path: &Path,
    ) -> Result<Option<PreparedPmRegistration>, String> {
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        let Some(existing) = pm_registry::load_pm_registration_locked(&prefs_path)
            .map_err(|error| format!("PM succession preflight failed: {error}"))?
        else {
            return Ok(None);
        };
        let worktree_path_text = worktree_path.to_string_lossy().into_owned();
        let candidate = if existing.session_id == successor_session_id
            && existing.agent_id == agent_id
            && existing.worktree_path == worktree_path_text
        {
            existing.clone()
        } else if existing.session_id == source_session_id {
            PmRegistration {
                session_id: successor_session_id.to_string(),
                agent_id: agent_id.to_string(),
                worktree_path: worktree_path_text,
                created_at: Some(
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                ),
                consecutive_crashes: 0,
                next_not_before: None,
            }
        } else {
            return Ok(None);
        };
        Ok(Some(PreparedPmRegistration {
            project_root: project_root.to_path_buf(),
            work_event_root: worktree_path.to_path_buf(),
            prefs_path,
            candidate,
            commit_mode: PmRegistrationCommitMode::ReplaceExact(existing),
            operation_id: format!("pm-launch-registration-{successor_session_id}"),
        }))
    }

    /// The external logical commit paired with a staged Workspace Resume.
    /// It re-evaluates the actual registration under the PM lock so a PM that
    /// appeared after preflight can never be replaced.
    pub(crate) fn commit_prepared_pm_registration(
        &mut self,
        prepared: &PreparedPmRegistration,
    ) -> Result<(), String> {
        invoke_pm_registration_commit_hook()?;
        let candidate = prepared.candidate.clone();
        let prefs = match &prepared.commit_mode {
            PmRegistrationCommitMode::ReplaceStaleOrEmpty => {
                let (prefs, outcome) = pm_registry::try_register_pm(
                    &prepared.prefs_path,
                    candidate.clone(),
                    |existing| self.pm_registration_is_live(existing),
                )
                .map_err(|error| format!("PM registration commit failed: {error}"))?;
                if let pm_registry::PmRegisterOutcome::RejectedLive { existing } = outcome {
                    tracing::warn!(
                        existing_session = %existing.session_id,
                        new_session = %candidate.session_id,
                        "PM launch completed while another live PM is registered; keeping existing"
                    );
                    return Err(
                        "PM registration refused because another live PM owns the project".into(),
                    );
                }
                prefs
            }
            PmRegistrationCommitMode::ReplaceExact(expected) => {
                let (prefs, replaced) = pm_registry::compare_and_swap_pm_registration(
                    &prepared.prefs_path,
                    expected,
                    candidate.clone(),
                )
                .map_err(|error| format!("PM succession commit failed: {error}"))?;
                if !replaced {
                    return Err(
                        "PM registration changed before succession could commit".to_string()
                    );
                }
                prefs
            }
        };
        if prefs.registration.as_ref() != Some(&candidate) {
            return Err(
                "PM registration commit readback did not match the launched session".into(),
            );
        }
        Ok(())
    }

    /// Classify an ambiguous registration response from a locked durable
    /// readback. Volatile state is published only after the Workspace owner
    /// resolves the paired transaction.
    pub(crate) fn prepared_pm_registration_matches(
        &self,
        prepared: &PreparedPmRegistration,
    ) -> Result<bool, String> {
        let registration = pm_registry::load_pm_registration_locked(&prepared.prefs_path)
            .map_err(|error| format!("PM registration readback failed: {error}"))?;
        Ok(registration.as_ref() == Some(&prepared.candidate))
    }

    /// Publish the volatile PM marker only after the paired Workspace commit
    /// has become visible. The durable registration remains the authority.
    pub(crate) fn sync_prepared_pm_registration_cache(
        &mut self,
        prepared: &PreparedPmRegistration,
    ) {
        self.sync_pm_session_cache(&prepared.project_root, Some(&prepared.candidate));
    }

    /// Keep the per-broadcast PM marker in step with the durable record.
    fn sync_pm_session_cache(
        &mut self,
        project_root: &Path,
        registration: Option<&PmRegistration>,
    ) {
        match registration {
            Some(registration) => {
                self.pm_sessions
                    .insert(project_root.to_path_buf(), registration.session_id.clone());
            }
            None => {
                self.pm_sessions.remove(project_root);
            }
        }
    }

    /// FR-013: an explicit close of the PM pane clears the registration so
    /// nothing auto-restarts it. Settings (auto_start) survive. A clean PM
    /// worktree is reaped with the registration (T-016); local work keeps it
    /// for reuse by the next PM.
    ///
    /// Returns whether this close actually deregistered a PM, so the caller can
    /// refresh the settings panel only for the close that changed PM state.
    pub(super) fn deregister_pm_for_closed_window(
        &mut self,
        project_root: &Path,
        session_id: &str,
    ) -> bool {
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        match pm_registry::deregister_pm(&prefs_path, session_id) {
            Ok((_, true)) => {
                tracing::info!(%session_id, "PM pane closed; registration cleared");
                self.sync_pm_session_cache(project_root, None);
                Self::cleanup_pm_worktree(project_root);
                true
            }
            Ok((_, false)) => false,
            Err(error) => {
                tracing::warn!(%error, "failed to deregister PM on window close");
                false
            }
        }
    }

    /// T-016: remove the canonical PM worktree when it holds no local work.
    /// Only the canonical `<gwt_project_dir>/pm/worktree` location is ever
    /// touched — a corrupted registration cannot direct the reaper at an
    /// arbitrary path. Fail-closed: any uncertainty keeps the worktree.
    fn cleanup_pm_worktree(project_root: &Path) {
        let worktree = pm_registry::pm_worktree_path_for_repo_path(project_root);
        if !worktree.exists() {
            return;
        }
        let manager = gwt_git::WorktreeManager::new(Self::pm_git_root(project_root));
        match manager.ephemeral_worktree_has_local_work(&worktree) {
            Ok(false) => {
                if let Err(error) = manager.remove_force_twice(&worktree) {
                    tracing::warn!(%error, "failed to remove the clean PM worktree");
                }
            }
            Ok(true) => {
                tracing::info!(
                    worktree = %worktree.display(),
                    "PM worktree has local work; keeping it for reuse"
                );
            }
            Err(error) => {
                tracing::warn!(%error, "PM worktree local-work check failed; keeping it");
            }
        }
    }

    /// FR-003: an unexpected exit of the registered PM records one crash on
    /// the backoff ladder and, when the ladder allows, respawns immediately
    /// by re-running the ensure gate (which resumes the same conversation).
    pub(super) fn handle_pm_crash(
        &mut self,
        tab_id: &str,
        project_root: &Path,
        session_id: &str,
    ) -> Vec<OutboundEvent> {
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(project_root);
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let respawn_now = match pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
            let registration = prefs.registration.as_mut()?;
            if registration.session_id != session_id {
                return None;
            }
            Some(pm_registry::apply_pm_crash_backoff(registration, &now))
        }) {
            Ok((_, Some(respawn_now))) => respawn_now,
            Ok((_, None)) => return Vec::new(),
            Err(error) => {
                tracing::warn!(%error, "failed to record PM crash backoff");
                return Vec::new();
            }
        };
        if !respawn_now {
            return Vec::new();
        }
        self.ensure_pm_agent_for_tab(tab_id, PmEnsureTrigger::Explicit)
    }

    fn pm_window_ids(&self, tab_id: &str) -> HashSet<String> {
        self.tab(tab_id)
            .map(|tab| {
                tab.workspace
                    .persisted()
                    .windows
                    .iter()
                    .map(|window| window.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Track windows added by a PM spawn so launch completion can write the
    /// registration (keyed by combined window id, mapped to project root).
    fn mark_new_pm_windows(&mut self, tab_id: &str, before: &HashSet<String>, project_root: &Path) {
        let new_ids: Vec<String> = self
            .tab(tab_id)
            .map(|tab| {
                tab.workspace
                    .persisted()
                    .windows
                    .iter()
                    .filter(|window| !before.contains(&window.id))
                    .map(|window| crate::runtime_support::combined_window_id(tab_id, &window.id))
                    .collect()
            })
            .unwrap_or_default();
        for combined in new_ids {
            self.pending_pm_launches
                .insert(combined, project_root.to_path_buf());
        }
    }

    fn spawn_pm_agent(&mut self, tab_id: &str, project_root: &Path) -> Vec<OutboundEvent> {
        let profile = pm_registry::pm_prefs_path_for_repo_path(project_root);
        let profile = pm_registry::load_pm_prefs(&profile)
            .map(|prefs| prefs.settings.launch_profile_or_default())
            .unwrap_or_else(|_| pm_registry::PmLaunchProfile::default_profile());
        let worktree = match Self::ensure_pm_worktree(project_root) {
            Ok(path) => path,
            Err(error) => {
                tracing::warn!(
                    project_root = %project_root.display(),
                    error,
                    "failed to prepare the PM worktree; PM not started"
                );
                return Vec::new();
            }
        };
        // T-052: the `$gwt-pm` bootstrap prompt resolves against the guidance
        // skill that managed-asset materialization writes into this worktree.
        // Writing it here instead would be futile — the launch's own asset
        // refresh prunes unbundled `gwt-*` skills right after.
        let config = Self::pm_launch_config(&worktree, &profile);
        let before = self.pm_window_ids(tab_id);
        match self.spawn_agent_window_at_geometry(tab_id, config, PM_WINDOW_GEOMETRY, None, None) {
            Ok(events) => {
                self.mark_new_pm_windows(tab_id, &before, project_root);
                events
            }
            Err(error) => {
                tracing::warn!(error, "PM silent spawn failed");
                Vec::new()
            }
        }
    }

    /// SPEC-3431 FR-026: the launch config for a fresh PM spawn.
    ///
    /// Pure so the resolved agent/model can be asserted without spawning.
    /// `suppress_execution_control` is set because the PM is a conversational
    /// role, not an execution-controlled implementation session.
    ///
    /// Permissions are always skipped (FR-012, user ruling 2026-08-06). The PM
    /// subscribes, reconciles, registers Issues, and instructs launches with no
    /// user present, so a permission prompt in that loop is a deadlock nobody
    /// is watching. Same reasoning as the Issue Monitor's
    /// `force_skip_permissions_for_autonomous`, and likewise not a per-project
    /// choice — a PM that can be configured into a hang will eventually hang.
    pub(crate) fn pm_launch_config(
        worktree: &Path,
        profile: &pm_registry::PmLaunchProfile,
    ) -> gwt_agent::LaunchConfig {
        let agent_id = gwt_agent::resolve_agent_id(&profile.agent_id)
            .unwrap_or(gwt_agent::AgentId::ClaudeCode);
        let mut builder = gwt_agent::AgentLaunchBuilder::new(agent_id)
            .working_dir(worktree.to_path_buf())
            .skip_permissions(true)
            .extra_arg(PM_BOOTSTRAP_PROMPT);
        if let Some(model) = profile.model.as_deref().filter(|value| !value.is_empty()) {
            builder = builder.model(model);
        }
        if let Some(reasoning) = profile
            .reasoning
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            builder = builder.reasoning_level(reasoning);
        }
        if let Some(version) = profile.version.as_deref().filter(|value| !value.is_empty()) {
            builder = builder.version(version);
        }
        let mut config = builder.build();
        config.suppress_execution_control = true;
        config
    }

    /// Dedicated detached worktree for the PM session (research R-10). Its
    /// lifecycle is bound to the PM registration; T-016 adds GC.
    fn ensure_pm_worktree(project_root: &Path) -> Result<PathBuf, String> {
        let path = pm_registry::pm_worktree_path_for_repo_path(project_root);
        if path.join(".git").exists() {
            return Ok(path);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let manager = gwt_git::WorktreeManager::new(Self::pm_git_root(project_root));
        manager
            .create_detached("HEAD", &path)
            .map_err(|error| error.to_string())?;
        Ok(path)
    }

    /// Issue #3497: the opened project root is not always a repository — the
    /// bare layout (`parent/` holding `parent/<name>.git` plus worktrees) is
    /// exactly what the launch paths already resolve through
    /// `main_worktree_root`. Every PM `WorktreeManager` goes through the same
    /// resolution, or `git worktree` dies with "not a git repository" and the
    /// PM silently never comes up.
    fn pm_git_root(project_root: &Path) -> PathBuf {
        gwt_git::worktree::main_worktree_root(project_root)
            .unwrap_or_else(|_| project_root.to_path_buf())
    }
}

/// Test-only gate: the PM ensure is opt-in per test thread. Without it every
/// pre-existing startup/restore test that drives bootstrap or project-open
/// would spawn a PM pane — and its async launch thread — polluting session
/// and window counts across the suite. Production builds compile this out.
#[cfg(test)]
pub(crate) mod test_gate {
    use std::cell::Cell;

    thread_local! {
        pub(crate) static PM_ENSURE_ENABLED: Cell<bool> = const { Cell::new(false) };
    }

    /// RAII enable for PM ensure in a test; resets on drop.
    pub(crate) struct PmEnsureTestGuard;

    impl PmEnsureTestGuard {
        pub(crate) fn enable() -> Self {
            PM_ENSURE_ENABLED.with(|cell| cell.set(true));
            PmEnsureTestGuard
        }
    }

    impl Drop for PmEnsureTestGuard {
        fn drop(&mut self) {
            PM_ENSURE_ENABLED.with(|cell| cell.set(false));
        }
    }
}
