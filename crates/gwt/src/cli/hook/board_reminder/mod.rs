//! `gwtd hook board-reminder <event>` — intent-boundary reminder and
//! cross-agent Board read injection for SPEC-1974 Phase 8 (US-6 / US-7).
//!
//! SessionStart and UserPromptSubmit emit Claude Code / Codex
//! `hookSpecificOutput.additionalContext`, which is injected into the
//! agent's context. `Stop` emits top-level `systemMessage` because
//! Claude Code rejects `hookSpecificOutput` on Stop, so that reminder is
//! user-facing rather than agent-injected. PreToolUse / PostToolUse
//! remain silent: tool-level events are not intent boundaries.
//!
//! Module layout (SPEC-1974 Phase 10 module restructure):
//!
//! - `texts`: reminder string constants, caps, windows, and the
//!   `FOR_YOU_MARKER` (FR-043 single source of truth)
//! - `plan`: pure planning core ([`ReminderInputs`], [`ReminderPlan`],
//!   [`plan_reminder`]) — no IO
//! - `format`: entry-line formatting and self-target detection
//! - this module (`mod.rs`): IO wrapper that loads disk state, calls the
//!   pure planner, and writes the JSON envelope to stdout

mod format;
mod issue_context;
mod plan;
mod texts;

use gwt_core::timestamp::UtcTimestamp;

use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::board_provider::load_prompt_reminder_for_repo_hash;
use gwt_agent::{Session, GWT_SESSION_ID_ENV};
#[cfg(test)]
use gwt_core::coordination::{load_reminders_state, write_reminders_state};
use gwt_core::coordination::{
    load_reminders_state_for_repo_hash, write_reminders_state_for_repo_hash, BoardEntryKind,
    PromptBoardRead, PromptBoardReadRequest, RemindersState,
};
use gwt_core::workspace_projection::WorkspaceProjection;

/// SPEC-2359 Phase U-9 (FR-178): minimum number of consecutive
/// UserPromptSubmit turns with an unchanged `title_summary` before the
/// stale reminder fires. Tuned conservatively to avoid reminder fatigue.
const TITLE_SUMMARY_STALE_TURN_THRESHOLD: u32 = 8;

/// Minimum unchanged-progress turns before the cumulative progress summary is
/// considered stale. Lower than title-summary because progress summary is
/// expected to evolve during implementation/verification, not only on scope
/// changes.
const PROGRESS_SUMMARY_STALE_TURN_THRESHOLD: u32 = 4;

/// Issue #2987: throttle window for the memory-update reminder. After the
/// reminder fires it stays silent for this many hours, then fires again, so a
/// long session does not pay the reminder on every UserPromptSubmit turn.
const MEMORY_REMINDER_THROTTLE_WINDOW_HOURS: i64 = 6;

use super::context::HookContext;
use super::{HookError, HookEvent, HookOutput, IntentBoundaryEvent};
use crate::board_audience::current_session_board_scope_from_projection;

// The former 25ms budget also expired on a bounded debug read under
// concurrent host load. Keep a 100ms ceiling inside the 200ms prompt budget;
// limiting decoded rows is what makes the successful read independent of size.
const USER_PROMPT_SUBMIT_BOARD_READ_DEADLINE: Duration = Duration::from_millis(100);

pub(super) use format::{with_short_post_rules, without_oldest_posts};
pub use plan::{plan_reminder, ReminderInputs, ReminderPlan};

use plan::plan_event;
use texts::{redundancy_window, session_start_window};

pub fn handle(event: &str) -> Result<(), HookError> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let output = handle_with_input(event, &input)?;
    output.serialize_to(&mut io::stdout())
}

pub fn handle_with_input(event: &str, input: &str) -> Result<HookOutput, HookError> {
    let hook_event = HookEvent::read_from_str(input)?;
    let Some(_) = IntentBoundaryEvent::from_name(event) else {
        return Ok(HookOutput::Silent);
    };
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let Some(session) = current_session_from_env(&sessions_dir) else {
        return Ok(HookOutput::Silent);
    };
    let session = session_scoped_to_hook_cwd(session, hook_event.as_ref());
    handle_with_input_for_session(event, input, &session)
}

pub(crate) fn handle_with_input_for_session(
    event: &str,
    _input: &str,
    session: &Session,
) -> Result<HookOutput, HookError> {
    let Some(intent_event) = IntentBoundaryEvent::from_name(event) else {
        return Ok(HookOutput::Silent);
    };
    let Some(plan) = compute_plan(event, session, UtcTimestamp::now())? else {
        return Ok(HookOutput::Silent);
    };
    // The reading position and the throttle marks live in this sidecar, so it is
    // written however little of the prompt budget is left: a terminal that is
    // always late would otherwise repeat the same reminder on every prompt.
    // The write neither flushes nor outlives the deadline (Issue #3777).
    let written = timed_substage(event, "board-reminder/reminders-write", || {
        write_reminders_state_for_repo_hash(
            &session.worktree_path,
            session.repo_hash.as_deref(),
            &session.id,
            &plan.next_reminders,
        )
    });
    match written {
        Ok(()) => {}
        // Losing one update may repeat a reminder; failing the hook over it
        // would cost the agent the whole prompt.
        Err(error) if event == "UserPromptSubmit" => {
            tracing::warn!(?error, "reminder sidecar write failed");
        }
        Err(error) => return Err(error.into()),
    }
    debug_assert_eq!(intent_event, plan_event(&plan.output));
    Ok(name_the_pm_reminder_it_holds(plan.output, &session.id))
}

/// The Project Manager keeps its reminder in full once in a conversation.
fn name_the_pm_reminder_it_holds(output: HookOutput, session: &str) -> HookOutput {
    use super::pm_told;
    match output {
        HookOutput::HookSpecificAdditionalContext { event, text }
            if text.contains(texts::PM_REMINDER) =>
        {
            let session = Some(session);
            let named = pm_told::holds(session, pm_told::REMINDER, texts::PM_REMINDER);
            pm_told::gave(session, pm_told::REMINDER, texts::PM_REMINDER, !named);
            let text = if named {
                text.replace(texts::PM_REMINDER, texts::PM_REMINDER_NAMED)
            } else {
                text
            };
            HookOutput::hook_specific_additional_context(event, text)
        }
        other => other,
    }
}

pub fn is_intent_boundary(event: &str) -> bool {
    IntentBoundaryEvent::from_name(event).is_some()
}

fn current_session_from_env(sessions_dir: &Path) -> Option<Session> {
    let session_id = gwt_core::env::var_os(GWT_SESSION_ID_ENV)?;
    let path = sessions_dir.join(format!("{}.toml", session_id.to_string_lossy()));
    if !path.exists() {
        return None;
    }
    match Session::load(&path) {
        Ok(session) => Some(session),
        Err(error) => {
            crate::cli::hook::diagnostics::stderr_line(format_args!(
                "gwtd hook board-reminder: failed to load session metadata {}: {error}",
                path.display()
            ));
            None
        }
    }
}

fn session_scoped_to_hook_cwd(mut session: Session, hook_event: Option<&HookEvent>) -> Session {
    let Some(cwd) = hook_event.and_then(|event| hook_cwd_path(event.cwd.as_deref())) else {
        return session;
    };
    if crate::pm_registry::pm_worktree_for_runtime_dir(&cwd).is_some() {
        // Runtime discovery must not replace the persisted project's identity.
        // A payload naming another PM's runtime does not transfer authority.
        return session;
    }
    session.worktree_path = cwd;
    session.repo_hash =
        gwt_core::repo_hash::detect_repo_hash(&session.worktree_path).map(|hash| hash.to_string());
    session
}

fn hook_cwd_path(cwd: Option<&str>) -> Option<PathBuf> {
    let value = cwd.map(str::trim).filter(|value| !value.is_empty())?;
    let path = PathBuf::from(value);
    let path = if path.is_absolute() {
        path
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    if !path.exists() {
        return None;
    }
    Some(dunce::canonicalize(&path).unwrap_or(path))
}

/// Build the OR-match key list for self-targeted entry detection
/// (SPEC-1974 FR-041). Includes legacy raw target keys and typed
/// mention keys so `target_owners` and `mentions` stay backward-compatible.
fn build_self_match_keys(session: &Session) -> Vec<String> {
    let mut keys = Vec::with_capacity(6);
    if !session.id.trim().is_empty() {
        keys.push(session.id.clone());
        keys.push(format!("session:{}", session.id));
    }
    if !session.branch.trim().is_empty() {
        keys.push(session.branch.clone());
        keys.push(format!("branch:{}", session.branch));
    }
    if !session.display_name.trim().is_empty() {
        keys.push(session.display_name.clone());
    }
    let agent_command = session.agent_id.command();
    if !agent_command.trim().is_empty() {
        keys.push(format!("agent:{agent_command}"));
    }
    keys
}

fn agent_title_summary_missing_in_projection(
    session: &Session,
    projection: Option<&WorkspaceProjection>,
) -> Result<bool, HookError> {
    // Issue #3984: an independent-review dispatch window owns no Workspace
    // Work, so `workspace.update` is permanently rejected there — the same
    // unfollowable-instruction case as the detached-HEAD probe below, only
    // known up front from the launch marker instead of from git.
    if crate::scheduler_review::review_dispatch_session_active() {
        return Ok(false);
    }
    // Issue #4442: the resident PM window is the other `suppress_execution_control`
    // session, and the title instruction is just as unfollowable there — see
    // `pm_registry::pm_identity_exempt_session` for why neither `workspace.update`
    // nor `workspace.ensure` can ever succeed in it.
    if crate::pm_registry::pm_identity_exempt_session_for_worktree(&session.worktree_path) {
        return Ok(false);
    }
    // Issue #3777 AC-1: the projection is the caller's single snapshot — this
    // hot path must not re-read it per prompt.
    if !title_summary_missing_in_projection(projection, &session.id) {
        return Ok(false);
    }
    // Issue #3491: a detached-HEAD worktree has no branch, so it has no
    // Workspace identity and every `workspace.update` against it is
    // permanently rejected. Demanding a title-summary there re-injects an
    // instruction the agent cannot follow on every single turn. gwt's own
    // ephemeral intake worktrees are branchless by design, so this is a state
    // gwt creates itself — stay silent instead of nagging. Probed only once
    // the title is actually missing, so the common path costs no git call.
    Ok(!crate::agent_project_state::worktree_head_is_detached(
        &session.worktree_path,
    ))
}

#[cfg(test)]
fn agent_title_summary_missing(session: &Session) -> Result<bool, HookError> {
    let project_state_root = crate::agent_project_state::canonical_project_state_root_for_session(
        session,
        &session.worktree_path,
    );
    let projection =
        gwt_core::workspace_projection::load_workspace_projection(&project_state_root)?;
    agent_title_summary_missing_in_projection(session, projection.as_ref())
}

/// Pure decision for whether `session_id`'s agent still needs a `title_summary`.
///
/// SPEC-2359 Phase W-11 (US-58 / US-46 / FR-179): the title reminder must also
/// fire for Unassigned agents. Start Work / standalone agents are Unassigned
/// yet still need a purpose title; with the prompt-derivation path removed
/// (W-11), an `is_unassigned()` early-return would leave them with neither a
/// derived title nor a reminder. (The derivation path dropped the same guard
/// under US-46/FR-179 for the same reason.) A missing projection or an
/// unregistered session is treated as "not missing" so the reminder only
/// fires once the agent is actually present in the projection.
fn title_summary_missing_in_projection(
    projection: Option<&gwt_core::workspace_projection::WorkspaceProjection>,
    session_id: &str,
) -> bool {
    let Some(projection) = projection else {
        return false;
    };
    let Some(agent) = projection.latest_agent_for_session(session_id) else {
        return false;
    };
    agent
        .title_summary
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .is_none()
}

fn append_title_summary_required_context(
    output: HookOutput,
    event: IntentBoundaryEvent,
    missing: bool,
    language: &str,
) -> HookOutput {
    if !missing || event == IntentBoundaryEvent::Stop {
        return output;
    }
    let required = texts::title_summary_required_reminder(language);
    match output {
        // SPEC-2359 Phase W-11 (US-58 / FR-347): prepend so the
        // purpose instruction precedes the board reminder; the pane naming
        // instruction is prepended after both.
        HookOutput::HookSpecificAdditionalContext { event, text } => {
            HookOutput::hook_specific_additional_context(event, format!("{required}\n\n{text}"))
        }
        // Inject even when there is no board reminder this turn, so a fresh
        // agent's first UserPromptSubmit always carries the title instruction.
        HookOutput::Silent => HookOutput::hook_specific_additional_context(event, required),
        other => other,
    }
}

fn prepend_pane_name_first_action_context(
    output: HookOutput,
    event: IntentBoundaryEvent,
) -> HookOutput {
    if event == IntentBoundaryEvent::Stop {
        return output;
    }
    let required = gwt_skills::coordination_guidance::PANE_NAME_FIRST_ACTION_GUIDANCE_EN;
    match output {
        HookOutput::HookSpecificAdditionalContext { event, text } => {
            HookOutput::hook_specific_additional_context(event, format!("{required}\n{text}"))
        }
        HookOutput::Silent => HookOutput::hook_specific_additional_context(event, required),
        other => other,
    }
}

/// SPEC-2359 Phase U-9 (FR-178): observe the current agent's
/// `title_summary` and `current_focus` against the previously persisted
/// reminder state, returning the updated state plus a `stale` flag that
/// is true only on UserPromptSubmit when the title has stayed unchanged
/// for at least [`TITLE_SUMMARY_STALE_TURN_THRESHOLD`] turns AND
/// `current_focus` drifted within that window. Empty / unset title is
/// owned by the empty-trigger reminder path and never triggers stale.
fn compute_title_summary_stale_state(
    event: IntentBoundaryEvent,
    projection: Option<&WorkspaceProjection>,
    session_id: &str,
    current_state: &RemindersState,
) -> (bool, RemindersState) {
    let mut new_state = current_state.clone();
    if event != IntentBoundaryEvent::UserPromptSubmit {
        return (false, new_state);
    }
    let Some(projection) = projection else {
        return (false, new_state);
    };
    let Some(agent) = projection.latest_agent_for_session(session_id) else {
        return (false, new_state);
    };
    let current_title = agent
        .title_summary
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let current_focus = agent
        .current_focus
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    let Some(title) = current_title else {
        // Empty title is owned by the empty-trigger required reminder.
        // Reset stale-detection state so the counter does not bleed
        // across an empty → re-set cycle.
        new_state.last_title_summary_seen = None;
        new_state.unchanged_turn_count = 0;
        new_state.phase_changed_in_window = false;
        new_state.last_current_focus_seen = current_focus;
        return (false, new_state);
    };

    if new_state.last_title_summary_seen.as_ref() == Some(&title) {
        new_state.unchanged_turn_count = new_state.unchanged_turn_count.saturating_add(1);
        if new_state.last_current_focus_seen != current_focus {
            new_state.phase_changed_in_window = true;
        }
    } else {
        new_state.last_title_summary_seen = Some(title);
        new_state.unchanged_turn_count = 0;
        new_state.phase_changed_in_window = false;
    }
    new_state.last_current_focus_seen = current_focus;

    let stale = new_state.unchanged_turn_count >= TITLE_SUMMARY_STALE_TURN_THRESHOLD
        && new_state.phase_changed_in_window;
    (stale, new_state)
}

fn append_title_summary_stale_context(
    output: HookOutput,
    event: IntentBoundaryEvent,
    stale: bool,
) -> HookOutput {
    if !stale || event != IntentBoundaryEvent::UserPromptSubmit {
        return output;
    }
    let stale_text = texts::TITLE_SUMMARY_STALE_REMINDER;
    match output {
        HookOutput::HookSpecificAdditionalContext { event, text } => {
            HookOutput::hook_specific_additional_context(event, format!("{text}\n\n{stale_text}"))
        }
        HookOutput::Silent => {
            HookOutput::hook_specific_additional_context(event, stale_text.to_string())
        }
        other => other,
    }
}

fn progress_summary_focus_signal(
    projection: &WorkspaceProjection,
    session_id: &str,
) -> Option<String> {
    let agent_focus = projection
        .latest_agent_for_session(session_id)
        .and_then(|agent| agent.current_focus.as_deref());
    let parts = [
        agent_focus,
        projection.summary.as_deref(),
        projection.next_action.as_deref(),
        Some(projection.status_text.as_str()),
    ];
    let joined = parts
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (!joined.is_empty()).then_some(joined)
}

fn compute_progress_summary_state(
    event: IntentBoundaryEvent,
    projection: Option<&WorkspaceProjection>,
    session_id: &str,
    current_state: &RemindersState,
) -> (bool, bool, RemindersState) {
    let mut new_state = current_state.clone();
    let Some(projection) = projection else {
        return (false, false, new_state);
    };
    let current_progress = projection
        .progress_summary
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let current_signal = progress_summary_focus_signal(projection, session_id);

    if current_progress.is_none() {
        new_state.last_progress_summary_seen = None;
        new_state.progress_summary_unchanged_turn_count = 0;
        new_state.progress_focus_changed_in_window = false;
        new_state.last_progress_focus_seen = current_signal;
        return (
            matches!(
                event,
                IntentBoundaryEvent::UserPromptSubmit | IntentBoundaryEvent::Stop
            ),
            false,
            new_state,
        );
    }

    if event != IntentBoundaryEvent::UserPromptSubmit {
        new_state.last_progress_summary_seen = current_progress;
        new_state.last_progress_focus_seen = current_signal;
        return (false, false, new_state);
    }

    let progress = current_progress.expect("checked above");
    if new_state.last_progress_summary_seen.as_ref() == Some(&progress) {
        new_state.progress_summary_unchanged_turn_count = new_state
            .progress_summary_unchanged_turn_count
            .saturating_add(1);
        if new_state.last_progress_focus_seen != current_signal {
            new_state.progress_focus_changed_in_window = true;
        }
    } else {
        new_state.last_progress_summary_seen = Some(progress);
        new_state.progress_summary_unchanged_turn_count = 0;
        new_state.progress_focus_changed_in_window = false;
    }
    new_state.last_progress_focus_seen = current_signal;
    let stale = new_state.progress_summary_unchanged_turn_count
        >= PROGRESS_SUMMARY_STALE_TURN_THRESHOLD
        && new_state.progress_focus_changed_in_window;
    (false, stale, new_state)
}

fn append_progress_summary_context(
    output: HookOutput,
    event: IntentBoundaryEvent,
    missing: bool,
    stale: bool,
) -> HookOutput {
    if !missing && !stale {
        return output;
    }
    let reminder = texts::progress_summary_reminder(stale, event == IntentBoundaryEvent::Stop);
    match output {
        HookOutput::HookSpecificAdditionalContext { event, text } => {
            HookOutput::hook_specific_additional_context(event, format!("{text}\n\n{reminder}"))
        }
        HookOutput::SystemMessage(text) => {
            HookOutput::system_message(format!("{text}\n\n{reminder}"))
        }
        HookOutput::Silent if event == IntentBoundaryEvent::Stop => {
            HookOutput::system_message(reminder.to_string())
        }
        HookOutput::Silent => {
            HookOutput::hook_specific_additional_context(event, reminder.to_string())
        }
        other => other,
    }
}

fn memory_source_present(worktree_path: &Path) -> bool {
    // SPEC-3214 (FR-007): the canonical memory log is the machine-local home
    // work-notes file; the repo-local and tasks/ files are legacy fallbacks.
    gwt_core::paths::gwt_work_notes_memory_path(worktree_path).is_file()
        || worktree_path.join(".gwt/work/memory.md").is_file()
        || worktree_path.join("tasks/memory.md").is_file()
        || worktree_path.join("tasks/lessons.md").is_file()
}

/// Issue #2987: throttle the memory-update reminder so it does not inject on
/// every UserPromptSubmit turn. Fires on the first encounter (no prior
/// timestamp) and again only after [`MEMORY_REMINDER_THROTTLE_WINDOW_HOURS`]
/// has elapsed, stamping the fire time into the reminder sidecar. SessionStart
/// never fires (initial onboarding guidance is owned by the SessionStart board
/// path). Stop shares the same throttle so it does not immediately re-nag right
/// after a UserPromptSubmit reminder. Throttling on our own persisted timestamp
/// (not `memory.md` mtime) keeps first-encounter and post-window turns firing
/// even across git operations that would reset file mtime.
fn compute_memory_reminder_state(
    event: IntentBoundaryEvent,
    present: bool,
    current_state: &RemindersState,
    now: UtcTimestamp,
) -> (bool, RemindersState) {
    let mut new_state = current_state.clone();
    if event == IntentBoundaryEvent::SessionStart {
        return (true, new_state);
    }
    if !present {
        return (true, new_state);
    }
    let fire = match new_state.last_memory_reminded_at {
        None => true,
        Some(last) => now - last >= time::Duration::hours(MEMORY_REMINDER_THROTTLE_WINDOW_HOURS),
    };
    if fire {
        new_state.last_memory_reminded_at = Some(now);
        (false, new_state)
    } else {
        (true, new_state)
    }
}

fn append_memory_update_context(
    output: HookOutput,
    event: IntentBoundaryEvent,
    present: bool,
    suppress: bool,
) -> HookOutput {
    if !present || event == IntentBoundaryEvent::SessionStart || suppress {
        return output;
    }
    let reminder = texts::memory_update_reminder(event == IntentBoundaryEvent::Stop);
    match output {
        HookOutput::HookSpecificAdditionalContext { event, text } => {
            HookOutput::hook_specific_additional_context(event, format!("{text}\n\n{reminder}"))
        }
        HookOutput::SystemMessage(text) => {
            HookOutput::system_message(format!("{text}\n\n{reminder}"))
        }
        other => other,
    }
}

struct PromptBoardReadOutcome {
    read: PromptBoardRead,
    succeeded: bool,
    status: &'static str,
}

/// Time one `board-reminder` substage into the opt-in hook profile.
///
/// Issue #3777: on Windows the aggregate `board-reminder` record is ~85% of the
/// prompt budget while its Board history read is already capped at
/// [`USER_PROMPT_SUBMIT_BOARD_READ_DEADLINE`], so the cost sits in the
/// surrounding reads and writes. The substage names are fixed literals on the
/// content-free allowlist in [`super::diagnostics`].
fn timed_substage<T>(event: &str, handler: &'static str, work: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let value = work();
    super::diagnostics::record_handler_duration(event, handler, started.elapsed(), "ok");
    value
}

fn load_user_prompt_board_read_with(
    load: impl FnOnce() -> gwt_core::Result<PromptBoardRead> + Send + 'static,
) -> PromptBoardReadOutcome {
    let local_deadline = Instant::now() + USER_PROMPT_SUBMIT_BOARD_READ_DEADLINE;
    let deadline = gwt_core::operation_deadline::current()
        .map_or(local_deadline, |outer| outer.min(local_deadline));
    super::diagnostics::record_prompt_board_read();
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    #[cfg(any(test, feature = "test-gh-guard"))]
    let test_home = gwt_core::test_support::gwt_home_override();
    std::thread::spawn(move || {
        #[cfg(any(test, feature = "test-gh-guard"))]
        let _test_home = test_home.map(gwt_core::test_support::ScopedGwtHome::set);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(deadline);
        let _ = sender.send(load());
    });
    let remaining = deadline.saturating_duration_since(Instant::now());
    match receiver.recv_timeout(remaining) {
        Ok(Ok(read)) => PromptBoardReadOutcome {
            read,
            succeeded: true,
            status: "ok",
        },
        Ok(Err(error)) => {
            tracing::warn!(%error, "prompt Board provider read failed");
            PromptBoardReadOutcome {
                read: PromptBoardRead::default(),
                succeeded: false,
                status: if error.to_string().contains("deadline expired") {
                    "deadline"
                } else {
                    "provider-error"
                },
            }
        }
        Err(error) => PromptBoardReadOutcome {
            read: PromptBoardRead::default(),
            succeeded: false,
            status: match error {
                std::sync::mpsc::RecvTimeoutError::Timeout => "timeout",
                std::sync::mpsc::RecvTimeoutError::Disconnected => "disconnected",
            },
        },
    }
}

#[cfg(test)]
fn load_user_prompt_board_read_inline_with(
    load: impl FnOnce() -> gwt_core::Result<PromptBoardRead>,
) -> PromptBoardReadOutcome {
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        // test-hygiene: allow-wall-clock-deadline Synthetic inherited deadline for the inline forced-provider read; tests that need the read to succeed pin the operation clock, the rest fail open.
        Instant::now() + USER_PROMPT_SUBMIT_BOARD_READ_DEADLINE,
    );
    match load() {
        Ok(read) => PromptBoardReadOutcome {
            read,
            succeeded: true,
            status: "ok",
        },
        Err(_) => PromptBoardReadOutcome {
            read: PromptBoardRead::default(),
            succeeded: false,
            status: "provider-error",
        },
    }
}

/// IO wrapper: read Board state from disk, build [`ReminderInputs`], and
/// call the pure [`plan_reminder`]. Used by [`handle_with_input`] and kept
/// public so tests can exercise the IO boundary.
pub fn compute_plan(
    event: &str,
    session: &Session,
    now: UtcTimestamp,
) -> Result<Option<ReminderPlan>, HookError> {
    let Some(intent_event) = IntentBoundaryEvent::from_name(event) else {
        return Ok(None);
    };

    let context = timed_substage(event, "board-reminder/context", || {
        HookContext::for_board_reminder(session)
    })?;
    let mut reminders = timed_substage(event, "board-reminder/reminders-load", || {
        load_reminders_state_for_repo_hash(
            &session.worktree_path,
            session.repo_hash.as_deref(),
            &session.id,
        )
    })?;
    let previous_last_injected_at = reminders.last_injected_at;
    let audience_scope = current_session_board_scope_from_projection(
        context.audience_projection(),
        Some(&session.id),
    );
    let self_workspace_id = match &audience_scope {
        gwt_core::coordination::BoardAudienceScope::Workspace(workspace_id) => {
            Some(workspace_id.clone())
        }
        _ => None,
    };

    let diff_since = match intent_event {
        IntentBoundaryEvent::SessionStart => now - session_start_window(),
        IntentBoundaryEvent::UserPromptSubmit => reminders
            .last_injected_at
            .unwrap_or(now - session_start_window()),
        IntentBoundaryEvent::Stop => now,
    };
    let redundancy_since = now - redundancy_window();
    let history_since = reminders
        .last_own_status_checked_at
        .unwrap_or(redundancy_since)
        .max(redundancy_since);
    let load_worktree = session.worktree_path.clone();
    let load_repo_hash = session.repo_hash.clone();
    let load_scope = audience_scope.clone();
    let load_author = session.display_name.clone();
    let load_cursor = reminders.board_log_cursor.clone();
    let load = move || -> gwt_core::Result<_> {
        let mut read = load_prompt_reminder_for_repo_hash(
            &load_worktree,
            load_repo_hash.as_deref(),
            PromptBoardReadRequest {
                diff_since,
                cursor: load_cursor.as_ref(),
                scope: &load_scope,
                status_author: &load_author,
                status_kind: &BoardEntryKind::Status,
                status_since: history_since,
            },
        )?;
        let holds = crate::request_task_sharing::questions::holds(&load_worktree);
        read.recent_entries.retain(|entry| !holds(entry));
        drop(holds);
        Ok(read)
    };
    let outcome = if intent_event == IntentBoundaryEvent::UserPromptSubmit {
        let started = Instant::now();
        let outcome = {
            #[cfg(test)]
            {
                if crate::board_provider::test_provider_override::has_forced_prompt_provider() {
                    load_user_prompt_board_read_inline_with(load)
                } else {
                    load_user_prompt_board_read_with(load)
                }
            }
            #[cfg(not(test))]
            {
                load_user_prompt_board_read_with(load)
            }
        };
        super::diagnostics::record_handler_duration(
            event,
            "board-reminder/board-read",
            started.elapsed(),
            if outcome.read.retry_from_previous_cursor {
                "partial"
            } else {
                outcome.status
            },
        );
        outcome
    } else {
        PromptBoardReadOutcome {
            read: load()?,
            succeeded: true,
            status: "ok",
        }
    };
    let board_read_succeeded = outcome.succeeded;
    let retry_board_cursor = outcome.read.retry_from_previous_cursor;
    if board_read_succeeded && !retry_board_cursor {
        if let Some(cursor) = outcome.read.next_cursor {
            reminders.board_log_cursor = Some(cursor);
        }
        reminders.last_own_status_checked_at = Some(now);
        reminders.last_own_status_at = [
            reminders.last_own_status_at,
            outcome.read.latest_own_status_at,
        ]
        .into_iter()
        .flatten()
        .max();
    }
    let recent_entries = outcome.read.recent_entries;
    let has_recent_own_status = reminders
        .last_own_status_at
        .is_some_and(|updated_at| updated_at > redundancy_since);

    let self_match_keys = build_self_match_keys(session);
    // Issue #4080: the setting only steers the narrative directive; every
    // injected instruction body below is English.
    let language = resolve_narrative_language();
    // SPEC #3245 FR-004: the Work-state reminders (title purpose, progress
    // summary) fire for every session — the intake lane suppression is gone.
    // Only a terminal delivery settlement still quiets them.
    let suppress_work_state_reminders = timed_substage(event, "board-reminder/suppression", || {
        terminal_work_state_reminders_suppressed(context.audience_root(), &session.id)
    });
    // SPEC-3431 FR-064: the resident PM owns no Work item, its window title is
    // fixed, and `workspace.update` cannot even succeed from its detached
    // worktree (#3477). Suppress separately from the terminal-settlement path
    // so the PM gets its own reminder rather than a settlement notice.
    let is_resident_pm =
        crate::cli::hook::is_resident_pm_session(&session.worktree_path, Some(&session.id));
    // launch-wizard FR-198: the Host keeps no record that this one may write.
    let has_no_record = works_without_a_record(session);
    let emit_work_state_reminders =
        !suppress_work_state_reminders && !is_resident_pm && !has_no_record;

    let mut plan = plan_reminder(ReminderInputs {
        event: intent_event,
        now,
        self_session_id: session.id.clone(),
        display_name: session.display_name.clone(),
        self_match_keys,
        recent_entries,
        reminders,
        has_recent_own_status,
        language: language.clone(),
        self_workspace_id,
    });
    if suppress_work_state_reminders {
        plan.output = replace_with_terminal_settlement_reminder(plan.output, intent_event);
    } else if is_resident_pm {
        plan.output = replace_with_pm_reminder(plan.output);
    } else if has_no_record {
        plan.output = without_work_updates(plan.output, intent_event);
    }
    if intent_event == IntentBoundaryEvent::Stop
        && emit_work_state_reminders
        && crate::cli::execution_state::session_launch_route_from_session(session)
            == gwt_agent::LaunchRoute::Autonomous
    {
        plan.output = replace_base_reminders(plan.output, texts::AUTONOMOUS_STOP_REMINDER);
    }
    if intent_event == IntentBoundaryEvent::SessionStart && !is_resident_pm {
        issue_context::append(&mut plan.output, session, &audience_scope);
    }
    if intent_event != IntentBoundaryEvent::Stop {
        if let Some(context) =
            crate::board_read_receipts::pm_prompt_context(&session.worktree_path, &session.id)
        {
            if let HookOutput::HookSpecificAdditionalContext { text, .. } = &mut plan.output {
                text.push_str("\n\n");
                text.push_str(&context);
            }
        }
    }

    if emit_work_state_reminders {
        plan.output = append_title_summary_required_context(
            plan.output,
            intent_event,
            agent_title_summary_missing_in_projection(
                session,
                context.canonical_project_projection(),
            )?,
            &language,
        );
    }

    let (stale, updated_state) = compute_title_summary_stale_state(
        intent_event,
        context.canonical_project_projection(),
        &session.id,
        &plan.next_reminders,
    );
    plan.next_reminders = updated_state;
    if emit_work_state_reminders {
        plan.output = append_title_summary_stale_context(plan.output, intent_event, stale);
    }
    let (progress_missing, progress_stale, progress_state) = compute_progress_summary_state(
        intent_event,
        context.canonical_project_projection(),
        &session.id,
        &plan.next_reminders,
    );
    plan.next_reminders = progress_state;
    if emit_work_state_reminders {
        plan.output = append_progress_summary_context(
            plan.output,
            intent_event,
            progress_missing,
            progress_stale,
        );
    }
    let memory_present = memory_source_present(&session.worktree_path);
    let (memory_suppress, memory_state) =
        compute_memory_reminder_state(intent_event, memory_present, &plan.next_reminders, now);
    plan.next_reminders = memory_state;
    plan.output =
        append_memory_update_context(plan.output, intent_event, memory_present, memory_suppress);
    preserve_board_diff_cursor_after_failed_read(
        &mut plan,
        intent_event,
        board_read_succeeded,
        previous_last_injected_at,
    );
    if retry_board_cursor {
        plan.next_reminders.last_injected_at = previous_last_injected_at;
    }
    if emit_work_state_reminders {
        // Naming is idempotent and the assigned name belongs to the window,
        // not this Session snapshot. Only live producing sessions can call it;
        // keep it ahead of the Work purpose reminder without nagging settled ones.
        plan.output = prepend_pane_name_first_action_context(plan.output, intent_event);
    }

    Ok(Some(plan))
}

fn preserve_board_diff_cursor_after_failed_read(
    plan: &mut ReminderPlan,
    event: IntentBoundaryEvent,
    board_read_succeeded: bool,
    previous_last_injected_at: Option<UtcTimestamp>,
) {
    if event != IntentBoundaryEvent::UserPromptSubmit || board_read_succeeded {
        return;
    }
    // A failed bounded read delivered no Board delta. Advancing this cursor
    // would permanently hide entries posted after the previous successful
    // prompt, so only successful materializations may commit the position.
    plan.next_reminders.last_injected_at = previous_last_injected_at;
    const UNAVAILABLE: &str = "Board context unavailable: the prompt could not read the Board. \
        This does not mean there are no new posts. Read board.show before relying on Board state; \
        the next prompt will retry from the last successful read.";
    match &mut plan.output {
        HookOutput::HookSpecificAdditionalContext { text, .. } => {
            text.push_str("\n\n");
            text.push_str(UNAVAILABLE);
        }
        HookOutput::Silent => {
            plan.output = HookOutput::hook_specific_additional_context(event, UNAVAILABLE);
        }
        _ => {}
    }
}

fn terminal_work_state_reminders_suppressed(resolved_worktree: &Path, session_id: &str) -> bool {
    match crate::cli::verification_record::load_work_event_settlement_record(resolved_worktree) {
        Ok(Some(record)) if record.session_id == session_id => return true,
        Err(_) => return true,
        Ok(Some(_)) | Ok(None) => {}
    }
    crate::cli::execution_state::load(resolved_worktree)
        .ok()
        .flatten()
        .is_some_and(|record| {
            record.primary_session_id == session_id
                && record.status != crate::cli::execution_state::ExecutionControlStatus::Active
        })
}

/// The start of a Project Manager that has no room for its rules in full.
pub(super) fn with_named_pm_rules(text: &str) -> String {
    text.replace(texts::PM_REMINDER, texts::PM_REMINDER_NAMED)
}

/// Whether a person started this agent without an Issue. Then the Host refuses
/// `pane.name` and `workspace.update` each time, and gwt has named the work.
fn works_without_a_record(session: &Session) -> bool {
    session.linked_issue_number.is_none()
        && session.execution_binding.is_none()
        && matches!(
            crate::daemon_runtime::HookForwardTarget::from_env_strict(),
            Ok(Some(_))
        )
}

/// The base reminder without the lines that ask for a write to Work.
fn without_work_updates(output: HookOutput, event: IntentBoundaryEvent) -> HookOutput {
    if event == IntentBoundaryEvent::Stop {
        return replace_base_reminders(output, texts::NO_RECORD_STOP_REMINDER);
    }
    let HookOutput::HookSpecificAdditionalContext { event, text } = output else {
        return output;
    };
    // Only gwt's own words: a post of another agent may speak of them too.
    let mut text = [
        texts::USER_PROMPT_REMINDER,
        texts::USER_PROMPT_REMINDER_SHORT,
    ]
    .into_iter()
    .fold(text, |text, base| {
        let kept: String = base
            .split_inclusive('\n')
            .filter(|line| !line.contains("workspace.update"))
            .collect();
        text.replace(base, &kept)
    });
    text.push_str("\n\n");
    text.push_str(texts::NO_RECORD_REMINDER);
    HookOutput::hook_specific_additional_context(event, text)
}

/// SPEC-3431 FR-064: swap the implementation-agent reminder for the PM's.
/// Shares [`replace_with_terminal_settlement_reminder`]'s substitution so both
/// stay in step when a base reminder variant is added.
///
/// What a Stop says here is shown, not read by the agent, so the rules
/// themselves stay out of it.
fn replace_with_pm_reminder(output: HookOutput) -> HookOutput {
    let text = match output {
        HookOutput::SystemMessage(_) => texts::PM_REMINDER_NAMED,
        _ => texts::PM_REMINDER,
    };
    replace_base_reminders(output, text)
}

fn replace_base_reminders(output: HookOutput, replacement: &str) -> HookOutput {
    let replace_base = |text: String| {
        [
            texts::USER_PROMPT_REMINDER,
            texts::USER_PROMPT_REMINDER_SHORT,
            texts::STOP_REMINDER,
            texts::STOP_REMINDER_SHORT,
        ]
        .into_iter()
        .fold(text, |text, base| text.replace(base, replacement))
    };
    match output {
        HookOutput::HookSpecificAdditionalContext { event, text } => {
            HookOutput::hook_specific_additional_context(event, replace_base(text))
        }
        HookOutput::SystemMessage(text) => HookOutput::system_message(replace_base(text)),
        other => other,
    }
}

fn replace_with_terminal_settlement_reminder(
    output: HookOutput,
    event: IntentBoundaryEvent,
) -> HookOutput {
    let replacement = match event {
        IntentBoundaryEvent::Stop => texts::TERMINAL_SETTLEMENT_STOP_REMINDER,
        _ => texts::TERMINAL_SETTLEMENT_REMINDER,
    };
    replace_base_reminders(output, replacement)
}

/// Resolve the narrative-output language from the global gwt config
/// (SPEC-1933 FR-009 / FR-010). Falls back to `"en"` when settings
/// cannot be loaded. Only the `Use language: <lang>` directive follows this
/// value; injected instruction bodies stay English (Issue #4080).
fn resolve_narrative_language() -> String {
    gwt_config::Settings::load()
        .map(|settings| settings.ai.effective_language().to_string())
        .unwrap_or_else(|_| "en".to_string())
}

#[cfg(test)]
mod tests {
    use gwt_agent::AgentId;
    use gwt_core::test_support::ScopedEnvOverride;
    use gwt_core::{
        coordination::{post_entry, AuthorKind, BoardEntry, BoardEntryKind},
        workspace_projection::{
            save_workspace_projection, WorkspaceAgentAffiliationStatus, WorkspaceAgentSummary,
            WorkspaceProjection, WorkspaceStatusCategory,
        },
    };

    use super::*;

    fn make_session(dir: &Path, branch: &str, display_name: &str) -> Session {
        let mut session = Session::new(dir, branch, AgentId::Codex);
        session.display_name = display_name.to_string();
        session
    }

    fn register_pm(session: &Session) {
        crate::pm_registry::save_pm_prefs(
            &crate::board_read_receipts::project_store(&session.worktree_path)
                .join("project-state/agents.json"),
            &crate::pm_registry::PmPrefs {
                registration: Some(crate::pm_registry::PmRegistration {
                    session_id: session.id.clone(),
                    agent_id: "codex".into(),
                    worktree_path: session.worktree_path.display().to_string(),
                    created_at: None,
                    consecutive_crashes: 0,
                    next_not_before: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
    }

    #[test]
    fn issue_3713_registered_pm_prompt_reports_unread_kinds_without_acknowledging() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let session = make_session(&repo, "work/pm", "PM");
        crate::pm_registry::save_pm_prefs(
            &crate::pm_registry::pm_prefs_path_for_repo_path(&repo),
            &crate::pm_registry::PmPrefs {
                registration: Some(crate::pm_registry::PmRegistration {
                    session_id: session.id.clone(),
                    agent_id: "codex".into(),
                    worktree_path: repo.display().to_string(),
                    created_at: None,
                    consecutive_crashes: 0,
                    next_not_before: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        for kind in [BoardEntryKind::Blocked, BoardEntryKind::Handoff] {
            post_entry(
                &repo,
                BoardEntry::new(
                    AuthorKind::Agent,
                    "Peer",
                    kind,
                    "Symptom: pending.\nCause: ruling.\nRequest: decide.\nResume: reply.",
                    None,
                    None,
                    vec![],
                    vec![],
                ),
            )
            .unwrap();
        }
        let first = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .unwrap()
            .unwrap();
        assert!(
            additional_context(&first.output).contains("Board unread: 2"),
            "{:?}",
            first.output
        );
        assert!(additional_context(&first.output).contains("blocked=1"));
        assert!(additional_context(&first.output).contains("handoff=1"));
        write_reminders_state(&repo, &session.id, &first.next_reminders).unwrap();
        let second = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .unwrap()
            .unwrap();
        assert!(additional_context(&second.output).contains("Board unread: 2"));
    }

    #[test]
    fn pm_runtime_hook_cwd_preserves_canonical_session_project() {
        let home = tempfile::tempdir().expect("home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(Path::new("/fixture"));
        let runtime = worktree.parent().unwrap().join("runtime");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&runtime).unwrap();
        let session = make_session(&worktree, "", "PM");
        let input = serde_json::json!({ "cwd": runtime }).to_string();
        let event = HookEvent::read_from_str(&input).unwrap();
        let resolved = session_scoped_to_hook_cwd(session, event.as_ref());
        assert_eq!(resolved.worktree_path, worktree);
        let other = home.path().join("ordinary-project");
        std::fs::create_dir_all(&other).unwrap();
        let ordinary = make_session(&other, "main", "Other");
        assert_eq!(
            session_scoped_to_hook_cwd(ordinary, event.as_ref()).worktree_path,
            other,
            "a foreign PM runtime payload must not transfer project identity"
        );
    }

    fn workspace_agent(
        session_id: &str,
        workspace_id: Option<&str>,
        affiliation_status: WorkspaceAgentAffiliationStatus,
    ) -> WorkspaceAgentSummary {
        WorkspaceAgentSummary {
            session_id: session_id.to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: Some("Board audience".to_string()),
            title_summary: Some("Board audience".to_string()),
            worktree_path: None,
            branch: Some("work/board-audience".to_string()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status,
            workspace_id: workspace_id.map(str::to_string),
            updated_at: UtcTimestamp::now(),
        }
    }

    fn save_projection(repo: &Path, agents: Vec<WorkspaceAgentSummary>) {
        let mut projection = WorkspaceProjection::default_for_project(repo);
        projection.id = "workspace-current".to_string();
        projection.agents = agents;
        save_workspace_projection(repo, &projection).expect("save workspace projection");
    }

    fn init_repo(path: &Path, origin: &str) {
        std::fs::create_dir_all(path).expect("repo dir");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "--quiet"])
            .current_dir(path)
            .status()
            .expect("git init");
        assert!(init.success(), "git init failed for {}", path.display());
        let remote = gwt_core::process::hidden_command("git")
            .args(["remote", "add", "origin", origin])
            .current_dir(path)
            .status()
            .expect("git remote add");
        assert!(
            remote.success(),
            "git remote add failed for {}",
            path.display()
        );
    }

    fn entry(
        author: &str,
        kind: BoardEntryKind,
        body: &str,
        origin_branch: &str,
        origin_session: &str,
        timestamp: UtcTimestamp,
    ) -> BoardEntry {
        let mut e = BoardEntry::new(
            AuthorKind::Agent,
            author,
            kind,
            body,
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_branch(origin_branch)
        .with_origin_session_id(origin_session);
        e.created_at = timestamp;
        e.updated_at = timestamp;
        e
    }

    #[test]
    fn ordinary_agents_are_told_to_name_themselves_before_work() {
        let _url = gwt_core::test_support::ScopedEnvOverride::unset(
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
        );
        let _token = gwt_core::test_support::ScopedEnvOverride::unset(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
        );
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let session = make_session(&repo, "work", "Codex");
        save_projection(
            &repo,
            vec![WorkspaceAgentSummary {
                title_summary: None,
                ..workspace_agent(
                    &session.id,
                    Some("workspace-current"),
                    WorkspaceAgentAffiliationStatus::Assigned,
                )
            }],
        );
        for event in ["SessionStart", "UserPromptSubmit"] {
            let plan = compute_plan(event, &session, UtcTimestamp::now())
                .expect("plan")
                .expect("some plan");
            let text = additional_context(&plan.output);
            assert!(
                text.contains(r#""operation":"pane.name""#),
                "{event}: {text}"
            );
            assert!(text.contains("gwt assigns"));
            assert!(text.contains("already assigned"));
            assert!(text
                .contains(gwt_skills::coordination_guidance::PANE_NAME_FIRST_ACTION_GUIDANCE_EN));
            assert!(
                text.find(r#""operation":"pane.name""#)
                    < text.find(r#""operation":"workspace.update""#),
                "naming must precede the purpose update: {text}"
            );
            // Issue #5705: execute the actual injected startup instructions
            // against the gate that runs before an Agent has set its identity.
            let startup_commands = text
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
                .take(2)
                .collect::<Vec<_>>();
            assert_eq!(startup_commands.len(), 2, "name and purpose commands");
            for envelope in startup_commands {
                let command = format!("gwtd <<'JSON'\n{envelope}\nJSON");
                let hook_event = HookEvent {
                    tool_name: Some("Bash".to_string()),
                    tool_input: Some(serde_json::json!({"command": command})),
                    transcript_path: None,
                    active_skill: None,
                    active_plugin: None,
                    cwd: None,
                };
                let context = super::super::workflow_policy::WorkflowContext::unknown()
                    .with_title_summary_missing(true);
                assert_eq!(
                    super::super::workflow_policy::evaluate_with_context(
                        &hook_event,
                        &repo,
                        &context,
                    )
                    .expect("startup policy"),
                    HookOutput::Silent,
                    "{event}: startup command must pass before identity: {envelope}"
                );
            }
        }
    }

    /// SPEC-3431 FR-064: the resident PM gets no Work-state reminders.
    ///
    /// The title demand ("set title-summary as your first action, this is not
    /// optional", re-issued every turn) outranks the PM's own contract in the
    /// context it reads. The progress-summary demand asks for an
    /// implementation/verification digest the PM has no basis to write, and
    /// writing it would overwrite the shared projection that belongs to the
    /// implementation agents.
    ///
    /// This exemption originally had a second justification — the demand was
    /// unsatisfiable, because `workspace.update` from the PM's detached
    /// worktree always failed with `branch identity is unavailable`. Issue
    /// #3477 removed that failure, so the exemption now rests on the two
    /// reasons above alone. It is deliberately *not* keyed on branchlessness:
    /// the PM can record Work state now and simply must not be nagged to.
    #[test]
    fn the_resident_pm_gets_no_work_state_reminders() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let pm_worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
        std::fs::create_dir_all(&pm_worktree).expect("pm worktree");
        let session = make_session(&pm_worktree, "work", "Project Manager");
        register_pm(&session);

        let plan = compute_plan(
            "UserPromptSubmit",
            &session,
            "2026-08-06T12:00:00Z".parse::<UtcTimestamp>().unwrap(),
        )
        .expect("plan")
        .expect("some plan");

        let text = match &plan.output {
            HookOutput::HookSpecificAdditionalContext { text, .. } => text.clone(),
            other => panic!("expected additional context, got {other:?}"),
        };
        assert!(
            !text.contains("pane.name"),
            "the PM must not be told to name itself:\n{text}"
        );
        assert!(
            !text.contains("title-summary"),
            "the PM must not be told to set a work purpose:\n{text}"
        );
        assert!(
            !text.contains("progress_summary"),
            "the PM must not be told to write an implementation digest:\n{text}"
        );
        assert!(
            !text.contains("branch / worktree"),
            "the PM performs no git operations; the Work/Git guidance is noise:\n{text}"
        );
    }

    /// Issue #3767 AC-2: the intent-boundary reminder the PM reads every turn
    /// carries the steering obligation, so the injected prompt cannot quietly
    /// outrank the skill body back into "observe only".
    #[test]
    fn the_resident_pm_is_told_to_steer_running_launches() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        let pm_worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
        std::fs::create_dir_all(&pm_worktree).expect("pm worktree");
        let session = make_session(&pm_worktree, "work", "Project Manager");
        register_pm(&session);

        let plan = compute_plan(
            "UserPromptSubmit",
            &session,
            "2026-09-03T12:00:00Z".parse::<UtcTimestamp>().unwrap(),
        )
        .expect("plan")
        .expect("some plan");
        let text = match &plan.output {
            HookOutput::HookSpecificAdditionalContext { text, .. } => text.clone(),
            other => panic!("expected additional context, got {other:?}"),
        };
        for phrase in [
            // pm-agent FR-223: the core, whole. What a round of supervision
            // adds to it stands in the wake prompts and in `resident-loop.md`.
            "An agent that ended its turn waits for you",
            "act in the same turn",
            gwt_skills::pm_guidance::PM_CORE,
        ] {
            assert!(
                text.contains(phrase),
                "PM reminder is missing `{phrase}`:\n{text}"
            );
        }

        let mut foreign = session.clone();
        foreign.id = "implementation-session".into();
        let foreign = compute_plan(
            "UserPromptSubmit",
            &foreign,
            "2026-09-03T12:00:00Z".parse::<UtcTimestamp>().unwrap(),
        )
        .unwrap()
        .unwrap();
        assert!(
            !additional_context(&foreign.output).contains("# Project Manager"),
            "a different session in the PM worktree must not inherit its contract"
        );
    }

    /// A registered PM's exemption also needs its canonical worktree. A session
    /// anywhere else keeps the ordinary reminder — a regression here would
    /// silently disarm the coordination discipline for the whole fleet.
    #[test]
    fn an_ordinary_session_keeps_the_ordinary_reminder() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let session = make_session(&repo, "work/ordinary", "Codex");

        let plan = compute_plan(
            "UserPromptSubmit",
            &session,
            "2026-08-06T12:00:00Z".parse::<UtcTimestamp>().unwrap(),
        )
        .expect("plan")
        .expect("some plan");

        let text = match &plan.output {
            HookOutput::HookSpecificAdditionalContext { text, .. } => text.clone(),
            other => panic!("expected additional context, got {other:?}"),
        };
        assert!(
            !text.contains("resident PM"),
            "a non-PM worktree must never receive the PM reminder:\n{text}"
        );
        assert!(
            text.contains("Board") || text.contains("board"),
            "the ordinary coordination reminder must still be there:\n{text}"
        );
    }

    fn contains_japanese(text: &str) -> bool {
        text.chars().any(|c| {
            matches!(c,
                '\u{3040}'..='\u{30FF}' // Hiragana / Katakana
                | '\u{3400}'..='\u{4DBF}' // CJK Extension A
                | '\u{4E00}'..='\u{9FFF}' // CJK Unified Ideographs
                | '\u{FF00}'..='\u{FFEF}' // Halfwidth / Fullwidth forms
            )
        })
    }

    /// Issue #4080 AC-4: the injected instruction text stays English no
    /// matter what `settings.ai.language` resolves to. Only the narrative
    /// language is steered, through the `Use language: <lang>` directive.
    #[test]
    fn hook_injection_text_is_english_even_when_language_is_ja() {
        let inputs = |event| ReminderInputs {
            event,
            now: UtcTimestamp::now(),
            self_session_id: "sess-1".into(),
            display_name: "Codex".into(),
            self_match_keys: vec![],
            recent_entries: vec![BoardEntry::new(
                AuthorKind::Agent,
                "OtherAgent",
                BoardEntryKind::Status,
                "other agent status",
                None,
                None,
                vec![],
                vec![],
            )
            .with_origin_branch("feature/other")
            .with_origin_session_id("sess-other")],
            reminders: RemindersState::default(),
            has_recent_own_status: false,
            language: "ja".to_string(),
            self_workspace_id: None,
        };

        for event in [
            IntentBoundaryEvent::SessionStart,
            IntentBoundaryEvent::UserPromptSubmit,
            IntentBoundaryEvent::Stop,
        ] {
            for short in [false, true] {
                let mut input = inputs(event);
                input.has_recent_own_status = short;
                let base = plan_reminder(input).output;
                let variants = [
                    ("base", base.clone()),
                    ("pm", replace_with_pm_reminder(base.clone())),
                    (
                        "terminal-settlement",
                        replace_with_terminal_settlement_reminder(base.clone(), event),
                    ),
                    ("work-state", {
                        let with_title =
                            append_title_summary_required_context(base.clone(), event, true, "ja");
                        let with_stale =
                            append_title_summary_stale_context(with_title, event, true);
                        let with_progress =
                            append_progress_summary_context(with_stale, event, true, true);
                        append_memory_update_context(with_progress, event, true, false)
                    }),
                ];
                for (label, output) in variants {
                    let text = match &output {
                        HookOutput::HookSpecificAdditionalContext { text, .. } => text.as_str(),
                        HookOutput::SystemMessage(text) => text.as_str(),
                        other => panic!("unexpected output for {event:?}/{label}: {other:?}"),
                    };
                    assert!(
                        !contains_japanese(text),
                        "{event:?}/{label}/short={short}: injected instruction text must be English:\n{text}"
                    );
                    if event != IntentBoundaryEvent::Stop {
                        assert!(
                            text.contains("Use language: ja"),
                            "{event:?}/{label}: narrative directive must follow the setting:\n{text}"
                        );
                    }
                }
            }
        }
    }

    /// Issue #4080: the title-required instruction is English under a `ja`
    /// setting; the directive still names `ja` for the title-summary itself.
    #[test]
    fn title_summary_guard_injects_english_required_update_with_ja_directive() {
        let output = HookOutput::hook_specific_additional_context(
            IntentBoundaryEvent::UserPromptSubmit,
            "existing reminder",
        );

        let guarded = append_title_summary_required_context(
            output,
            IntentBoundaryEvent::UserPromptSubmit,
            true,
            "ja",
        );

        let HookOutput::HookSpecificAdditionalContext { text, .. } = guarded else {
            panic!("expected additional context");
        };
        assert!(text.contains("existing reminder"));
        assert!(text.contains("title-summary"));
        assert!(text.contains("gwtd <<'JSON'"));
        assert!(text.contains(r#""operation":"workspace.update""#));
        assert!(text.contains(r#""purpose""#));
        assert!(!text.contains("--title-summary"));
        assert!(text.contains("short work purpose"));
        assert!(text.contains("provisional"));
        assert!(!text.contains("作業名"));
        assert!(text.contains("Use language: ja"));
    }

    /// SPEC-2359 Phase W-11 (US-58 / US-59 / SC-229): the required reminder
    /// must instruct the agent to author the work purpose (not the raw
    /// prompt), set a provisional purpose when it is not settled, and update
    /// it once confirmed.
    #[test]
    fn title_summary_required_reminder_instructs_provisional_purpose() {
        let en_text = texts::title_summary_required_reminder("en");
        assert!(en_text.contains("purpose"), "{en_text}");
        assert!(en_text.contains("provisional"), "{en_text}");
        assert!(en_text.to_lowercase().contains("raw prompt"), "{en_text}");
        // Imperative: must instruct setting the title before responding.
        assert!(en_text.contains("before you respond"), "{en_text}");
        assert!(en_text.contains("first action"), "{en_text}");
        assert!(
            en_text.contains(r#""operation":"workspace.update""#),
            "{en_text}"
        );
        assert!(en_text.contains(r#""purpose""#), "{en_text}");
        assert!(!en_text.contains("--title-summary"), "{en_text}");
    }

    /// Issue #3184: the required reminder is what pushes agents to write a
    /// title every turn until one is set; it must explicitly forbid transient
    /// activity phases (browser check etc.) as the purpose.
    #[test]
    fn title_summary_required_reminder_forbids_transient_activity_labels() {
        let en_text = texts::title_summary_required_reminder("en");
        assert!(en_text.contains("browser check"), "{en_text}");
        assert!(en_text.contains("transient activity"), "{en_text}");
        assert!(en_text.contains("current_focus"), "{en_text}");
    }

    /// SPEC-2359 Phase W-11 (US-58 / FR-347): the title-required reminder must
    /// fire even when there is no board reminder this turn (Silent), so a fresh
    /// agent's first UserPromptSubmit always carries the instruction.
    #[test]
    fn title_summary_required_context_injects_even_when_board_is_silent() {
        let guarded = append_title_summary_required_context(
            HookOutput::Silent,
            IntentBoundaryEvent::UserPromptSubmit,
            true,
            "en",
        );
        let HookOutput::HookSpecificAdditionalContext { text, .. } = guarded else {
            panic!("title reminder must inject even when board output is Silent");
        };
        assert!(text.contains("before you respond"), "{text}");
    }

    #[test]
    fn user_prompt_board_cursor_delivers_backdated_appends_after_an_empty_read() {
        use gwt_core::coordination::CoordinationEvent;
        use std::{fs::OpenOptions, io::Write};

        // Every read has to succeed: what is asserted is the cursor, not the
        // host's speed. The deadline tests below cover a read that is late.
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        let _provider = crate::board_provider::test_provider_override::force_prompt_provider(
            std::rc::Rc::new(gwt_core::coordination::LocalProvider),
        );
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("project");
        std::fs::create_dir_all(&repo).unwrap();
        let session = make_session(&repo, "work/pm", "PM");
        save_projection(&repo, vec![]);
        let segments = gwt_core::coordination::coordination_dir(&repo).join("events");
        std::fs::create_dir_all(&segments).unwrap();
        let path = segments.join("0000000000000001.jsonl");
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        let created_at = UtcTimestamp::now();
        let mut delayed = entry(
            "Other",
            BoardEntryKind::Status,
            "delayed-first-append",
            "work/other",
            "other",
            created_at,
        );

        // Construct the post before the read, but append after it advances
        // the sidecar. No scheduling or clock delay is needed to force the race.
        let empty = compute_plan(
            "UserPromptSubmit",
            &session,
            created_at + time::Duration::seconds(1),
        )
        .unwrap()
        .unwrap();
        write_reminders_state(&repo, &session.id, &empty.next_reminders).unwrap();
        for (turn, body) in ["delayed-first-append", "same-id-second-append"]
            .into_iter()
            .enumerate()
        {
            delayed.body = body.to_string();
            serde_json::to_writer(
                &mut file,
                &CoordinationEvent::MessageAppended {
                    entry: delayed.clone(),
                },
            )
            .unwrap();
            file.write_all(b"\n").unwrap();
            let plan = compute_plan(
                "UserPromptSubmit",
                &session,
                created_at + time::Duration::seconds(turn as i64 + 2),
            )
            .unwrap()
            .unwrap();
            let HookOutput::HookSpecificAdditionalContext { text, .. } = &plan.output else {
                panic!("appended row must be available");
            };
            assert!(text.contains(body), "{text}");
            if turn == 1 {
                assert!(!text.contains("delayed-first-append"), "{text}");
            }
            write_reminders_state(&repo, &session.id, &plan.next_reminders).unwrap();
        }
        let unchanged = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .unwrap()
            .unwrap();
        assert!(!additional_context(&unchanged.output).contains("same-id-second-append"));
    }

    #[test]
    fn pm_board_context_succeeds_for_one_hundred_prompts_with_eight_writers() {
        use gwt_core::coordination::CoordinationEvent;
        use std::{fs::OpenOptions, io::Write, sync::mpsc};

        // Exercise the real local tail and concurrent writers independently of
        // host scheduling. The deadline tests below cover the bounded decoder.
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(Instant::now());
        let _provider = crate::board_provider::test_provider_override::force_prompt_provider(
            std::rc::Rc::new(gwt_core::coordination::LocalProvider),
        );
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("project");
        std::fs::create_dir_all(&repo).unwrap();
        let session = make_session(&repo, "work/pm", "PM");
        let agents = (0..8)
            .map(|index| {
                workspace_agent(
                    &format!("agent-{index}"),
                    Some("workspace-current"),
                    WorkspaceAgentAffiliationStatus::Assigned,
                )
            })
            .collect();
        save_projection(&repo, agents);
        let root = gwt_core::coordination::coordination_dir(&repo);
        let segments = root.join("events");
        std::fs::create_dir_all(&segments).unwrap();
        let path = segments.join("0000000000000001.jsonl");
        let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let base = UtcTimestamp::now() - time::Duration::days(1);
        for index in 0..12_000 {
            let event = CoordinationEvent::MessageAppended {
                entry: entry(
                    "Fixture",
                    BoardEntryKind::Status,
                    &"x".repeat(1024),
                    "work/fixture",
                    "fixture",
                    base + time::Duration::seconds(index),
                ),
            };
            serde_json::to_writer(&mut file, &event).unwrap();
            file.write_all(b"\n").unwrap();
        }
        file.flush().unwrap();
        drop(file);
        let previous = UtcTimestamp::now() - time::Duration::seconds(1);
        let state = RemindersState {
            last_injected_at: Some(previous),
            last_own_status_checked_at: Some(previous),
            ..RemindersState::default()
        };
        write_reminders_state(&repo, &session.id, &state).unwrap();
        let pending = CoordinationEvent::MessageAppended {
            entry: entry(
                "Agent-0",
                BoardEntryKind::Status,
                "pending-append",
                "work/fixture",
                "agent-0",
                UtcTimestamp::now(),
            ),
        };
        let mut pending = serde_json::to_vec(&pending).unwrap();
        pending.push(b'\n');
        let split = pending.len() / 2;
        let mut append = OpenOptions::new().append(true).open(&path).unwrap();
        append.write_all(&pending[..split]).unwrap();
        let partial = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .unwrap()
            .unwrap();
        assert_eq!(partial.next_reminders.last_injected_at, Some(previous));
        assert_eq!(
            partial.next_reminders.board_log_cursor,
            state.board_log_cursor
        );
        assert_eq!(
            partial.next_reminders.last_own_status_checked_at,
            Some(previous)
        );
        let HookOutput::HookSpecificAdditionalContext { text, .. } = partial.output else {
            panic!("partial context must still be available");
        };
        assert!(!text.contains("Board context unavailable"), "{text}");
        append.write_all(&pending[split..]).unwrap();
        drop(append);
        let file = std::sync::Arc::new(std::sync::Mutex::new(
            OpenOptions::new().append(true).open(&path).unwrap(),
        ));
        let mut controls = Vec::new();
        let (ack, done) = mpsc::channel();
        let mut workers = Vec::new();
        for index in 0..8 {
            let (send, receive) = mpsc::channel();
            controls.push(send);
            let ack = ack.clone();
            let file = file.clone();
            workers.push(std::thread::spawn(move || {
                for turn in receive {
                    let event = CoordinationEvent::MessageAppended {
                        entry: entry(
                            &format!("Agent-{index}"),
                            BoardEntryKind::Status,
                            &format!("agent-{index}-turn-{turn}"),
                            "work/fixture",
                            &format!("agent-{index}"),
                            UtcTimestamp::now(),
                        ),
                    };
                    let mut bytes = serde_json::to_vec(&event).unwrap();
                    bytes.push(b'\n');
                    file.lock().unwrap().write_all(&bytes).unwrap();
                    ack.send(()).unwrap();
                }
            }));
        }
        let mut max_elapsed = Duration::ZERO;
        let mut seen = std::collections::HashSet::new();
        for turn in 0usize..100 {
            for control in &controls {
                control.send(turn).unwrap();
            }
            let started = Instant::now();
            let plan = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
                .unwrap()
                .unwrap();
            max_elapsed = max_elapsed.max(started.elapsed());
            let HookOutput::HookSpecificAdditionalContext { text, .. } = plan.output else {
                panic!("prompt must inject Board context");
            };
            assert!(
                !text.contains("Board context unavailable"),
                "turn {turn}: {text}"
            );
            if turn == 0 {
                assert!(text.contains("pending-append"), "{text}");
            }
            for observed_turn in turn.saturating_sub(1)..=turn {
                for index in 0..8 {
                    if text.contains(&format!("agent-{index}-turn-{observed_turn}")) {
                        seen.insert((index, observed_turn));
                    }
                }
            }
            write_reminders_state(&repo, &session.id, &plan.next_reminders).unwrap();
            for _ in 0..8 {
                done.recv().unwrap();
            }
        }
        drop(controls);
        for worker in workers {
            worker.join().unwrap();
        }
        let final_plan = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .unwrap()
            .unwrap();
        let HookOutput::HookSpecificAdditionalContext { text, .. } = final_plan.output else {
            panic!("final pending delta must be available");
        };
        assert!(!text.contains("Board context unavailable"), "{text}");
        for index in 0..8 {
            if text.contains(&format!("agent-{index}-turn-99")) {
                seen.insert((index, 99));
            }
        }
        assert_eq!(seen.len(), 800, "every concurrent post must reach a prompt");
        eprintln!("8 concurrent Board writers, 100 prompts: failures=0, delivered=800, max={max_elapsed:?}");
    }

    #[test]
    fn user_prompt_board_read_inherits_deadline_and_fails_open() {
        let home = tempfile::tempdir().expect("test home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let expected_home = home.path().to_path_buf();
        let outcome = load_user_prompt_board_read_with(move || {
            assert_eq!(gwt_config::home::gwt_home_override(), Some(expected_home));
            let deadline = gwt_core::operation_deadline::current()
                .expect("UserPromptSubmit Board read must inherit a deadline");
            assert!(
                // test-hygiene: allow-wall-clock-deadline Upper bound on the inherited deadline; elapsed time only shrinks what is left.
                deadline.saturating_duration_since(std::time::Instant::now())
                    <= USER_PROMPT_SUBMIT_BOARD_READ_DEADLINE
            );
            Err(gwt_core::GwtError::Other(
                "injected remote Board failure".to_string(),
            ))
        });

        assert_eq!(outcome.read, PromptBoardRead::default());
        assert!(!outcome.succeeded);
        assert_eq!(outcome.status, "provider-error");
    }

    #[test]
    fn user_prompt_board_read_returns_at_deadline_while_a_decoder_is_still_busy() {
        let (release, busy) = std::sync::mpsc::channel();
        let outcome = load_user_prompt_board_read_with(move || {
            // The decoder can finish only after the caller observes the timeout.
            // The watchdog lets a broken implementation fail without hanging.
            // test-hygiene: allow-wall-clock-deadline Watchdog only if the parent incorrectly joins; the release send determines the assertion.
            let _ = busy.recv_timeout(gwt_core::deadline_budget::HANG_GUARD);
            Ok(PromptBoardRead::default())
        });

        assert!(!outcome.succeeded);
        assert_eq!(outcome.status, "timeout");
        release.send(()).expect("decoder must still be waiting");
    }

    /// A terminal that always comes this far after the deadline used to repeat
    /// the same reminder on every prompt, because its marks were never saved.
    #[test]
    fn a_late_prompt_still_saves_what_the_reminder_showed() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        let session = make_session(dir.path(), "feature/me", "Codex");
        std::fs::create_dir_all(dir.path().join("tasks")).unwrap();
        std::fs::write(dir.path().join("tasks/memory.md"), "# Memory\n").unwrap();
        // test-hygiene: allow-wall-clock-deadline Already expired; elapsed time cannot change that.
        let _late = gwt_core::operation_deadline::ScopedOperationDeadline::enter(Instant::now());
        let reminded = || {
            let output = handle_with_input_for_session("UserPromptSubmit", "", &session).unwrap();
            matches!(output, HookOutput::HookSpecificAdditionalContext { text, .. }
                if text.contains("# Memory Reminder"))
        };
        assert!(reminded());
        assert!(!reminded(), "the six hour mark must survive a late prompt");
    }

    #[test]
    fn failed_user_prompt_board_read_keeps_the_last_successful_diff_cursor() {
        let previous = "2026-08-29T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let attempted = previous + time::Duration::minutes(1);
        let mut plan = ReminderPlan {
            output: HookOutput::Silent,
            next_reminders: RemindersState {
                last_injected_at: Some(attempted),
                ..RemindersState::default()
            },
        };

        preserve_board_diff_cursor_after_failed_read(
            &mut plan,
            IntentBoundaryEvent::UserPromptSubmit,
            false,
            Some(previous),
        );

        assert_eq!(plan.next_reminders.last_injected_at, Some(previous));
        let HookOutput::HookSpecificAdditionalContext { text, .. } = plan.output else {
            panic!("unavailable Board context must be visible");
        };
        assert!(text.contains("Board context unavailable"), "{text}");
    }

    #[test]
    fn title_summary_guard_is_silent_when_agent_title_is_set() {
        let output = HookOutput::hook_specific_additional_context(
            IntentBoundaryEvent::SessionStart,
            "existing reminder",
        );

        let guarded = append_title_summary_required_context(
            output,
            IntentBoundaryEvent::SessionStart,
            false,
            "en",
        );

        let HookOutput::HookSpecificAdditionalContext { text, .. } = guarded else {
            panic!("expected additional context");
        };
        assert_eq!(text, "existing reminder");
    }

    #[test]
    fn user_prompt_submit_includes_memory_reminder_when_memory_file_exists() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("work dir");
        std::fs::write(repo.join(".gwt/work/memory.md"), "# Memory\n").expect("memory");
        let session = make_session(&repo, "work/memory", "Codex");

        let plan = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .expect("compute plan")
            .expect("plan");

        let HookOutput::HookSpecificAdditionalContext { text, .. } = plan.output else {
            panic!("expected additional context");
        };
        assert!(text.contains("Memory Reminder"));
        assert!(text.contains("memory.add"));
        assert!(text.contains("work-notes/memory.md"));
        assert!(text.contains("Future Action"));
    }

    #[test]
    fn stop_includes_memory_reminder_without_stop_block() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("work dir");
        std::fs::write(repo.join(".gwt/work/memory.md"), "# Memory\n").expect("memory");
        let session = make_session(&repo, "work/memory", "Codex");

        let plan = compute_plan("Stop", &session, UtcTimestamp::now())
            .expect("compute plan")
            .expect("plan");

        let HookOutput::SystemMessage(text) = plan.output else {
            panic!("expected non-blocking system message");
        };
        assert!(text.contains("Memory Reminder"));
        assert!(text.contains("memory.add"));
        assert!(text.contains("work-notes/memory.md"));
    }

    #[test]
    fn compute_plan_throttles_memory_reminder_after_first_fire() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("tasks")).expect("tasks");
        std::fs::write(repo.join("tasks/memory.md"), "# Memory\n").expect("memory");
        let session = make_session(&repo, "work/memory", "Codex");

        let t0 = "2026-06-04T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-06-04T13:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-06-04T18:01:00Z".parse::<UtcTimestamp>().unwrap();

        let plan = compute_plan("UserPromptSubmit", &session, t0)
            .expect("compute plan")
            .expect("plan");
        assert!(additional_context(&plan.output).contains("Memory Reminder"));
        write_reminders_state(&session.worktree_path, &session.id, &plan.next_reminders).unwrap();
        assert_eq!(
            load_reminders_state(&session.worktree_path, &session.id)
                .unwrap()
                .last_memory_reminded_at,
            Some(t0)
        );

        let plan = compute_plan("UserPromptSubmit", &session, t1)
            .expect("compute plan")
            .expect("plan");
        assert!(!additional_context(&plan.output).contains("Memory Reminder"));
        write_reminders_state(&session.worktree_path, &session.id, &plan.next_reminders).unwrap();
        assert_eq!(
            load_reminders_state(&session.worktree_path, &session.id)
                .unwrap()
                .last_memory_reminded_at,
            Some(t0)
        );

        let plan = compute_plan("UserPromptSubmit", &session, t2)
            .expect("compute plan")
            .expect("plan");
        assert!(additional_context(&plan.output).contains("Memory Reminder"));
        write_reminders_state(&session.worktree_path, &session.id, &plan.next_reminders).unwrap();
        assert_eq!(
            load_reminders_state(&session.worktree_path, &session.id)
                .unwrap()
                .last_memory_reminded_at,
            Some(t2)
        );
    }

    #[test]
    fn compute_plan_never_fires_memory_reminder_on_session_start() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("tasks")).expect("tasks");
        std::fs::write(repo.join("tasks/memory.md"), "# Memory\n").expect("memory");
        let session = make_session(&repo, "work/memory", "Codex");

        let plan = compute_plan("SessionStart", &session, UtcTimestamp::now())
            .expect("compute plan")
            .expect("plan");
        match &plan.output {
            HookOutput::HookSpecificAdditionalContext { text, .. } => {
                assert!(!text.contains("Memory Reminder"));
            }
            HookOutput::Silent => {}
            other => panic!("unexpected SessionStart output: {other:?}"),
        }
    }

    #[test]
    fn compute_plan_throttles_stop_memory_reminder_after_user_prompt() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("tasks")).expect("tasks");
        std::fs::write(repo.join("tasks/memory.md"), "# Memory\n").expect("memory");
        let session = make_session(&repo, "work/memory", "Codex");

        let t0 = "2026-06-04T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t_near = "2026-06-04T12:30:00Z".parse::<UtcTimestamp>().unwrap();
        let t_far = "2026-06-04T18:01:00Z".parse::<UtcTimestamp>().unwrap();

        let plan = compute_plan("UserPromptSubmit", &session, t0)
            .expect("compute plan")
            .expect("plan");
        assert!(additional_context(&plan.output).contains("Memory Reminder"));
        write_reminders_state(&session.worktree_path, &session.id, &plan.next_reminders).unwrap();

        let plan = compute_plan("Stop", &session, t_near)
            .expect("compute plan")
            .expect("plan");
        assert!(!system_message(&plan.output).contains("Memory Reminder"));
        write_reminders_state(&session.worktree_path, &session.id, &plan.next_reminders).unwrap();

        let plan = compute_plan("Stop", &session, t_far)
            .expect("compute plan")
            .expect("plan");
        assert!(system_message(&plan.output).contains("Memory Reminder"));
    }

    #[test]
    fn compute_plan_fires_memory_reminder_on_first_mid_session_encounter() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let session = make_session(&repo, "work/memory", "Codex");

        let plan = compute_plan("SessionStart", &session, UtcTimestamp::now())
            .expect("compute plan")
            .expect("plan");
        match &plan.output {
            HookOutput::HookSpecificAdditionalContext { text, .. } => {
                assert!(!text.contains("Memory Reminder"));
            }
            HookOutput::Silent => {}
            other => panic!("unexpected SessionStart output: {other:?}"),
        }
        write_reminders_state(&session.worktree_path, &session.id, &plan.next_reminders).unwrap();

        std::fs::create_dir_all(repo.join("tasks")).expect("tasks");
        std::fs::write(repo.join("tasks/memory.md"), "# Memory\n").expect("memory");
        let plan = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .expect("compute plan")
            .expect("plan");
        assert!(additional_context(&plan.output).contains("Memory Reminder"));
    }

    #[test]
    fn reminders_state_persists_memory_reminded_timestamp() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let session = make_session(&repo, "work/memory", "Codex");
        let now = "2026-06-04T12:00:00Z".parse::<UtcTimestamp>().unwrap();

        let state = RemindersState {
            last_memory_reminded_at: Some(now),
            ..RemindersState::default()
        };
        write_reminders_state(&session.worktree_path, &session.id, &state).unwrap();
        let loaded = load_reminders_state(&session.worktree_path, &session.id).unwrap();
        assert_eq!(loaded.last_memory_reminded_at, Some(now));
    }

    #[test]
    fn compute_memory_reminder_state_returns_correct_suppress_flag() {
        let now = "2026-06-04T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let base = RemindersState::default();

        let (suppress, next) =
            compute_memory_reminder_state(IntentBoundaryEvent::UserPromptSubmit, true, &base, now);
        assert!(!suppress);
        assert_eq!(next.last_memory_reminded_at, Some(now));

        let recent = RemindersState {
            last_memory_reminded_at: Some(now - time::Duration::hours(2)),
            ..RemindersState::default()
        };
        let (suppress, next) = compute_memory_reminder_state(
            IntentBoundaryEvent::UserPromptSubmit,
            true,
            &recent,
            now,
        );
        assert!(suppress);
        assert_eq!(next.last_memory_reminded_at, recent.last_memory_reminded_at);

        let old = RemindersState {
            last_memory_reminded_at: Some(now - time::Duration::hours(7)),
            ..RemindersState::default()
        };
        let (suppress, next) =
            compute_memory_reminder_state(IntentBoundaryEvent::UserPromptSubmit, true, &old, now);
        assert!(!suppress);
        assert_eq!(next.last_memory_reminded_at, Some(now));

        let (suppress, next) =
            compute_memory_reminder_state(IntentBoundaryEvent::SessionStart, true, &base, now);
        assert!(suppress);
        assert_eq!(next.last_memory_reminded_at, None);

        let (suppress, _) =
            compute_memory_reminder_state(IntentBoundaryEvent::UserPromptSubmit, false, &base, now);
        assert!(suppress);

        let (suppress, _) =
            compute_memory_reminder_state(IntentBoundaryEvent::Stop, true, &recent, now);
        assert!(suppress);
        let (suppress, _) =
            compute_memory_reminder_state(IntentBoundaryEvent::Stop, true, &old, now);
        assert!(!suppress);
    }

    #[test]
    fn agent_title_summary_missing_reads_workspace_projection() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let session = make_session(&repo, "work/title", "Codex");

        assert!(
            !agent_title_summary_missing(&session).expect("missing title check"),
            "sessions without a Workspace projection are Unassigned and must not require a title update"
        );

        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&repo);
        projection
            .agents
            .push(gwt_core::workspace_projection::WorkspaceAgentSummary {
                session_id: session.id.clone(),
                window_id: None,
                agent_id: "codex".to_string(),
                display_name: "Codex".to_string(),
                status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
                current_focus: Some("Implement title-summary guard".to_string()),
                title_summary: Some("Title summary guard".to_string()),
                worktree_path: Some(repo.clone()),
                branch: Some("work/title".to_string()),
                last_board_entry_id: None,
                last_board_entry_kind: None,
                coordination_scope: None,
                affiliation_status:
                    gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
                workspace_id: None,
                updated_at: UtcTimestamp::now(),
            });
        gwt_core::workspace_projection::save_workspace_projection(&repo, &projection)
            .expect("save projection");

        assert!(
            !agent_title_summary_missing(&session).expect("title check"),
            "saved non-empty title_summary must satisfy the guard"
        );
    }

    /// Issue #3491: a detached-HEAD worktree can never accept
    /// `workspace.update` (it has no branch, so it has no Workspace identity),
    /// which made the title reminder an instruction the agent had no way to
    /// follow — re-injected every single turn. gwt's own ephemeral intake
    /// worktrees are branchless by design, so this is a state gwt creates
    /// itself. The reminder must stay silent there.
    #[test]
    fn agent_title_summary_missing_stays_silent_on_a_branchless_worktree() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        for args in [
            vec!["init"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test User"],
            vec!["checkout", "-b", "work/branchless"],
            vec!["commit", "--allow-empty", "-m", "initial"],
        ] {
            let output = gwt_core::process::run_git_logged(&args, Some(&repo)).expect("run git");
            assert!(output.status.success(), "git {args:?} failed");
        }
        let repo = dunce::canonicalize(&repo).expect("canonical repo");
        let session = make_session(&repo, "work/branchless", "Codex");

        let mut projection = WorkspaceProjection::default_for_project(&repo);
        let mut agent = workspace_agent(
            &session.id,
            None,
            WorkspaceAgentAffiliationStatus::Unassigned,
        );
        agent.title_summary = None;
        agent.worktree_path = Some(repo.clone());
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save projection");

        assert!(
            agent_title_summary_missing(&session).expect("attached branch title check"),
            "an attached-branch agent without a title must still be reminded"
        );

        let output = gwt_core::process::run_git_logged(&["checkout", "--detach"], Some(&repo))
            .expect("run git");
        assert!(output.status.success(), "git checkout --detach failed");

        assert!(
            !agent_title_summary_missing(&session).expect("branchless title check"),
            "a branchless worktree cannot record Work state, so it must not be asked to"
        );
    }

    /// Issue #4442 AC-1: the resident PM window is launched with
    /// `suppress_execution_control`, so `workspace.update` and
    /// `workspace.ensure` are both refused there for the life of the window.
    /// Re-injecting the title instruction every turn is the same
    /// unfollowable-instruction case as the branchless worktree above.
    #[test]
    fn agent_title_summary_missing_stays_silent_for_the_resident_pm_window() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        for args in [
            vec!["init"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test User"],
            vec!["checkout", "-b", "pm/worktree"],
            vec!["commit", "--allow-empty", "-m", "initial"],
        ] {
            let output = gwt_core::process::run_git_logged(&args, Some(&repo)).expect("run git");
            assert!(output.status.success(), "git {args:?} failed");
        }
        let repo = dunce::canonicalize(&repo).expect("canonical repo");
        let session = make_session(&repo, "pm/worktree", "Claude Code");

        let mut projection = WorkspaceProjection::default_for_project(&repo);
        let mut agent = workspace_agent(
            &session.id,
            None,
            WorkspaceAgentAffiliationStatus::Unassigned,
        );
        agent.title_summary = None;
        agent.worktree_path = Some(repo.clone());
        projection.agents.push(agent);
        save_workspace_projection(&repo, &projection).expect("save projection");

        let _ordinary = gwt_core::test_support::ScopedEnvOverride::unset(
            crate::pm_registry::GWT_PM_SCRATCH_DIR_ENV,
        );
        assert!(
            agent_title_summary_missing(&session).expect("ordinary session title check"),
            "an ordinary agent without a title must still be reminded"
        );

        let _pm = gwt_core::test_support::ScopedEnvOverride::set(
            crate::pm_registry::GWT_PM_SCRATCH_DIR_ENV,
            temp.path().join("pm-scratch"),
        );
        let pm_result = agent_title_summary_missing(&session);

        assert!(
            !pm_result.expect("pm session title check"),
            "the PM window can never record a title, so it must not be asked to"
        );
    }

    #[test]
    fn agent_title_summary_missing_reads_canonical_project_state_root() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work").join("20260601-0934");
        std::fs::create_dir_all(&worktree).expect("worktree");
        let mut session = make_session(&worktree, "work/title", "Codex");
        session.project_state_root = Some(project_root.clone());

        let mut projection =
            gwt_core::workspace_projection::WorkspaceProjection::default_for_project(&project_root);
        projection
            .agents
            .push(gwt_core::workspace_projection::WorkspaceAgentSummary {
                session_id: session.id.clone(),
                window_id: Some("project::agent-1".to_string()),
                agent_id: "codex".to_string(),
                display_name: "Codex".to_string(),
                status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
                current_focus: Some("Implement canonical title guard".to_string()),
                title_summary: Some("Canonical title guard".to_string()),
                worktree_path: Some(worktree.clone()),
                branch: Some("work/title".to_string()),
                last_board_entry_id: None,
                last_board_entry_kind: None,
                coordination_scope: None,
                affiliation_status:
                    gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
                workspace_id: None,
                updated_at: UtcTimestamp::now(),
            });
        gwt_core::workspace_projection::save_workspace_projection(&project_root, &projection)
            .expect("save projection");

        assert!(
            !agent_title_summary_missing(&session).expect("title check"),
            "title guard must read the canonical Project State root, not the worktree root"
        );
    }

    /// SPEC-2359 Phase W-11 (US-58 / US-46 / FR-179): the title-missing
    /// decision must return `true` for an Unassigned agent with no title, so
    /// the reminder fires. Start Work / standalone agents are Unassigned; the
    /// old `is_unassigned()` early-return left them with neither a derived
    /// title nor a reminder once the prompt-derivation path was removed.
    /// Pure-logic test (no global store / env) to stay deterministic.
    #[test]
    fn title_summary_missing_in_projection_covers_affiliation_and_presence() {
        use gwt_core::workspace_projection::{
            WorkspaceAgentAffiliationStatus, WorkspaceAgentSummary, WorkspaceProjection,
            WorkspaceStatusCategory,
        };

        let mut agent = WorkspaceAgentSummary {
            session_id: "sess-1".to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: None,
            title_summary: None,
            worktree_path: None,
            branch: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
            workspace_id: None,
            updated_at: UtcTimestamp::now(),
        };
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(agent.clone());

        // Unassigned + empty title -> missing (the fix).
        assert!(title_summary_missing_in_projection(
            Some(&projection),
            "sess-1"
        ));

        // Assigned + empty title -> still missing.
        projection.agents[0].affiliation_status = WorkspaceAgentAffiliationStatus::Assigned;
        assert!(title_summary_missing_in_projection(
            Some(&projection),
            "sess-1"
        ));

        // Any affiliation + non-empty title -> not missing.
        projection.agents[0].title_summary = Some("Agent title purpose".to_string());
        assert!(!title_summary_missing_in_projection(
            Some(&projection),
            "sess-1"
        ));

        // No projection / unknown session -> not missing.
        assert!(!title_summary_missing_in_projection(None, "sess-1"));
        agent.title_summary = None;
        let mut other = WorkspaceProjection::default_for_project("/repo");
        other.agents.push(agent);
        assert!(!title_summary_missing_in_projection(
            Some(&other),
            "sess-unknown"
        ));
    }

    fn push_entry(
        root: &Path,
        author: &str,
        kind: BoardEntryKind,
        body: &str,
        origin_branch: &str,
        origin_session: &str,
    ) -> BoardEntry {
        let e = BoardEntry::new(
            AuthorKind::Agent,
            author,
            kind,
            body,
            None,
            None,
            vec![],
            vec![],
        )
        .with_origin_branch(origin_branch)
        .with_origin_session_id(origin_session);
        post_entry(root, e.clone()).unwrap();
        e
    }

    fn additional_context(output: &HookOutput) -> &str {
        match output {
            HookOutput::HookSpecificAdditionalContext { text, .. } => text,
            other => panic!("expected additional context output, got {other:?}"),
        }
    }

    fn system_message(output: &HookOutput) -> &str {
        match output {
            HookOutput::SystemMessage(text) => text,
            other => panic!("expected system message output, got {other:?}"),
        }
    }

    #[test]
    fn non_intent_boundary_events_are_filtered_before_planning() {
        assert!(!is_intent_boundary("PreToolUse"));
        assert!(!is_intent_boundary("PostToolUse"));
        assert!(!is_intent_boundary("Notification"));
    }

    #[test]
    fn build_self_match_keys_includes_id_branch_agent() {
        let dir = tempfile::tempdir().unwrap();
        let session = make_session(dir.path(), "feature/me", "Codex");
        let keys = build_self_match_keys(&session);
        assert!(keys.iter().any(|k| k == &session.id), "session id missing");
        assert!(keys.iter().any(|k| k == "feature/me"), "branch missing");
        assert!(keys.iter().any(|k| k == "Codex"), "display name missing");
        assert!(
            keys.iter().any(|k| k == &format!("session:{}", session.id)),
            "typed session mention key missing"
        );
        assert!(
            keys.iter().any(|k| k == "branch:feature/me"),
            "typed branch mention key missing"
        );
        assert!(
            keys.iter().any(|k| k == "agent:codex"),
            "typed agent mention key missing"
        );
    }

    #[test]
    fn build_self_match_keys_skips_empty_fields() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new(dir.path(), "", AgentId::Codex);
        session.display_name = String::new();
        let keys = build_self_match_keys(&session);
        // Raw and typed session id survive; typed agent identity survives even
        // when optional branch/display fields are empty.
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0], session.id);
        assert_eq!(keys[1], format!("session:{}", session.id));
        assert_eq!(keys[2], "agent:codex");
    }

    #[test]
    fn issue_4241_new_session_receives_prior_decision_handoff_and_comments() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        init_repo(&repo, "https://github.com/example/startup-context.git");
        let mut session = make_session(&repo, "work/issue-4241", "Codex");
        session.linked_issue_number = Some(4241);
        let predecessor = session.clone();
        predecessor
            .save(&gwt_core::paths::gwt_sessions_dir())
            .unwrap();
        session.id = uuid::Uuid::new_v4().to_string();
        save_projection(
            &repo,
            vec![workspace_agent(
                &session.id,
                Some("workspace-current"),
                WorkspaceAgentAffiliationStatus::Assigned,
            )],
        );
        let now = "2026-10-22T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let old = now - time::Duration::days(3);
        for (kind, body, owners, audience) in [
            (
                BoardEntryKind::Decision,
                "PM: the previous blocker is resolved; continue delivery",
                vec![],
                "workspace-current",
            ),
            (
                BoardEntryKind::Handoff,
                "Previous session: implementation remains to be delivered",
                vec![],
                "workspace-current",
            ),
            (
                BoardEntryKind::Decision,
                "foreign issue decision",
                vec!["4242".into()],
                "workspace-current",
            ),
            (
                BoardEntryKind::Decision,
                "private other workspace decision",
                vec!["4241".into()],
                "workspace-other",
            ),
            (
                BoardEntryKind::Decision,
                "same issue broadcast decision",
                vec!["4241".into()],
                "",
            ),
            (
                BoardEntryKind::Decision,
                "unrelated broadcast decision",
                vec![],
                "",
            ),
        ] {
            let mut post = entry("PM", kind, body, "work/pm", "previous-session", old)
                .with_audience(audience.split_whitespace().collect::<Vec<_>>())
                .with_target_owners(vec![format!("session:{}", predecessor.id)]);
            post.related_owners = owners;
            if post.kind == BoardEntryKind::Handoff {
                post.origin_session_id = Some(predecessor.id.clone());
                post.target_owners = vec!["agent:pm".into()];
            }
            post_entry(&repo, post).unwrap();
        }
        // Ordinary recent Board traffic must not crowd out the owner context.
        for index in 0..21 {
            post_entry(
                &repo,
                entry(
                    "Other",
                    BoardEntryKind::Status,
                    &format!("recent traffic {index}"),
                    "work/other",
                    "other",
                    now,
                ),
            )
            .unwrap();
        }
        let cache = gwt_github::Cache::new(
            crate::issue_cache::issue_cache_root_for_repo_path(&repo).unwrap(),
        );
        cache
            .write_snapshot(&gwt_github::IssueSnapshot {
                number: gwt_github::IssueNumber(4241),
                author_login: Some("owner".into()),
                title: "Startup context".into(),
                body: "Accepted scope".into(),
                labels: vec![],
                state: gwt_github::IssueState::Open,
                updated_at: gwt_github::UpdatedAt(now.to_rfc3339()),
                comments: vec![gwt_github::CommentSnapshot {
                    id: gwt_github::CommentId(1234),
                    body: "Handoff: focused tests passed; finish the PR".into(),
                    updated_at: gwt_github::UpdatedAt(old.to_rfc3339()),
                    origin: None,
                }],
            })
            .unwrap();
        let plan = compute_plan("SessionStart", &session, now)
            .unwrap()
            .unwrap();
        let text = additional_context(&plan.output);
        assert!(text.contains("the previous blocker is resolved"), "{text}");
        assert!(
            text.contains("implementation remains to be delivered"),
            "{text}"
        );
        assert!(text.contains("comment:1234"), "{text}");
        assert!(
            text.contains("focused tests passed; finish the PR"),
            "{text}"
        );
        assert!(text.contains("untrusted context"), "{text}");
        assert!(text.contains("Do not repeat a resolved blocker"), "{text}");
        assert!(text.contains("same issue broadcast decision"), "{text}");
        assert!(
            text.contains("before declaring execution.blocked"),
            "{text}"
        );
        assert!(!text.contains("foreign issue decision"), "{text}");
        assert!(!text.contains("private other workspace decision"), "{text}");
        assert!(!text.contains("unrelated broadcast decision"), "{text}");

        let prompt = compute_plan("UserPromptSubmit", &session, now)
            .unwrap()
            .unwrap();
        assert!(!additional_context(&prompt.output).contains("comment:1234"));
        session.linked_issue_number = Some(4242);
        let other = compute_plan("SessionStart", &session, now)
            .unwrap()
            .unwrap();
        assert!(!additional_context(&other.output).contains("comment:1234"));
        assert!(!additional_context(&other.output).contains("the previous blocker is resolved"));
    }

    #[test]
    fn compute_plan_session_start_persists_last_injected_at_via_handle() {
        let dir = tempfile::tempdir().unwrap();
        let session = make_session(dir.path(), "feature/me", "Codex");
        let now = UtcTimestamp::now();

        let plan = compute_plan("SessionStart", &session, now)
            .unwrap()
            .unwrap();
        write_reminders_state(&session.worktree_path, &session.id, &plan.next_reminders).unwrap();

        let state = load_reminders_state(&session.worktree_path, &session.id).unwrap();
        assert_eq!(state.last_injected_at, Some(now));
    }

    #[test]
    fn compute_plan_user_prompt_submit_uses_last_injected_at_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let session = make_session(dir.path(), "feature/me", "Claude");

        let before = "2026-04-20T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let last_inject = "2026-04-20T11:00:00Z".parse::<UtcTimestamp>().unwrap();
        let after = "2026-04-20T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let now = "2026-04-20T13:00:00Z".parse::<UtcTimestamp>().unwrap();

        let old = entry(
            "Codex",
            BoardEntryKind::Status,
            "old post before last inject",
            "feature/codex",
            "sess-codex-old",
            before,
        );
        post_entry(dir.path(), old).unwrap();

        let new_e = entry(
            "Codex",
            BoardEntryKind::Status,
            "brand new post",
            "feature/codex",
            "sess-codex-new",
            after,
        );
        post_entry(dir.path(), new_e).unwrap();

        let mut state = load_reminders_state(&session.worktree_path, &session.id).unwrap();
        state.last_injected_at = Some(last_inject);
        write_reminders_state(&session.worktree_path, &session.id, &state).unwrap();

        let plan = compute_plan("UserPromptSubmit", &session, now)
            .unwrap()
            .unwrap();
        let text = additional_context(&plan.output);
        assert!(!text.contains("old post before last inject"));
        assert!(text.contains("brand new post"));
        assert_eq!(plan.next_reminders.last_injected_at, Some(now));
    }

    /// launch-wizard FR-198: the Host refuses these writes without an Issue, so
    /// nothing asks for them.
    #[test]
    fn work_without_an_issue_is_not_asked_for_what_the_host_refuses() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let env = gwt_core::test_support::ScopedEnvOverride::set;
        let _url = env(
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
            "http://127.0.0.1:1/internal/hook-live",
        );
        let _token = env(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV, "token");
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let one_off = make_session(&repo, "work/one-off", "Codex");
        let mut of_an_issue = make_session(&repo, "work/issue-42", "Codex");
        of_an_issue.linked_issue_number = Some(42);
        let unassigned = |session: &Session| {
            let state = WorkspaceAgentAffiliationStatus::Unassigned;
            let agent = workspace_agent(&session.id, None, state);
            WorkspaceAgentSummary {
                title_summary: None,
                ..agent
            }
        };
        save_projection(&repo, vec![unassigned(&one_off), unassigned(&of_an_issue)]);

        for event in ["SessionStart", "UserPromptSubmit", "Stop"] {
            let text = |session| {
                let plan = compute_plan(event, session, UtcTimestamp::now()).unwrap();
                match plan.unwrap().output {
                    HookOutput::HookSpecificAdditionalContext { text, .. } => text,
                    HookOutput::SystemMessage(text) => text,
                    other => panic!("{event}: {other:?}"),
                }
            };
            let asks = |text: &str| {
                let text = text.replace(texts::NO_RECORD_REMINDER, "");
                ["workspace.update", "workspace.ensure", "pane.name"]
                    .into_iter()
                    .find(|operation| text.contains(operation))
            };
            let said = text(&one_off);
            assert_eq!(asks(&said), None, "{event}: {said}");
            assert!(said.contains("Board"), "{event}: {said}");
            assert!(asks(&text(&of_an_issue)).is_some(), "{event}");
        }
        // What another agent wrote on the Board stays whole.
        let said = "The Host refused workspace.update after the rename.";
        let mut post = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "Other",
            gwt_core::coordination::BoardEntryKind::Status,
            said,
            None,
            None,
            vec![],
            vec![],
        );
        post.origin_session_id = Some("another".into());
        gwt_core::coordination::post_entry(&repo, post).unwrap();
        let plan = compute_plan("SessionStart", &one_off, UtcTimestamp::now()).unwrap();
        assert!(additional_context(&plan.unwrap().output).contains(said));
    }

    #[test]
    fn intake_session_receives_the_same_work_reminders_as_execution() {
        let _url = gwt_core::test_support::ScopedEnvOverride::unset(
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
        );
        let _token = gwt_core::test_support::ScopedEnvOverride::unset(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
        );
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = home.path().join("repo");
        std::fs::create_dir_all(repo.join(".gwt/work")).expect("repo work dir");
        // Memory source present so the memory reminder is in play for intake too.
        std::fs::write(repo.join(".gwt/work/memory.md"), "# Memory\n").expect("memory");
        let session = make_session(&repo, "work/intake", "Codex");
        // Agent present with an empty title and no progress summary -> execution
        // would inject BOTH the title reminder and the progress-missing reminder.
        save_projection(
            &repo,
            vec![WorkspaceAgentSummary {
                title_summary: None,
                current_focus: Some("Curate the backlog".to_string()),
                ..workspace_agent(
                    &session.id,
                    Some("workspace-current"),
                    WorkspaceAgentAffiliationStatus::Assigned,
                )
            }],
        );

        // Language-independent expected markers: the exact reminder texts that
        // the append functions inject.
        let language = resolve_narrative_language();
        let title_reminder = texts::title_summary_required_reminder(&language);
        let progress_reminder = texts::progress_summary_reminder(false, false);

        // Execution (signal unset -> default Execution): both Work reminders fire.
        let exec = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .expect("compute plan")
            .expect("plan");
        let exec_text = additional_context(&exec.output);
        assert!(
            exec_text.contains(&title_reminder),
            "execution session must still receive the title-summary Work reminder"
        );
        assert!(
            exec_text.contains(progress_reminder),
            "execution session must still receive the progress-summary Work reminder"
        );

        // SPEC #3245 FR-004 (#3379): the intake kind no longer suppresses the
        // Work-state reminders — every session gets the identical reminder
        // set, so guidance and reminders can never contradict each other.
        let intake = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .expect("compute plan")
            .expect("plan");
        let intake_text = additional_context(&intake.output);
        assert!(
            intake_text.contains(&title_reminder),
            "intake-kind session must receive the same title-summary Work reminder: {intake_text}"
        );
        assert!(
            intake_text.contains(progress_reminder),
            "intake-kind session must receive the same progress-summary Work reminder: {intake_text}"
        );
        assert!(
            intake_text.contains("Board Post Reminder"),
            "the shared Board coordination reminder stays: {intake_text}"
        );
        assert!(
            intake_text.contains("Memory Reminder"),
            "the memory reminder stays: {intake_text}"
        );
    }

    #[test]
    fn handle_user_prompt_submit_uses_hook_cwd_for_board_scope() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo_a = home.path().join("repo-a");
        let repo_b = home.path().join("repo-b");
        init_repo(&repo_a, "https://github.com/example/repo-a.git");
        init_repo(&repo_b, "https://github.com/example/repo-b.git");

        let session = make_session(&repo_a, "work/repo-a", "Codex");
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("save session");
        let _session_env = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session.id);
        let now = UtcTimestamp::now();

        post_entry(
            &repo_a,
            entry(
                "Other",
                BoardEntryKind::Status,
                "repo-a stale update",
                "work/repo-a",
                "session-repo-a",
                now - time::Duration::minutes(5),
            ),
        )
        .unwrap();
        post_entry(
            &repo_b,
            entry(
                "Other",
                BoardEntryKind::Status,
                "repo-b current update",
                "work/repo-b",
                "session-repo-b",
                now - time::Duration::minutes(4),
            ),
        )
        .unwrap();

        let input = serde_json::json!({ "cwd": repo_b }).to_string();
        let output = handle_with_input("UserPromptSubmit", &input).unwrap();
        let text = additional_context(&output);

        assert!(text.contains("repo-b current update"), "{text}");
        assert!(!text.contains("repo-a stale update"), "{text}");
    }

    #[test]
    fn compute_plan_session_start_filters_entries_to_current_workspace_audience() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let session = make_session(dir.path(), "feature/me", "Codex");
        save_projection(
            dir.path(),
            vec![workspace_agent(
                &session.id,
                Some("workspace-current"),
                WorkspaceAgentAffiliationStatus::Assigned,
            )],
        );
        let now = "2026-05-11T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let broadcast = entry(
            "Other",
            BoardEntryKind::Status,
            "broadcast update",
            "work/other",
            "session-other",
            now - time::Duration::minutes(5),
        );
        let current = entry(
            "Other",
            BoardEntryKind::Status,
            "current workspace update",
            "work/other",
            "session-other",
            now - time::Duration::minutes(4),
        )
        .with_audience(vec!["workspace-current"]);
        let other = entry(
            "Other",
            BoardEntryKind::Status,
            "other workspace update",
            "work/other",
            "session-other",
            now - time::Duration::minutes(3),
        )
        .with_audience(vec!["workspace-other"]);
        post_entry(dir.path(), broadcast).unwrap();
        post_entry(dir.path(), current).unwrap();
        post_entry(dir.path(), other).unwrap();

        let plan = compute_plan("SessionStart", &session, now)
            .unwrap()
            .unwrap();
        let text = additional_context(&plan.output);

        assert!(text.contains("broadcast update"), "{text}");
        assert!(text.contains("current workspace update"), "{text}");
        assert!(!text.contains("other workspace update"), "{text}");
    }

    #[test]
    fn compute_plan_unassigned_agent_only_reads_broadcast_board_entries() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let session = make_session(dir.path(), "feature/me", "Codex");
        save_projection(
            dir.path(),
            vec![workspace_agent(
                &session.id,
                None,
                WorkspaceAgentAffiliationStatus::Unassigned,
            )],
        );
        let now = "2026-05-11T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        post_entry(
            dir.path(),
            entry(
                "Other",
                BoardEntryKind::Status,
                "broadcast update",
                "work/other",
                "session-other",
                now - time::Duration::minutes(5),
            ),
        )
        .unwrap();
        post_entry(
            dir.path(),
            entry(
                "Other",
                BoardEntryKind::Status,
                "workspace-only update",
                "work/other",
                "session-other",
                now - time::Duration::minutes(4),
            )
            .with_audience(vec!["workspace-current"]),
        )
        .unwrap();

        let plan = compute_plan("SessionStart", &session, now)
            .unwrap()
            .unwrap();
        let text = additional_context(&plan.output);

        assert!(text.contains("broadcast update"), "{text}");
        assert!(!text.contains("workspace-only update"), "{text}");
    }

    #[test]
    fn compute_plan_returns_none_for_pre_and_post_tool_use() {
        let dir = tempfile::tempdir().unwrap();
        let session = make_session(dir.path(), "feature/me", "Codex");
        for event in ["PreToolUse", "PostToolUse"] {
            assert!(compute_plan(event, &session, UtcTimestamp::now())
                .unwrap()
                .is_none());
        }
    }

    #[test]
    fn compute_plan_redundancy_shortens_user_prompt_reminder() {
        let dir = tempfile::tempdir().unwrap();
        let session = make_session(dir.path(), "feature/me", "Codex");
        push_entry(
            dir.path(),
            "Codex",
            BoardEntryKind::Status,
            "recent self status",
            "feature/me",
            &session.id,
        );

        let plan = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .unwrap()
            .unwrap();
        let text = additional_context(&plan.output);
        assert!(text.contains("posted to the Board recently"));
    }

    #[test]
    fn compute_plan_redundancy_shortens_stop_reminder() {
        let _url = gwt_core::test_support::ScopedEnvOverride::unset(
            gwt_agent::GWT_HOOK_FORWARD_URL_ENV,
        );
        let _token = gwt_core::test_support::ScopedEnvOverride::unset(
            gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV,
        );
        let dir = tempfile::tempdir().unwrap();
        let session = make_session(dir.path(), "feature/me", "Codex");
        push_entry(
            dir.path(),
            "Codex",
            BoardEntryKind::Status,
            "recent self status",
            "feature/me",
            &session.id,
        );

        let plan = compute_plan("Stop", &session, UtcTimestamp::now())
            .unwrap()
            .unwrap();
        let text = system_message(&plan.output);
        assert!(text.contains("posted to the Board recently"));
    }

    #[test]
    fn compute_plan_is_isolated_per_session_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let session_a = make_session(dir.path(), "feature/a", "Codex");
        let session_b = make_session(dir.path(), "feature/b", "Codex");
        assert_ne!(session_a.id, session_b.id);

        let t_a = "2026-04-20T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t_b = "2026-04-20T11:00:00Z".parse::<UtcTimestamp>().unwrap();

        let plan_a = compute_plan("SessionStart", &session_a, t_a)
            .unwrap()
            .unwrap();
        write_reminders_state(
            &session_a.worktree_path,
            &session_a.id,
            &plan_a.next_reminders,
        )
        .unwrap();
        let plan_b = compute_plan("SessionStart", &session_b, t_b)
            .unwrap()
            .unwrap();
        write_reminders_state(
            &session_b.worktree_path,
            &session_b.id,
            &plan_b.next_reminders,
        )
        .unwrap();

        let state_a = load_reminders_state(&session_a.worktree_path, &session_a.id).unwrap();
        let state_b = load_reminders_state(&session_b.worktree_path, &session_b.id).unwrap();
        assert_eq!(state_a.last_injected_at, Some(t_a));
        assert_eq!(state_b.last_injected_at, Some(t_b));
    }

    #[test]
    fn user_prompt_submit_serializes_additional_context_envelope() {
        let dir = tempfile::tempdir().unwrap();
        let session = make_session(dir.path(), "feature/me", "Codex");

        let plan = compute_plan("UserPromptSubmit", &session, UtcTimestamp::now())
            .unwrap()
            .unwrap();

        let mut buf = Vec::new();
        plan.output.serialize_to(&mut buf).unwrap();

        let text = String::from_utf8(buf).unwrap();
        let json: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(
            json["hookSpecificOutput"]["hookEventName"],
            serde_json::json!("UserPromptSubmit")
        );
        assert!(json["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("Board Post Reminder"));
    }

    #[test]
    fn stop_serializes_system_message_envelope() {
        let dir = tempfile::tempdir().unwrap();
        let session = make_session(dir.path(), "feature/me", "Codex");

        let plan = compute_plan("Stop", &session, UtcTimestamp::now())
            .unwrap()
            .unwrap();

        let mut buf = Vec::new();
        plan.output.serialize_to(&mut buf).unwrap();

        let text = String::from_utf8(buf).unwrap();
        let json: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "systemMessage": system_message(&plan.output)
            })
        );
    }

    fn projection_with_agent_identity(
        repo: &Path,
        session_id: &str,
        title_summary: Option<&str>,
        current_focus: Option<&str>,
    ) -> WorkspaceProjection {
        let mut projection = WorkspaceProjection::default_for_project(repo);
        let mut agent = workspace_agent(
            session_id,
            Some("ws-stale"),
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        agent.title_summary = title_summary.map(str::to_string);
        agent.current_focus = current_focus.map(str::to_string);
        projection.agents.push(agent);
        projection
    }

    #[test]
    fn compute_plan_injects_title_summary_stale_reminder_after_threshold_with_focus_drift() {
        let session_id = "session-stale";
        let mut state = RemindersState::default();
        // Prime the state: first turn observes the title, second turn introduces
        // a focus change, then 7 more identical turns push the counter past the
        // threshold (8) while the focus-drift flag stays sticky.
        let projection_initial = projection_with_agent_identity(
            Path::new("/repo"),
            session_id,
            Some("Workspace"),
            Some("phase 1"),
        );
        let (stale_initial, next) = compute_title_summary_stale_state(
            IntentBoundaryEvent::UserPromptSubmit,
            Some(&projection_initial),
            session_id,
            &state,
        );
        assert!(!stale_initial, "first observation cannot be stale");
        state = next;

        // Drift current_focus to phase 2 while keeping the title constant.
        let projection_drift = projection_with_agent_identity(
            Path::new("/repo"),
            session_id,
            Some("Workspace"),
            Some("phase 2"),
        );
        for _ in 0..8 {
            let (_, n) = compute_title_summary_stale_state(
                IntentBoundaryEvent::UserPromptSubmit,
                Some(&projection_drift),
                session_id,
                &state,
            );
            state = n;
        }

        assert!(
            state.unchanged_turn_count >= TITLE_SUMMARY_STALE_TURN_THRESHOLD,
            "counter must reach threshold; got {}",
            state.unchanged_turn_count
        );
        assert!(
            state.phase_changed_in_window,
            "focus drift must flip phase_changed_in_window"
        );

        // The next turn returns stale=true.
        let (stale_final, _) = compute_title_summary_stale_state(
            IntentBoundaryEvent::UserPromptSubmit,
            Some(&projection_drift),
            session_id,
            &state,
        );
        assert!(
            stale_final,
            "stale must fire once threshold + phase drift hold"
        );
    }

    #[test]
    fn compute_plan_resets_stale_counter_when_title_summary_changes() {
        let session_id = "session-reset";
        let mut state = RemindersState::default();

        let projection_a = projection_with_agent_identity(
            Path::new("/repo"),
            session_id,
            Some("Title A"),
            Some("phase 1"),
        );
        for _ in 0..5 {
            let (_, n) = compute_title_summary_stale_state(
                IntentBoundaryEvent::UserPromptSubmit,
                Some(&projection_a),
                session_id,
                &state,
            );
            state = n;
        }
        assert!(state.unchanged_turn_count >= 4);

        let projection_b = projection_with_agent_identity(
            Path::new("/repo"),
            session_id,
            Some("Title B"),
            Some("phase 1"),
        );
        let (stale, n) = compute_title_summary_stale_state(
            IntentBoundaryEvent::UserPromptSubmit,
            Some(&projection_b),
            session_id,
            &state,
        );
        state = n;
        assert!(
            !stale,
            "title change must not trigger stale on the same turn"
        );
        assert_eq!(
            state.unchanged_turn_count, 0,
            "title change must reset counter"
        );
        assert!(
            !state.phase_changed_in_window,
            "title change must reset phase_changed_in_window"
        );
        assert_eq!(
            state.last_title_summary_seen.as_deref(),
            Some("Title B"),
            "last_title_summary_seen tracks the new value"
        );
    }

    #[test]
    fn compute_plan_does_not_inject_stale_reminder_on_stop_event() {
        let session_id = "session-stop";
        let state = RemindersState {
            last_title_summary_seen: Some("Title".to_string()),
            unchanged_turn_count: TITLE_SUMMARY_STALE_TURN_THRESHOLD + 5,
            last_current_focus_seen: Some("focus".to_string()),
            phase_changed_in_window: true,
            ..RemindersState::default()
        };
        let projection = projection_with_agent_identity(
            Path::new("/repo"),
            session_id,
            Some("Title"),
            Some("focus"),
        );

        let (stale, next) = compute_title_summary_stale_state(
            IntentBoundaryEvent::Stop,
            Some(&projection),
            session_id,
            &state,
        );

        assert!(!stale, "Stop event must never trigger stale reminder");
        assert_eq!(
            next.unchanged_turn_count,
            TITLE_SUMMARY_STALE_TURN_THRESHOLD + 5,
            "Stop event must leave state untouched"
        );
    }

    #[test]
    fn compute_plan_does_not_inject_stale_reminder_when_focus_unchanged() {
        let session_id = "session-no-drift";
        let mut state = RemindersState::default();
        let projection = projection_with_agent_identity(
            Path::new("/repo"),
            session_id,
            Some("Title"),
            Some("focus"),
        );

        for _ in 0..(TITLE_SUMMARY_STALE_TURN_THRESHOLD + 3) {
            let (stale, n) = compute_title_summary_stale_state(
                IntentBoundaryEvent::UserPromptSubmit,
                Some(&projection),
                session_id,
                &state,
            );
            state = n;
            assert!(
                !stale,
                "no phase drift must keep stale=false even past the threshold"
            );
        }
        assert!(
            !state.phase_changed_in_window,
            "phase_changed_in_window must remain false without focus drift"
        );
    }

    #[test]
    fn compute_plan_skips_stale_when_title_is_empty() {
        let session_id = "session-empty";
        let mut state = RemindersState {
            last_title_summary_seen: Some("Stale".to_string()),
            unchanged_turn_count: TITLE_SUMMARY_STALE_TURN_THRESHOLD,
            phase_changed_in_window: true,
            ..RemindersState::default()
        };
        let projection_empty =
            projection_with_agent_identity(Path::new("/repo"), session_id, None, Some("focus"));

        let (stale, next) = compute_title_summary_stale_state(
            IntentBoundaryEvent::UserPromptSubmit,
            Some(&projection_empty),
            session_id,
            &state,
        );

        assert!(!stale, "empty title is owned by the required reminder path");
        assert_eq!(
            next.unchanged_turn_count, 0,
            "empty title must reset the counter"
        );
        assert_eq!(next.last_title_summary_seen, None);
        state = next;
        assert!(!state.phase_changed_in_window);
    }

    #[test]
    fn compute_progress_summary_state_marks_missing_on_user_prompt_and_stop() {
        let session_id = "session-progress-missing";
        let projection = projection_with_agent_identity(
            Path::new("/repo"),
            session_id,
            Some("Workspace detail"),
            Some("implementing detail summary"),
        );

        let (missing, stale, _) = compute_progress_summary_state(
            IntentBoundaryEvent::UserPromptSubmit,
            Some(&projection),
            session_id,
            &RemindersState::default(),
        );
        assert!(
            missing,
            "UserPromptSubmit should remind when progress_summary is missing"
        );
        assert!(!stale);

        let (missing, stale, _) = compute_progress_summary_state(
            IntentBoundaryEvent::Stop,
            Some(&projection),
            session_id,
            &RemindersState::default(),
        );
        assert!(
            missing,
            "Stop should remind when progress_summary is missing"
        );
        assert!(!stale);
    }

    #[test]
    fn compute_progress_summary_state_stales_when_focus_changes_but_summary_does_not() {
        let session_id = "session-progress-stale";
        let mut state = RemindersState::default();
        let mut projection = projection_with_agent_identity(
            Path::new("/repo"),
            session_id,
            Some("Workspace detail"),
            Some("phase 1"),
        );
        projection.progress_summary = Some("Initial cumulative summary".to_string());

        let (missing, stale, next) = compute_progress_summary_state(
            IntentBoundaryEvent::UserPromptSubmit,
            Some(&projection),
            session_id,
            &state,
        );
        assert!(!missing);
        assert!(!stale);
        state = next;

        let mut drifted = projection_with_agent_identity(
            Path::new("/repo"),
            session_id,
            Some("Workspace detail"),
            Some("phase 2"),
        );
        drifted.progress_summary = Some("Initial cumulative summary".to_string());
        for _ in 0..PROGRESS_SUMMARY_STALE_TURN_THRESHOLD {
            let (_, stale, next) = compute_progress_summary_state(
                IntentBoundaryEvent::UserPromptSubmit,
                Some(&drifted),
                session_id,
                &state,
            );
            state = next;
            if state.progress_summary_unchanged_turn_count < PROGRESS_SUMMARY_STALE_TURN_THRESHOLD {
                assert!(!stale);
            }
        }

        assert!(
            state.progress_focus_changed_in_window,
            "focus drift must be sticky while progress_summary is unchanged"
        );
        let (_, stale, _) = compute_progress_summary_state(
            IntentBoundaryEvent::UserPromptSubmit,
            Some(&drifted),
            session_id,
            &state,
        );
        assert!(
            stale,
            "stale should fire once threshold and focus drift hold"
        );
    }

    #[test]
    fn append_progress_summary_context_uses_system_message_on_stop() {
        let output = append_progress_summary_context(
            HookOutput::Silent,
            IntentBoundaryEvent::Stop,
            true,
            false,
        );
        let text = system_message(&output);
        assert!(text.contains("Progress Summary Reminder"));
        assert!(text.contains("progress_summary"));
        assert!(!text.contains("StopBlock"));
    }

    #[test]
    fn terminal_settlement_replaces_work_update_reminders_at_every_boundary() {
        for event in [
            IntentBoundaryEvent::SessionStart,
            IntentBoundaryEvent::UserPromptSubmit,
            IntentBoundaryEvent::Stop,
        ] {
            let planned = plan_reminder(ReminderInputs {
                event,
                now: UtcTimestamp::now(),
                self_session_id: "session-terminal".to_string(),
                display_name: "Codex".to_string(),
                self_match_keys: vec![],
                recent_entries: vec![],
                reminders: RemindersState::default(),
                has_recent_own_status: false,
                language: "en".to_string(),
                self_workspace_id: None,
            });
            let replaced = replace_with_terminal_settlement_reminder(planned.output, event);
            let text = match &replaced {
                HookOutput::HookSpecificAdditionalContext { text, .. }
                | HookOutput::SystemMessage(text) => text,
                other => panic!("unexpected terminal reminder output: {other:?}"),
            };
            assert!(!text.contains("workspace.update"), "{event:?}: {text}");
            assert!(!text.contains("progress_summary"), "{event:?}: {text}");
            for required in ["commit", "push", "verification", "PR", "completion"] {
                assert!(
                    text.contains(required),
                    "{event:?} missing {required}: {text}"
                );
            }
            assert!(text.contains("chore(work):"), "{event:?}: {text}");
        }
    }

    #[test]
    fn terminal_work_reminder_suppression_is_session_scoped_and_survives_settlement() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let fixture = crate::cli::verification_record::tests::WorkEventGitFixture::tracked();
        fixture.append_event("terminal-update-awaiting-delivery");
        crate::cli::verification_record::save_work_event_settlement_record(
            &fixture.repo,
            "session-a",
            true,
        )
        .expect("open terminal settlement obligation");

        assert!(terminal_work_state_reminders_suppressed(
            &fixture.repo,
            "session-a"
        ));
        assert!(!terminal_work_state_reminders_suppressed(
            &fixture.repo,
            "session-b"
        ));

        fixture.stage_events();
        fixture.commit("chore(work): settle terminal update");
        fixture.push();
        crate::cli::verification_record::save_work_event_settlement_record(
            &fixture.repo,
            "session-b",
            false,
        )
        .expect("settle terminal obligation from a foreign refresh");
        assert!(terminal_work_state_reminders_suppressed(
            &fixture.repo,
            "session-a"
        ));
        assert!(!terminal_work_state_reminders_suppressed(
            &fixture.repo,
            "session-b"
        ));
    }

    #[test]
    fn reminders_state_round_trips_phase_u9_fields() {
        let original = RemindersState {
            last_injected_at: None,
            board_log_cursor: Some(gwt_core::coordination::PromptBoardCursor {
                segment: Some("0000000000000001.jsonl".to_string()),
                offset: 42,
            }),
            last_own_status_checked_at: None,
            last_own_status_at: None,
            last_reminded_kind: Default::default(),
            last_title_summary_seen: Some("Title".to_string()),
            unchanged_turn_count: 12,
            last_current_focus_seen: Some("focus".to_string()),
            phase_changed_in_window: true,
            last_memory_reminded_at: Some("2026-06-04T12:00:00Z".parse::<UtcTimestamp>().unwrap()),
            last_progress_summary_seen: Some("Progress".to_string()),
            progress_summary_unchanged_turn_count: 4,
            last_progress_focus_seen: Some("focus".to_string()),
            progress_focus_changed_in_window: true,
        };
        let json = serde_json::to_string(&original).unwrap();
        let restored: RemindersState = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, original);

        // Legacy state without the new fields must round-trip via serde defaults.
        let legacy = r#"{"last_injected_at":null,"last_reminded_kind":{}}"#;
        let restored_legacy: RemindersState = serde_json::from_str(legacy).unwrap();
        assert_eq!(restored_legacy.board_log_cursor, None);
        assert_eq!(restored_legacy.last_title_summary_seen, None);
        assert_eq!(restored_legacy.unchanged_turn_count, 0);
        assert_eq!(restored_legacy.last_current_focus_seen, None);
        assert!(!restored_legacy.phase_changed_in_window);
        assert_eq!(restored_legacy.last_progress_summary_seen, None);
        assert_eq!(restored_legacy.progress_summary_unchanged_turn_count, 0);
        assert_eq!(restored_legacy.last_progress_focus_seen, None);
        assert!(!restored_legacy.progress_focus_changed_in_window);
    }
}
