//! Resident-loop driver for the PM pane (SPEC-3431 FR-012 / FR-035).
//!
//! The PM's contract describes an unattended subscribe → reconcile loop, but a
//! contract cannot make an agent take another turn: after its bootstrap turn
//! the PM simply stopped, and nothing in gwt ever woke it again — observed
//! live as "the PM runs once and is done". This Stop gate is the driving
//! mechanism: while Issues is enabled for the project, a stopping
//! PM is turned around into the next loop cycle.
//!
//! The brakes live here, in the mechanism, not in guidance an unattended LLM
//! may not follow (same policy as the Monitor's claim/backoff):
//! - a floor between continuations, so a misbehaving cycle cannot spin;
//! - a cap on consecutive continuations without any user contact, after which
//!   the PM parks silently (a user prompt resets the budget). Waking a parked
//!   PM on daemon events is the follow-up wake path.

use std::{io, path::Path};

use super::{pm_told, HookOutput};
use crate::pm_registry::{self, PmLoopState};

// The floor between continuations comes from `PmSettings::loop_interval_secs`
// (FR-035, default 60s). Per-operation budgets are deliberately independent:
// a scheduling cadence must never become foreground waiting time (FR-156).

/// Consecutive continuations without user contact before the PM parks.
/// At the default 60s `loop_interval_secs` this is ~12 minutes of unattended
/// residency after the last conversation; the daemon wake path (T-093)
/// revives a parked PM when new monitor activity arrives.
const PM_LOOP_MAX_CONSECUTIVE: u32 = 12;

// Longer than the default 60s PM cycle, so an exhausted prompt budget does
// not cause the same expensive failed refresh on every cycle (#5391).
const PM_PROMPT_REFRESH_RETRY_SECS: i64 = 300;

/// Why this prompt must not reach its agent: the PM withdrew the message after
/// it was typed into the pane and before the agent took it up (#9152).
pub fn cancelled_delivery(worktree: &Path, input: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(input).ok()?;
    let (operation_id, _) = value
        .get("prompt")
        .and_then(serde_json::Value::as_str)
        .and_then(pm_registry::parse_protected_pm_delivery_prompt)?;
    let receipt_path = pm_registry::pm_delivery_receipts_path_for_repo_path(worktree);
    match pm_registry::messages::cancelled_pm_message(&receipt_path, &operation_id) {
        Ok(cancelled) => cancelled.map(|cancelled| {
            format!(
                "The PM cancelled this message before it was delivered: {}. Nothing to do.",
                cancelled.reason
            )
        }),
        Err(error) => {
            tracing::warn!(%error, operation_id, "PM message cancellation is unreadable");
            None
        }
    }
}

/// Observe protected input for the exact target Session. Grok's prompt hook
/// precedes user blocking hooks, so its receipt waits for an accepted-turn event.
pub fn handle_delivery_acknowledgement(worktree: &Path, input: &str) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(input) else {
        return;
    };
    let Some(target_session_id) = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV)
        .ok()
        .filter(|session_id| !session_id.trim().is_empty())
    else {
        return;
    };
    let receipt_path = pm_registry::pm_delivery_receipts_path_for_repo_path(worktree);
    let session = delivery_hook_session(&target_session_id);
    if session
        .as_ref()
        .is_some_and(|session| session.agent_id == gwt_agent::AgentId::GrokBuild)
        || (session.is_none()
            && (value.get("promptId").is_some() || value.get("sessionId").is_some()))
    {
        let identity = session
            .as_ref()
            .and_then(|session| grok_prompt_identity(session, &value));
        if let Err(error) = pm_registry::observe_grok_pm_delivery_prompt(
            &receipt_path,
            &target_session_id,
            identity.as_ref(),
            value
                .get("prompt")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default(),
        ) {
            tracing::warn!(%error, "Grok PM prompt observation was rejected");
        }
        return;
    }
    let Some((operation_id, body_sha256)) = value
        .get("prompt")
        .and_then(serde_json::Value::as_str)
        .and_then(pm_registry::parse_protected_pm_delivery_prompt)
    else {
        return;
    };
    if let Err(error) = pm_registry::finish_pm_delivery_receipt(
        &receipt_path,
        &operation_id,
        &target_session_id,
        &body_sha256,
        pm_registry::PmDeliveryReceiptStatus::Verified,
        None,
    ) {
        tracing::warn!(%error, operation_id, "PM delivery acknowledgement was rejected");
    }
}

fn delivery_hook_session(session_id: &str) -> Option<gwt_agent::Session> {
    gwt_agent::validate_session_id_path_component(session_id).ok()?;
    gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .ok()
}

fn grok_prompt_identity(
    session: &gwt_agent::Session,
    value: &serde_json::Value,
) -> Option<pm_registry::GrokPmPromptIdentity> {
    let native_session_id = value.get("sessionId")?.as_str()?.trim();
    let prompt_id = value.get("promptId")?.as_str()?.trim();
    if native_session_id.is_empty()
        || prompt_id.is_empty()
        || session.agent_session_id.as_deref() != Some(native_session_id)
    {
        return None;
    }
    Some(pm_registry::GrokPmPromptIdentity {
        native_session_id: native_session_id.into(),
        prompt_id: prompt_id.into(),
    })
}

/// A matching normal-turn Stop proves Grok accepted the prompt after its gates.
pub fn handle_grok_delivery_acceptance(worktree: &Path, event: &str, input: &str) {
    if event != "Stop" {
        return;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(input) else {
        return;
    };
    if value.get("promptId").is_none() {
        return;
    }
    let Ok(session_id) = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV) else {
        return;
    };
    let Some(session) = delivery_hook_session(&session_id)
        .filter(|session| session.agent_id == gwt_agent::AgentId::GrokBuild)
    else {
        return;
    };
    let Some(identity) = grok_prompt_identity(&session, &value) else {
        return;
    };
    if let Err(error) = pm_registry::acknowledge_grok_pm_delivery_prompt(
        &pm_registry::pm_delivery_receipts_path_for_repo_path(worktree),
        &session_id,
        &identity,
    ) {
        tracing::warn!(%error, "Grok accepted-turn acknowledgement was rejected");
    }
}

fn refresh_at_safe_boundary(worktree: &Path) -> io::Result<Option<String>> {
    if !pm_registry::is_pm_worktree(worktree) {
        return Ok(None);
    }
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let previous_freshness = worktree
        .parent()
        .and_then(Path::parent)
        .and_then(|project| {
            pm_registry::load_pm_prefs(&project.join("project-state/agents.json")).ok()
        })
        .and_then(|prefs| prefs.worktree_freshness);
    let refreshed = pm_registry::refresh_pm_worktree_at_safe_boundary(worktree);
    match refreshed {
        Ok(Some(outcome)) if !outcome.is_fresh() => {
            clear_refresh_failure_count(worktree);
            Ok(Some(format!(
                "Resident PM worktree refresh is degraded: state={:?}, stage={:?}, reason={}",
                outcome.freshness.state,
                outcome.freshness.failure_stage,
                outcome
                    .freshness
                    .failure_reason
                    .as_deref()
                    .unwrap_or("unknown")
            )))
        }
        Ok(_) => {
            clear_refresh_failure_count(worktree);
            Ok(None)
        }
        Err(error) => match degraded_refresh_context(&error) {
            Some(context) => {
                let context = format!(
                    "{context} {}",
                    previous_freshness_context(previous_freshness.as_ref())
                );
                record_degraded_refresh_at(worktree, &error, now, previous_freshness);
                tracing::warn!(%error, "resident PM worktree refresh did not run this prompt");
                Ok(Some(context))
            }
            None => {
                tracing::warn!(%error, "resident PM worktree refresh failed at a safe boundary");
                Err(error)
            }
        },
    }
}

/// Issue #4975 AC-3: a degraded refresh leaves a durable row, not just a line
/// in this prompt's text.
///
/// #4686 stopped the deadline path from failing the hook closed, which was
/// right — the turn needs its Board and runtime state. But the `errors.list`
/// row that used to accompany the exit-1 went away with it, so a refresh that
/// never runs is observable only in the prompt the PM may not re-read. The PM
/// cannot count how many consecutive attempts lost their refresh, and
/// `errors.list` — the one surface that survives the turn — says nothing.
///
/// Only the degraded paths are recorded. A refresh that ran and deliberately
/// kept a branch holding local commits is `Ok(Some(outcome))`, not an error,
/// and recording it would bury real faults under a row per tick for as long as
/// the PM has unlanded work.
/// Issue #4975 AC-3: how many consecutive attempts have lost their refresh.
/// The same sidecar holds the deadline retry time and previous observation;
/// a prompt served from it does not count as another failed attempt (#5391).
///
/// This cannot live in `pm_prefs`, which is where the natural home
/// (`PmWorktreeFreshness`) sits: the failure being counted is a `pm_prefs`
/// lock the hook could not take, so writing the count there needs the lock
/// that just failed — unwritable exactly when it matters, and one more
/// contender for a lock already under contention. It cannot live in
/// `PmLoopState` either, which every user prompt resets to default.
///
/// So it sits in the project directory as a file of its own. The constraint is
/// the `pm_prefs` lock, not the directory, and one file per project needs no
/// key: the location already scopes it. One PM owns one worktree, so a
/// read-modify-write needs no lock; the write is atomic through a rename so a
/// crash cannot leave a torn count.
fn refresh_failure_counter_path(worktree: &Path) -> Option<std::path::PathBuf> {
    worktree
        .parent()
        .and_then(Path::parent)
        .map(|project_dir| project_dir.join("pm-refresh-failures.txt"))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PromptRefreshFailure {
    consecutive_failures: u32,
    retry_after: Option<gwt_core::timestamp::UtcTimestamp>,
    previous_freshness: Option<pm_registry::PmWorktreeFreshness>,
    failure_reason: String,
}

fn load_prompt_refresh_failure(worktree: &Path) -> Option<PromptRefreshFailure> {
    let path = refresh_failure_counter_path(worktree)?;
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn previous_freshness_context(freshness: Option<&pm_registry::PmWorktreeFreshness>) -> String {
    match freshness {
        Some(previous) => format!(
            "Previous freshness observation: state={:?}, checked_at={}, head_sha={}, target_sha={}, behind={:?} (not revalidated this prompt).",
            previous.state, previous.checked_at,
            previous.head_sha.as_deref().unwrap_or("unknown"),
            previous.target_sha.as_deref().unwrap_or("unknown"), previous.behind,
        ),
        None => "Previous freshness observation: unavailable.".to_owned(),
    }
}

fn prompt_refresh_retry_context(
    worktree: &Path,
    now: gwt_core::timestamp::UtcTimestamp,
) -> Option<String> {
    let failure = load_prompt_refresh_failure(worktree)?;
    let retry_after = failure
        .retry_after
        .filter(|retry_after| now < *retry_after)?;
    Some(format!(
        "Resident PM worktree refresh retry after {retry_after}; last attempt failed: {}. \
         This prompt did not refresh the worktree; freshness is unverified. {}",
        failure.failure_reason,
        previous_freshness_context(failure.previous_freshness.as_ref()),
    ))
}

fn bump_refresh_failure_count(
    worktree: &Path,
    error: &io::Error,
    now: gwt_core::timestamp::UtcTimestamp,
    previous_freshness: Option<pm_registry::PmWorktreeFreshness>,
) -> u32 {
    let Some(path) = refresh_failure_counter_path(worktree) else {
        return 0;
    };
    let previous = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| {
            serde_json::from_str::<PromptRefreshFailure>(&raw)
                .map(|failure| failure.consecutive_failures)
                .ok()
                .or_else(|| raw.trim().parse::<u32>().ok())
        })
        .unwrap_or(0);
    let next = previous.saturating_add(1);
    let failure = PromptRefreshFailure {
        consecutive_failures: next,
        // Actual lock contention is a normal nonblocking defer. Retry it on
        // the next prompt, preserving immediate identity/error inspection
        // once the other refresh releases its lock (#4686).
        retry_after: gwt_core::operation_deadline::is_deadline_expired(error)
            .then(|| now + time::Duration::seconds(PM_PROMPT_REFRESH_RETRY_SECS)),
        previous_freshness,
        failure_reason: error.to_string(),
    };
    let saved = serde_json::to_vec(&failure)
        .map_err(io::Error::other)
        .and_then(|bytes| gwt_github::cache::write_atomic(&path, &bytes));
    if let Err(error) = saved {
        tracing::warn!(%error, "PM refresh retry state could not be saved");
    }
    next
}

/// Issue #4975 AC-3: a refresh that ran clears the streak, without writing an
/// `errors.list` row for the success — recording successes would bury the
/// failures this whole mechanism exists to surface.
pub(crate) fn clear_refresh_failure_count(worktree: &Path) {
    if let Some(path) = refresh_failure_counter_path(worktree) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
fn record_degraded_refresh(worktree: &Path, error: &io::Error) {
    record_degraded_refresh_at(
        worktree,
        error,
        gwt_core::timestamp::UtcTimestamp::now(),
        None,
    );
}

fn record_degraded_refresh_at(
    worktree: &Path,
    error: &io::Error,
    now: gwt_core::timestamp::UtcTimestamp,
    previous_freshness: Option<pm_registry::PmWorktreeFreshness>,
) {
    let form = "skipped";
    let target = gwt_core::error_ledger::ErrorTarget {
        project_root: worktree
            .parent()
            .and_then(Path::parent)
            .map(|root| root.to_string_lossy().to_string()),
        ..Default::default()
    };
    let consecutive = bump_refresh_failure_count(worktree, error, now, previous_freshness);
    // Issue #4975 AC-2: `git worktree list` measures 0.1s against a budget in
    // seconds, so a deadline that expires on it did not run out of time here —
    // something upstream already spent the budget. Recording what was left
    // when the refresh gave up is the one number that separates "this step is
    // slow" from "this step was handed an exhausted budget", and nothing
    // recorded it before.
    let mut context: std::collections::BTreeMap<String, String> = [
        ("form".to_string(), form.to_string()),
        ("consecutive_failures".to_string(), consecutive.to_string()),
    ]
    .into_iter()
    .collect();
    if let Some(expiry) = gwt_core::operation_deadline::current() {
        let now = std::time::Instant::now();
        let remaining_ms = expiry.saturating_duration_since(now).as_millis();
        context.insert("remaining_budget_ms".to_string(), remaining_ms.to_string());
    }
    let record = gwt_core::error_ledger::ErrorRecord::new(
        gwt_core::error_ledger::ErrorKind::HookFailure,
        format!("resident PM worktree refresh {form}: {error}"),
        target,
    )
    .with_context(context);
    if let Err(error) = gwt_core::error_ledger::record(record) {
        tracing::warn!(error = %error, "PM refresh error ledger append failed");
    }
}

/// Which refresh failures are reported to the turn as context instead of
/// failing the hook closed.
///
/// A deadline means "the refresh did not get to run", not "the worktree is
/// wrong", so the turn may continue without it as long as it is told:
/// - the refresh ran out of its operation budget (Issue #4686) —
///   `git worktree list` overrunning the process deadline, or the managed
///   asset lock overrunning the file-lock deadline.
///
/// The second one used to fall through and fail the hook closed: exit 1, and
/// the prompt lost its whole Board and runtime state injection with nothing
/// but an `errors.list` row to say so. Because the hook is fail-closed, the
/// loss was invisible to the very agent that needed the state.
///
/// Everything else still fails. A managed asset that cannot be written is a
/// real defect and must keep parking the turn.
fn degraded_refresh_context(error: &io::Error) -> Option<String> {
    if gwt_core::operation_deadline::is_deadline_expired(error) {
        return Some(format!(
            "Resident PM worktree refresh skipped: {error}. \
             This prompt did not refresh the worktree; freshness is unverified. \
             Board and runtime state below may be one turn stale."
        ));
    }
    None
}

/// Issue #4975 AC-A1: only read the last recorded freshness on the 200ms
/// prompt path. Refreshing Git and managed assets belongs to completed Stop
/// or the launch worker, where it cannot race an active model turn.
/// Re-arm the loop budget and stamp the conversation clock for T-093.
pub fn handle_user_prompt_submit(worktree: &Path, input: &str) -> io::Result<Option<String>> {
    let refresh_context = worktree.ancestors().find_map(|root| {
        if !pm_registry::is_pm_worktree(root) && !pm_registry::is_canonical_pm_worktree(root) {
            return None;
        }
        let project = root.parent()?.parent()?;
        if let Some(context) =
            prompt_refresh_retry_context(root, gwt_core::timestamp::UtcTimestamp::now())
        {
            return Some(context);
        }
        Some(
            match pm_registry::load_pm_prefs(&project.join("project-state/agents.json")) {
                Ok(prefs) => match prefs.worktree_freshness {
                    Some(freshness) => format!(
                        "Resident PM worktree last recorded freshness: state={:?}, checked_at={}, \
                     stage={:?}, reason={}. Refresh runs at completed Stop; \
                     this prompt does not refresh the worktree.",
                        freshness.state,
                        freshness.checked_at,
                        freshness.failure_stage,
                        freshness.failure_reason.as_deref().unwrap_or("none"),
                    ),
                    None => "Resident PM worktree last recorded freshness: state=Unknown, \
                         reason=no recorded observation. Refresh runs at completed Stop."
                        .to_string(),
                },
                Err(error) => format!(
                    "Resident PM worktree last recorded freshness: state=Unknown, \
                 reason=snapshot unavailable: {error}. Refresh runs at completed Stop."
                ),
            },
        )
    });
    handle_user_prompt_submit_at(
        worktree,
        &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
        input,
    );
    Ok(refresh_context)
}

/// Whether this prompt is a round of supervision that gwt spaces out.
fn is_one_round(input: &str, before: &PmLoopState) -> bool {
    let input = serde_json::from_str::<serde_json::Value>(input).unwrap_or_default();
    let prompt = input["prompt"].as_str().unwrap_or_default();
    if prompt.trim().is_empty() {
        // Some tools name no text. The first prompt after a wake is the wake.
        return before.is_one_round && before.last_wake_at.is_some();
    }
    // The notice of a background task goes on with what was asked.
    if prompt.trim_start().starts_with("<task-notification>")
        && crate::pm_conversation::internal_prompt(prompt)
    {
        return before.is_one_round;
    }
    // Claude Code wraps what was pasted. Words behind it are a person's.
    let text = pm_registry::split_provider_paste_envelope(prompt)
        .filter(|(_, rest)| rest.trim().is_empty())
        .map_or(prompt, |(pasted, _)| pasted);
    let is_again = |line: &str| line.starts_with(pm_registry::PM_AGAIN_WAKE_INSTRUCTION);
    let mut lines = text.trim().lines();
    lines.next().is_some_and(is_again) && lines.next().is_none()
}

fn handle_user_prompt_submit_at(worktree: &Path, now: &str, input: &str) {
    if !super::is_resident_pm_worktree(worktree) {
        return;
    }
    let Some(state_path) = pm_registry::pm_loop_state_path_for_pm_worktree(worktree) else {
        return;
    };
    let before = pm_registry::load_pm_loop_state(&state_path).unwrap_or_default();
    let is_one_round = is_one_round(input, &before);
    let _ = pm_registry::save_pm_loop_state(
        &state_path,
        &PmLoopState {
            last_user_prompt_at: Some(now.to_string()),
            is_one_round,
            ..PmLoopState::default()
        },
    );
}

/// `current_session` is the caller's Session id, resolved once by the hook
/// dispatcher. It is injected rather than read here so this gate stays a pure
/// function of its inputs — the process-global environment is shared by every
/// test in the binary, and reading it from inside made two tests race each
/// other's `GWT_SESSION_ID` under CI parallelism.
pub fn handle_with_input(
    worktree: &Path,
    input: &str,
    current_session: Option<&str>,
) -> HookOutput {
    handle_at(
        worktree,
        &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
        super::envelope::stop_hook_active_from(input),
        current_session,
    )
}

fn handle_at(
    worktree: &Path,
    now: &str,
    stop_hook_active: bool,
    current_session: Option<&str>,
) -> HookOutput {
    if !super::is_resident_pm_worktree(worktree) {
        return HookOutput::Silent;
    }
    let Some(state_path) = pm_registry::pm_loop_state_path_for_pm_worktree(worktree) else {
        return HookOutput::Silent;
    };
    // The loop only runs while the Monitor is on: with it off there is nothing
    // for the PM to reconcile against, and the user has explicitly parked
    // autonomous work.
    let Some(project_state) = state_path.parent() else {
        return HookOutput::Silent;
    };
    let prefs_path = project_state.join("issue-monitor.json");
    let monitor_prefs = crate::load_scheduler_prefs(&prefs_path).ok();
    let monitor_enabled = monitor_prefs
        .as_ref()
        .map(|prefs| prefs.enabled)
        .unwrap_or(false);
    // FR-110 (T-204): a cycle is only "empty" when the durable monitor state
    // holds nothing a supervisor still has to look at. While launches run,
    // escalations wait, or failures sit undigested, the park counter holds —
    // matching the Stop text's "repeated empty cycles" instead of retiring a
    // PM that plainly has supervision work.
    // SPEC #4093 FR-008 (Issue #3879): those observations only hold the park
    // while they change. A snapshot identical to the previous cycle's carries
    // no new information, so the cycle is empty even with launches running,
    // and the PM is told not to spend live GitHub reads on it.
    let (has_unconsumed_observations, snapshot_fingerprint) = monitor_prefs
        .as_ref()
        .map(|prefs| {
            let monitor =
                crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
            let status = monitor.agent_status();
            let unconsumed = !status.active_launches.is_empty()
                || !status.needs_human.is_empty()
                || !status.assignment_waits.is_empty()
                || status.inbox.iter().any(|row| row.error_message.is_some());
            (
                unconsumed,
                Some(crate::pm_quiet::snapshot_fingerprint(&status)),
            )
        })
        .unwrap_or((false, None));
    let mut state = pm_registry::load_pm_loop_state(&state_path).unwrap_or_default();
    let snapshot_unchanged =
        snapshot_fingerprint.is_some() && snapshot_fingerprint == state.last_snapshot_fingerprint;
    let has_unconsumed_observations = has_unconsumed_observations && !snapshot_unchanged;
    // A `stop_hook_active` chain the loop did not start belongs to another
    // Stop gate — riding it would stack this loop's directive on top of that
    // gate's forced continuation. The loop's own chain carries the marker set
    // below and keeps flowing.
    if stop_hook_active && !state.pending_own_block {
        return HookOutput::Silent;
    }
    let pm_prefs_path = project_state.join("agents.json");
    // End only this activation's own chain. Pause or a newer wake owns the
    // durable state and must not be overwritten by the old Stop snapshot.
    let end_own_chain = |observed: &PmLoopState| {
        if !observed.pending_own_block {
            return;
        }
        let _ = pm_registry::with_active_pm_loop(&pm_prefs_path, || {
            let Ok(mut current) = pm_registry::load_pm_loop_state(&state_path) else {
                return;
            };
            if current.last_wake_id == observed.last_wake_id && current.pending_own_block {
                current.pending_own_block = false;
                let _ = pm_registry::save_pm_loop_state(&state_path, &current);
            }
        });
    };
    if !monitor_enabled {
        end_own_chain(&state);
        return HookOutput::Silent;
    }
    // The owner's words from Home go before another round of supervision.
    if crate::overall_pm::enabled()
        && crate::overall_pm::delivery::owner_waits_for(&crate::overall_pm::project_key(worktree))
    {
        end_own_chain(&state);
        return HookOutput::Silent;
    }
    // Issue #3607: the resident loop belongs to the *registered* PM. This gate
    // keys on the worktree's path shape alone, so a PM that `pm.stop` retired —
    // or that another PM superseded — otherwise kept forcing itself into the
    // next cycle and kept rewriting Issues state a second PM was also
    // writing. Deregistration is the durable, GUI-free way to end that, so it
    // has to be observable here.
    //
    // A caller with no ambient identity is left alone: the loop cannot be
    // attributed to anyone, and retiring a healthy PM over a missing
    // environment variable would be worse than the duplicate this prevents.
    let pm_prefs = match pm_registry::load_pm_prefs(&pm_prefs_path) {
        Ok(prefs) => prefs,
        Err(error) => {
            tracing::warn!(%error, "resident PM continuation parked: PM prefs unreadable");
            return HookOutput::Silent;
        }
    };
    // Pause only releases the autonomous Stop chain. The registered Session
    // remains available for direct user prompts, which keep this setting.
    if pm_prefs.settings.paused {
        return HookOutput::Silent;
    }
    if let Some(caller_session) = current_session
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !pm_registry::session_is_registered_pm(&pm_prefs_path, caller_session) {
            tracing::info!(
                session_id = caller_session,
                worktree = %worktree.display(),
                "resident PM loop released: this Session is no longer the registered PM"
            );
            end_own_chain(&state);
            return HookOutput::Silent;
        }
    }
    let interval_secs = pm_prefs.settings.loop_interval_secs_clamped();
    if !has_unconsumed_observations && state.consecutive_continuations >= PM_LOOP_MAX_CONSECUTIVE {
        end_own_chain(&state);
        return HookOutput::Silent;
    }
    if let Some(last) = state.last_continued_at.as_deref() {
        if let (Ok(now_t), Ok(last_t)) = (
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(now),
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(last),
        ) {
            if (now_t - last_t).whole_seconds() < i64::try_from(interval_secs).unwrap_or(i64::MAX) {
                end_own_chain(&state);
                return HookOutput::Silent;
            }
        }
    }
    // The current model turn has completed and this gate has decided to start
    // the next resident cycle. This is the only Stop-side mutation boundary;
    // quiet-time wake selection never fetches or repoints the worktree.
    let refresh_context = match refresh_at_safe_boundary(worktree) {
        Ok(context) => context,
        Err(error) => {
            tracing::warn!(%error, "resident PM continuation parked after refresh failure");
            end_own_chain(&state);
            return HookOutput::Silent;
        }
    };
    // common-pm-per-terminal FR-026: gwt wakes the PM when something changed,
    // and spaces out the rounds in between.
    if state.is_one_round || crate::overall_pm::enabled() {
        end_own_chain(&state);
        return HookOutput::Silent;
    }
    let refresh_context = refresh_context
        .map(|context| format!(" Worktree status: {context}."))
        .unwrap_or_default();
    let unchanged_clause = if snapshot_unchanged {
        " The monitor snapshot is unchanged since the previous cycle: do not spend live GitHub \
         reads on it (no `pr.list refresh:true`, no `issue.view refresh:true`); reuse the cached \
         inventory, finish the Concern and request-task duties above, and end the cycle unless \
         the stalled-item inventory or saved requests name an action."
    } else {
        ""
    };
    let first_order_clause = if monitor_prefs
        .as_ref()
        .is_some_and(|prefs| prefs.start_gate.waits_for_first_order())
    {
        format!("{} ", pm_registry::PM_FIRST_ORDER_WAKE_CLAUSE)
    } else {
        String::new()
    };
    let rules = format!(
        "Resident PM loop: run one cycle before stopping. {execution_clause} \
         If a background task is unavailable or the subscribe fails (e.g. no daemon endpoint), \
         skip it and continue the same cycle in degraded polling mode instead of treating it as a \
         failure (FR-109). Either way, use the `issue.monitor.status` snapshot: triage new issues, \
         re-evaluate order, and check the \
         running agents' `last_activity_at`. Inventory open PRs with `pr.list` and act on each \
         row's `lifecycle` and `default_action`; a row with `default_action_executable` false \
         follows its `fallback` (triage → rerun a flake → fresh-launch a regression → escalate); \
         stale (no update for `stale_after_hours`), SUPERSEDED, owner-Issue-closed, and \
         `escalation_due` rows are digest escalations — never auto-close them. \
         Triage every CI-RED, CONFLICTED, READY_TO_PROMOTE, or `escalation_due` open PR; \
         advance one or escalate with the reason. A READY_TO_PROMOTE \
         row that names `pr.ready` is advanced by running it, with no user confirmation. \
         {first_order_clause}{assignment_clause} {request_task_clause} Run `concern.list`, execute the stored measurement for every `open` and `fix_landed` \
         Concern, and submit its structured result and owner progress with `concern.measure`. \
         Build a stalled-item inventory covering `needs_human`, decision waits, ownerless PRs, \
         red or escalation-due PRs, and quiet agents; advance at least one item with a concrete \
         action or user handoff. \
         Separate an orphan from an idle agent before touching either, because the remedies are \
         opposite. An orphan is a window the Monitor no longer tracks: find it by comparing \
         `active_session_count` against `gui_status.active_count` and the rows `pane.list` \
         returns, since no other snapshot reports one — only that gap does. An orphan keeps \
         burning a provider session and can crowd the launch path, so close it with `pane.close`; \
         when a row still claims a window that is gone, release the slot with \
         `issue.monitor.stop` (it needs `reason`; `pane.close` alone leaves the row holding the \
         slot), then `issue.monitor.requeue` that Issue, because the stop counts as a failed \
         attempt against it. \
         An idle agent the Monitor still tracks is a different case and is never closed on the \
         count alone: it stopped for a reason it has already stated. Read that reason before \
         acting — its latest Board posts, then one bounded `pane.read` if they do not say — and \
         respond to what it says. It may be blocked on a ruling only you can give, waiting on a \
         serialized resource, holding a provider limit, sitting at an approval prompt, or done \
         and waiting for the next instruction. Closing it discards that state and the work has to \
         start over. Give the directive through `board.post` with a mention or `pm.message.send`; \
         close it only once you have read why it is idle and that reason makes the window \
         unusable. \
         For each unconfirmed ruling from the previous cycle, check whether the target pane resumed. \
         Submit only material changes through `pm.report.post` `submission` under the shared \
         conditional-reporting clause below. \
         Reconcile every unresolved wait in every cycle; report new or materially changed state \
         using the window title and required user action; if the window title is unavailable, \
         identify the owning Issue and say `title \
         unavailable`; do not promote a pane or window ID to the primary identity. For a decision \
         include the question, your recommendation and rationale, and a copy-paste answer \
         example in full details. An unchanged wait or non-empty inventory alone creates no new Report. \
         {steering_clause} {clause} \
         If nothing is actionable after request-task reconciliation, stop again — the loop parks on its own \
         after repeated empty cycles (a cycle whose monitor snapshot changed — new launches, \
         escalations, or undigested failures — does not count as empty; an unchanged snapshot \
         counts as empty even while launches run).",
        steering_clause = pm_registry::PM_STEERING_CLAUSE,
        execution_clause = pm_registry::PM_GWTD_EXECUTION_CLAUSE,
        request_task_clause = pm_registry::PM_REQUEST_TASK_WAKE_CLAUSE,
        assignment_clause = pm_registry::PM_ASSIGNMENT_WAKE_CLAUSE,
        clause = pm_registry::PM_CYCLE_REPORTING_CLAUSE,
    );
    let named = pm_told::holds(current_session, pm_told::RESIDENT_LOOP, &rules);
    let output = HookOutput::stop_block(if named {
        format!(
            "Resident PM loop: run one cycle before stopping, by the \"Resident PM loop\" rules \
             given in full earlier in this conversation. They still hold, all of them. If you no \
             longer see them, read `references/resident-loop.md`, `references/pr-inventory.md` \
             and `references/agent-supervision.md` of the `gwt-pm` skill before you act. \
             {first_order_clause}{execution_clause} Read a fresh `issue.monitor.status` and the \
             open PRs with `pr.list`. {assignment_clause} {request_task_clause} Run `concern.list` \
             and measure with `concern.measure`. {steering_clause} Never close an idle agent on \
             the count alone, and never auto-close a PR. \
             {clause}{unchanged_clause}{refresh_context}",
            execution_clause = pm_registry::PM_GWTD_EXECUTION_WAKE_CLAUSE,
            assignment_clause = pm_registry::PM_ASSIGNMENT_WAKE_CLAUSE,
            steering_clause = pm_registry::PM_STEERING_WAKE_CLAUSE,
            request_task_clause = pm_registry::PM_REQUEST_TASK_WAKE_CLAUSE,
            clause = pm_registry::PM_CYCLE_REPORTING_CLAUSE,
        )
    } else {
        format!("{rules}{unchanged_clause}{refresh_context}")
    });
    // Refresh can outlive a Pause toggle. Recheck under Pause's prefs lock
    // when committing the continuation, without holding that lock over Git I/O.
    match pm_registry::with_active_pm_loop(&pm_prefs_path, || {
        let current = match pm_registry::load_pm_loop_state(&state_path) {
            Ok(current) => current,
            Err(error) => {
                tracing::warn!(%error, "resident PM continuation parked: loop state unreadable");
                return HookOutput::Silent;
            }
        };
        if current.last_wake_id != state.last_wake_id {
            return HookOutput::Silent;
        }
        state = current;
        // FR-110: only truly empty cycles spend the park budget; held cycles
        // keep the count until the observations are consumed.
        if !has_unconsumed_observations {
            state.consecutive_continuations = state.consecutive_continuations.saturating_add(1);
        }
        state.last_continued_at = Some(now.to_string());
        state.pending_own_block = true;
        state.last_snapshot_fingerprint = snapshot_fingerprint;
        let _ = pm_registry::save_pm_loop_state(&state_path, &state);
        pm_told::gave(current_session, pm_told::RESIDENT_LOOP, &rules, !named);
        output
    }) {
        Ok(Some(output)) => output,
        result => {
            if let Err(error) = result {
                tracing::warn!(%error, "resident PM continuation parked: PM prefs unavailable");
            }
            HookOutput::Silent
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    /// The Session the fixture's PM is registered as. It is passed directly
    /// to `handle_at`; no process-global session environment is needed.
    const FIXTURE_PM_SESSION: &str = "pm-session-fixture";

    #[test]
    fn issue_5391_a_hundred_prompts_preserve_prior_freshness_without_repeating_a_failed_refresh() {
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter("gwt.pm.refresh=info")
            .with_test_writer()
            .finish();
        let _tracing = tracing::subscriber::set_default(subscriber);
        let (_env_lock, home, repo, worktree) = pm_fixture();
        let _home_guard = set_fixture_gwt_home(&home);
        {
            // Exercise the same deadline-aware worktree-list route as a
            // prompt and retain its measured spawn/wait stages in evidence.
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::test_support::hang_deadline(),
            );
            gwt_git::WorktreeManager::new(&repo).list().unwrap();
        }
        let project = worktree.parent().unwrap().parent().unwrap();
        let prefs_path = project.join("project-state/agents.json");
        let prefs = serde_json::from_value(serde_json::json!({
            "worktree_freshness": {
                "state": "fresh", "base_ref": "origin/develop",
                "head_sha": "previous-head", "target_sha": "previous-head",
                "behind": 0, "checked_at": "2026-10-14T00:00:00Z",
                "target_observation": "fresh"
            }
        }))
        .unwrap();
        pm_registry::save_pm_prefs(&prefs_path, &prefs).unwrap();
        let previous = std::fs::read(&prefs_path).unwrap();
        let now = std::time::Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(now);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(now);
        let retry_now = gwt_core::timestamp::UtcTimestamp::now();
        record_degraded_refresh_at(
            &worktree,
            &io::Error::new(
                io::ErrorKind::TimedOut,
                "operation deadline expired during git",
            ),
            retry_now,
            prefs.worktree_freshness.clone(),
        );
        let measured = std::time::Instant::now();
        for _ in 0..100 {
            let context = handle_user_prompt_submit(&worktree, "{}")
                .expect("a prompt only reads the failed refresh snapshot")
                .expect("the prompt must explain unverified freshness");
            assert!(context.contains("freshness is unverified"), "{context}");
            assert!(context.contains("2026-10-14T00:00:00Z"), "{context}");
            assert!(context.contains("previous-head"), "{context}");
        }
        let failures = gwt_core::error_ledger::list_since(None)
            .unwrap()
            .into_iter()
            .filter(|row| row.message.contains("resident PM worktree refresh"))
            .count();
        assert_eq!(failures, 1, "100 prompts must make only one failed attempt");
        assert_eq!(std::fs::read(&prefs_path).unwrap(), previous);
        assert!(
            prompt_refresh_retry_context(&worktree, retry_now + time::Duration::seconds(300))
                .is_none()
        );
        clear_refresh_failure_count(&worktree);
        assert!(prompt_refresh_retry_context(&worktree, retry_now).is_none());
        eprintln!("Issue #5391: 100 prompts, 1 failed attempt, prior freshness preserved; elapsed_ms={:.3}", measured.elapsed().as_secs_f64() * 1000.0);
    }

    /// Issue #4975 AC-3: each degraded refresh leaves one `errors.list` row,
    /// and the row says which of the two degraded paths it was.
    ///
    /// #4686 made the deadline path degrade instead of failing closed, which
    /// the turn needs — but the row that used to accompany the exit-1 went with
    /// it, leaving the prompt's own text as the only witness. A PM that does
    /// not re-read the prompt cannot tell one lost tick from twelve.
    #[test]
    fn issue_4975_each_degraded_refresh_records_one_row_naming_its_path() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let worktree = home.path().join("projects/hash/pm/worktree");

        record_degraded_refresh(
            &worktree,
            &io::Error::new(
                io::ErrorKind::TimedOut,
                "operation deadline expired during file lock",
            ),
        );
        record_degraded_refresh(
            &worktree,
            &io::Error::other("Git error: worktree list: process deadline expired".to_string()),
        );

        let rows = gwt_core::error_ledger::list_since(None).expect("read the ledger");
        let refresh_rows: Vec<_> = rows
            .iter()
            .filter(|row| row.message.contains("resident PM worktree refresh"))
            .collect();
        assert_eq!(
            refresh_rows.len(),
            2,
            "one row per degraded refresh: {refresh_rows:?}"
        );
        for row in &refresh_rows {
            assert_eq!(row.kind, gwt_core::error_ledger::ErrorKind::HookFailure);
            assert!(
                row.context.contains_key("form"),
                "the row must name which degraded path it was: {row:?}"
            );
            assert!(
                row.target.project_root.is_some(),
                "errors.list spans every project on the host, so the row must \
                 carry the project it belongs to: {row:?}"
            );
        }
    }

    /// Issue #4975 AC-3: the streak counts consecutive lost ticks and a refresh
    /// that ran clears it.
    ///
    /// Without the streak the PM cannot tell one lost tick from twelve, which
    /// is the difference between noise and an outage. The counter deliberately
    /// avoids `pm_prefs` (the lock whose failure it counts) and `PmLoopState`
    /// (reset by every user prompt), so this also pins that it survives
    /// neither of those paths touching it.
    #[test]
    fn issue_4975_the_failure_streak_counts_up_and_a_successful_refresh_clears_it() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = ScopedGwtHome::set(home.path());
        let worktree = home.path().join("projects/hash/pm/worktree");
        std::fs::create_dir_all(&worktree).expect("worktree dirs");
        let deadline = || {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "operation deadline expired during file lock",
            )
        };

        for expected in 1..=3u32 {
            record_degraded_refresh(&worktree, &deadline());
            let rows = gwt_core::error_ledger::list_since(None).expect("read the ledger");
            let latest = rows
                .iter()
                .rfind(|row| row.message.contains("resident PM worktree refresh"))
                .expect("a row for this failure");
            assert_eq!(
                latest
                    .context
                    .get("consecutive_failures")
                    .map(String::as_str),
                Some(expected.to_string().as_str()),
                "tick {expected} must report a streak of {expected}: {latest:?}"
            );
        }

        clear_refresh_failure_count(&worktree);
        record_degraded_refresh(&worktree, &deadline());
        let rows = gwt_core::error_ledger::list_since(None).expect("read the ledger");
        let latest = rows
            .iter()
            .rfind(|row| row.message.contains("resident PM worktree refresh"))
            .expect("a row after the reset");
        assert_eq!(
            latest
                .context
                .get("consecutive_failures")
                .map(String::as_str),
            Some("1"),
            "a refresh that ran must break the streak: {latest:?}"
        );
    }

    #[test]
    fn issue_4686_a_refresh_that_ran_out_of_budget_reports_instead_of_failing_closed() {
        // The file-lock deadline from the managed asset refresh.
        let file_lock = io::Error::new(
            io::ErrorKind::TimedOut,
            "operation deadline expired during file lock",
        );
        let context = degraded_refresh_context(&file_lock)
            .expect("a budget overrun must not fail the prompt closed");
        assert!(context.contains("skipped"), "{context}");
        assert!(
            context.contains("freshness is unverified"),
            "the turn must be told what it is missing: {context}"
        );

        // The process deadline from `git worktree list`, after two crate
        // boundaries have flattened its kind to `Other`.
        let worktree_list =
            io::Error::other("Git error: worktree list: process deadline expired".to_string());
        assert!(
            degraded_refresh_context(&worktree_list).is_some(),
            "a flattened deadline is still a deadline"
        );

        // A real failure still parks the turn. `managed_asset_failure_blocks_\
        // refresh_and_parks_stop_continuation` depends on this staying fatal.
        assert!(
            degraded_refresh_context(&io::Error::new(
                io::ErrorKind::PermissionDenied,
                "managed asset write refused"
            ))
            .is_none(),
            "only a lack of time is degradable, never a broken worktree"
        );
    }

    fn set_fixture_gwt_home(home: &tempfile::TempDir) -> ScopedGwtHome {
        let canonical_home = std::fs::canonicalize(home.path()).expect("canonical gwt home");
        ScopedGwtHome::set(&canonical_home)
    }

    fn run_git(repo: &Path, args: &[&str]) -> String {
        let output = gwt_core::process::run_git_logged(args, Some(repo)).expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed in {}: {}",
            repo.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn snapshot_worktree(root: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let mut snapshot = std::collections::BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(&directory).expect("read worktree snapshot directory") {
                let entry = entry.expect("worktree snapshot entry");
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)
                    .expect("snapshot path under worktree")
                    .to_path_buf();
                let file_type = entry.file_type().expect("worktree snapshot file type");
                if file_type.is_dir() {
                    snapshot.insert(relative, vec![b'd']);
                    pending.push(path);
                } else if file_type.is_file() {
                    let mut value = vec![b'f'];
                    value.extend(std::fs::read(&path).expect("read worktree snapshot file"));
                    snapshot.insert(relative, value);
                } else {
                    snapshot.insert(relative, vec![b'o']);
                }
            }
        }
        snapshot
    }

    fn pm_refresh_fixture() -> (
        gwt_core::test_support::EnvLockGuard,
        tempfile::TempDir,
        std::path::PathBuf,
        std::path::PathBuf,
        String,
    ) {
        let env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let origin = home.path().join("origin.git");
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo parent");
        run_git(
            home.path(),
            &["init", "--bare", origin.to_str().expect("origin")],
        );
        run_git(
            home.path(),
            &[
                "clone",
                origin.to_str().expect("origin"),
                repo.to_str().expect("repo"),
            ],
        );
        run_git(&repo, &["config", "user.email", "pm-refresh@example.com"]);
        run_git(&repo, &["config", "user.name", "PM Refresh Test"]);
        run_git(&repo, &["checkout", "-b", "develop"]);
        std::fs::write(repo.join("tracked.txt"), b"A\n").expect("write A");
        run_git(&repo, &["add", "tracked.txt"]);
        run_git(&repo, &["commit", "-m", "A"]);
        run_git(&repo, &["push", "-u", "origin", "develop"]);
        run_git(&origin, &["symbolic-ref", "HEAD", "refs/heads/develop"]);
        run_git(&repo, &["remote", "set-head", "origin", "--auto"]);

        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
        std::fs::create_dir_all(worktree.parent().expect("PM parent")).expect("PM parent");
        gwt_git::WorktreeManager::new(repo.clone())
            .create_detached("origin/develop", &worktree)
            .expect("create PM worktree");
        std::fs::write(repo.join("tracked.txt"), b"B\n").expect("write B");
        run_git(&repo, &["add", "tracked.txt"]);
        run_git(&repo, &["commit", "-m", "B"]);
        let target = run_git(&repo, &["rev-parse", "HEAD"]);
        run_git(&repo, &["push", "origin", "develop"]);

        let project_state = worktree
            .parent()
            .and_then(Path::parent)
            .expect("project dir")
            .join("project-state");
        std::fs::create_dir_all(&project_state).expect("project state");
        crate::save_scheduler_prefs(
            &project_state.join("issue-monitor.json"),
            &crate::SchedulerPrefs {
                enabled: true,
                ..crate::SchedulerPrefs::default()
            },
        )
        .expect("monitor prefs");
        (env_lock, home, repo, worktree, target)
    }

    fn pm_fixture() -> (
        gwt_core::test_support::EnvLockGuard,
        tempfile::TempDir,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        let env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let origin = home.path().join("origin.git");
        let repo = home.path().join("repo");
        run_git(
            home.path(),
            &["init", "--bare", origin.to_str().expect("origin")],
        );
        run_git(
            home.path(),
            &[
                "clone",
                origin.to_str().expect("origin"),
                repo.to_str().expect("repo"),
            ],
        );
        run_git(&repo, &["config", "user.email", "pm-loop@example.com"]);
        run_git(&repo, &["config", "user.name", "PM Loop Test"]);
        run_git(&repo, &["checkout", "-b", "develop"]);
        std::fs::write(repo.join("tracked.txt"), b"A\n").expect("write initial state");
        run_git(&repo, &["add", "tracked.txt"]);
        run_git(&repo, &["commit", "-m", "initial state"]);
        run_git(&repo, &["push", "-u", "origin", "develop"]);
        let _guard = set_fixture_gwt_home(&home);
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
        std::fs::create_dir_all(worktree.parent().expect("PM parent")).expect("PM parent");
        gwt_git::WorktreeManager::new(repo.clone())
            .create_detached("origin/develop", &worktree)
            .expect("create PM worktree");
        crate::pm_registry::refresh_pm_worktree_for_repo_path(&repo)
            .expect("seed PM identity and managed assets");
        let project_state = worktree
            .parent()
            .and_then(Path::parent)
            .expect("gwt project dir")
            .join("project-state");
        crate::pm_registry::save_pm_prefs(
            &project_state.join("agents.json"),
            &crate::pm_registry::PmPrefs {
                registration: Some(crate::pm_registry::PmRegistration {
                    session_id: FIXTURE_PM_SESSION.to_string(),
                    agent_id: "claude".to_string(),
                    worktree_path: worktree.display().to_string(),
                    created_at: Some("2026-08-08T00:00:00Z".to_string()),
                    consecutive_crashes: 0,
                    next_not_before: None,
                }),
                settings: crate::pm_registry::PmSettings::default(),
                worktree_freshness: None,
                start_block: None,
                new_conversations: Vec::new(),
                title_activity: None,
            },
        )
        .expect("seed PM registration");
        let prefs = crate::SchedulerPrefs {
            enabled: true,
            ..crate::SchedulerPrefs::default()
        };
        let prefs_path = worktree
            .parent()
            .and_then(Path::parent)
            .expect("gwt project dir")
            .join("project-state/issue-monitor.json");
        crate::save_scheduler_prefs(&prefs_path, &prefs).expect("seed prefs");
        (env_lock, home, repo, worktree)
    }

    /// Issue #3607 AC-5: `pm.stop` clears the registration, and that has to
    /// actually quiet the PM. The Stop gate keys only on the worktree's path
    /// shape, so without this a retired orphan kept forcing itself into the
    /// next cycle — and kept rewriting Issues state a second PM was
    /// also writing.
    #[test]
    fn a_deregistered_session_stops_driving_the_resident_loop() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let project_state = worktree
            .parent()
            .and_then(Path::parent)
            .expect("gwt project dir")
            .join("project-state");
        crate::pm_registry::deregister_pm(&project_state.join("agents.json"), FIXTURE_PM_SESSION)
            .expect("deregister");

        let output = handle_at(
            &worktree,
            "2026-08-08T00:00:00Z",
            false,
            Some(FIXTURE_PM_SESSION),
        );

        assert!(
            matches!(output, HookOutput::Silent),
            "a retired PM must stop looping, got {output:?}"
        );
    }

    /// A session that another PM superseded must not keep driving cycles
    /// either — that is the two-PM state itself.
    #[test]
    fn a_superseded_session_stops_driving_the_resident_loop() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        let output = handle_at(
            &worktree,
            "2026-08-08T00:00:00Z",
            false,
            Some("some-other-session"),
        );

        assert!(
            matches!(output, HookOutput::Silent),
            "only the registered PM drives the loop, got {output:?}"
        );
    }

    #[test]
    fn paused_pm_stops_its_own_chain_and_preserves_registration() {
        let (_env_lock, home, repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        assert!(matches!(
            handle_at(
                &worktree,
                "2026-08-08T00:00:00Z",
                false,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::StopBlock { .. }
        ));
        let state_path = pm_registry::pm_loop_state_path_for_pm_worktree(&worktree).unwrap();
        let before = pm_registry::load_pm_loop_state(&state_path).expect("initial loop state");
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&repo);
        let mut prefs: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).expect("PM prefs")).unwrap();
        prefs["settings"]["paused"] = serde_json::json!(true);
        std::fs::write(&prefs_path, serde_json::to_vec(&prefs).unwrap()).expect("pause PM");

        assert_eq!(
            handle_at(
                &worktree,
                "2026-08-08T00:02:00Z",
                true,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::Silent,
            "pause must end the PM's autonomous continuation chain"
        );
        assert!(pm_registry::session_is_registered_pm(
            &prefs_path,
            FIXTURE_PM_SESSION
        ));
        let state = pm_registry::load_pm_loop_state(&state_path).expect("loop state");
        assert_eq!(state, before, "a paused Stop must preserve the loop state");
    }

    #[test]
    fn paused_pm_accepts_user_prompts_without_resuming_the_loop() {
        let (_env_lock, home, repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&repo);
        let mut prefs: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).expect("PM prefs")).unwrap();
        prefs["settings"]["paused"] = serde_json::json!(true);
        std::fs::write(&prefs_path, serde_json::to_vec(&prefs).unwrap()).expect("pause PM");

        handle_user_prompt_submit(&worktree, "{}")
            .expect("direct user prompts must still be accepted");

        let state_path = pm_registry::pm_loop_state_path_for_pm_worktree(&worktree).unwrap();
        let state = pm_registry::load_pm_loop_state(&state_path).expect("loop state");
        assert!(state.last_user_prompt_at.is_some());
        let prefs: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).expect("PM prefs")).unwrap();
        assert_eq!(prefs["settings"]["paused"], true);
        assert_eq!(
            handle_at(
                &worktree,
                "2026-08-08T00:02:00Z",
                false,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::Silent,
            "a direct user prompt must not resume autonomous PM cycles"
        );
    }

    #[cfg(unix)]
    #[test]
    fn pause_during_refresh_prevents_the_next_autonomous_cycle() {
        // The active case models Pause → Resume → a fresh wake during refresh.
        for paused in [false, true] {
            let (_env_lock, home, repo, worktree) = pm_fixture();
            let _guard = set_fixture_gwt_home(&home);
            run_git(
                &home.path().join("origin.git"),
                &["symbolic-ref", "HEAD", "refs/heads/develop"],
            );
            let prefs_path = pm_registry::pm_prefs_path_for_repo_path(&repo);
            let state_path = pm_registry::pm_loop_state_path_for_pm_worktree(&worktree).unwrap();
            pm_registry::save_pm_loop_state(
                &state_path,
                &PmLoopState {
                    pending_own_block: true,
                    last_wake_id: Some("old-cycle".to_string()),
                    ..PmLoopState::default()
                },
            )
            .expect("old cycle");
            let fresh = PmLoopState {
                last_wake_id: Some("fresh-wake".to_string()),
                ..PmLoopState::default()
            };
            let mut changed_prefs = pm_registry::load_pm_prefs(&prefs_path).expect("PM prefs");
            changed_prefs.settings.paused = paused;
            let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
            let change_on_fetch = format!(
                "printf '%s' {} > {}; printf '%s' {} > {}; git-upload-pack",
                quote(&serde_json::to_string(&changed_prefs).unwrap()),
                quote(prefs_path.to_str().expect("prefs path")),
                quote(&serde_json::to_string(&fresh).unwrap()),
                quote(state_path.to_str().expect("loop state path")),
            );
            run_git(
                &repo,
                &["config", "remote.origin.uploadpack", &change_on_fetch],
            );

            let output = handle_at(
                &worktree,
                "2026-08-08T00:00:00Z",
                false,
                Some(FIXTURE_PM_SESSION),
            );

            assert_eq!(
                pm_registry::load_pm_prefs(&prefs_path)
                    .expect("PM prefs after refresh")
                    .settings
                    .paused,
                paused,
                "the refresh must observe the concurrent toggle"
            );
            assert_eq!(output, HookOutput::Silent);
            let state = pm_registry::load_pm_loop_state(&state_path).expect("loop state");
            assert_eq!(
                state, fresh,
                "the old Stop must preserve the new activation"
            );
        }
    }

    /// Without a caller identity the gate cannot attribute the loop to anyone,
    /// so it must keep the pre-#3607 behaviour rather than silently retiring a
    /// healthy PM.
    #[test]
    fn a_caller_without_a_session_identity_keeps_looping() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        assert!(matches!(
            handle_at(&worktree, "2026-08-08T00:00:00Z", false, None),
            HookOutput::StopBlock { .. }
        ));
    }

    /// common-pm-per-terminal FR-026: a round that gwt spaces out stays one turn,
    /// and what a person says next starts the loop again.
    #[test]
    fn a_round_without_news_is_one_turn() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let stops = |prompt: &str| {
            let input = serde_json::json!({ "prompt": prompt }).to_string();
            handle_user_prompt_submit(&worktree, &input).unwrap();
            let now = "2999-08-08T00:00:00Z";
            let output = handle_at(&worktree, now, false, Some(FIXTURE_PM_SESSION));
            output == HookOutput::Silent
        };
        let again = crate::pm_quiet::Reason::Again.instruction();
        assert!(stops(&format!("{again} Read the plan too.")));
        let pasted =
            format!("\n\n<pasted_content id=\"c676\">\n{again}\n</pasted_content id=\"c676\">\n");
        let notice = "<task-notification>\n<task-id>1</task-id>\n<status>completed</status>\n<summary>Done</summary>\n</task-notification>";
        assert!(!stops(&format!("{pasted}How is it going?")));
        assert!(stops(&pasted));
        assert!(stops(notice), "it goes on with that round");
        assert!(!stops(&crate::pm_quiet::Reason::Round.instruction()));
        assert!(!stops(notice));
        assert!(stops(&pasted));
        assert!(!stops(&format!("{notice}\nHow is it going?")));
        assert!(stops(&pasted));
        assert!(!stops("How is it going?"));

        // A tool that names no text: the wake itself said which round it is.
        let woken = PmLoopState {
            last_wake_at: Some("2026-08-08T00:00:00Z".into()),
            is_one_round: true,
            ..PmLoopState::default()
        };
        let path = pm_registry::pm_loop_state_path_for_pm_worktree(&worktree).unwrap();
        pm_registry::save_pm_loop_state(&path, &woken).unwrap();
        assert!(stops(""));
        assert!(!stops(""), "the next prompt is a person's");
    }

    /// FR-012: a stopping PM is turned around into the next cycle while the
    /// Monitor is enabled — this is what converts one-shot into resident.
    #[test]
    fn pm_stop_continues_the_resident_loop() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        let output = handle_at(
            &worktree,
            "2026-08-08T00:00:00Z",
            false,
            Some(FIXTURE_PM_SESSION),
        );

        let HookOutput::StopBlock { reason } = output else {
            panic!("expected the loop to continue, got {output:?}");
        };
        assert!(reason.contains("daemon.subscribe"));
        assert!(reason.contains("issue.monitor.status"));
        assert_eq!(
            reason.matches("`daemon.subscribe`").count(),
            1,
            "the shared clause must be the single subscribe command authority; got: {reason}"
        );
        let subscribe_timeout_secs = reason
            .split_once("`params.timeout_seconds:")
            .and_then(|(_, tail)| tail.split_once('`').map(|(value, _)| value))
            .and_then(|value| value.parse::<u64>().ok())
            .expect("the shared subscribe command must carry a numeric timeout");
        assert!(
            subscribe_timeout_secs <= 5,
            "one resident subscribe may block for at most five seconds; got: {reason}"
        );
        assert!(
            reason.contains("`params.timeout_seconds:5`"),
            "the default 60-second loop cadence must not become the subscribe budget; got: {reason}"
        );
        assert!(
            !reason.contains("`params.timeout_seconds:60`"),
            "the loop cadence leaked into the per-operation timeout; got: {reason}"
        );
        assert!(reason.contains("background task"));
        assert!(reason.contains("do not wait for it"));
        assert!(reason.contains("immediately reconcile a fresh `issue.monitor.status` snapshot"));
    }

    /// common-pm-per-terminal FR-036: the rules go into a conversation once.
    #[test]
    fn a_later_cycle_names_the_rules_the_conversation_holds() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let cycle = |minute: u32| {
            let now = format!("2026-08-08T00:{minute:02}:00Z");
            match handle_at(&worktree, &now, false, Some(FIXTURE_PM_SESSION)) {
                HookOutput::StopBlock { reason } => reason,
                other => panic!("cycle {minute}: {other:?}"),
            }
        };
        let full = cycle(0);
        assert!(full.contains("An orphan is a window"), "{full}");
        let named = cycle(2);
        assert!(
            named.chars().count() * 3 < full.chars().count(),
            "{} of {}: {named}",
            named.chars().count(),
            full.chars().count()
        );
        for kept in [
            "Resident PM loop: run one cycle before stopping",
            "references/resident-loop.md",
            "Never close an idle agent on the count alone",
            "never auto-close a PR",
            "pm.request_tasks.read",
            "`issue.monitor.status`",
            "`pr.list`",
            pm_registry::PM_ASSIGNMENT_WAKE_CLAUSE,
            pm_registry::PM_STEERING_WAKE_CLAUSE,
            pm_registry::PM_CYCLE_REPORTING_CLAUSE,
        ] {
            assert!(named.contains(kept), "`{kept}` is missing: {named}");
        }
        // A conversation that starts again or was shortened holds them no more.
        pm_told::forget(Some(FIXTURE_PM_SESSION));
        assert!(cycle(4).contains("An orphan is a window"));
        assert!(!cycle(6).contains("An orphan is a window"));
    }

    /// common-pm-per-terminal FR-026: with the overall PM in use a finished
    /// turn stays finished; gwt wakes the PM when something changed.
    #[test]
    fn with_the_overall_pm_a_finished_turn_starts_no_other() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let stop = |now| handle_at(&worktree, now, false, Some(FIXTURE_PM_SESSION));
        crate::overall_pm::set_enabled(true).unwrap();
        assert_eq!(stop("2026-08-08T00:00:00Z"), HookOutput::Silent);
        crate::overall_pm::set_enabled(false).unwrap();
        assert!(matches!(
            stop("2026-08-08T00:05:00Z"),
            HookOutput::StopBlock { .. }
        ));
    }

    /// Issue #3632 AC-1/AC-6: the forced continuation is the highest-frequency
    /// injection there is — it lands on every Stop of the resident loop — so it
    /// carries the same reporting clause as the two wake prompts rather than its
    /// own wording. Three differently-phrased report instructions were how
    /// "report every cycle" survived a milestone-only skill body in the first
    /// place.
    #[test]
    fn the_forced_continuation_reports_only_when_the_cycle_changed_something() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        let output = handle_at(
            &worktree,
            "2026-08-17T00:00:00Z",
            false,
            Some(FIXTURE_PM_SESSION),
        );

        let HookOutput::StopBlock { reason } = output else {
            panic!("expected the loop to continue, got {output:?}");
        };
        assert!(
            reason.contains("pm.request_tasks.read"),
            "a forced resident cycle must reconcile saved requests: {reason}"
        );
        assert!(
            reason.contains("absent or unreadable is unresolved"),
            "a missing task store must not be mistaken for completion: {reason}"
        );
        assert!(
            reason.contains("nothing is actionable after request-task reconciliation"),
            "the Monitor snapshot alone must not end the cycle: {reason}"
        );
        assert!(
            reason.contains(pm_registry::PM_CYCLE_REPORTING_CLAUSE),
            "the forced continuation must carry the shared clause; got: {reason}"
        );
        assert!(
            !reason.contains("report milestones to the user as a digest"),
            "the continuation must not carry its own report wording; got: {reason}"
        );
        assert!(
            reason.contains("issue.monitor.status"),
            "FR-3: the cycle itself is still driven in full; got: {reason}"
        );
        assert!(
            reason.contains(pm_registry::PM_GWTD_EXECUTION_CLAUSE),
            "the forced continuation must carry the canonical gwtd execution-isolation clause verbatim; got: {reason}"
        );
        assert!(
            reason.contains("`pr.list`"),
            "Issue #3781: the continuation must inventory open PRs; got: {reason}"
        );
        assert!(
            reason.contains("never auto-close"),
            "Issue #3781: close proposals stay in the digest; got: {reason}"
        );
    }

    /// Issue #3791 / SPEC-3431 FR-151/154: a forced cycle is a driver,
    /// not a passive snapshot. The compact reminder keeps the full policy in
    /// gwt-pm while making continued supervision and one concrete advance impossible
    /// to omit from the highest-frequency injected prompt.
    #[test]
    fn forced_continuation_inventories_and_advances_stalled_work() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        let output = handle_at(
            &worktree,
            "2026-09-01T00:00:00Z",
            false,
            Some(FIXTURE_PM_SESSION),
        );

        let HookOutput::StopBlock { reason } = output else {
            panic!("expected the loop to continue, got {output:?}");
        };
        for phrase in [
            "Build a stalled-item inventory covering `needs_human`, decision waits, ownerless PRs, red or escalation-due PRs, and quiet agents",
            "advance at least one item",
            // PR triage remains mandatory even when its unchanged state
            // does not create a second Report.
            "a row with `default_action_executable` false follows its `fallback`",
            "Triage every CI-RED, CONFLICTED, READY_TO_PROMOTE, or `escalation_due` open PR",
            "Submit only material changes through `pm.report.post` `submission`",
            "Reconcile every unresolved wait in every cycle",
            "identify the owning Issue and say `title unavailable`",
            "do not promote a pane or window ID to the primary identity",
            "the question, your recommendation and rationale, and a copy-paste answer example",
            "An unchanged wait or non-empty inventory alone creates no new Report",
            // Issue #3767 AC-2 / AC-3: the running launches are steered
            // through the ruling channels before the no-change judgment.
            "Steer every running launch before you judge the cycle unchanged",
            "For each unconfirmed ruling from the previous cycle, check whether the target pane resumed",
            "more than twice the monitor scan interval",
            "drifting outside its owner Issue's scope",
            "waiting for its next action",
            "`board.post` with a mention or `pm.message.send`",
            "never inject launch or bootstrap instructions past Issues",
            "A launch left idle without a directive is never a no-change cycle",
            // An orphan window is reported by no snapshot except the gap
            // between the session count and the tracked launches, so the
            // sweep has to be named in the highest-frequency prompt or a
            // fresh PM session never performs it. The idle clause is the
            // other half: a tracked agent that went quiet stated a reason,
            // and closing it on the count discards work that then restarts.
            "Separate an orphan from an idle agent before touching either",
            "comparing `active_session_count` against `gui_status.active_count`",
            "keeps burning a provider session",
            "close it with `pane.close`",
            "release the slot with `issue.monitor.stop`",
            "`pane.close` alone leaves the row holding the slot",
            "the stop counts as a failed attempt against it",
            "is never closed on the count alone",
            "it stopped for a reason it has already stated",
            "Read that reason before acting",
            "one bounded `pane.read` if they do not say",
            "Closing it discards that state and the work has to start over",
            "close it only once you have read why it is idle",
        ] {
            assert!(
                reason.contains(phrase),
                "forced continuation is missing `{phrase}`; got: {reason}"
            );
        }
        assert!(reason.contains(pm_registry::PM_CYCLE_REPORTING_CLAUSE));
        assert!(!reason.contains("Re-report every unresolved wait in every cycle"));
        assert!(!reason.contains("Only an empty stalled-item inventory may end silently"));
        assert!(reason.contains(pm_registry::PM_GWTD_EXECUTION_CLAUSE));
        assert!(
            reason.contains(pm_registry::PM_STEERING_CLAUSE),
            "Issue #3767: the continuation must carry the shared steering clause verbatim; got: {reason}"
        );
    }

    #[test]
    fn issue_4975_prompt_reads_recorded_freshness_without_waiting_for_refresh_or_prefs() {
        use fs2::FileExt;
        let home = tempfile::tempdir().expect("home");
        let _home = ScopedGwtHome::set(home.path());
        let project = gwt_core::paths::gwt_projects_dir().join("snapshot-only");
        let worktree = project.join("pm/worktree");
        std::fs::create_dir_all(&worktree).expect("PM directory");
        let prefs_path = project.join("project-state/agents.json");
        std::fs::create_dir_all(prefs_path.parent().unwrap()).unwrap();
        let prefs = pm_registry::PmPrefs {
            worktree_freshness: Some(pm_registry::PmWorktreeFreshness {
                state: pm_registry::PmWorktreeFreshnessState::Stale,
                base_ref: "origin/develop".into(),
                head_sha: None,
                target_sha: None,
                behind: None,
                target_observation: pm_registry::PmWorktreeTargetObservation::Unavailable,
                checked_at: "2026-10-14T00:00:00Z".into(),
                failure_stage: Some(pm_registry::PmWorktreeRefreshFailureStage::Fetch),
                failure_reason: Some("offline origin".into()),
            }),
            ..Default::default()
        };
        pm_registry::save_pm_prefs(&prefs_path, &prefs).unwrap();
        let before = std::fs::read(&prefs_path).unwrap();
        let refresh_lock =
            std::fs::File::create(project.join("project-state/pm-refresh.lock")).unwrap();
        FileExt::lock_exclusive(&refresh_lock).unwrap();
        let prefs_lock = std::fs::File::open(prefs_path.with_file_name("pm.lock")).unwrap();
        FileExt::lock_exclusive(&prefs_lock).unwrap();
        let _deadline =
            gwt_core::operation_deadline::ScopedOperationDeadline::enter(std::time::Instant::now());

        let context = handle_user_prompt_submit(&worktree, "{}")
            .unwrap()
            .expect("snapshot context");

        assert!(context.contains("last recorded freshness"), "{context}");
        assert!(context.contains("state=Stale"), "{context}");
        assert!(context.contains("2026-10-14T00:00:00Z"), "{context}");
        assert!(context.contains("offline origin"), "{context}");
        assert_eq!(std::fs::read(&prefs_path).unwrap(), before);
        #[cfg(unix)]
        {
            let alias_root = tempfile::tempdir().unwrap();
            let alias = alias_root.path().join("home");
            std::os::unix::fs::symlink(home.path(), &alias).unwrap();
            let _alias_home = ScopedGwtHome::set(alias);
            let canonical_worktree = dunce::canonicalize(&worktree).unwrap();
            let context = handle_user_prompt_submit(&canonical_worktree, "{}")
                .unwrap()
                .expect("canonical PM cwd must retain the recorded snapshot with a symlink HOME");
            assert!(context.contains("state=Stale"), "{context}");
        }
    }

    #[test]
    fn user_prompt_submit_keeps_checkout_unchanged_until_stop() {
        let home = tempfile::tempdir().expect("gwt home");
        let canonical_home = std::fs::canonicalize(home.path()).expect("canonical gwt home");
        let _home_guard = ScopedGwtHome::set(&canonical_home);
        let (_env_lock, _fixture_home, _repo, worktree, target) = pm_refresh_fixture();
        assert!(
            super::super::is_resident_pm_worktree(&worktree),
            "worktree={} projects={}",
            worktree.display(),
            gwt_core::paths::gwt_projects_dir().display()
        );
        assert_ne!(run_git(&worktree, &["rev-parse", "HEAD"]), target);

        let old_head = run_git(&worktree, &["rev-parse", "HEAD"]);
        handle_user_prompt_submit(&worktree, "{}").expect("prompt snapshot");
        assert_eq!(
            run_git(&worktree, &["rev-parse", "HEAD"]),
            old_head,
            "prompt must not run Git refresh before returning"
        );
        refresh_at_safe_boundary(&worktree).expect("completed Stop refresh");
        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), target);
    }

    #[test]
    fn stop_refresh_reports_typed_stale_context_when_fetch_fails() {
        let home = tempfile::tempdir().expect("gwt home");
        let canonical_home = std::fs::canonicalize(home.path()).expect("canonical gwt home");
        let _home_guard = ScopedGwtHome::set(&canonical_home);
        let (_env_lock, fixture_home, _repo, worktree, _target) = pm_refresh_fixture();
        std::fs::rename(
            fixture_home.path().join("origin.git"),
            fixture_home.path().join("offline-origin.git"),
        )
        .expect("make origin unavailable without changing project identity");
        let old_head = run_git(&worktree, &["rev-parse", "HEAD"]);
        let runtime =
            crate::pm_registry::pm_runtime_dir_for_pm_worktree(&worktree).expect("PM runtime");
        let codex_guidance = runtime.join(".codex/skills/gwt-pm/SKILL.md");
        let claude_guidance = runtime.join(".claude/skills/gwt-pm/SKILL.md");
        let _ = std::fs::remove_file(&codex_guidance);
        let _ = std::fs::remove_file(&claude_guidance);

        let context = refresh_at_safe_boundary(&worktree)
            .expect("degraded refresh succeeds with current managed assets")
            .expect("degraded refresh context");

        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), old_head);
        assert!(context.contains("state=Stale"), "{context}");
        assert!(context.contains("stage=Some(Fetch)"), "{context}");
        assert!(
            codex_guidance.exists() && claude_guidance.exists(),
            "a degraded Git refresh may continue only after both managed guidance mirrors are current"
        );
    }

    #[test]
    fn managed_asset_failure_blocks_refresh_and_parks_stop_continuation() {
        let home = tempfile::tempdir().expect("gwt home");
        let canonical_home = std::fs::canonicalize(home.path()).expect("canonical gwt home");
        let _home_guard = ScopedGwtHome::set(&canonical_home);
        let (_env_lock, _fixture_home, _repo, worktree, _target) = pm_refresh_fixture();
        let runtime =
            crate::pm_registry::pm_runtime_dir_for_pm_worktree(&worktree).expect("PM runtime");
        let codex_root = runtime.join(".codex");
        std::fs::create_dir_all(&codex_root).expect("create Codex root");
        std::fs::write(codex_root.join("skills"), b"blocking non-directory node\n")
            .expect("create deterministic managed-asset collision");
        let legacy_memory = worktree.join("tasks/memory.md");
        std::fs::create_dir_all(legacy_memory.parent().expect("legacy memory parent"))
            .expect("create legacy memory parent");
        std::fs::write(
            &legacy_memory,
            b"legacy memory stays until assets succeed\n",
        )
        .expect("write legacy memory");
        let prior_head = run_git(&worktree, &["rev-parse", "HEAD"]);
        let prior_tree = snapshot_worktree(&worktree);
        let prior_runtime = snapshot_worktree(&runtime);

        refresh_at_safe_boundary(&worktree)
            .expect_err("a Stop refresh must fail closed when assets are incomplete");

        assert_eq!(
            run_git(&worktree, &["rev-parse", "HEAD"]),
            prior_head,
            "managed-asset failure after re-point must restore the usable prior checkout"
        );
        assert_eq!(
            snapshot_worktree(&worktree),
            prior_tree,
            "managed-asset failure must restore every worktree node, not leave partial materialization"
        );

        assert_eq!(
            snapshot_worktree(&runtime),
            prior_runtime,
            "failed generation must restore the runtime"
        );

        let project_state = worktree
            .parent()
            .and_then(Path::parent)
            .expect("project dir")
            .join("project-state");
        let freshness = crate::pm_registry::load_pm_prefs(&project_state.join("agents.json"))
            .expect("load PM prefs")
            .worktree_freshness
            .expect("managed asset failure freshness");
        assert_eq!(
            freshness.failure_stage,
            Some(crate::pm_registry::PmWorktreeRefreshFailureStage::ManagedAssets)
        );
        assert_eq!(
            handle_at(&worktree, "2026-08-29T00:00:00Z", false, None),
            HookOutput::Silent,
            "completed Stop must park instead of starting a turn with partial assets"
        );
        let loop_state =
            crate::pm_registry::load_pm_loop_state(&project_state.join("pm-loop.json"))
                .unwrap_or_default();
        assert_eq!(loop_state.consecutive_continuations, 0);
        assert!(!loop_state.pending_own_block);
    }

    #[test]
    fn late_managed_asset_failure_restores_the_full_prior_checkout() {
        let home = tempfile::tempdir().expect("gwt home");
        let canonical_home = std::fs::canonicalize(home.path()).expect("canonical gwt home");
        let _home_guard = ScopedGwtHome::set(&canonical_home);
        let (_env_lock, _fixture_home, repo, worktree, _target) = pm_refresh_fixture();
        refresh_at_safe_boundary(&worktree)
            .expect("initial refresh materializes generated hook configs");
        let runtime =
            crate::pm_registry::pm_runtime_dir_for_pm_worktree(&worktree).expect("PM runtime");
        for generated in [".claude/settings.local.json", ".codex/hooks.json"] {
            assert!(
                runtime.join(generated).is_file(),
                "fixture requires prior generated config {generated}"
            );
        }
        std::fs::write(repo.join("tracked.txt"), b"C\n").expect("write C");
        run_git(&repo, &["add", "tracked.txt"]);
        run_git(&repo, &["commit", "-m", "C"]);
        run_git(&repo, &["push", "origin", "develop"]);
        let exclude_raw = run_git(&worktree, &["rev-parse", "--git-path", "info/exclude"]);
        let exclude = {
            let path = std::path::PathBuf::from(exclude_raw);
            if path.is_absolute() {
                path
            } else {
                worktree.join(path)
            }
        };
        // Opt-in policy is read after runtime assets have been regenerated, so
        // a failure there exercises the late rollback boundary.
        //
        // #4486 AC-11 made an *absent* opted-in file a skip rather than a
        // failure, because a repository with no AGENTS.md / CLAUDE.md must
        // still be able to start its PM. The boundary this test covers is
        // unchanged, so only the trigger moves: opting into a directory reads
        // as an error on every platform, and never as NotFound, so it reaches
        // the same late failure the rest of the assertions describe.
        // The opted-in path is resolved against the PM *worktree*, not the
        // project repo, so the directory has to exist there to be reached.
        std::fs::create_dir_all(worktree.join("policy-dir"))
            .expect("seed a policy path that is a directory");
        crate::pm_registry::mutate_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&repo),
            |prefs| prefs.settings.project_policy_files = vec!["policy-dir".into()],
        )
        .expect("opt into an unreadable policy path");
        std::fs::write(
            runtime.join(".codex/skills/gwt-pm/SKILL.md"),
            b"prior runtime guidance\n",
        )
        .expect("seed distinguishable prior runtime guidance");
        let legacy_memory = worktree.join("tasks/memory.md");
        std::fs::create_dir_all(legacy_memory.parent().expect("legacy memory parent"))
            .expect("create legacy memory parent");
        std::fs::write(&legacy_memory, b"legacy memory remains on late failure\n")
            .expect("write legacy memory");
        let prior_head = run_git(&worktree, &["rev-parse", "HEAD"]);
        let prior_tree = snapshot_worktree(&worktree);
        let prior_exclude = std::fs::read(&exclude).expect("snapshot Git exclude");
        let prior_runtime = snapshot_worktree(&runtime);

        let error = refresh_at_safe_boundary(&worktree)
            .expect_err("an unreadable opted-in policy must fail after runtime regeneration");
        assert!(
            error.to_string().contains("read opted-in PM policy"),
            "{error}"
        );

        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), prior_head);
        assert_eq!(snapshot_worktree(&worktree), prior_tree);
        assert_eq!(
            snapshot_worktree(&runtime),
            prior_runtime,
            "late failure must restore prior runtime asset bytes"
        );
        assert_eq!(
            std::fs::read(&exclude).expect("read restored exclude"),
            prior_exclude,
            "late failure must restore Git metadata outside the worktree too"
        );
    }

    #[cfg(unix)]
    #[test]
    fn managed_asset_refresh_preserves_project_indirect_roots_without_touching_external_content() {
        use std::os::unix::fs::symlink;

        let home = tempfile::tempdir().expect("gwt home");
        let canonical_home = std::fs::canonicalize(home.path()).expect("canonical gwt home");
        let _home_guard = ScopedGwtHome::set(&canonical_home);
        let (_env_lock, _fixture_home, _repo, worktree, target) = pm_refresh_fixture();
        let external = home.path().join("external-claude");
        std::fs::create_dir_all(&external).expect("external Claude root");
        std::fs::write(external.join("sentinel.txt"), b"external content\n")
            .expect("external sentinel");
        symlink(&external, worktree.join(".claude")).expect("indirect managed root");

        let prior_link = std::fs::read_link(worktree.join(".claude")).expect("source link target");
        refresh_at_safe_boundary(&worktree)
            .expect("project-owned root symlink must not block isolated runtime generation");

        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), target);
        let runtime =
            crate::pm_registry::pm_runtime_dir_for_pm_worktree(&worktree).expect("PM runtime");
        assert!(runtime.join(".claude/skills/gwt-pm/SKILL.md").is_file());
        assert_eq!(
            std::fs::read_link(worktree.join(".claude")).unwrap(),
            prior_link
        );
        assert!(std::fs::symlink_metadata(worktree.join(".claude"))
            .expect("managed-root symlink metadata")
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read(external.join("sentinel.txt")).expect("external sentinel remains"),
            b"external content\n"
        );
        assert_eq!(
            std::fs::read_dir(&external)
                .expect("external root remains")
                .count(),
            1,
            "no generated assets may escape through the symlink"
        );
    }

    #[cfg(unix)]
    #[test]
    fn managed_asset_refresh_preserves_project_indirect_nested_skill_roots_without_touching_external_content(
    ) {
        use std::os::unix::fs::symlink;

        let home = tempfile::tempdir().expect("gwt home");
        let canonical_home = std::fs::canonicalize(home.path()).expect("canonical gwt home");
        let _home_guard = ScopedGwtHome::set(&canonical_home);
        let (_env_lock, _fixture_home, _repo, worktree, target) = pm_refresh_fixture();
        let external = home.path().join("external-skills");
        let external_skill = external.join("gwt-stale");
        std::fs::create_dir_all(&external_skill).expect("external skills root");
        std::fs::write(external.join("sentinel.txt"), b"external content\n")
            .expect("external sentinel");
        std::fs::write(external_skill.join("SKILL.md"), b"external stale skill\n")
            .expect("external stale skill");
        std::fs::create_dir_all(worktree.join(".claude")).expect("Claude root");
        symlink(&external, worktree.join(".claude/skills")).expect("indirect nested managed root");
        let prior_external = snapshot_worktree(&external);

        let prior_link =
            std::fs::read_link(worktree.join(".claude/skills")).expect("source link target");
        refresh_at_safe_boundary(&worktree)
            .expect("project-owned skills symlink must not block isolated runtime generation");

        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), target);
        let runtime =
            crate::pm_registry::pm_runtime_dir_for_pm_worktree(&worktree).expect("PM runtime");
        assert!(runtime.join(".claude/skills/gwt-pm/SKILL.md").is_file());
        assert_eq!(
            std::fs::read_link(worktree.join(".claude/skills")).unwrap(),
            prior_link
        );
        assert_eq!(snapshot_worktree(&external), prior_external);
        assert!(
            std::fs::symlink_metadata(worktree.join(".claude/skills"))
                .expect("nested managed-root symlink metadata")
                .file_type()
                .is_symlink(),
            "the project-owned symlink must remain intact outside runtime generation"
        );
    }

    #[cfg(unix)]
    #[test]
    fn managed_asset_refresh_removes_broken_managed_hermes_credential_links() {
        let home = tempfile::tempdir().expect("gwt home");
        let canonical_home = std::fs::canonicalize(home.path()).expect("canonical gwt home");
        let _home_guard = ScopedGwtHome::set(&canonical_home);
        let hermes_source = home.path().join("hermes-source");
        std::fs::create_dir_all(&hermes_source).expect("Hermes source home");
        let source_env = hermes_source.join(".env");
        std::fs::write(&source_env, b"HERMES_API_KEY=secret\n").expect("Hermes credential");
        let (_env_lock, _fixture_home, _repo, worktree, _target) = pm_refresh_fixture();
        let _hermes_guard = ScopedEnvOverride::set("HERMES_HOME", &hermes_source);

        refresh_at_safe_boundary(&worktree).expect("initial managed asset refresh");
        let runtime =
            crate::pm_registry::pm_runtime_dir_for_pm_worktree(&worktree).expect("PM runtime");
        let managed_env = runtime.join(".gwt/hermes/.env");
        assert!(
            std::fs::symlink_metadata(&managed_env)
                .expect("managed Hermes credential metadata")
                .file_type()
                .is_symlink(),
            "the initial refresh must bridge the real credential by symlink"
        );
        std::fs::remove_file(&source_env).expect("remove real Hermes credential");
        assert!(
            std::fs::symlink_metadata(&managed_env)
                .expect("broken managed Hermes credential metadata")
                .file_type()
                .is_symlink(),
            "deleting the source must leave the prior managed link broken"
        );

        refresh_at_safe_boundary(&worktree)
            .expect("a broken managed credential link must be self-healed on refresh");

        assert!(
            std::fs::symlink_metadata(&managed_env).is_err(),
            "refresh must remove the stale managed link when the source credential is absent"
        );
        assert_eq!(
            std::fs::read_dir(&hermes_source)
                .expect("Hermes source remains readable")
                .count(),
            0,
            "refresh must not materialize or mutate anything in the external source home"
        );
    }

    #[test]
    fn resident_stop_refreshes_pm_before_forcing_the_next_cycle() {
        let home = tempfile::tempdir().expect("gwt home");
        let canonical_home = std::fs::canonicalize(home.path()).expect("canonical gwt home");
        let _home_guard = ScopedGwtHome::set(&canonical_home);
        let (_env_lock, _fixture_home, _repo, worktree, target) = pm_refresh_fixture();
        assert!(
            super::super::is_resident_pm_worktree(&worktree),
            "worktree={} projects={}",
            worktree.display(),
            gwt_core::paths::gwt_projects_dir().display()
        );
        assert_ne!(run_git(&worktree, &["rev-parse", "HEAD"]), target);

        record_degraded_refresh(
            &worktree,
            &io::Error::new(
                io::ErrorKind::TimedOut,
                "operation deadline expired during git",
            ),
        );
        assert!(
            prompt_refresh_retry_context(&worktree, gwt_core::timestamp::UtcTimestamp::now())
                .is_some()
        );

        let output = handle_at(&worktree, "2026-08-08T00:00:00Z", false, None);

        assert!(matches!(output, HookOutput::StopBlock { .. }));
        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), target);
        assert!(
            load_prompt_refresh_failure(&worktree).is_none(),
            "Stop refresh must bypass and clear the prompt cooldown"
        );
    }

    #[test]
    fn exact_target_user_prompt_submit_verifies_the_delivery_receipt() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let _gwt_home = set_fixture_gwt_home(&home);
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "target-session");
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643a3";
        let body = "report exact status";
        let body_sha256 = pm_registry::pm_delivery_prompt_sha256(body);
        let receipt_path = pm_registry::pm_delivery_receipts_path_for_repo_path(&repo);
        pm_registry::prepare_pm_delivery_receipt(
            &receipt_path,
            &pm_registry::PmDeliveryReceipt {
                grok_prompt: None,
                operation_id: operation_id.to_string(),
                recorded_at: "2026-08-13T00:00:00Z".to_string(),
                status: pm_registry::PmDeliveryReceiptStatus::Prepared,
                principal_session_id: "pm-session".to_string(),
                target_window_id: "tab-1::agent-1".to_string(),
                target_session_id: "target-session".to_string(),
                body_sha256: body_sha256.clone(),
                reason: None,
            },
        )
        .expect("prepare receipt");
        let input = serde_json::json!({
            "prompt": pm_registry::protected_pm_delivery_prompt(operation_id, body)
                .expect("protected PM prompt")
        })
        .to_string();

        // A local-only project's PM still owns the project's receipt store,
        // even when repository identity falls back to distinct cwd hashes.
        let pm_worktree = pm_registry::pm_worktree_path_for_repo_path(&repo);
        std::fs::create_dir_all(&pm_worktree).unwrap();
        handle_delivery_acknowledgement(&pm_worktree, &input);

        assert!(pm_registry::load_pm_delivery_receipts(&receipt_path)
            .expect("load receipt")
            .iter()
            .any(|receipt| receipt.status == pm_registry::PmDeliveryReceiptStatus::Verified));
    }

    #[test]
    fn issue_3706_grok_prompt_hook_cannot_ack_a_later_blocked_turn() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let _gwt_home = set_fixture_gwt_home(&home);
        let mut session =
            gwt_agent::Session::new(&repo, "work/issue-3706", gwt_agent::AgentId::GrokBuild);
        session.agent_session_id = Some("grok-native-session".into());
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, &session.id);
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d79135763706";
        let body = "report exact Grok status";
        let receipt_path = pm_registry::pm_delivery_receipts_path_for_repo_path(&repo);
        pm_registry::prepare_pm_delivery_receipt(
            &receipt_path,
            &pm_registry::PmDeliveryReceipt {
                grok_prompt: None,
                operation_id: operation_id.into(),
                recorded_at: "2026-11-11T00:00:00Z".into(),
                status: pm_registry::PmDeliveryReceiptStatus::Prepared,
                principal_session_id: "pm-session".into(),
                target_window_id: "tab-1::grok".into(),
                target_session_id: session.id.clone(),
                body_sha256: pm_registry::pm_delivery_prompt_sha256(body),
                reason: None,
            },
        )
        .unwrap();
        let input = serde_json::json!({
            "sessionId": "grok-native-session",
            "promptId": "grok-prompt-1",
            "prompt": pm_registry::protected_pm_delivery_prompt(operation_id, body).unwrap(),
        })
        .to_string();
        let session_path = gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", session.id));
        std::fs::remove_file(&session_path).unwrap();
        handle_delivery_acknowledgement(
            &repo,
            &serde_json::json!({
                "sessionId": "grok-native-session",
                "prompt": pm_registry::protected_pm_delivery_prompt(operation_id, body).unwrap(),
            })
            .to_string(),
        );
        session.agent_session_id = None;
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        handle_delivery_acknowledgement(&repo, &input);
        let unbound = pm_registry::pm_delivery_receipt_for_operation(&receipt_path, operation_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            unbound.status,
            pm_registry::PmDeliveryReceiptStatus::Prepared
        );
        assert!(unbound.grok_prompt.is_none());
        session.agent_session_id = Some("grok-native-session".into());
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        handle_delivery_acknowledgement(&repo, &input);
        // A later user hook can still block: no accepted-turn event follows.
        assert_eq!(
            pm_registry::pm_delivery_receipt_for_operation(&receipt_path, operation_id)
                .unwrap()
                .unwrap()
                .status,
            pm_registry::PmDeliveryReceiptStatus::Prepared,
        );
        let accepted = serde_json::json!({
            "sessionId": "grok-native-session", "promptId": "unrelated-prompt",
        });
        handle_grok_delivery_acceptance(&repo, "Stop", &accepted.to_string());
        // Editing the blocked row may reuse its promptId. The new ordinary
        // prompt must clear the old protected body's correlation.
        handle_delivery_acknowledgement(
            &repo,
            &serde_json::json!({
                "sessionId": "grok-native-session", "promptId": "grok-prompt-1",
                "prompt": "a different ordinary prompt",
            })
            .to_string(),
        );
        handle_grok_delivery_acceptance(
            &repo,
            "Stop",
            &serde_json::json!({
                "sessionId": "grok-native-session", "promptId": "grok-prompt-1",
            })
            .to_string(),
        );
        assert_eq!(
            pm_registry::pm_delivery_receipt_for_operation(&receipt_path, operation_id)
                .unwrap()
                .unwrap()
                .status,
            pm_registry::PmDeliveryReceiptStatus::Prepared,
        );

        pm_registry::finish_pm_delivery_receipt(
            &receipt_path,
            operation_id,
            &session.id,
            &pm_registry::pm_delivery_prompt_sha256(body),
            pm_registry::PmDeliveryReceiptStatus::Unconfirmed,
            None,
        )
        .unwrap();
        // A delayed/retried submission still supports same-operation readback.
        handle_delivery_acknowledgement(
            &repo,
            &serde_json::json!({
                "sessionId": "grok-native-session", "promptId": "grok-prompt-2",
                "prompt": pm_registry::protected_pm_delivery_prompt(operation_id, body).unwrap(),
            })
            .to_string(),
        );
        handle_grok_delivery_acceptance(
            &repo,
            "Stop",
            &serde_json::json!({
                "sessionId": "foreign-native-session", "promptId": "grok-prompt-2",
            })
            .to_string(),
        );
        assert_eq!(
            pm_registry::pm_delivery_receipt_for_operation(&receipt_path, operation_id)
                .unwrap()
                .unwrap()
                .status,
            pm_registry::PmDeliveryReceiptStatus::Unconfirmed,
        );
        // Native PreToolUse and session-end Stop have no promptId. Neither
        // can acknowledge this exact operation before normal turn completion.
        let without_prompt = serde_json::json!({
            "sessionId": "grok-native-session", "toolName": "read_file",
        })
        .to_string();
        handle_grok_delivery_acceptance(&repo, "PreToolUse", &without_prompt);
        handle_grok_delivery_acceptance(&repo, "Stop", &without_prompt);
        assert_eq!(
            pm_registry::pm_delivery_receipt_for_operation(&receipt_path, operation_id)
                .unwrap()
                .unwrap()
                .status,
            pm_registry::PmDeliveryReceiptStatus::Unconfirmed,
        );
        let accepted = serde_json::json!({
            "sessionId": "grok-native-session", "promptId": "grok-prompt-2",
        })
        .to_string();
        handle_grok_delivery_acceptance(&repo, "Stop", &accepted);
        handle_grok_delivery_acceptance(&repo, "Stop", &accepted);
        assert_eq!(
            pm_registry::pm_delivery_receipt_for_operation(&receipt_path, operation_id)
                .unwrap()
                .unwrap()
                .status,
            pm_registry::PmDeliveryReceiptStatus::Verified,
        );
        assert_eq!(
            pm_registry::load_pm_delivery_receipts(&receipt_path)
                .unwrap()
                .iter()
                .filter(|receipt| receipt.status == pm_registry::PmDeliveryReceiptStatus::Verified)
                .count(),
            1
        );
    }

    #[test]
    fn wrong_session_or_body_hash_cannot_verify_a_delivery_receipt() {
        let _env_lock = gwt_core::test_support::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let _gwt_home = set_fixture_gwt_home(&home);
        let operation_id = "72fc3cd4-ad49-43e3-bf3d-d791357643a4";
        let body = "report exact status";
        let body_sha256 = pm_registry::pm_delivery_prompt_sha256(body);
        let receipt_path = pm_registry::pm_delivery_receipts_path_for_repo_path(&repo);
        pm_registry::prepare_pm_delivery_receipt(
            &receipt_path,
            &pm_registry::PmDeliveryReceipt {
                grok_prompt: None,
                operation_id: operation_id.to_string(),
                recorded_at: "2026-08-13T00:00:00Z".to_string(),
                status: pm_registry::PmDeliveryReceiptStatus::Prepared,
                principal_session_id: "pm-session".to_string(),
                target_window_id: "tab-1::agent-1".to_string(),
                target_session_id: "target-session".to_string(),
                body_sha256: body_sha256.clone(),
                reason: None,
            },
        )
        .expect("prepare receipt");
        let input = serde_json::json!({
            "prompt": format!("{body} [gwt-delivery:{operation_id}:{body_sha256}]")
        })
        .to_string();
        // Issue #7785: the provider's paste envelope must not hide the marker.
        let pasted = serde_json::json!({
            "prompt": format!(
                "\n\n<pasted_content id=\"c676\">\n{body} [gwt-delivery:{operation_id}:{body_sha256}]\n</pasted_content id=\"c676\">\n"
            )
        })
        .to_string();
        {
            let _wrong_session = gwt_core::test_support::ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_ID_ENV,
                "wrong-session",
            );
            handle_delivery_acknowledgement(&repo, &input);
        }
        let _target_session = gwt_core::test_support::ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_ID_ENV,
            "target-session",
        );
        let forged = serde_json::json!({
            "prompt": format!("tampered [gwt-delivery:{operation_id}:{body_sha256}]")
        })
        .to_string();
        handle_delivery_acknowledgement(&repo, &forged);

        assert!(!pm_registry::load_pm_delivery_receipts(&receipt_path)
            .expect("load receipt")
            .iter()
            .any(|receipt| receipt.status == pm_registry::PmDeliveryReceiptStatus::Verified));

        handle_delivery_acknowledgement(&repo, &pasted);
        assert_eq!(
            pm_registry::pm_delivery_receipt_for_operation(&receipt_path, operation_id)
                .unwrap()
                .unwrap()
                .status,
            pm_registry::PmDeliveryReceiptStatus::Verified,
            "a pasted delivery acknowledges its exact operation"
        );
    }

    /// The brakes: a floor between continuations and a cap without user
    /// contact; user contact re-arms.
    #[test]
    fn pm_loop_floor_cap_and_user_reset_bound_the_continuations() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        assert!(matches!(
            handle_at(
                &worktree,
                "2026-08-08T00:00:00Z",
                false,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::StopBlock { .. }
        ));
        // Inside the floor: silent, and the budget is not consumed.
        assert_eq!(
            handle_at(
                &worktree,
                "2026-08-08T00:00:30Z",
                false,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::Silent
        );
        // Exhaust the budget past the floor each time.
        let mut minute = 2;
        loop {
            let now = format!("2026-08-08T00:{minute:02}:00Z");
            match handle_at(&worktree, &now, false, Some(FIXTURE_PM_SESSION)) {
                HookOutput::StopBlock { .. } => minute += 2,
                _ => break,
            }
            assert!(minute < 60, "the cap must bound the loop");
        }
        // A user prompt re-arms.
        handle_user_prompt_submit(&worktree, "{}").expect("prompt snapshot");
        assert!(matches!(
            handle_at(
                &worktree,
                "2026-08-08T02:00:00Z",
                false,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::StopBlock { .. }
        ));
    }

    /// Issue #3825 AC-1 / AC-4: `loop_interval_secs` is the Stop-gate floor and
    /// nothing else. The cycle it opens must never carry that cadence as a
    /// subscribe budget, so the floor is observed through the floor itself.
    #[test]
    fn next_stop_cycle_reloads_the_updated_loop_interval() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        let first = handle_at(
            &worktree,
            "2026-08-08T00:00:00Z",
            false,
            Some(FIXTURE_PM_SESSION),
        );
        let HookOutput::StopBlock { reason } = first else {
            panic!("expected initial cycle, got {first:?}");
        };
        assert!(
            !reason.contains("timeout_seconds:60"),
            "the 60-second cadence must never become the subscribe budget; got: {reason}"
        );
        assert!(reason.contains("`params.timeout_seconds:5`"));

        // The default 60s floor is in force: ten seconds later is still too
        // soon for the next cycle.
        assert_eq!(
            handle_at(
                &worktree,
                "2026-08-08T00:00:10Z",
                true,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::Silent,
            "the unmodified 60-second floor must park a cycle ten seconds in"
        );

        let prefs_path = pm_registry::pm_loop_state_path_for_pm_worktree(&worktree)
            .expect("loop state path")
            .parent()
            .expect("project state")
            .join("agents.json");
        pm_registry::mutate_pm_prefs(&prefs_path, |prefs| {
            prefs.settings.loop_interval_secs = 10;
        })
        .expect("update loop interval");

        // Twenty seconds in, only the reloaded 10-second floor can open a
        // cycle — the 60-second one would still park.
        let next = handle_at(
            &worktree,
            "2026-08-08T00:00:20Z",
            false,
            Some(FIXTURE_PM_SESSION),
        );
        let HookOutput::StopBlock { reason } = next else {
            panic!("updated interval must apply to the next Stop cycle, got {next:?}");
        };
        assert!(reason.contains("`params.timeout_seconds:5`"));
    }

    /// Monitor off = parked project; and no other worktree is ever driven.
    #[test]
    fn disabled_monitor_and_non_pm_worktrees_stay_silent() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let prefs_path = worktree
            .parent()
            .and_then(Path::parent)
            .expect("dir")
            .join("project-state/issue-monitor.json");
        let mut prefs = crate::load_scheduler_prefs(&prefs_path).expect("prefs");
        prefs.enabled = false;
        crate::save_scheduler_prefs(&prefs_path, &prefs).expect("save");
        assert_eq!(
            handle_at(
                &worktree,
                "2026-08-08T00:00:00Z",
                false,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::Silent
        );

        let ordinary = tempfile::tempdir().expect("ordinary");
        assert_eq!(
            handle_at(
                ordinary.path(),
                "2026-08-08T00:00:00Z",
                false,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::Silent
        );
    }

    /// Review fix: the loop must not ride a `stop_hook_active` chain another
    /// Stop gate started — only its own chain (marker set by its own block)
    /// keeps flowing across `stop_hook_active` stops.
    #[test]
    fn foreign_forced_continuations_are_not_ridden_and_own_chain_flows() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        // A foreign chain: some other gate forced the previous continuation.
        assert_eq!(
            handle_at(
                &worktree,
                "2026-08-08T00:00:00Z",
                true,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::Silent,
            "the loop must not stack onto another gate's forced continuation"
        );

        // Its own chain: block once, then keep flowing across the
        // stop_hook_active stops of that same chain.
        assert!(matches!(
            handle_at(
                &worktree,
                "2026-08-08T00:10:00Z",
                false,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::StopBlock { .. }
        ));
        assert!(matches!(
            handle_at(
                &worktree,
                "2026-08-08T00:12:00Z",
                true,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::StopBlock { .. }
        ));

        // A within-floor stop ends the loop's own chain (marker cleared), so
        // a later stop_hook_active stop is foreign again.
        assert_eq!(
            handle_at(
                &worktree,
                "2026-08-08T00:12:30Z",
                true,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::Silent,
            "the floor ends the own chain"
        );
        assert_eq!(
            handle_at(
                &worktree,
                "2026-08-08T00:20:00Z",
                true,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::Silent,
            "after the own chain ended, stop_hook_active stops are foreign"
        );
        // ...while a fresh chain start (no stop_hook_active) still drives.
        assert!(matches!(
            handle_at(
                &worktree,
                "2026-08-08T00:21:00Z",
                false,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::StopBlock { .. }
        ));
    }

    /// Review fix: real user contact stamps the conversation clock (the wake
    /// path defers to it) and re-arms the budget.
    #[test]
    fn user_prompt_submit_stamps_the_conversation_clock() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        assert!(matches!(
            handle_at(
                &worktree,
                "2026-08-08T00:00:00Z",
                false,
                Some(FIXTURE_PM_SESSION)
            ),
            HookOutput::StopBlock { .. }
        ));
        handle_user_prompt_submit_at(&worktree, "2026-08-08T00:00:30Z", "{}");

        let state_path =
            pm_registry::pm_loop_state_path_for_pm_worktree(&worktree).expect("pm loop state path");
        let state = pm_registry::load_pm_loop_state(&state_path).expect("state");
        assert_eq!(
            state.last_user_prompt_at.as_deref(),
            Some("2026-08-08T00:00:30Z")
        );
        assert_eq!(state.consecutive_continuations, 0);
        assert!(!state.pending_own_block);
        assert_eq!(state.last_continued_at, None);
    }

    fn fixture_issue(number: u64) -> crate::SchedulerIssue {
        crate::SchedulerIssue {
            author_login: None,
            number,
            title: format!("Issue {number}"),
            labels: vec!["auto-merge".to_string()],
            state: crate::SchedulerIssueState::Open,
            body: None,
            url: None,
            readiness: crate::SchedulerReadiness::NotApplicable,
            updated_at: None,
        }
    }

    /// FR-110 (T-204): unconsumed observations hold the park — while the
    /// durable monitor state keeps changing (a running launch plus a queue
    /// that grows every cycle), empty-cycle counting must not retire the PM.
    #[test]
    fn park_counting_holds_while_unconsumed_observations_keep_changing() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let state_path =
            pm_registry::pm_loop_state_path_for_pm_worktree(&worktree).expect("pm loop state path");
        let prefs_path = state_path
            .parent()
            .expect("project state dir")
            .join("issue-monitor.json");

        // A running launch is durable, unconsumed supervision work.
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::load_scheduler_prefs(&prefs_path).expect("prefs"),
        );
        crate::scan_scheduler_candidates(
            &mut monitor,
            &[fixture_issue(42)],
            "2026-08-10T00:00:00Z",
        );
        monitor.complete_active_launch(42, "tab-1::agent-1");
        crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).expect("save prefs");

        // Far past the cap: with a live launch and a snapshot that changes
        // every cycle (a new queued Issue), the loop must keep driving.
        let mut minute = 0;
        for cycle in 0..20u64 {
            let now = format!("2026-08-10T01:{minute:02}:00Z");
            // A new escalation arrives every cycle, so the snapshot the PM
            // looks at is never the one it saw last time.
            let mut monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                crate::load_scheduler_prefs(&prefs_path).expect("prefs"),
            );
            monitor.escalate_to_needs_human(
                100 + cycle,
                crate::NeedsHumanKind::UserChoiceRequired,
                "a decision only the user can make",
            );
            crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).expect("save prefs");
            assert!(
                matches!(
                    handle_at(&worktree, &now, false, Some(FIXTURE_PM_SESSION)),
                    HookOutput::StopBlock { .. }
                ),
                "a supervising PM must not park while the snapshot keeps changing (cycle at {now})"
            );
            minute += 2;
        }
        let state = pm_registry::load_pm_loop_state(&state_path).expect("state");
        assert_eq!(
            state.consecutive_continuations, 0,
            "cycles with changing unconsumed observations are not empty cycles"
        );
    }

    /// SPEC #4093 AC-12 (Issue #3879): a running launch whose snapshot never
    /// changes is not supervision work. Each identical cycle counts as empty,
    /// the directive tells the PM to skip live GitHub reads, and the cap parks
    /// the loop instead of burning quota on the same snapshot forever.
    #[test]
    fn unchanged_snapshot_counts_as_empty_even_while_a_launch_runs() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let state_path =
            pm_registry::pm_loop_state_path_for_pm_worktree(&worktree).expect("pm loop state path");
        let prefs_path = state_path
            .parent()
            .expect("project state dir")
            .join("issue-monitor.json");
        let mut monitor = crate::SchedulerState::with_prefs(
            crate::SchedulerConfig::default(),
            crate::load_scheduler_prefs(&prefs_path).expect("prefs"),
        );
        crate::scan_scheduler_candidates(
            &mut monitor,
            &[fixture_issue(42)],
            "2026-08-10T00:00:00Z",
        );
        monitor.complete_active_launch(42, "tab-1::agent-1");
        crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).expect("save prefs");

        let first = handle_at(
            &worktree,
            "2026-08-10T01:00:00Z",
            false,
            Some(FIXTURE_PM_SESSION),
        );
        assert!(
            matches!(first, HookOutput::StopBlock { .. }),
            "the first look at a snapshot is a cycle"
        );
        let second = handle_at(
            &worktree,
            "2026-08-10T01:02:00Z",
            false,
            Some(FIXTURE_PM_SESSION),
        );
        match &second {
            HookOutput::StopBlock { reason, .. } => {
                assert!(
                    reason.contains("snapshot is unchanged since the previous cycle"),
                    "the PM is told to skip live GitHub reads: {reason}"
                );
                let concern_duty = reason
                    .find("concern.list")
                    .expect("an unchanged Monitor snapshot still requires Concern supervision");
                let early_end = reason
                    .find("end the cycle unless")
                    .expect("fixture must exercise the unchanged-snapshot early-end clause");
                let task_duty = reason
                    .find("pm.request_tasks.read")
                    .expect("an unchanged Monitor snapshot still requires task reconciliation");
                assert!(
                    concern_duty < early_end,
                    "Concern duties must run before the unchanged-snapshot early end: {reason}"
                );
                assert!(
                    task_duty < early_end,
                    "task reconciliation must run before the unchanged-snapshot early end: {reason}"
                );
                assert!(
                    reason.contains("finish the Concern and request-task duties above"),
                    "unchanged Monitor state must not skip saved requests: {reason}"
                );
                assert!(
                    reason[early_end..].contains("or saved requests name an action"),
                    "saved requests can also prevent the unchanged-cycle early end: {reason}"
                );
            }
            other => panic!("second identical cycle still continues once: {other:?}"),
        }
        let state = pm_registry::load_pm_loop_state(&state_path).expect("state");
        assert_eq!(
            state.consecutive_continuations, 1,
            "the identical cycle spent one unit of the park budget"
        );

        let mut minute = 4;
        let mut parked = false;
        for _ in 0..PM_LOOP_MAX_CONSECUTIVE + 2 {
            let now = format!("2026-08-10T01:{minute:02}:00Z");
            if matches!(
                handle_at(&worktree, &now, false, Some(FIXTURE_PM_SESSION)),
                HookOutput::Silent
            ) {
                parked = true;
                break;
            }
            minute += 2;
        }
        assert!(parked, "identical cycles reach the cap and park the loop");
    }

    /// FR-110 (T-204): with nothing unconsumed the cap still parks the PM —
    /// the empty-cycle brake is unchanged.
    #[test]
    fn park_counting_still_caps_truly_empty_cycles() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        let mut minute = 0;
        let mut blocks = 0;
        for _ in 0..20 {
            let now = format!("2026-08-10T02:{minute:02}:00Z");
            if matches!(
                handle_at(&worktree, &now, false, Some(FIXTURE_PM_SESSION)),
                HookOutput::StopBlock { .. }
            ) {
                blocks += 1;
            }
            minute += 2;
        }
        assert_eq!(blocks, 12, "truly empty cycles must still park at the cap");
    }
}
