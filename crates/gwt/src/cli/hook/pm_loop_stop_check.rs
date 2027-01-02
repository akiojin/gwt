//! What a round of supervision starts with, and what the end of a PM turn
//! settles (SPEC-3431 FR-012 / FR-035, pm-agent FR-226).
//!
//! gwt itself wakes the PM when something changed or the interval has passed
//! (`pm_quiet`). So a turn that ended starts no other one: the PM answers, and
//! rests until there is something to do. The rules of a round come with the
//! prompt that asks for it.

use std::{io, path::Path};

use super::pm_told;
use crate::pm_registry::{self, PmLoopState};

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
/// Stamp the conversation clock for T-093, and give a round its rules.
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
    let is_round = handle_user_prompt_submit_at(
        worktree,
        &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds(),
        input,
    );
    let session = crate::cli::pm::ambient_session_id();
    let rules = is_round
        .then(|| round_rules(worktree, input, session.as_deref()))
        .flatten();
    Ok(match (refresh_context, rules) {
        (Some(context), Some(rules)) => Some(format!("{context}\n\n{rules}")),
        (context, rules) => context.or(rules),
    })
}

/// Who a prompt is from, for the round that may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prompt {
    /// gwt asks for a round of supervision.
    Round,
    /// Other words of gwt or of the tool: a message, an idle agent, the end of
    /// a background task.
    Notice,
    Person,
}

fn prompt_text(input: &str) -> String {
    let input = serde_json::from_str::<serde_json::Value>(input).unwrap_or_default();
    input["prompt"].as_str().unwrap_or_default().to_owned()
}

fn prompt_of(input: &str, before: &PmLoopState) -> Prompt {
    let prompt = prompt_text(input);
    if prompt.trim().is_empty() {
        // Some tools name no text. The first prompt after a wake is the wake.
        return if before.in_round && before.last_wake_at.is_some() {
            Prompt::Round
        } else {
            Prompt::Person
        };
    }
    // Claude Code wraps what was pasted. Words behind it are a person's.
    let text = pm_registry::split_provider_paste_envelope(&prompt)
        .filter(|(_, rest)| rest.trim().is_empty())
        .map_or(prompt.as_str(), |(pasted, _)| pasted)
        .trim();
    let asks_for_a_round = [
        pm_registry::PM_PERIODIC_WAKE_INSTRUCTION,
        pm_registry::PM_AGAIN_WAKE_INSTRUCTION,
        pm_registry::PM_STILL_WAKE_INSTRUCTION,
        pm_registry::PM_ACTIVITY_WAKE_PREFIX,
    ]
    .iter()
    .any(|start| text.starts_with(start));
    if asks_for_a_round && text.lines().count() == 1 {
        Prompt::Round
    } else if crate::pm_conversation::internal_prompt(&prompt) {
        Prompt::Notice
    } else {
        Prompt::Person
    }
}

/// Whether the prompt asks for a round of supervision.
fn handle_user_prompt_submit_at(worktree: &Path, now: &str, input: &str) -> bool {
    if !super::is_resident_pm_worktree(worktree) {
        return false;
    }
    let Some(state_path) = pm_registry::pm_loop_state_path_for_pm_worktree(worktree) else {
        return false;
    };
    let before = pm_registry::load_pm_loop_state(&state_path).unwrap_or_default();
    let prompt = prompt_of(input, &before);
    let _ = pm_registry::save_pm_loop_state(
        &state_path,
        &PmLoopState {
            last_user_prompt_at: Some(now.to_string()),
            in_round: match prompt {
                Prompt::Round => true,
                Prompt::Notice => before.in_round,
                Prompt::Person => false,
            },
            round_cut_short: match prompt {
                // This round looks at everything again.
                Prompt::Round => false,
                Prompt::Notice => before.round_cut_short,
                Prompt::Person => before.round_cut_short || before.in_round,
            },
            ..PmLoopState::default()
        },
    );
    prompt == Prompt::Round
}

/// The rules of one round: in full once in a conversation, and then only named
/// (common-pm-per-terminal FR-036).
fn round_rules(worktree: &Path, input: &str, session: Option<&str>) -> Option<String> {
    let project_state = worktree.parent()?.parent()?.join("project-state");
    let prefs = crate::load_scheduler_prefs(&project_state.join("issue-monitor.json")).ok();
    let mut now = Vec::new();
    if let Some(prefs) = &prefs {
        if prefs.start_gate.waits_for_first_order() {
            now.push(pm_registry::PM_FIRST_ORDER_WAKE_CLAUSE);
        }
    }
    if prompt_text(input).contains(pm_registry::PM_AGAIN_WAKE_INSTRUCTION) {
        now.push(
            "The monitor snapshot is unchanged since the previous round: do not spend live GitHub \
             reads on it (no `pr.list refresh:true`, no `issue.view refresh:true`); reuse the \
             cached inventory, finish the Concern and request-task duties, and end the round \
             unless the stalled-item inventory or saved requests name an action.",
        );
    }
    let rules = rules_in_full();
    let named = pm_told::holds(session, pm_told::RESIDENT_LOOP, &rules);
    pm_told::gave(session, pm_told::RESIDENT_LOOP, &rules, !named);
    let mut text = if named { rules_by_name() } else { rules };
    for clause in now {
        text.push(' ');
        text.push_str(clause);
    }
    Some(text)
}

fn rules_in_full() -> String {
    format!(
        "Resident PM loop: run this one round, then stop; gwt wakes you for the next one. \
         {execution_clause} \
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
         {assignment_clause} {request_task_clause} Run `concern.list`, execute the stored measurement for every `open` and `fix_landed` \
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
         If nothing is actionable after request-task reconciliation, stop.",
        steering_clause = pm_registry::PM_STEERING_CLAUSE,
        execution_clause = pm_registry::PM_GWTD_EXECUTION_CLAUSE,
        request_task_clause = pm_registry::PM_REQUEST_TASK_WAKE_CLAUSE,
        assignment_clause = pm_registry::PM_ASSIGNMENT_WAKE_CLAUSE,
        clause = pm_registry::PM_CYCLE_REPORTING_CLAUSE,
    )
}

/// The prompt that asks for the round carries the steering, reading and
/// reporting clauses itself.
fn rules_by_name() -> String {
    format!(
        "Run this round by the \"Resident PM loop\" rules given in full earlier in this \
         conversation, then stop. They still hold, all of them. If you no longer see them, read \
         `references/resident-loop.md`, `references/pr-inventory.md` and \
         `references/agent-supervision.md` of the `gwt-pm` skill before you act. \
         {assignment_clause} Run `concern.list` and measure with `concern.measure`. Never close \
         an idle agent on the count alone, and never auto-close a PR.",
        assignment_clause = pm_registry::PM_ASSIGNMENT_WAKE_CLAUSE,
    )
}

/// The end of a PM turn. It starts no other turn (pm-agent FR-226).
///
/// `current_session` is the caller's Session id, resolved once by the hook
/// dispatcher. It is injected rather than read here so this gate stays a pure
/// function of its inputs — the process-global environment is shared by every
/// test in the binary, and reading it from inside made two tests race each
/// other's `GWT_SESSION_ID` under CI parallelism.
pub fn handle_stop(worktree: &Path, current_session: Option<&str>) {
    if !super::is_resident_pm_worktree(worktree) {
        return;
    }
    let Some(state_path) = pm_registry::pm_loop_state_path_for_pm_worktree(worktree) else {
        return;
    };
    let Some(project_state) = state_path.parent() else {
        return;
    };
    let pm_prefs_path = project_state.join("agents.json");
    // Issue #3607: the turn belongs to the *registered* PM. This gate keys on
    // the worktree's path shape alone, and a PM that `pm.stop` retired, or that
    // another PM superseded, settles nothing here. A caller with no ambient
    // identity is left alone.
    if let Some(caller_session) = current_session
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !pm_registry::session_is_registered_pm(&pm_prefs_path, caller_session) {
            return;
        }
    }
    owe_a_round_that_was_cut_short(&state_path, project_state);
    let monitor_enabled = crate::load_scheduler_prefs(&project_state.join("issue-monitor.json"))
        .is_ok_and(|prefs| prefs.enabled);
    let paused =
        pm_registry::load_pm_prefs(&pm_prefs_path).map_or(true, |prefs| prefs.settings.paused);
    if !monitor_enabled || paused {
        return;
    }
    // The model turn has completed. This is the only Stop-side mutation
    // boundary; wake selection never fetches or repoints the worktree. What
    // became of it is recorded, and the next prompt says it.
    if let Err(error) = refresh_at_safe_boundary(worktree) {
        tracing::warn!(%error, "the resident PM worktree was not refreshed after the turn");
    }
}

/// The user's words ended a round before its last step. gwt asks for it again
/// at the next tick, as if nobody had looked.
fn owe_a_round_that_was_cut_short(state_path: &Path, project_state: &Path) {
    let Ok(mut state) = pm_registry::load_pm_loop_state(state_path) else {
        return;
    };
    if !state.in_round && !state.round_cut_short {
        return;
    }
    if state.round_cut_short {
        if let Some(project) = project_state.parent() {
            crate::pm_quiet::missed_in(project);
        }
    }
    state.in_round = false;
    state.round_cut_short = false;
    if let Err(error) = pm_registry::save_pm_loop_state(state_path, &state) {
        tracing::warn!(%error, "the end of a PM round was not kept");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    /// The Session the fixture's PM is registered as.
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

    fn register_fixture_pm(worktree: &Path) {
        let project = worktree.parent().and_then(Path::parent).unwrap();
        pm_registry::mutate_pm_prefs(&project.join("project-state/agents.json"), |prefs| {
            prefs.registration = Some(pm_registry::PmRegistration {
                session_id: FIXTURE_PM_SESSION.to_string(),
                agent_id: "claude".to_string(),
                worktree_path: worktree.display().to_string(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            });
        })
        .expect("register the fixture PM");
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

    /// Issue #3607 AC-5: a PM that `pm.stop` retired, or that another one
    /// superseded, settles nothing at its Stop any more.
    #[test]
    fn only_the_registered_pm_settles_a_turn() {
        let (_env_lock, _home, _repo, worktree, target) = pm_refresh_fixture();
        register_fixture_pm(&worktree);
        let before = run_git(&worktree, &["rev-parse", "HEAD"]);
        assert_ne!(before, target);
        handle_stop(&worktree, Some("some-other-session"));
        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), before);
        handle_stop(&worktree, Some(FIXTURE_PM_SESSION));
        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), target);
    }

    fn submit(worktree: &Path, prompt: &str) -> Option<String> {
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, FIXTURE_PM_SESSION);
        let input = serde_json::json!({ "prompt": prompt }).to_string();
        handle_user_prompt_submit(worktree, &input).unwrap()
    }

    /// What a round of supervision is told, beside the prompt itself.
    fn round(worktree: &Path) -> String {
        submit(worktree, &crate::pm_quiet::Reason::Round.instruction()).unwrap_or_default()
    }

    /// pm-agent FR-226: the rules of a round come with the prompt that asks
    /// for it, and with no other.
    #[test]
    fn only_a_prompt_for_a_round_brings_its_rules() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let is_round =
            |prompt: &str| submit(&worktree, prompt).is_some_and(|text| text.contains(" round"));
        let again = crate::pm_quiet::Reason::Again.instruction();
        assert!(is_round(&format!("{again} Read the plan too.")));
        let pasted =
            format!("\n\n<pasted_content id=\"c676\">\n{again}\n</pasted_content id=\"c676\">\n");
        let notice = "<task-notification>\n<task-id>1</task-id>\n<status>completed</status>\n<summary>Done</summary>\n</task-notification>";
        assert!(!is_round(&format!("{pasted}How is it going?")));
        assert!(is_round(&pasted));
        assert!(!is_round(notice), "it goes on with that round");
        assert!(is_round(&crate::pm_quiet::Reason::Round.instruction()));
        assert!(is_round(&crate::pm_quiet::Reason::Still.instruction()));
        assert!(is_round(&format!(
            "{}#1: failed). Reconcile now: read it.",
            pm_registry::PM_ACTIVITY_WAKE_PREFIX
        )));
        assert!(!is_round(&format!("{again}\nHow is it going?")));
        assert!(!is_round("How is it going?"));

        // A tool that names no text: the wake itself said that it is a round.
        let woken = PmLoopState {
            last_wake_at: Some("2026-08-08T00:00:00Z".into()),
            in_round: true,
            ..PmLoopState::default()
        };
        let path = pm_registry::pm_loop_state_path_for_pm_worktree(&worktree).unwrap();
        pm_registry::save_pm_loop_state(&path, &woken).unwrap();
        assert!(is_round(""));
        assert!(!is_round(""), "the next prompt is a person's");
    }

    /// pm-agent FR-225, FR-226: the user's words end a round before its last
    /// step, and gwt asks for that round again.
    #[test]
    fn a_round_that_the_user_cut_short_is_asked_for_again() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let project = worktree.parent().and_then(Path::parent).unwrap();
        let seen = project.join("project-state/pm-quiet.json");
        let looked = || {
            std::fs::write(
                &seen,
                r#"{"snapshot":"seen","woken_at":"2026-08-08T00:00:00Z"}"#,
            )
            .unwrap();
        };
        let is_owed = || {
            let seen: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&seen).unwrap()).unwrap();
            seen.get("snapshot").is_none()
        };
        let stop = || handle_stop(&worktree, Some(FIXTURE_PM_SESSION));
        let notice = "<task-notification>\n<task-id>1</task-id>\n<status>completed</status>\n<summary>Done</summary>\n</task-notification>";

        // A round that reached its end is not.
        looked();
        round(&worktree);
        stop();
        submit(&worktree, "How is it going?");
        stop();
        assert!(!is_owed());

        for joined in [&["How is it going?"][..], &[notice, "And this?", notice]] {
            looked();
            round(&worktree);
            for prompt in joined {
                submit(&worktree, prompt);
            }
            assert!(!is_owed(), "the turn still runs");
            stop();
            assert!(is_owed(), "{joined:?}");
            looked();
            stop();
            assert!(!is_owed(), "once is enough");
        }

        // The next round looks at everything.
        looked();
        round(&worktree);
        submit(&worktree, "How is it going?");
        round(&worktree);
        stop();
        assert!(!is_owed());
    }

    /// A round reads at once and waits for no subscription.
    #[test]
    fn a_round_never_waits_for_the_subscription() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let reason = round(&worktree);
        assert_eq!(
            reason.matches("`daemon.subscribe`").count(),
            1,
            "the shared clause must be the single subscribe command authority; got: {reason}"
        );
        assert!(reason.contains("`params.timeout_seconds:5`"), "{reason}");
        assert!(!reason.contains("`params.timeout_seconds:60`"), "{reason}");
        assert!(reason.contains("background task"));
        assert!(reason.contains("do not wait for it"));
        assert!(reason.contains("immediately reconcile a fresh `issue.monitor.status` snapshot"));
    }

    /// common-pm-per-terminal FR-036: the rules go into a conversation once.
    #[test]
    fn a_later_round_names_the_rules_the_conversation_holds() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        let full = round(&worktree);
        assert!(full.contains("An orphan is a window"), "{full}");
        let named = round(&worktree);
        assert!(
            named.chars().count() * 3 < full.chars().count(),
            "{} of {}: {named}",
            named.chars().count(),
            full.chars().count()
        );
        for kept in [
            "\"Resident PM loop\" rules",
            "references/resident-loop.md",
            "Never close an idle agent on the count alone",
            "never auto-close a PR",
            pm_registry::PM_ASSIGNMENT_WAKE_CLAUSE,
        ] {
            assert!(named.contains(kept), "`{kept}` is missing: {named}");
        }
        // A conversation that starts again or was shortened holds them no more.
        pm_told::forget(Some(FIXTURE_PM_SESSION));
        assert!(round(&worktree).contains("An orphan is a window"));
        assert!(!round(&worktree).contains("An orphan is a window"));
    }

    /// SPEC #4093 AC-12 (Issue #3879): nothing changed since the last round,
    /// so this one spends no live GitHub reads. Its duties stay.
    #[test]
    fn a_round_without_news_spends_no_live_reads() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);
        assert!(!round(&worktree).contains("do not spend live GitHub reads"));
        let again = submit(&worktree, &crate::pm_quiet::Reason::Again.instruction()).unwrap();
        for kept in [
            "do not spend live GitHub reads",
            "finish the Concern and request-task duties",
            "or saved requests name an action",
        ] {
            assert!(again.contains(kept), "`{kept}` is missing: {again}");
        }
    }

    /// Issue #3632 AC-1/AC-6: the rules of a round carry the same reporting
    /// clause as the prompts that ask for one rather than a wording of their own.
    #[test]
    fn a_round_reports_only_when_it_changed_something() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        let reason = round(&worktree);
        assert!(
            reason.contains("pm.request_tasks.read"),
            "a round must reconcile saved requests: {reason}"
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
            "the round must carry the shared clause; got: {reason}"
        );
        assert!(
            !reason.contains("report milestones to the user as a digest"),
            "the round must not carry its own report wording; got: {reason}"
        );
        assert!(
            reason.contains("issue.monitor.status"),
            "FR-3: the cycle itself is still driven in full; got: {reason}"
        );
        assert!(
            reason.contains(pm_registry::PM_GWTD_EXECUTION_CLAUSE),
            "the round must carry the canonical gwtd execution-isolation clause verbatim; got: {reason}"
        );
        assert!(
            reason.contains("`pr.list`"),
            "Issue #3781: the round must inventory open PRs; got: {reason}"
        );
        assert!(
            reason.contains("never auto-close"),
            "Issue #3781: close proposals stay in the digest; got: {reason}"
        );
    }

    /// Issue #3791 / SPEC-3431 FR-151/154: a round is a driver, not a passive
    /// snapshot: supervision goes on and one thing moves.
    #[test]
    fn a_round_inventories_and_advances_stalled_work() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        let reason = round(&worktree);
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
                "the round is missing `{phrase}`; got: {reason}"
            );
        }
        assert!(reason.contains(pm_registry::PM_CYCLE_REPORTING_CLAUSE));
        assert!(!reason.contains("Re-report every unresolved wait in every cycle"));
        assert!(!reason.contains("Only an empty stalled-item inventory may end silently"));
        assert!(reason.contains(pm_registry::PM_GWTD_EXECUTION_CLAUSE));
        assert!(
            reason.contains(pm_registry::PM_STEERING_CLAUSE),
            "Issue #3767: the round must carry the shared steering clause verbatim; got: {reason}"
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
    fn the_end_of_a_turn_refreshes_the_pm_worktree() {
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

        handle_stop(&worktree, None);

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

    /// Monitor off or a paused PM = a parked project: its Stop changes nothing.
    #[test]
    fn a_parked_project_keeps_its_checkout() {
        let (_env_lock, _home, _repo, worktree, target) = pm_refresh_fixture();
        register_fixture_pm(&worktree);
        let state = worktree.parent().and_then(Path::parent).unwrap();
        let prefs_path = state.join("project-state/issue-monitor.json");
        let pm_prefs = state.join("project-state/agents.json");
        let watch = |enabled| {
            let mut prefs = crate::load_scheduler_prefs(&prefs_path).expect("prefs");
            prefs.enabled = enabled;
            crate::save_scheduler_prefs(&prefs_path, &prefs).expect("save");
        };
        let pause = |paused| {
            pm_registry::mutate_pm_prefs(&pm_prefs, |prefs| prefs.settings.paused = paused)
                .expect("pause");
        };
        let head_after_stop = || {
            handle_stop(&worktree, Some(FIXTURE_PM_SESSION));
            run_git(&worktree, &["rev-parse", "HEAD"])
        };
        watch(false);
        assert_ne!(head_after_stop(), target);
        watch(true);
        pause(true);
        assert_ne!(head_after_stop(), target);
        pause(false);
        assert_eq!(head_after_stop(), target);
    }

    /// The wake path defers to a prompt that came just now.
    #[test]
    fn user_prompt_submit_stamps_the_conversation_clock() {
        let (_env_lock, home, _repo, worktree) = pm_fixture();
        let _guard = set_fixture_gwt_home(&home);

        handle_user_prompt_submit_at(&worktree, "2026-08-08T00:00:30Z", "{}");

        let state_path =
            pm_registry::pm_loop_state_path_for_pm_worktree(&worktree).expect("pm loop state path");
        let state = pm_registry::load_pm_loop_state(&state_path).expect("state");
        assert_eq!(
            state.last_user_prompt_at.as_deref(),
            Some("2026-08-08T00:00:30Z")
        );
    }
}
