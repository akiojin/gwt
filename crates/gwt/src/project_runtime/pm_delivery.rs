//! Shared PM launch status projection for project runtime and GUI consumers.

use std::path::Path;

use crate::pm_registry::{self, PmLaunchProfile, PmRegistration};
use crate::{BackendEvent, PmAgentOption};

pub fn pm_status_from_launch_prefs(
    sessions_dir: &Path,
    prefs: &pm_registry::PmPrefs,
    running: Option<&PmRegistration>,
) -> BackendEvent {
    let configured = prefs.settings.launch_profile_or_default();
    let loop_interval_secs = prefs.settings.loop_interval_secs_clamped();
    let running_profile =
        running.map(|registration| pm_running_profile_at(sessions_dir, registration));
    let agent_options = pm_agent_options(&configured.agent_id);
    BackendEvent::PmStatus {
        available: true,
        auto_start: prefs.settings.auto_start,
        paused: prefs.settings.paused,
        loop_interval_secs,
        loop_interval_secs_decimal: loop_interval_secs.to_string(),
        agent_options,
        configured_agent_id: configured.agent_id,
        configured_model: configured.model,
        configured_reasoning: configured.reasoning,
        running_agent_id: running_profile
            .as_ref()
            .map(|profile| profile.agent_id.clone()),
        running_model: running_profile
            .as_ref()
            .and_then(|profile| profile.model.clone()),
        running_reasoning: running_profile
            .as_ref()
            .and_then(|profile| profile.reasoning.clone()),
        is_running: running_profile.is_some(),
        // #4486 AC-7: a live PM cannot be blocked, so the panel never has
        // to reconcile "running" with a stale block.
        start_block: running_profile
            .is_none()
            .then(|| prefs.start_block.clone())
            .flatten(),
    }
}

/// Resolve the launch identity of the conversation that is running now.
/// The registration deliberately stays small; the durable Session already
/// owns agent/model/reasoning. Legacy or temporarily unreadable Session
/// records retain the registered agent and expose unknown tuning.
fn pm_running_profile_at(sessions_dir: &Path, registration: &PmRegistration) -> PmLaunchProfile {
    let session_path = sessions_dir.join(format!("{}.toml", registration.session_id));
    gwt_agent::Session::load_and_migrate(&session_path)
        .map(|session| {
            PmLaunchProfile {
                agent_id: session.agent_id.command().to_string(),
                model: session.model,
                reasoning: session.reasoning_level,
                version: session.tool_version,
            }
            .normalized()
        })
        .unwrap_or_else(|_| PmLaunchProfile {
            agent_id: registration.agent_id.clone(),
            ..PmLaunchProfile::default()
        })
}

/// Selectable PM agents: the ones that can resolve `$gwt-pm`, narrowed to
/// what is actually installed.
///
/// `configured` is always offered even when it is not on PATH, so the
/// picker can still show (and keep) the project's current choice instead of
/// silently presenting a different agent as the configured one.
pub fn pm_agent_options(configured: &str) -> Vec<PmAgentOption> {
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
