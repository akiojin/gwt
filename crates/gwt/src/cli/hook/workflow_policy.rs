//! `gwtd hook workflow-policy` — hook-driven workflow gating.
//!
//! The policy is deliberately narrow:
//!
//! - reuse the existing consolidated Bash safety policy first
//! - block worktree escape, branch-switching, and direct GitHub workflow CLI
//!   commands before they reach the tool runtime
//! - block direct edits of trusted execution/evidence state files
//! - require the Agent Workspace identity (title) before work starts
//! - hold a pending gwt-discussion Goal Start until it is handled
//! - refuse the direct command forms a repository bans for Codex
//!
//! Owner/SPEC linkage and lane membership never gate tool calls: the owner
//! guard and the intake lane code-edit guard were removed by SPEC #3245
//! (FR-002 / FR-009) after their default-deny classification kept
//! false-positive-blocking legitimate ownerless work. SPEC-first / TDD
//! discipline is carried by skills and guidance, not by this hook.

use std::{io::Read, path::Path};

use gwt_agent::session::{Session, GWT_SESSION_ID_ENV};
use gwt_core::{paths::gwt_sessions_dir, workspace_projection::load_workspace_projection};
use gwt_skills::coordination_guidance::PANE_NAME_FIRST_ACTION_OPERATION;

use crate::discussion_resume::PendingDiscussionGoal;
use crate::pm_registry::pm_identity_exempt_session_for_worktree;

use super::{
    block_bash_policy, effect_classifier, pm_source_guard, HookError, HookEvent, HookOutput,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkflowContext {
    pub title_summary_missing: bool,
    pub pending_discussion_goal: Option<PendingDiscussionGoal>,
    /// Issue #3984: this session is an independent-review dispatch window
    /// (`suppress_execution_control`, no Workspace Work, no Execution Control
    /// Record). Its contract is the inverse of a producing session's: publish
    /// the verdict, touch nothing the implementer produced.
    pub review_dispatch_session: bool,
    /// Issue #4442: this session is the project's resident PM window, which is
    /// launched with `suppress_execution_control` and therefore can never
    /// satisfy the identity gate. Decided by
    /// [`crate::pm_registry::pm_identity_exempt_session`].
    pub pm_session: bool,
    /// Issue #4680 (AC-3): this PM has run `issue.spec.list` recently enough
    /// for the registration it is about to make. Only meaningful together
    /// with `pm_session`; every other session registers unconditionally,
    /// because agents do not call `issue.create` at all (they post Issue
    /// proposals to the Board and the PM registers them).
    pub pm_spec_survey_fresh: bool,
}

impl WorkflowContext {
    /// A context with nothing pending. The name survives from the removed
    /// owner-resolution era so the extensive hook test corpus keeps reading
    /// naturally; it is exactly `Self::default()`.
    pub fn unknown() -> Self {
        Self::default()
    }

    pub fn with_title_summary_missing(mut self, missing: bool) -> Self {
        self.title_summary_missing = missing;
        self
    }

    pub fn with_pending_discussion_goal(mut self, pending: Option<PendingDiscussionGoal>) -> Self {
        self.pending_discussion_goal = pending;
        self
    }

    pub fn with_review_dispatch_session(mut self, review_dispatch_session: bool) -> Self {
        self.review_dispatch_session = review_dispatch_session;
        self
    }

    pub fn with_pm_session(mut self, pm_session: bool) -> Self {
        self.pm_session = pm_session;
        self
    }

    pub fn with_pm_spec_survey_fresh(mut self, fresh: bool) -> Self {
        self.pm_spec_survey_fresh = fresh;
        self
    }
}

pub fn evaluate_with_context(
    event: &HookEvent,
    worktree_root: &Path,
    context: &WorkflowContext,
) -> Result<HookOutput, HookError> {
    effect_classifier::observe_event(event, worktree_root);
    let safety = block_bash_policy::evaluate_without_observation(event, worktree_root)?;
    if safety != HookOutput::Silent {
        return Ok(safety);
    }
    let trusted_state = evaluate_trusted_state_write_guard(event)?;
    if trusted_state != HookOutput::Silent {
        return Ok(trusted_state);
    }
    let review_dispatch = evaluate_review_dispatch_guard(event, context.review_dispatch_session)?;
    if review_dispatch != HookOutput::Silent {
        return Ok(review_dispatch);
    }
    if context.pm_session {
        let source = pm_source_guard::evaluate(event, worktree_root);
        if source != HookOutput::Silent {
            return Ok(source);
        }
    }
    // Issue #3984 (AC-1/AC-4): a review dispatch window owns no Workspace Work,
    // so `workspace.update` can never succeed there. Demanding the title first
    // would deny every non-read-only command — including the verdict publish
    // that is the window's entire job — for the whole life of the session.
    // Issue #4442: the resident PM window is the other session launched with
    // `suppress_execution_control`, and the gate traps it the same way. It is
    // exempted here rather than through the review guard above, because
    // draining `pr.*` and delivering rulings on the Board is the PM's job.
    let title_summary = evaluate_title_summary_guard(
        event,
        context.title_summary_missing && !context.review_dispatch_session && !context.pm_session,
    )?;
    if title_summary != HookOutput::Silent {
        return Ok(title_summary);
    }
    let pending_goal =
        evaluate_pending_discussion_goal_guard(event, context.pending_discussion_goal.as_ref())?;
    if pending_goal != HookOutput::Silent {
        return Ok(pending_goal);
    }
    let spec_survey =
        evaluate_pm_spec_survey_guard(event, context.pm_session && !context.pm_spec_survey_fresh)?;
    if spec_survey != HookOutput::Silent {
        return Ok(spec_survey);
    }
    Ok(HookOutput::Silent)
}

pub fn evaluate(event: &HookEvent, worktree_root: &Path) -> Result<HookOutput, HookError> {
    let context = WorkflowContext::default()
        .with_title_summary_missing(current_agent_workspace_identity_missing(worktree_root)?)
        .with_pending_discussion_goal(
            crate::discussion_resume::load_pending_goal(
                worktree_root,
                gwt_core::env::var(GWT_SESSION_ID_ENV).ok().as_deref(),
            )
            .ok()
            .flatten(),
        )
        .with_review_dispatch_session(crate::scheduler_review::review_dispatch_session_active())
        .with_pm_session(pm_identity_exempt_session_for_worktree(worktree_root));
    // Issue #4680: the survey and the registration it covers arrive in two
    // separate hook processes, so the observation has to be written here, on
    // the way past, before the context is read. Recording first also means a
    // PM that runs `issue.spec.list` and `issue.create` back to back is never
    // denied by its own in-flight survey.
    if event.command().is_some_and(is_spec_survey_command) {
        super::pm_spec_survey::record_survey(worktree_root);
    }
    let context =
        context.with_pm_spec_survey_fresh(super::pm_spec_survey::survey_is_fresh(worktree_root));
    evaluate_with_context(event, worktree_root, &context)
}

pub fn handle() -> Result<HookOutput, HookError> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    handle_with_input(&input)
}

pub fn handle_with_input(input: &str) -> Result<HookOutput, HookError> {
    let Some(event) = HookEvent::read_from_str(input)? else {
        return Ok(HookOutput::Silent);
    };
    let root = crate::cli::hook::worktree::detect_worktree_root();
    evaluate_input(&event, input, &root)
}

pub(crate) fn evaluate_input(
    event: &HookEvent,
    input: &str,
    root: &Path,
) -> Result<HookOutput, HookError> {
    let output = evaluate(event, root)?;
    if output != HookOutput::Silent {
        return Ok(output);
    }
    let design = super::design_source_guard::evaluate(event, root);
    if design != HookOutput::Silent {
        return Ok(design);
    }
    let decision = super::spec_decision_guard::evaluate(event, root);
    if matches!(decision, HookOutput::PreToolUsePermission { .. }) {
        return Ok(decision);
    }
    if let Some(banned) = super::direct_bans::evaluate(input, root) {
        return Ok(banned);
    }
    // After the refusals of the command itself, because it may ask git what a
    // commit holds. A hint goes out only when nothing refuses the tool.
    let area = super::commit_area_guard::handle(event, root);
    Ok(if area == HookOutput::Silent {
        decision
    } else {
        area
    })
}

pub(super) fn load_session_from_env() -> Option<Session> {
    let session_id = gwt_core::env::var(GWT_SESSION_ID_ENV).ok()?;
    let session_path = gwt_sessions_dir().join(format!("{session_id}.toml"));
    Session::load_and_migrate(&session_path).ok()
}

fn current_agent_workspace_identity_missing(worktree_root: &Path) -> Result<bool, HookError> {
    let Some(session) = load_session_from_env() else {
        return Ok(false);
    };
    agent_workspace_identity_missing(worktree_root, &session)
}

fn agent_workspace_identity_missing(
    worktree_root: &Path,
    session: &Session,
) -> Result<bool, HookError> {
    let projection_root = if session.worktree_path.exists() {
        session.worktree_path.as_path()
    } else {
        worktree_root
    };
    let read_missing = || {
        load_workspace_projection(projection_root).map(|projection| {
            projection.as_ref().is_some_and(|projection| {
                projection
                    .latest_agent_for_session(&session.id)
                    .is_some_and(|agent| {
                        !agent.is_unassigned()
                            && (agent
                                .title_summary
                                .as_deref()
                                .is_none_or(|title| title.trim().is_empty())
                                || agent
                                    .current_focus
                                    .as_deref()
                                    .is_none_or(|focus| focus.trim().is_empty()))
                    })
            })
        })
    };
    // A complete identity needs no gate. Only missing or unreadable
    // identities require checking authority against the full Work history.
    if matches!(read_missing(), Ok(false)) {
        return Ok(false);
    }
    // The title requirement is meaningful only for the same Session/container
    // that workspace.update itself can mutate. A stale ambient Session must
    // not brick an unrelated cwd, repository, or branch before the user can
    // inspect and recover it.
    if crate::agent_project_state::resolve_session_work_mutation_target(worktree_root, &session.id)
        .is_err()
    {
        return Ok(false);
    }
    // Issue #5078 (AC-4): a restored window of a Completed execution has no
    // work left to label, and the Host refuses its `workspace.update`. Holding
    // the gate there only loops; the window must reach settlement and close.
    // An explicit relaunch opens an Active successor, which the gate covers.
    if crate::cli::execution_state::is_completed(projection_root) {
        return Ok(false);
    }
    read_missing().map_err(Into::into)
}

fn evaluate_title_summary_guard(
    event: &HookEvent,
    title_summary_missing: bool,
) -> Result<HookOutput, HookError> {
    if !title_summary_missing {
        return Ok(HookOutput::Silent);
    }

    if is_workspace_identity_update_event(event) {
        return Ok(HookOutput::Silent);
    }

    if is_identity_gate_exempt_event(event) || is_escalation_event(event) {
        return Ok(HookOutput::Silent);
    }

    if is_title_sensitive_tool(event) && !is_read_only_exploration_event(event) {
        return Ok(HookOutput::pre_tool_use_permission(
            "Agent Workspace identity is required before work starts. Run workspace.ensure with purpose + current_focus to set it",
            format!("Set both a short work name and current focus before exploration, implementation, or verification commands. This is required so Workspace can show which window is doing what.\n\n\
{}\n\n\
Good example: \"purpose\":\"Agent title improvement\"\n\
Bad example: \"purpose\":\"Agent title improvement complete\"\n\n\
Use the configured narrative language for the purpose. Keep progress, completion, blocker state, and long detail in current_focus, summary, or Board body.\n\n\
workspace.ensure accepts purpose alone; include current_focus to describe the current activity. If it is refused on authority grounds, inspect execution.status and follow its available recovery before retrying ensure. Run each operation as its own gwtd invocation.\n\n\
While the gate is closed you may also run execution.adopt, execution.repair, execution.reopen, workspace.reopen, workspace.repair_close_proof, execution.release_prepared, and memory.add, and escalate with board.post kind:\"blocked\" or issue.comment. If recovery cannot proceed, record execution.blocked with params.reason. Completion, shell commits and pushes stay blocked until the gate is lifted.", identity_command_shape(cfg!(windows), std::env::var("GWT_BIN_PATH").ok().as_deref())),
        ));
    }

    Ok(HookOutput::Silent)
}

/// The command that opens the identity gate, for the shells an agent has.
/// Codex runs PowerShell on Windows, where the heredoc is a syntax error and
/// the command is often not on `PATH` (Issue #8509).
fn identity_command_shape(windows: bool, binary: Option<&str>) -> String {
    let envelope = r#"{"schema_version":1,"operation":"workspace.ensure","params":{"purpose":"<short work title>","current_focus":"<current work focus>"}}"#;
    let mut shape = format!("Required command shape:\ngwtd <<'JSON'\n{envelope}\nJSON");
    if windows {
        shape.push_str(&format!(
            "\n\nIn PowerShell, exactly this and nothing else in the same command. The same form carries every other operation; write a single quote inside the JSON as \\u0027:\n{}",
            super::powershell_envelope::example(binary, envelope)
        ));
    }
    shape
}

/// Issue #3984 (AC-2): the review window's own guard.
///
/// With the title gate lifted, the review session must not inherit a producing
/// session's write surface. It may publish its verdict
/// (`scheduler.review_verdict`), explain it on the Board, and read whatever
/// it needs; it must not rewrite what the implementer produced. The denial is
/// keyed on the canonical JSON envelope operation, which is how every skill
/// invokes gwtd.
fn evaluate_review_dispatch_guard(
    event: &HookEvent,
    review_dispatch_session: bool,
) -> Result<HookOutput, HookError> {
    if !review_dispatch_session {
        return Ok(HookOutput::Silent);
    }
    // The title gate used to stop file edits in a review window as a side
    // effect of denying everything. Lifting it must not open that door: the
    // file tools are the most direct way to rewrite the very diff under review.
    if is_file_edit_tool(event) {
        return Ok(review_dispatch_denial("editing files"));
    }
    if event.tool_name.as_deref() != Some("Bash") {
        return Ok(HookOutput::Silent);
    }
    let Some(command) = event.command() else {
        return Ok(HookOutput::Silent);
    };
    let Some(operation) = json_envelope_operation(command) else {
        return Ok(HookOutput::Silent);
    };
    if !is_review_dispatch_denied_operation(&operation) {
        return Ok(HookOutput::Silent);
    }
    Ok(review_dispatch_denial(&format!("`{operation}`")))
}

fn review_dispatch_denial(subject: &str) -> HookOutput {
    HookOutput::pre_tool_use_permission(
        format!("{subject} is outside the independent review contract"),
        "This window is an independent-review dispatch session (SPEC #3200): it judges the implementation, it never produces or settles it. \
Editing files, and the operations that rewrite the implementer's artifacts or authority — `pr.*`, `issue.spec.*`, `execution.*`, `workspace.*`, `build.*`, `verify.*` — belong to the implementing session and are refused here.\n\n\
Publish the verdict instead, then report it on the Board:\n\
  gwtd <<'JSON'\n\
  {\"schema_version\":1,\"operation\":\"scheduler.review_verdict\",\"params\":{\"issue_number\":<n>,\"reviewed_sha\":\"<sha>\",\"verdict\":\"<verdict json>\"}}\n\
  JSON\n\n\
Read-only inspection (`git log`, `git diff`, the target test run, `issue.view`, `pr.view`, `execution.status`, `verify.lease.status`) stays available.",
    )
}

/// The envelope operations a review dispatch session must not run. Read-only
/// operations inside the same families (`execution.status`, `pr.view`,
/// `workspace.candidates`, `verify.lease.status`, ...) stay available:
/// refusing them would blind the reviewer without protecting anything, and
/// AC-4 requires the review to be able to inspect the state it is judging.
///
/// `verify.*` is denied for a stronger reason than the rest: `verify.run`
/// executes arbitrary commands and persists verification evidence, and its
/// caller-authority check returns empty authority precisely because a review
/// window has no Execution Control Record — so only this hook stands between a
/// reviewer and the implementer's evidence bundle.
fn is_review_dispatch_denied_operation(operation: &str) -> bool {
    if is_read_only_json_envelope_operation(operation) || is_read_only_verify_operation(operation) {
        return false;
    }
    operation.starts_with("execution.")
        || operation.starts_with("agent.registry.")
        || operation.starts_with("workspace.")
        || operation.starts_with("build.")
        || operation.starts_with("pr.")
        || operation.starts_with("issue.spec.")
        || operation.starts_with("verify.")
}

fn is_read_only_verify_operation(operation: &str) -> bool {
    matches!(operation, "verify.lease.status" | "verify.lease-status")
}

fn evaluate_pending_discussion_goal_guard(
    event: &HookEvent,
    pending_discussion_goal: Option<&PendingDiscussionGoal>,
) -> Result<HookOutput, HookError> {
    let Some(goal) = pending_discussion_goal else {
        return Ok(HookOutput::Silent);
    };
    if is_goal_start_or_bookkeeping_event(event) {
        return Ok(HookOutput::Silent);
    }
    if is_mutating_work_event(event) {
        return Ok(HookOutput::pre_tool_use_permission(
            "pending gwt-discussion Goal Start must be handled first",
            format!(
                "A gwt-discussion Action Bundle has a pending gwt-discussion Goal Start. Start, skip, or record the goal failure before changing implementation state.\n\n\
Proposal: {label} - {title}\n\
Goal condition: {condition}\n\n\
Codex path: call `create_goal` with the Goal condition above as the objective, then run JSON operation `discuss.goal_started` with `params.proposal:\"{label}\"`.\n\
Claude Code path: run JSON operation `pane.send` with the `/goal {condition}` text, then run JSON operation `discuss.goal_started` with `params.proposal:\"{label}\"`.\n\
Skip path: if the user rejects or revises the Action Bundle, run JSON operation `discuss.goal_skipped` with `params.proposal:\"{label}\"` and a reason.\n\
Failure path: run JSON operation `discuss.goal_failed` with `params.proposal:\"{label}\"` and a reason, then show the manual `/goal {condition}` line to the user.",
                label = goal.proposal_label,
                title = goal.proposal_title,
                condition = goal.condition,
            ),
        ));
    }
    Ok(HookOutput::Silent)
}

/// Issue #4680 (AC-3 / AC-4): the PM registers a new Issue only after it has
/// established which SPEC owns the area.
///
/// The gate asks whether the PM looked, never what it found. An Issue that
/// belongs to no spec registers exactly as before — the remedy for a denial
/// is one read-only `issue.spec.list`, whose answer may well be "none owns
/// this". That is why this is a gate and not a classifier: classifying the
/// area would have to be right, and a wrong classification would block real
/// work (the failure mode SPEC #3245 removed the owner guard for).
///
/// Only PM sessions are gated. Implementation agents never call
/// `issue.create`: they post Issue proposals to the Board and the PM registers
/// them, so gating them would deny an operation they do not perform.
fn evaluate_pm_spec_survey_guard(
    event: &HookEvent,
    survey_required: bool,
) -> Result<HookOutput, HookError> {
    if !survey_required {
        return Ok(HookOutput::Silent);
    }
    if !is_issue_registration_event(event) {
        return Ok(HookOutput::Silent);
    }
    Ok(pm_spec_survey_denial())
}

fn pm_spec_survey_denial() -> HookOutput {
    HookOutput::pre_tool_use_permission(
        "establish the owning SPEC before registering",
        "Run JSON operation `issue.spec.list` first, then register.\n\n\
It returns every open SPEC with its scope in one call, so it cannot miss the owner the way a keyword phrasing can. `gwt-search` is the supporting step: an empty search result does not establish that no spec owns the area, because the result turns on the words you chose.\n\n\
Read the candidate owner's body, spec/plan/tasks, and all addenda, corrections, and comments. Compare them with current develop, source code, tests, merged PRs, and closed Issues before deciding what remains. Update the existing owner's FR/AC, or justify an independently deliverable child Issue that names its parent.\n\n\
For `issue.create`, supply `params.owner_check`: `owner_spec` is a positive spec number with a nonempty `reason` for the child, or null with nonempty `search_queries` when no spec owns the area. Record the rationale and search queries in one to three lines. No owner remains a valid outcome; this survey gate asks whether you looked, not what you found.\n\n\
Also supply `params.theme_check`: `{\"theme\":123}` for the theme this work belongs to, or `{\"theme\":null,\"reason\":\"...\"}` when it belongs to none."
            .to_string(),
    )
}

/// Why gwtd itself refuses `operation` to the calling Session, if it does.
///
/// The hook reads the operation out of a command line, so a payload that comes
/// from a file, a pipe or another program passes it unseen. Both contracts are
/// about the operation, so the process that runs it asks again.
pub(crate) fn operation_denial(operation: &str, repo_path: &Path) -> Option<String> {
    let denial = if crate::scheduler_review::review_dispatch_session_active() {
        if !is_review_dispatch_denied_operation(operation) {
            return None;
        }
        review_dispatch_denial(&format!("`{operation}`"))
    } else {
        let lists = SPEC_SURVEY_OPERATIONS.contains(&operation);
        if !lists && !ISSUE_REGISTRATION_OPERATIONS.contains(&operation) {
            return None;
        }
        let root = gwt_core::paths::resolve_current_worktree_root(repo_path);
        if !pm_identity_exempt_session_for_worktree(&root) {
            return None;
        }
        if lists {
            super::pm_spec_survey::record_survey(&root);
            return None;
        }
        if super::pm_spec_survey::survey_is_fresh(&root) {
            return None;
        }
        pm_spec_survey_denial()
    };
    match denial {
        HookOutput::PreToolUsePermission { deny_reason, .. } => Some(deny_reason),
        _ => None,
    }
}

/// The two operations that put a new Issue into the backlog.
const ISSUE_REGISTRATION_OPERATIONS: &[&str] = &["issue.create", "issue.spec.create"];
const SPEC_SURVEY_OPERATIONS: &[&str] = &["issue.spec.list"];

fn is_issue_registration_event(event: &HookEvent) -> bool {
    event.command().is_some_and(is_issue_registration_command)
}

fn is_issue_registration_command(command: &str) -> bool {
    is_json_envelope_operation(command, ISSUE_REGISTRATION_OPERATIONS)
}

/// The read-only survey whose execution the gate above is waiting for.
fn is_spec_survey_command(command: &str) -> bool {
    is_json_envelope_operation(command, SPEC_SURVEY_OPERATIONS)
}

/// SPEC-3248 P9a (T-120): the execution/evidence state files are written
/// only by their canonical gwtd operations. Direct edits through the file
/// tools are blocked in every lane — an edited record would fail integrity
/// validation at the gates anyway, so the deny message routes to the
/// canonical operations up front. (Bash-level writes are out of reach of
/// path-based blocking and remain covered by the integrity hashes.)
const TRUSTED_STATE_FILE_NAMES: &[&str] = &[
    "execution-control.json",
    "execution-generation-pointer.json",
    "generation-ledger.json",
    "execution-repair-audit.json",
    "verification-run.json",
    "verification-plan.json",
    "intake-outcome.json",
    "action-obligations.json",
    "action-obligation-revival.json",
    "obligation-suspension.json",
];

/// What the user decided: their rules and instructions, and their answers on
/// Decide cards (pm-agent FR-3431-R9). A record put aside counts too.
const USERS_WORD_FILES: &[&str] = &[
    "/project-state/user-instructions.",
    "/machine-state/user-instructions.",
    "/project-state/decision-queue.",
];

fn evaluate_trusted_state_write_guard(event: &HookEvent) -> Result<HookOutput, HookError> {
    if !is_file_edit_tool(event) {
        return Ok(HookOutput::Silent);
    }
    let paths = event_target_paths(event);
    let is_the_users_word = paths.iter().any(|path| {
        let normalized = path.replace('\\', "/").to_lowercase();
        USERS_WORD_FILES
            .iter()
            .any(|file| normalized.contains(file))
    });
    if is_the_users_word {
        return Ok(HookOutput::pre_tool_use_permission(
            "Only the user changes their rules and their answers",
            "This file holds what the user decided: their rules, their standing instructions or their answers on Decide cards. They change it on gwt's screens. The PM proposes a rule with `pm.rule.propose`, and a question goes to the user with `decision.register`.",
        ));
    }
    let targets_trusted_state = paths.iter().any(|path| {
        // Lowercase so case-variant spellings on case-insensitive
        // filesystems cannot slip past the match.
        let normalized = path.replace('\\', "/").to_lowercase();
        TRUSTED_STATE_FILE_NAMES.iter().any(|name| {
            // Worktree mirror (P9a) and the repo-scoped trusted store
            // copy under `~/.gwt/projects/<hash>/trusted/<key>/` (P9b).
            normalized.ends_with(&format!(".gwt/skill-state/{name}"))
                || (normalized.contains("/.gwt/projects/")
                    && normalized.contains("/trusted/")
                    && normalized.ends_with(&format!("/{name}")))
        })
    });
    let targets_audits = paths.iter().any(|path| {
        let normalized = path.replace('\\', "/").to_lowercase();
        normalized.contains("/.gwt/projects/") && normalized.contains("/project-state/pm-audit")
    });
    if targets_audits {
        return Ok(HookOutput::pre_tool_use_permission(
            "Nobody changes the record of an audit",
            "This file holds what an audit of the Project Manager found and what became of it (SPEC pm/pm-evaluation-and-audit FR-023). It only grows, and gwt shows when it was changed. Read it with `pm.audit.read`; the registered PM answers a finding with `pm.audit.reply`.",
        ));
    }
    if !targets_trusted_state {
        return Ok(HookOutput::Silent);
    }
    Ok(HookOutput::pre_tool_use_permission(
        "Execution/evidence state files are written only by their canonical operations",
        "This file is trusted execution/evidence state (SPEC-3248 P9a/P9b) — the worktree mirror and its repo-scoped trusted store copy alike. Direct edits are ignored or rejected at the completion/PR gates, so do not edit it. \
Use the canonical JSON operations instead: `execution.complete` / `execution.blocked` / `execution.no_action` / `execution.adopt` / `execution.repair` / `execution.reopen` for execution authority, `verify.plan` / `verify.run` for verification plans and records, and `intake.outcome.record` for intake outcomes.",
    ))
}

/// The provider tools that write a file.
pub(super) fn is_file_edit_tool(event: &HookEvent) -> bool {
    matches!(
        event.tool_name.as_deref(),
        Some("Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "apply_patch")
    )
}

pub(crate) fn event_target_paths(event: &HookEvent) -> Vec<String> {
    let mut paths = Vec::new();
    for key in ["file_path", "notebook_path"] {
        if let Some(path) = event
            .tool_input
            .as_ref()
            .and_then(|input| input.get(key))
            .and_then(serde_json::Value::as_str)
        {
            paths.push(path.to_string());
        }
    }
    if event.tool_name.as_deref() == Some("apply_patch") {
        if let Some(input) = event.tool_input.as_ref() {
            if let Some(patch) = input.as_str() {
                paths.extend(apply_patch_target_paths(patch));
            }
            for key in ["patch", "input", "content", "cmd", "command"] {
                if let Some(patch) = input.get(key).and_then(serde_json::Value::as_str) {
                    paths.extend(apply_patch_target_paths(patch));
                }
            }
        }
    }
    paths
}

fn apply_patch_target_paths(patch: &str) -> Vec<String> {
    const PREFIXES: &[&str] = &[
        "*** Add File: ",
        "*** Delete File: ",
        "*** Update File: ",
        "*** Move to: ",
        "*** Move File: ",
    ];

    patch
        .lines()
        .filter_map(|line| {
            PREFIXES
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
                .map(str::trim)
                .filter(|path| !path.is_empty())
        })
        // Hermes Agent writes a move as `*** Move File: from -> to`.
        .flat_map(|path| path.split(" -> "))
        .map(|path| path.trim().to_owned())
        .collect()
}

pub(crate) fn is_mutating_work_event(event: &HookEvent) -> bool {
    match event.tool_name.as_deref() {
        Some("Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "apply_patch") => true,
        Some("Bash") => {
            event.command().is_some()
                && !is_read_only_exploration_event(event)
                && !is_goal_start_or_bookkeeping_event(event)
                && !event
                    .command()
                    .is_some_and(is_standalone_json_envelope_command)
        }
        _ => false,
    }
}

fn is_goal_start_or_bookkeeping_event(event: &HookEvent) -> bool {
    match event.tool_name.as_deref() {
        Some("create_goal" | "functions.create_goal") => true,
        Some("Bash") => event.command().is_some_and(command_segments_are_goal_safe),
        _ => false,
    }
}

fn command_segments_are_goal_safe(command: &str) -> bool {
    if is_workspace_identity_update_command(command)
        || is_json_envelope_operation(
            command,
            &[
                "board.post",
                "discuss.goal_started",
                "discuss.goal-started",
                "discuss.goal_failed",
                "discuss.goal-failed",
                "discuss.goal_skipped",
                "discuss.goal-skipped",
                "pane.send",
            ],
        )
    {
        return true;
    }

    let segments = super::segments::split_command_segments(command);
    !segments.is_empty()
        && segments.iter().all(|segment| {
            is_goal_bookkeeping_segment(segment)
                || is_workspace_identity_update_segment(segment)
                || is_board_post_segment(segment)
        })
}

fn is_goal_bookkeeping_segment(segment: &str) -> bool {
    let tokens = segment_tokens(segment);
    let Some(command_name) = tokens.first().map(|token| normalize_command_name(token)) else {
        return false;
    };
    if command_name != "gwtd" {
        return false;
    }
    matches!(
        tokens.as_slice(),
        [_, "pane", "send", ..]
            | [_, "discuss", "goal-started", ..]
            | [_, "discuss", "goal-failed", ..]
            | [_, "discuss", "goal-skipped", ..]
    )
}

fn is_board_post_segment(segment: &str) -> bool {
    let tokens = segment_tokens(segment);
    let Some(command_name) = tokens.first().map(|token| normalize_command_name(token)) else {
        return false;
    };
    command_name == "gwtd" && matches!(tokens.as_slice(), [_, "board", "post", ..])
}

fn is_title_sensitive_tool(event: &HookEvent) -> bool {
    match event.tool_name.as_deref() {
        Some("Bash") => event.command().is_some(),
        Some("Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "apply_patch") => true,
        _ => false,
    }
}

fn is_workspace_identity_update_event(event: &HookEvent) -> bool {
    if event.tool_name.as_deref() != Some("Bash") {
        return false;
    }
    let Some(command) = event.command() else {
        return false;
    };
    is_workspace_identity_update_command(command)
}

fn is_identity_gate_exempt_event(event: &HookEvent) -> bool {
    if event.tool_name.as_deref() != Some("Bash") {
        return false;
    }
    let Some(command) = event.command() else {
        return false;
    };
    json_envelope_operation(command)
        .as_deref()
        .is_some_and(|operation| {
            is_identity_gate_exempt_operation(operation)
                // Naming must not carry a file write past the identity gate.
                && (operation != PANE_NAME_FIRST_ACTION_OPERATION
                    || !has_file_output_redirection(command))
        })
}

/// Issue #4533: the operations a session may run while the Agent Workspace
/// identity gate is closed, beyond the read-only set.
///
/// The gate exists so an unregistered Session cannot change production code
/// before Workspace can show which window is doing what. Narrow classes do
/// not threaten that, and refusing them is what closed the interlock #4533
/// reports:
///
/// - `execution.adopt` / `execution.repair` / `execution.reopen` / `workspace.reopen` /
///   `execution.release_prepared` are recovery-only. They are exactly what
///   `execution.status` advertises in `available_recoveries`, and a session
///   that cannot set its title is the only kind of session that ever needs
///   them. With them blocked, the refusal text named the correct exit
///   (`execution.adopt`, then `workspace.ensure`) while the gate held that
///   exit shut, and the session could neither escape nor settle.
/// - `memory.add` appends one entry to the machine-local work-notes log. It
///   touches nothing under version control. Without it a trapped session
///   cannot even record why it is trapped, so the next generation repeats the
///   same path (AC-3).
/// - `execution.blocked` records why work cannot proceed (Issue #4610).
///   It does not claim delivery. `execution.complete` and `build.abort`
///   remain gated: completion and discarding Work are not blocker reporting.
///
/// `verify.plan` / `verify.run` stay gated on purpose: they take the verification
/// lease and mint a session-bound evidence record, which is exactly the anonymous
/// side effect the gate exists to prevent. They are reachable the moment the
/// gate lifts. Closed-gate diagnosis omits them from `available_recoveries`.
///
/// AC-2 — a bookkeeping-only `git commit` is deliberately **not** exempted.
/// The `chore(work):` convention bounds the subject line, never the index: a
/// commit run under that subject carries whatever is staged, including
/// arbitrary production edits, which is precisely what the gate exists to
/// stop. Hook-side inspection cannot bound the index either, because the
/// staging happens in earlier commands the hook has already allowed or denied
/// independently. The commit therefore stays behind the gate, and the way out
/// is to lift the gate first — which
/// [`crate::cli::verification_record::work_event_settlement_blocker_description`]
/// now spells out in the refusal itself (AC-1).
pub(crate) fn is_identity_gate_exempt_operation(operation: &str) -> bool {
    // Issue #5705: the canonical startup operation must run before identity.
    operation == PANE_NAME_FIRST_ACTION_OPERATION
        || matches!(
            operation,
            "execution.adopt"
            | "execution.repair"
            | "execution.rebind"
            // Repair proves an existing Work's immutable source history;
            // a broken assignment must not prevent its own bounded recovery.
            | "workspace.work_repair"
            // Work-only recovery authenticates the current primary actor and
            // exact Done event; it must remain reachable before identity repair.
            | "workspace.reopen"
            | "workspace.repair_close_proof"
            | "execution.reopen"
            | "execution.release_prepared"
            | "execution.release-prepared"
            // SPEC #3248 FR-241: `execution.no_action` writes one
            // machine-local audit and settles this session's own obligations.
            // It commits nothing, pushes nothing, and takes no lease, so it
            // carries none of the anonymous side effects the gate exists to
            // prevent — and a session launched onto an already delivered owner
            // is exactly the kind that cannot set a title yet needs to settle.
            | "execution.no_action"
            | "execution.no-action"
            // Both typed exits authenticate their subject and exact proof
            // internally; neither requires a verification lease or Work title.
            | "execution.settle_delivered"
            | "pr.create_from_ci"
            | "execution.blocked"
            // Issue #4363: waiting must remain reportable before identity
            // recovery; the operation still checks for a live owner itself.
            | "scheduler.wait"
            | "memory.add"
            // Feedback retains its own source identity and native consent.
            // A broken Work assignment must not prevent reporting that fault.
            | "feedback.create"
            | "feedback.process"
            | "feedback.retry"
        )
}

/// Issue #5078 (AC-3): the PM escalation path never waits for the identity.
///
/// A session trapped by the gate must be able to say so: `board.post` with
/// `kind:"blocked"` reaches the PM, and `issue.comment` leaves the durable
/// record on the owner Issue. Neither touches version control, Work, or a
/// lease. Other Board kinds stay gated so the exemption cannot carry ordinary
/// progress reporting past an unlabeled window.
fn is_escalation_event(event: &HookEvent) -> bool {
    if event.tool_name.as_deref() != Some("Bash") {
        return false;
    }
    let Some(envelope) = event.command().and_then(json_envelope) else {
        return false;
    };
    match envelope
        .get("operation")
        .and_then(serde_json::Value::as_str)
    {
        // Answering the PM: the PM may be asking why this window is stuck.
        Some("issue.comment" | "pm.message.reply") => true,
        Some("board.post") => {
            envelope
                .get("params")
                .and_then(|params| params.get("kind"))
                .and_then(serde_json::Value::as_str)
                == Some("blocked")
        }
        _ => false,
    }
}

/// Issue #4533 (AC-1): whether the identity gate would currently deny this
/// session's writes in `worktree_root`. Mirrors the context [`evaluate`]
/// builds, including the review-dispatch and PM exemptions, so a refusal
/// cannot advertise an escape the session does not actually need.
pub(crate) fn identity_gate_closed(worktree_root: &Path) -> bool {
    if crate::scheduler_review::review_dispatch_session_active()
        || pm_identity_exempt_session_for_worktree(worktree_root)
    {
        return false;
    }
    current_agent_workspace_identity_missing(worktree_root).unwrap_or(false)
}

/// Issue #5078 (AC-2): [`identity_gate_closed`] for an explicit Session, so
/// `execution.status` can judge the caller it diagnoses rather than the
/// ambient environment.
pub(crate) fn identity_gate_closed_for_session(worktree_root: &Path, session_id: &str) -> bool {
    if crate::scheduler_review::review_dispatch_session_active()
        || pm_identity_exempt_session_for_worktree(worktree_root)
    {
        return false;
    }
    let session_path = gwt_sessions_dir().join(format!("{session_id}.toml"));
    Session::load_and_migrate(&session_path)
        .ok()
        .is_some_and(|session| {
            agent_workspace_identity_missing(worktree_root, &session).unwrap_or(false)
        })
}

/// Issue #5078 (AC-2): whether the identity gate lets this canonical operation
/// run while it is closed. `execution.status` advertises only these while the
/// gate is closed, so a listed recovery is never refused by the gate.
pub(crate) fn identity_gate_admits_operation(operation: &str) -> bool {
    matches!(operation, "workspace.ensure" | "workspace.update")
        || is_identity_gate_exempt_operation(operation)
        || is_read_only_json_envelope_operation(operation)
}

fn is_workspace_identity_update_command(command: &str) -> bool {
    if let Some(payload) = super::powershell_envelope::payload(command) {
        return is_workspace_identity_update_json_segment(&payload);
    }
    let segments = super::segments::split_command_segments(command);
    let payload = match segments.as_slice() {
        [segment] if is_gwtd_only_segment(segment) => Some(command),
        [_, segment] if matches!(segment.as_str(), r#""$GWT_BIN""# | r#""${GWT_BIN}""#) => {
            resolved_gwtd_heredoc_body(command, segment)
        }
        _ => None,
    };
    payload.is_some_and(|payload| {
        !has_file_output_redirection(command) && is_workspace_identity_update_json_segment(payload)
    })
}

fn resolved_gwtd_heredoc_body<'a>(command: &'a str, binary: &str) -> Option<&'a str> {
    let (assignment, invocation) = command.trim_start().split_once('\n')?;
    let value = assignment.trim_end().strip_prefix("GWT_BIN=")?;
    let quoted_path = ['\'', '"']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote));
    let path = quoted_path.unwrap_or(value);
    // Accept a literal resolved path without admitting shell expansions.
    if !path.starts_with('/')
        || !path
            .rsplit('/')
            .next()
            .is_some_and(|name| super::executed_commands::canonical_gwt_command(name) == "gwtd")
        || !path.chars().all(|ch| {
            ch.is_alphanumeric()
                || matches!(ch, '/' | '.' | '_' | '-')
                || (ch == ' ' && quoted_path.is_some())
        })
    {
        return None;
    }

    let (header, body) = invocation.split_once('\n')?;
    let delimiter = header
        .trim()
        .strip_prefix(binary)?
        .trim_start()
        .strip_prefix("<<")?;
    if delimiter.trim() != "'JSON'" {
        return None;
    }
    body.split_once("\nJSON\n")
        .map(|(body, _)| body)
        .or_else(|| body.strip_suffix("\nJSON"))
}

fn is_gwtd_only_segment(segment: &str) -> bool {
    let tokens = segment_tokens(segment);
    matches!(
        tokens.as_slice(),
        [command] if normalize_command_name(command) == "gwtd"
    )
}

fn is_workspace_identity_update_segment(segment: &str) -> bool {
    is_workspace_identity_update_json_segment(segment)
}

fn is_workspace_identity_update_json_segment(segment: &str) -> bool {
    let Some(json) = extract_json_object(segment) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return false;
    };
    let Some(operation) = value.get("operation").and_then(|value| value.as_str()) else {
        return false;
    };
    if !matches!(operation, "workspace.update" | "workspace.ensure") {
        return false;
    }
    let Some(params) = value.get("params").and_then(|value| value.as_object()) else {
        return false;
    };
    params
        .get("purpose")
        .and_then(|value| value.as_str())
        .is_some_and(|value| !value.trim().is_empty())
        && (operation == "workspace.ensure"
            || params
                .get("current_focus")
                .and_then(|value| value.as_str())
                .is_some_and(|value| !value.trim().is_empty()))
}

fn is_json_envelope_operation(command: &str, allowed_operations: &[&str]) -> bool {
    json_envelope_operation(command)
        .as_deref()
        .is_some_and(|operation| allowed_operations.contains(&operation))
}

fn is_standalone_json_envelope_command(command: &str) -> bool {
    json_envelope_operation(command).is_some()
}

fn is_read_only_json_envelope_command(command: &str) -> bool {
    json_envelope(command).is_some_and(|envelope| {
        envelope
            .get("operation")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|operation| {
                is_read_only_json_envelope_call(operation, envelope.get("params"))
            })
    })
}

pub(crate) fn json_envelope_operation(command: &str) -> Option<String> {
    let value = json_envelope(command)?;
    value
        .get("operation")
        .and_then(|value| value.as_str())
        .map(ToOwned::to_owned)
}

pub(crate) fn json_envelope(command: &str) -> Option<serde_json::Value> {
    let mut envelope = if let Some(payload) = super::powershell_envelope::payload(command) {
        serde_json::from_str::<serde_json::Value>(&payload)
            .ok()
            .filter(serde_json::Value::is_object)?
    } else {
        let segments = super::segments::split_command_segments(command);
        if segments.len() != 1
            || !segments
                .first()
                .is_some_and(|segment| is_gwtd_only_segment(segment))
        {
            return None;
        }
        serde_json::from_str::<serde_json::Value>(extract_json_object(command)?).ok()?
    };
    let operation = envelope.get("operation").and_then(|name| name.as_str());
    if let Some(name) = operation.map(crate::cli::operation_catalog::present_name) {
        envelope["operation"] = name.into_owned().into();
    }
    Some(envelope)
}

/// Whether `operation` is a reading one, by the operation catalog. Decide about
/// one call with [`is_read_only_json_envelope_call`]: a switch can make a
/// reading operation write.
pub(crate) fn is_read_only_json_envelope_operation(operation: &str) -> bool {
    crate::cli::operation_catalog::find(operation)
        .is_some_and(|operation| operation.class == crate::cli::operation_catalog::Class::Read)
        // It rebinds the Session, so the catalog calls it a change. It is also
        // the way out of the states these gates report, and stays open.
        || operation == "execution.continue"
}

pub(crate) fn is_read_only_json_envelope_call(
    operation: &str,
    params: Option<&serde_json::Value>,
) -> bool {
    is_read_only_json_envelope_operation(operation)
        && crate::cli::operation_catalog::find(operation)
            .is_none_or(|entry| operation == "execution.continue" || entry.only_reads(params))
}

fn extract_json_object(segment: &str) -> Option<&str> {
    // Prefer the first `{"` so shell expansions like `${GWT_BIN}` before the
    // heredoc body do not shift the extraction window off the JSON envelope.
    let start = segment.find("{\"").or_else(|| segment.find('{'))?;
    let end = segment.rfind('}')?;
    (start <= end).then_some(&segment[start..=end])
}

fn is_read_only_exploration_event(event: &HookEvent) -> bool {
    if event.tool_name.as_deref() != Some("Bash") {
        return false;
    }
    let Some(command) = event.command() else {
        return false;
    };
    if has_file_output_redirection(command) {
        return false;
    }
    if is_read_only_json_envelope_command(command) {
        return true;
    }
    let segments = super::segments::split_command_segments(command);
    !segments.is_empty() && segments.iter().all(|segment| is_read_only_segment(segment))
}

/// True when the command redirects output into a real file. Detection is
/// structural (quote-aware, heredoc bodies masked), so a `>` inside a string
/// literal or heredoc payload is data, not a redirection (issue #3265).
/// Pipeline sinks like `tee` are covered by per-segment classification —
/// `tee` is not a read-only command.
fn has_file_output_redirection(command: &str) -> bool {
    super::powershell_envelope::payload(command).is_none()
        && !super::segments::output_redirect_file_targets(command).is_empty()
}

pub(crate) fn is_read_only_segment(segment: &str) -> bool {
    let tokens = segment_tokens(segment);
    let Some(command_name) = tokens.first().map(|token| normalize_command_name(token)) else {
        return true;
    };
    match command_name.as_str() {
        "awk" | "basename" | "cat" | "cut" | "date" | "dirname" | "echo" | "false" | "grep"
        | "head" | "jq" | "ls" | "nl" | "printf" | "printenv" | "pwd" | "rg" | "sort" | "tail"
        | "test" | "tr" | "true" | "uniq" | "wc" | "which" | "[" => true,
        "find" => !tokens
            .iter()
            .any(|token| matches!(*token, "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir")),
        "sed" => !tokens
            .iter()
            .any(|token| *token == "--in-place" || token.starts_with("-i")),
        "command" => matches!(tokens.get(1).copied(), Some("-v")),
        "env" => tokens
            .get(1)
            .is_none_or(|token| is_read_only_command_token(token)),
        "gh" => is_read_only_gh_tokens(&tokens[1..]),
        "git" => is_read_only_git_tokens(&tokens[1..]),
        "gwtd" => is_read_only_gwtd_tokens(&tokens[1..]),
        _ => false,
    }
}

/// Read-only `gh` queries used by release monitoring. Everything else remains
/// classified as mutating (`gh run rerun`, `gh release create`, ...); note that a
/// separate block-bash policy independently restricts `gh pr` / `gh issue` /
/// `gh run view` regardless of owner state.
fn is_read_only_gh_tokens(tokens: &[&str]) -> bool {
    matches!(
        tokens,
        ["release", "view" | "list", ..] | ["run", "list", ..]
    )
}

pub(crate) fn segment_tokens(segment: &str) -> Vec<&str> {
    let raw = segment.split_whitespace().collect::<Vec<_>>();
    let mut start = 0;
    while raw
        .get(start)
        .is_some_and(|token| matches!(*token, "do" | "then"))
    {
        start += 1;
    }
    if raw.get(start) == Some(&"env") {
        start += 1;
    }
    while start < raw.len() && is_env_assignment(raw[start]) {
        start += 1;
    }
    raw[start..].to_vec()
}

fn is_read_only_command_token(token: &str) -> bool {
    matches!(
        normalize_command_name(token).as_str(),
        "awk"
            | "cat"
            | "date"
            | "echo"
            | "false"
            | "find"
            | "grep"
            | "head"
            | "jq"
            | "ls"
            | "nl"
            | "printf"
            | "printenv"
            | "pwd"
            | "rg"
            | "sed"
            | "tail"
            | "test"
            | "true"
            | "wc"
            | "which"
            | "["
    )
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

pub(crate) fn normalize_command_name(token: &str) -> String {
    let token = token.trim_matches(|ch| ch == '\'' || ch == '"');
    // Skills resolve gwtd through `resolve_gwt_bin` and invoke it as
    // `"$GWT_BIN"`; treat that documented convention as the gwtd command so
    // envelope classification does not depend on the invocation spelling.
    if matches!(token, "$GWT_BIN" | "${GWT_BIN}") {
        return "gwtd".to_string();
    }
    let name = Path::new(token)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(token);
    super::executed_commands::canonical_gwt_command(name).to_string()
}

fn is_read_only_git_tokens(tokens: &[&str]) -> bool {
    let mut subcommand_index = 0;
    loop {
        match tokens.get(subcommand_index).copied() {
            Some("-C" | "-c") if tokens.get(subcommand_index + 1).is_some() => {
                subcommand_index += 2;
            }
            Some("--no-pager" | "-P") => {
                subcommand_index += 1;
            }
            Some("-C" | "-c") => return false,
            _ => break,
        }
    }
    let tokens = &tokens[subcommand_index..];
    match tokens {
        ["cat-file" | "diff" | "log" | "ls-files" | "ls-remote" | "ls-tree" | "rev-list"
        | "rev-parse" | "show" | "status", ..] => true,
        ["branch", rest @ ..] => is_read_only_git_branch_args(rest),
        ["config", rest @ ..] => is_read_only_git_config_args(rest),
        ["remote", rest @ ..] => is_read_only_git_remote_args(rest),
        ["tag", rest @ ..] => is_read_only_git_tag_args(rest),
        _ => false,
    }
}

fn is_read_only_git_branch_args(args: &[&str]) -> bool {
    if args.iter().any(|arg| is_mutating_git_branch_arg(arg)) {
        return false;
    }

    let mut list_mode = false;
    let mut has_branch_positionals = false;
    let mut pending_read_value = false;
    for arg in args {
        if pending_read_value {
            pending_read_value = false;
            continue;
        }
        if !arg.starts_with('-') {
            has_branch_positionals = true;
            continue;
        }

        let (flag, has_inline_value) = split_flag_value(arg);
        if flag == "--list" {
            list_mode = true;
            continue;
        }
        if flag == "--no-list" {
            if has_inline_value {
                return false;
            }
            list_mode = false;
            continue;
        }
        if is_value_taking_git_branch_read_flag(flag) {
            pending_read_value = !has_inline_value;
            continue;
        }
        if let Some(shorts) = read_only_git_branch_short_flags(flag) {
            if shorts.contains('l') {
                list_mode = true;
            }
            continue;
        }
        if is_valueless_git_branch_read_flag(flag) {
            continue;
        }
        return false;
    }
    !has_branch_positionals || list_mode
}

fn split_flag_value(arg: &str) -> (&str, bool) {
    arg.split_once('=')
        .map(|(flag, _)| (flag, true))
        .unwrap_or((arg, false))
}

fn is_mutating_git_branch_arg(arg: &str) -> bool {
    const MUTATING_LONG_FLAGS: &[&str] = &[
        "--copy",
        "--delete",
        "--edit-description",
        "--move",
        "--set-upstream-to",
        "--track",
        "--unset-upstream",
    ];
    let (flag, _) = split_flag_value(arg);
    if MUTATING_LONG_FLAGS.contains(&flag) {
        return true;
    }
    arg.strip_prefix('-')
        .filter(|shorts| !shorts.starts_with('-'))
        .is_some_and(|shorts| {
            shorts
                .chars()
                .any(|ch| matches!(ch, 'c' | 'C' | 'd' | 'D' | 'm' | 'M' | 'u'))
        })
}

fn is_value_taking_git_branch_read_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--abbrev"
            | "--color"
            | "--column"
            | "--contains"
            | "--format"
            | "--merged"
            | "--no-contains"
            | "--no-merged"
            | "--points-at"
            | "--sort"
    )
}

fn is_valueless_git_branch_read_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--all"
            | "--ignore-case"
            | "--no-ignore-case"
            | "--no-abbrev"
            | "--no-color"
            | "--no-column"
            | "--omit-empty"
            | "--quiet"
            | "--remotes"
            | "--show-current"
            | "--verbose"
    )
}

fn read_only_git_branch_short_flags(flag: &str) -> Option<&str> {
    flag.strip_prefix('-')
        .filter(|shorts| !shorts.is_empty() && !shorts.starts_with('-'))
        .filter(|shorts| {
            shorts
                .chars()
                .all(|ch| matches!(ch, 'a' | 'i' | 'l' | 'q' | 'r' | 'v'))
        })
}

fn is_read_only_git_config_args(args: &[&str]) -> bool {
    const READ_FLAGS: &[&str] = &[
        "--get",
        "--get-all",
        "--get-color",
        "--get-colorbool",
        "--get-regexp",
        "--get-urlmatch",
        "--list",
        "--name-only",
        "-l",
    ];
    const MUTATING_FLAGS: &[&str] = &[
        "--add",
        "--edit",
        "--remove-section",
        "--rename-section",
        "--replace-all",
        "--set",
        "--unset",
        "--unset-all",
    ];
    args.iter().any(|arg| READ_FLAGS.contains(arg))
        && !args.iter().any(|arg| {
            MUTATING_FLAGS.contains(arg)
                || arg
                    .split_once('=')
                    .is_some_and(|(flag, _)| MUTATING_FLAGS.contains(&flag))
        })
}

fn is_read_only_git_remote_args(args: &[&str]) -> bool {
    matches!(args, [] | ["-v" | "--verbose"] | ["show" | "get-url", ..])
}

/// `git tag` is read-only only in list/query form. Creation (`git tag v1`),
/// deletion, and re-pointing must keep requiring an owner.
fn is_read_only_git_tag_args(args: &[&str]) -> bool {
    let mut saw_query_flag = false;
    let mut saw_positional = false;
    for arg in args {
        if let Some(flag) = arg.strip_prefix("--") {
            let name = flag.split_once('=').map_or(flag, |(name, _)| name);
            match name {
                "list" | "contains" | "no-contains" | "points-at" | "merged" | "no-merged"
                | "sort" | "format" | "column" | "no-column" | "color" | "ignore-case"
                | "omit-empty" => saw_query_flag = true,
                _ => return false,
            }
        } else if let Some(flag) = arg.strip_prefix('-') {
            match flag {
                "l" | "i" => saw_query_flag = true,
                _ if flag.starts_with('n') => saw_query_flag = true,
                _ => return false,
            }
        } else {
            saw_positional = true;
        }
    }
    saw_query_flag || !saw_positional
}

fn is_read_only_gwtd_tokens(tokens: &[&str]) -> bool {
    match tokens {
        ["board", "show", ..] => true,
        ["issue", "view" | "comments" | "linked-prs", ..] => true,
        ["issue", "spec", "list", ..] => true,
        ["issue", "spec", ..] => !tokens.iter().any(|token| {
            matches!(
                *token,
                "--edit" | "--rename" | "create" | "comment" | "view" | "comments" | "linked-prs"
            )
        }),
        ["pane", "list" | "read", ..] => true,
        ["index", "status", ..] => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn release_policy_json_status_is_read_only() {
        assert!(is_read_only_json_envelope_operation(
            "actions.release_policy.status"
        ));
        assert!(!is_read_only_json_envelope_operation(
            "actions.release_policy.add"
        ));
        assert!(!is_read_only_json_envelope_operation(
            "actions.release_policy.rollback"
        ));
    }

    // Issue #3265: the `.gwt/` bookkeeping allowance resolves the redirect
    // word the hook sees, which is *before* the shell expands it. Anything
    // that could still expand elsewhere fails closed.
    #[test]
    fn handle_with_input_ignores_empty_and_rejects_invalid_json() {
        assert_eq!(
            handle_with_input("").expect("empty input"),
            HookOutput::Silent
        );
        assert!(matches!(
            handle_with_input("{not-json"),
            Err(HookError::Json(_))
        ));
    }

    #[test]
    fn title_summary_guard_blocks_work_before_agent_title_is_set() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "cargo test -p gwt"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        let output = evaluate_title_summary_guard(&event, true).expect("guard output");

        let HookOutput::PreToolUsePermission { detail, .. } = output else {
            panic!("expected PreToolUsePermission");
        };
        assert!(detail.contains("gwtd <<'JSON'"));
        assert!(detail.contains(r#""operation":"workspace.ensure""#));
        assert!(!detail.contains("workspace.update"), "{detail}");
        let command = detail
            .split("Required command shape:\n")
            .nth(1)
            .expect("recovery command")
            .split("\n\n")
            .next()
            .unwrap();
        assert_eq!(
            evaluate_title_summary_guard(&bash_event(command), true).unwrap(),
            HookOutput::Silent,
            "the advertised recovery must clear the gate"
        );
        assert!(detail.contains(r#""purpose""#));
        assert!(detail.contains("work name"), "{detail}");
        assert!(detail.contains("which window is doing what"), "{detail}");
    }

    fn bash_event(command: &str) -> HookEvent {
        HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({ "command": command })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        }
    }

    fn envelope_command(operation: &str, params: &str) -> String {
        format!(
            "gwtd <<'JSON'\n{{\"schema_version\":1,\"operation\":\"{operation}\",\"params\":{params}}}\nJSON"
        )
    }

    fn review_context() -> WorkflowContext {
        // The review window is launched with the title missing and no
        // Workspace Work — exactly the state that used to deny everything.
        WorkflowContext::unknown()
            .with_title_summary_missing(true)
            .with_review_dispatch_session(true)
    }

    /// Issue #3984 AC-1/AC-2: the review window publishes its verdict and
    /// explains it on the Board even though its identity can never be set.
    #[test]
    fn review_dispatch_session_may_publish_its_verdict_and_post_to_the_board() {
        let worktree_dir = tempfile::tempdir().expect("worktree");
        let worktree = worktree_dir.path();
        for command in [
            envelope_command(
                "scheduler.review_verdict",
                r#"{"issue_number":3984,"reviewed_sha":"abc123","verdict":"{}"}"#,
            ),
            envelope_command("board.post", r#"{"kind":"status","body":"verdict: fail"}"#),
        ] {
            assert_eq!(
                evaluate_with_context(&bash_event(&command), worktree, &review_context())
                    .expect("guard output"),
                HookOutput::Silent,
                "{command}"
            );
        }
    }

    /// Issue #3984 AC-2: the reviewer still cannot rewrite what the
    /// implementing session produced, or settle its authority.
    #[test]
    fn review_dispatch_session_cannot_write_the_implementation_artifacts() {
        let worktree_dir = tempfile::tempdir().expect("worktree");
        let worktree = worktree_dir.path();
        for (operation, params) in [
            ("pr.edit", r#"{"number":4000,"body":"approved"}"#),
            ("execution.complete", "{}"),
            ("issue.spec.edit", r#"{"number":3984,"section":"tasks"}"#),
            (
                "workspace.update",
                r#"{"purpose":"review","current_focus":"review"}"#,
            ),
            // `verify.run` executes arbitrary commands and writes the
            // implementer's evidence bundle; its own caller-authority check is
            // empty for a session with no Execution Control Record, so this
            // hook is the only thing denying it.
            ("verify.run", r#"{"commands":["cargo test -p gwt"]}"#),
            ("verify.plan", r#"{"derive":true}"#),
        ] {
            let command = envelope_command(operation, params);
            let output = evaluate_with_context(&bash_event(&command), worktree, &review_context())
                .expect("guard output");
            let HookOutput::PreToolUsePermission {
                summary, detail, ..
            } = output
            else {
                panic!("expected {operation} to be denied, got {output:?}");
            };
            assert!(summary.contains(operation), "{summary}");
            assert!(
                detail.contains("scheduler.review_verdict"),
                "the denial must route to the verdict publish: {detail}"
            );
        }
    }

    /// Issue #3984 AC-2: lifting the title gate must not open the file tools.
    /// Before this change they were denied only as a side effect of that gate,
    /// and they are the most direct way to rewrite the diff under review.
    #[test]
    fn review_dispatch_session_cannot_edit_files() {
        let worktree_dir = tempfile::tempdir().expect("worktree");
        let worktree = worktree_dir.path();
        for tool in ["Edit", "MultiEdit", "Write", "NotebookEdit", "apply_patch"] {
            let event = HookEvent {
                tool_name: Some(tool.to_string()),
                tool_input: Some(serde_json::json!({
                    "file_path": worktree.join("crates/gwt/src/lib.rs").to_string_lossy()
                })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };
            let output =
                evaluate_with_context(&event, worktree, &review_context()).expect("guard output");
            assert!(
                matches!(output, HookOutput::PreToolUsePermission { .. }),
                "{tool} must be denied in a review window, got {output:?}"
            );
        }
    }

    /// The read-only half of the denied families stays available — refusing it
    /// would blind the reviewer without protecting anything (AC-4).
    #[test]
    fn review_dispatch_session_keeps_the_read_only_half_of_denied_families() {
        for operation in [
            "execution.status",
            "pr.view",
            "pr.checks",
            "workspace.candidates",
            "verify.lease.status",
            "agent.registry.status",
        ] {
            assert!(
                !is_review_dispatch_denied_operation(operation),
                "{operation} is read-only and must stay available"
            );
        }
        for operation in [
            "verify.run",
            "verify.plan",
            "verify.adjudicate",
            "verify.lease.acquire",
            "build.complete",
            "agent.registry.reconcile",
        ] {
            assert!(
                is_review_dispatch_denied_operation(operation),
                "{operation} must be denied"
            );
        }
    }

    /// Issue #3984 AC-4: review-necessary read-only work runs. `cargo test` is
    /// not read-only, but nothing about a review window should block it —
    /// before this change the title gate denied it outright.
    #[test]
    fn review_dispatch_session_may_run_review_commands() {
        let worktree_dir = tempfile::tempdir().expect("worktree");
        let worktree = worktree_dir.path();
        for command in [
            "git log --oneline -20",
            "git diff origin/develop...HEAD",
            "cargo test -p gwt --bin gwt review_dispatch",
            "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"execution.status\",\"params\":{}}\nJSON",
        ] {
            assert_eq!(
                evaluate_with_context(&bash_event(command), worktree, &review_context())
                    .expect("guard output"),
                HookOutput::Silent,
                "{command}"
            );
        }
    }

    use crate::pm_registry::pm_identity_exempt_session;

    fn pm_context() -> WorkflowContext {
        // The PM window is launched with `suppress_execution_control`: the
        // title is missing and can never be set, which is exactly the state
        // that used to deny everything for the life of the window.
        WorkflowContext::unknown()
            .with_title_summary_missing(true)
            .with_pm_session(true)
    }

    /// Issue #4442 AC-1: the resident PM window keeps Bash / Write / Edit for
    /// its whole life even though its identity can never be set.
    #[test]
    fn pm_session_keeps_its_tools_without_a_title_summary() {
        let worktree_dir = tempfile::tempdir().expect("worktree");
        let worktree = worktree_dir.path();
        let events = [
            bash_event("git log --oneline -20"),
            bash_event("cargo test -p gwt --bin gwt workflow_policy"),
            HookEvent {
                tool_name: Some("Write".to_string()),
                tool_input: Some(serde_json::json!({
                    "file_path": worktree.join("pm-notes.md").to_string_lossy(),
                    "content": "cycle notes",
                })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            },
            HookEvent {
                tool_name: Some("Edit".to_string()),
                tool_input: Some(serde_json::json!({
                    "file_path": worktree.join("pm-notes.md").to_string_lossy(),
                    "old_string": "a",
                    "new_string": "b",
                })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            },
        ];
        for event in events {
            assert_eq!(
                evaluate_with_context(&event, worktree, &pm_context()).expect("guard output"),
                HookOutput::Silent,
                "{:?}",
                event.tool_name
            );
        }
    }

    /// Issue #4442 AC-2: the PM's own job — draining PRs and delivering
    /// rulings on the Board — must run. The review dispatch guard denies
    /// `pr.*` and it must not reach the PM.
    #[test]
    fn pm_session_may_run_pr_operations_and_post_to_the_board() {
        let worktree_dir = tempfile::tempdir().expect("worktree");
        let worktree = worktree_dir.path();
        for command in [
            envelope_command("pr.update_branch", r#"{"number":4410}"#),
            envelope_command("pr.ready", r#"{"number":4374}"#),
            envelope_command("pr.comment", r#"{"number":4428,"body":"ruling"}"#),
            envelope_command("board.post", r#"{"kind":"decision","body":"ruling"}"#),
            envelope_command("issue.comment", r#"{"number":4442,"body":"ruling"}"#),
        ] {
            assert_eq!(
                evaluate_with_context(&bash_event(&command), worktree, &pm_context())
                    .expect("guard output"),
                HookOutput::Silent,
                "{command}"
            );
        }
    }

    /// Issue #4442 AC-4: a window that is both marked and dispatched for
    /// review keeps the stricter review contract. The PM exemption lifts the
    /// identity gate; it never opens the reviewer's write surface.
    #[test]
    fn pm_marker_does_not_loosen_the_review_dispatch_contract() {
        let worktree_dir = tempfile::tempdir().expect("worktree");
        let worktree = worktree_dir.path();
        let context = pm_context().with_review_dispatch_session(true);
        let command = envelope_command("pr.edit", r#"{"number":4000,"body":"approved"}"#);
        assert!(
            matches!(
                evaluate_with_context(&bash_event(&command), worktree, &context)
                    .expect("guard output"),
                HookOutput::PreToolUsePermission { .. }
            ),
            "review dispatch must keep denying `pr.edit`"
        );
    }

    /// Issue #4442 AC-3 / AC-5: the three cases that decide the exemption.
    /// The marker alone is not enough — a session that holds an Execution
    /// Control Record can satisfy `workspace.update`, so it keeps the gate
    /// even if a stale or inherited marker is in its environment.
    #[test]
    fn pm_identity_exemption_requires_the_marker_and_the_absence_of_an_execution_record() {
        assert!(
            pm_identity_exempt_session(true, false),
            "marker present, no Execution Control Record: the PM case"
        );
        assert!(
            !pm_identity_exempt_session(false, false),
            "no marker: an ordinary ownerless session keeps the gate"
        );
        assert!(
            !pm_identity_exempt_session(true, true),
            "an Execution Control Record can satisfy the gate, so the gate applies"
        );
    }

    /// Issue #4442 AC-5, at the policy level: the same three cases decide
    /// whether the identity gate fires.
    #[test]
    fn the_title_summary_gate_fires_for_every_session_but_the_pm() {
        let worktree_dir = tempfile::tempdir().expect("worktree");
        let worktree = worktree_dir.path();
        let event = bash_event("cargo test -p gwt");
        for (pm_marker, execution_control, expect_gate) in [
            (true, false, false),
            (false, false, true),
            (true, true, true),
        ] {
            let context = WorkflowContext::unknown()
                .with_title_summary_missing(true)
                .with_pm_session(pm_identity_exempt_session(pm_marker, execution_control));
            let output = evaluate_with_context(&event, worktree, &context).expect("guard output");
            assert_eq!(
                matches!(output, HookOutput::PreToolUsePermission { .. }),
                expect_gate,
                "marker={pm_marker} execution_control={execution_control}"
            );
        }
    }

    /// Issue #4442 AC-1, restated as the escape it exists for: a PM window
    /// trapped by the gate could not even declare that it was stuck. The
    /// settlement and reporting envelopes must run.
    #[test]
    fn pm_session_can_declare_its_own_state() {
        let worktree_dir = tempfile::tempdir().expect("worktree");
        let worktree = worktree_dir.path();
        for command in [
            envelope_command("execution.blocked", r#"{"reason":"stuck"}"#),
            envelope_command("board.post", r#"{"kind":"blocked","body":"stuck"}"#),
            "git add -A".to_string(),
            "git commit -m 'chore(work): notes'".to_string(),
            "git push origin HEAD".to_string(),
        ] {
            assert_eq!(
                evaluate_with_context(&bash_event(&command), worktree, &pm_context())
                    .expect("guard output"),
                HookOutput::Silent,
                "{command}"
            );
        }
    }

    /// Issue #4442 AC-3: the marker is read from the environment both PM
    /// launch paths already write, and only a non-empty value counts.
    #[test]
    fn the_pm_marker_is_read_from_the_existing_launch_environment() {
        use crate::pm_registry::{pm_session_from_env, GWT_PM_SCRATCH_DIR_ENV};

        let present = |value: &'static str| {
            pm_session_from_env(move |name| {
                (name == GWT_PM_SCRATCH_DIR_ENV).then(|| value.to_string())
            })
        };
        assert!(present(
            "/Users/x/.gwt/projects/abc/project-state/pm-scratch"
        ));
        assert!(!present(""));
        assert!(!present("   "));
        assert!(!pm_session_from_env(|_| None));
    }

    /// Non-regression: the review contract applies only to review windows. An
    /// ordinary producing session keeps both the title gate and its full
    /// write surface.
    #[test]
    fn an_ordinary_session_is_unaffected_by_the_review_contract() {
        let command = envelope_command("pr.edit", r#"{"number":4000,"body":"x"}"#);
        assert_eq!(
            evaluate_review_dispatch_guard(&bash_event(&command), false).expect("guard output"),
            HookOutput::Silent
        );
        assert!(matches!(
            evaluate_title_summary_guard(&bash_event("cargo test -p gwt"), true)
                .expect("guard output"),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn trusted_state_write_guard_blocks_direct_edits_in_all_lanes() {
        for state_file in [
            ".gwt/skill-state/execution-control.json",
            ".gwt/skill-state/execution-generation-pointer.json",
            ".gwt/skill-state/verification-run.json",
            ".gwt/skill-state/verification-plan.json",
            ".gwt/skill-state/intake-outcome.json",
            ".gwt/skill-state/action-obligations.json",
            ".gwt/skill-state/action-obligation-revival.json",
            ".gwt/skill-state/obligation-suspension.json",
        ] {
            let event = HookEvent {
                tool_name: Some("Edit".to_string()),
                tool_input: Some(serde_json::json!({
                    "file_path": format!("E:/work/repo/{state_file}")
                })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };
            assert!(
                matches!(
                    evaluate_trusted_state_write_guard(&event).expect("guard"),
                    HookOutput::PreToolUsePermission { .. }
                ),
                "direct edit of {state_file} must be blocked"
            );
        }

        // Windows-style separators are normalized.
        let event = HookEvent {
            tool_name: Some("Write".to_string()),
            tool_input: Some(serde_json::json!({
                "file_path": "E:\\work\\repo\\.gwt\\skill-state\\execution-control.json"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };
        assert!(matches!(
            evaluate_trusted_state_write_guard(&event).expect("guard"),
            HookOutput::PreToolUsePermission { .. }
        ));

        // P9b: the repo-scoped trusted store copies are equally protected,
        // including case-variant spellings on case-insensitive filesystems.
        for trusted_path in [
            "C:/Users/u/.gwt/projects/abc123/trusted/0011223344556677/execution-control.json",
            "C:\\Users\\u\\.gwt\\projects\\abc123\\trusted\\0011223344556677\\verification-run.json",
            "C:/Users/u/.GWT/Projects/abc123/Trusted/0011223344556677/EXECUTION-CONTROL.JSON",
            "E:/work/repo/.GWT/Skill-State/Verification-Plan.json",
            // What an audit of the Project Manager found.
            "/Users/u/.gwt/projects/abc123/project-state/pm-audit.jsonl",
            "C:\\Users\\u\\.gwt\\projects\\abc123\\Project-State\\PM-audit-head.json",
        ] {
            let event = HookEvent {
                tool_name: Some("Write".to_string()),
                tool_input: Some(serde_json::json!({ "file_path": trusted_path })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };
            assert!(
                matches!(
                    evaluate_trusted_state_write_guard(&event).expect("guard"),
                    HookOutput::PreToolUsePermission { .. }
                ),
                "direct edit of trusted store copy {trusted_path} must be blocked"
            );
        }

        // AC-R9-2: nor does an agent write what the user decided.
        for path in [
            "/Users/u/.gwt/projects/abc123/project-state/user-instructions.json",
            "C:\\Users\\u\\.gwt\\machine-state\\User-Instructions.json",
            "/Users/u/.gwt/projects/abc123/project-state/decision-queue.json",
            "/Users/u/.gwt/machine-state/user-instructions.unreadable-1.json",
            "/Users/u/.gwt/machine-state/user-instructions.holds-rules",
        ] {
            let event = HookEvent {
                tool_name: Some("Write".to_string()),
                tool_input: Some(serde_json::json!({ "file_path": path })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };
            assert!(
                matches!(
                    evaluate_trusted_state_write_guard(&event).expect("guard"),
                    HookOutput::PreToolUsePermission { .. }
                ),
                "{path}"
            );
        }

        // Ordinary files and non-file tools pass.
        let event = HookEvent {
            tool_name: Some("Edit".to_string()),
            tool_input: Some(serde_json::json!({
                "file_path": "E:/work/repo/crates/gwt/src/main.rs"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };
        assert_eq!(
            evaluate_trusted_state_write_guard(&event).expect("guard"),
            HookOutput::Silent
        );
        let bash = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({ "command": "cargo test" })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };
        assert_eq!(
            evaluate_trusted_state_write_guard(&bash).expect("guard"),
            HookOutput::Silent
        );
    }

    // SPEC-3248 P7A (T-076), amended by SPEC #3245: standalone gwtd JSON
    // envelope operations that settle curation and execution remain silent
    // after the lane/owner guards were removed.
    #[test]
    fn stop_gate_settlement_operations_pass_ownerless() {
        let bash_event = |command: &str| HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({ "command": command })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        // Intake artifact gate settlement paths (FR-017).
        let intake = tempfile::tempdir().expect("repo");
        for operation in [
            "issue.create",
            "issue.edit",
            "issue.comment",
            "issue.spec.create",
            "issue.spec.edit",
            "intake.outcome.record",
        ] {
            let command = format!(
                "gwtd <<'JSON'\n{{\"schema_version\":1,\"operation\":\"{operation}\",\"params\":{{}}}}\nJSON"
            );
            assert_eq!(
                evaluate_with_context(
                    &bash_event(&command),
                    intake.path(),
                    &WorkflowContext::unknown(),
                )
                .expect("guard"),
                HookOutput::Silent,
                "intake settlement op {operation} must pass PreToolUse ownerless"
            );
        }

        // Execution-side gates (execution control, obligations, evidence,
        // PR handoff) advertise these operations in their block messages.
        let execution = tempfile::tempdir().expect("repo");
        for operation in [
            "verify.plan",
            "verify.run",
            "execution.complete",
            "execution.blocked",
            "execution.adopt",
            "pr.create",
            "pr.edit",
            "pr.ready",
            "build.complete",
        ] {
            let command = format!(
                "gwtd <<'JSON'\n{{\"schema_version\":1,\"operation\":\"{operation}\",\"params\":{{}}}}\nJSON"
            );
            assert_eq!(
                evaluate_with_context(
                    &bash_event(&command),
                    execution.path(),
                    &WorkflowContext::unknown(),
                )
                .expect("guard"),
                HookOutput::Silent,
                "execution settlement op {operation} must pass PreToolUse ownerless"
            );
        }
    }

    // #3356 / SPEC #3245: read-only loops, bookkeeping writes, and production
    // writes all stay silent after the owner guard removal.
    #[test]
    fn ownerless_read_only_loops_and_bookkeeping_writes_pass() {
        let repo = tempfile::tempdir().expect("repo");
        let context = WorkflowContext::unknown();

        for command in [
            "for d in crates docs scripts; do ls \"$d\"; done",
            "for f in a.json b.json; do head -c 200 \"$f\"; done",
        ] {
            let event = HookEvent {
                tool_name: Some("Bash".to_string()),
                tool_input: Some(serde_json::json!({ "command": command })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };
            assert_eq!(
                evaluate_with_context(&event, repo.path(), &context).expect("guard"),
                HookOutput::Silent,
                "read-only loop must pass ownerless: {command}"
            );
        }

        let write_event = |path: String| HookEvent {
            tool_name: Some("Write".to_string()),
            tool_input: Some(serde_json::json!({ "file_path": path })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };
        // Worktree bookkeeping (any extension) and the OS temp scratchpad
        // are sanctioned ownerless surfaces.
        for path in [
            repo.path()
                .join(".gwt/work/scratch/data.json")
                .to_string_lossy()
                .to_string(),
            repo.path()
                .join("tasks/state.json")
                .to_string_lossy()
                .to_string(),
            std::env::temp_dir()
                .join("claude/session-x/scratchpad/probe.json")
                .to_string_lossy()
                .to_string(),
        ] {
            assert_eq!(
                evaluate_with_context(&write_event(path.clone()), repo.path(), &context)
                    .expect("guard"),
                HookOutput::Silent,
                "bookkeeping write must pass ownerless: {path}"
            );
        }
        // SPEC #3245 FR-009: production source writes are no longer
        // owner-gated either — every surface above and below evaluates the
        // same way for ownerless sessions.
        let production = write_event(
            repo.path()
                .join("crates/gwt/src/main.rs")
                .to_string_lossy()
                .to_string(),
        );
        assert_eq!(
            evaluate_with_context(&production, repo.path(), &context).expect("guard"),
            HookOutput::Silent,
            "production source writes must pass ownerless after the owner guard removal"
        );
    }

    #[test]
    fn feedback_is_reportable_when_workspace_identity_is_unavailable() {
        let repo = tempfile::tempdir().unwrap();
        let context = WorkflowContext::unknown().with_title_summary_missing(true);
        for operation in [
            "feedback.create",
            "feedback.process",
            "feedback.retry",
            "feedback.status",
        ] {
            let command = envelope_command(operation, "{}");
            assert_eq!(
                evaluate_with_context(&bash_event(&command), repo.path(), &context).unwrap(),
                HookOutput::Silent,
                "{operation}"
            );
        }
        assert!(is_read_only_json_envelope_operation("feedback.status"));
        assert!(!is_read_only_json_envelope_operation("feedback.create"));
    }

    #[test]
    fn issue_4188_queued_diagnostic_is_read_only_through_the_hook() {
        let repo = tempfile::tempdir().expect("repo");
        let context = WorkflowContext::unknown().with_title_summary_missing(true);
        let command = envelope_command("actions.queued", "{}");
        assert_eq!(
            evaluate_with_context(&bash_event(&command), repo.path(), &context).expect("policy"),
            HookOutput::Silent,
            "a GET-only Actions diagnostic must stay available before Work identity is set"
        );
        assert!(!is_read_only_json_envelope_operation("actions.cancel"));
    }

    #[test]
    fn workspace_receipt_is_read_only_before_title_identity_is_set() {
        let repo = tempfile::tempdir().expect("repo");
        let context = WorkflowContext::unknown().with_title_summary_missing(true);
        let command = envelope_command(
            "workspace.receipt",
            r#"{"operation_id":"aafc5f24-e5a5-4270-956d-86ac31dafb88"}"#,
        );
        assert_eq!(
            evaluate_with_context(&bash_event(&command), repo.path(), &context).expect("policy"),
            HookOutput::Silent,
            "receipt recovery must stay available before Work identity is set"
        );
    }

    #[test]
    fn agent_registry_status_is_read_only_but_reconcile_requires_workspace_identity() {
        assert!(is_read_only_json_envelope_operation(
            "agent.registry.status"
        ));
        assert!(!is_read_only_json_envelope_operation(
            "agent.registry.reconcile"
        ));
        let repo = tempfile::tempdir().unwrap();
        let context = WorkflowContext::unknown().with_title_summary_missing(true);
        let status = envelope_command("agent.registry.status", "{}");
        assert_eq!(
            evaluate_with_context(&bash_event(&status), repo.path(), &context).unwrap(),
            HookOutput::Silent,
            "registry diagnosis must remain reachable before workspace identity",
        );
        let reconcile = envelope_command("agent.registry.reconcile", "{}");
        let refusal =
            evaluate_with_context(&bash_event(&reconcile), repo.path(), &context).unwrap();
        assert!(refusal.summary().contains("workspace.ensure"));
        assert_eq!(
            evaluate_with_context(
                &bash_event(&reconcile),
                repo.path(),
                &WorkflowContext::unknown(),
            )
            .unwrap(),
            HookOutput::Silent,
            "legitimate reconciliation remains available after workspace identity",
        );
    }

    /// scheduler AC-055: a gate decides about the operation, not about which
    /// of its names the Session used.
    #[test]
    fn the_earlier_scheduler_names_pass_the_same_gates() {
        let command = |operation: &str| {
            format!("gwtd <<'JSON'\n{{\"schema_version\":1,\"operation\":\"{operation}\",\"params\":{{}}}}\nJSON")
        };
        for earlier in ["issue.monitor.wait", "issue.monitor.status"] {
            let operation = json_envelope_operation(&command(earlier)).expect(earlier);
            assert_eq!(operation, earlier.replace("issue.monitor.", "scheduler."));
        }
        assert!(is_identity_gate_exempt_operation(
            &json_envelope_operation(&command("issue.monitor.wait")).unwrap()
        ));
        assert!(is_read_only_json_envelope_operation("issue.monitor.status"));
        assert!(!is_read_only_json_envelope_operation("issue.monitor.stop"));
    }

    #[test]
    fn scheduler_json_operations_have_the_expected_policy_classification() {
        assert!(is_read_only_json_envelope_operation("scheduler.status"));
        // SPEC #3914 FR-011: reading the candidate pool mutates nothing.
        assert!(is_read_only_json_envelope_operation("scheduler.profiles"));
        for operation in [
            "scheduler.priority.move",
            "scheduler.priority.set",
            "scheduler.config.set",
            // SPEC #3914 FR-011: replacing the pool is a config write.
            "scheduler.profiles.set",
            // SPEC-3431 FR-006: launch_now mutates priority order, so it is
            // not read-only — but it must stay ownerless-safe like its siblings.
            "scheduler.launch_now",
            // SPEC-3431 FR-033: stop revokes a launch's authority and slot.
            "scheduler.stop",
            // SPEC-3431 FR-029〜031: failover revokes it and requeues.
            "scheduler.failover",
            // Issue #3645 / #3628: requeue releases a dead failure hold.
            "scheduler.requeue",
            // Issue #3844: a wait declaration mutates the driver's liveness view.
            "scheduler.wait",
        ] {
            assert!(!is_read_only_json_envelope_operation(operation));
        }

        let repo = tempfile::tempdir().expect("repo");
        let context = WorkflowContext::unknown();
        for operation in [
            "scheduler.status",
            "scheduler.priority.move",
            "scheduler.priority.set",
            "scheduler.config.set",
            "scheduler.profiles",
            "scheduler.profiles.set",
            "scheduler.launch_now",
            "scheduler.stop",
            "scheduler.failover",
            "scheduler.requeue",
        ] {
            let command = format!(
                "gwtd <<'JSON'\n{{\"schema_version\":1,\"operation\":\"{operation}\",\"params\":{{}}}}\nJSON"
            );
            let event = HookEvent {
                tool_name: Some("Bash".to_string()),
                tool_input: Some(serde_json::json!({"command": command})),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };
            assert_eq!(
                evaluate_with_context(&event, repo.path(), &context).expect("policy"),
                HookOutput::Silent,
                "operation must pass the ownerless execution policy: {operation}"
            );
        }
    }

    #[test]
    fn evaluate_with_context_uses_explicit_title_summary_state() {
        let repo = tempfile::tempdir().expect("repo");
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "cargo test -p gwt"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };
        let context = WorkflowContext::unknown().with_title_summary_missing(true);

        let output = evaluate_with_context(&event, repo.path(), &context).expect("guard output");
        let visible = output.summary().chars().take(256).collect::<String>();
        assert!(visible.contains("workspace.ensure"), "{visible}");
        assert!(
            visible.contains("purpose") && visible.contains("current_focus"),
            "{visible}"
        );
        assert!(!output.permission_decision_reason().contains("Stop working"));
    }

    #[test]
    fn title_summary_guard_blocks_legacy_argv_title_update_command() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "gwtd workspace update --agent-session sess-1 --current-focus 'Fix title visibility' --title-summary 'Agent title visibility'"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert!(matches!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn title_summary_guard_allows_json_envelope_workspace_update_command() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"workspace.update\",\"params\":{\"purpose\":\"Agent title visibility\",\"current_focus\":\"Fix title visibility\"}}\nJSON"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert_eq!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::Silent
        );
    }

    /// SPEC core/runtime-daemon AC-074.
    #[test]
    fn both_names_of_the_command_get_the_same_answer() {
        let update = envelope_command(
            "workspace.update",
            r#"{"purpose":"Title","current_focus":"Fix it"}"#,
        );
        let incomplete = envelope_command("workspace.update", r#"{"purpose":"Title"}"#);
        for command in [&update, &incomplete] {
            assert!(command.contains("gwtd"), "{command}");
            let answer = |command: &str| {
                evaluate_title_summary_guard(&bash_event(command), true).expect("guard output")
            };
            for name in ["gwtctl", "/home/me/.gwt/bin/gwtctl"] {
                assert_eq!(
                    answer(&command.replacen("gwtd", name, 1)),
                    answer(command),
                    "{name}: {command}"
                );
            }
        }
        assert_eq!(normalize_command_name("gwtctl"), "gwtd");
    }

    /// Issue #8509: Codex runs PowerShell on Windows, and Git Bash there has
    /// `gwtd.exe`, not `gwtd`, on disk.
    #[test]
    fn an_agent_on_windows_can_open_the_identity_gate() {
        let answer = |command: &str| {
            evaluate_title_summary_guard(&bash_event(command), true).expect("guard output")
        };
        let envelope = |operation: &str, params: &str| {
            format!(r#"{{"schema_version":1,"operation":"{operation}","params":{params}}}"#)
        };
        let ensure = envelope(
            "workspace.ensure",
            r#"{"purpose":"題名","current_focus":"a > b"}"#,
        );
        let blocked = envelope("execution.blocked", r#"{"reason":"no gwtd; stopped"}"#);
        let escalation = envelope("board.post", r#"{"kind":"blocked","body":"stuck"}"#);
        let read = envelope("issue.view", r#"{"number":8509}"#);
        let binary = r"C:\Users\some one\AppData\Local\Programs\GWT\gwtd.exe";
        for json in [&ensure, &blocked, &escalation, &read] {
            for command in [
                format!("'{json}' | gwtd"),
                format!("'{json}' | & '{binary}'"),
                format!("@'\n{json}\n'@ | & $env:GWT_BIN_PATH"),
                super::super::powershell_envelope::example(Some(binary), json),
                format!("/c/GWT/gwtd.exe <<'JSON'\n{json}\nJSON"),
            ] {
                assert_eq!(answer(&command), HookOutput::Silent, "{command}");
            }
        }
        let resolved = format!("GWT_BIN=/c/GWT/gwtd.exe\n\"$GWT_BIN\" <<'JSON'\n{ensure}\nJSON");
        assert_eq!(answer(&resolved), HookOutput::Silent);

        let status = envelope("board.post", r#"{"kind":"status","body":"x"}"#);
        let complete = envelope("execution.complete", "{}");
        let unnamed = envelope("workspace.ensure", r#"{"purpose":" "}"#);
        for command in [
            format!("'{status}' | gwtd"),
            format!("'{complete}' | gwtd"),
            format!("'{unnamed}' | gwtd"),
            format!("'{ensure}' | gwtd; cargo test"),
            format!("'{ensure}' | gwtd > source.txt"),
            format!("'{ensure}' | Tee-Object source.txt | gwtd"),
            format!("'cargo test {ensure}' | Invoke-Expression"),
        ] {
            assert!(
                matches!(answer(&command), HookOutput::PreToolUsePermission { .. }),
                "{command}"
            );
        }
    }

    #[test]
    fn the_refusal_shows_a_command_the_shell_can_run() {
        let binary = r"C:\GWT\gwtd.exe";
        assert!(!identity_command_shape(false, Some(binary)).contains("PowerShell"));
        for binary in [Some(binary), None] {
            let shape = identity_command_shape(true, binary);
            let (_, command) = shape.split_once("\\u0027:\n").expect("PowerShell form");
            assert_eq!(
                evaluate_title_summary_guard(&bash_event(command), true).unwrap(),
                HookOutput::Silent,
                "{command}"
            );
            assert_eq!(command.contains(r"C:\GWT"), binary.is_some());
        }
    }

    #[test]
    fn title_summary_guard_allows_workspace_ensure_with_only_purpose() {
        let command = envelope_command("workspace.ensure", r#"{"purpose":"Identity recovery"}"#);
        assert_eq!(
            evaluate_title_summary_guard(&bash_event(&command), true).unwrap(),
            HookOutput::Silent
        );
        let update = envelope_command("workspace.update", r#"{"purpose":"Identity recovery"}"#);
        assert!(matches!(
            evaluate_title_summary_guard(&bash_event(&update), true).unwrap(),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn title_summary_guard_allows_resolved_binary_workspace_ensure() {
        let ensure = envelope_command(
            "workspace.ensure",
            r#"{"purpose":"Identity recovery","current_focus":"Inspect owner"}"#,
        );
        let command = ensure.replacen(
            "gwtd",
            "GWT_BIN='/Applications/GWT.app/Contents/MacOS/gwtd'\n\"$GWT_BIN\"",
            1,
        );
        assert_eq!(
            evaluate_title_summary_guard(&bash_event(&command), true).unwrap(),
            HookOutput::Silent
        );
        let pretty = r#"GWT_BIN=/Applications/GWT.app/Contents/MacOS/gwtd
"${GWT_BIN}" <<'JSON'
{
  "schema_version": 1,
  "operation": "workspace.ensure",
  "params": {
    "purpose": "Identity recovery"
  }
}
JSON"#;
        assert_eq!(
            evaluate_title_summary_guard(&bash_event(pretty), true).unwrap(),
            HookOutput::Silent
        );
        for rejected in [
            format!("{command}\ncargo test -p gwt"),
            format!("{command}\n> source.txt"),
            format!("{ensure}\n> source.txt"),
        ] {
            assert!(matches!(
                evaluate_title_summary_guard(&bash_event(&rejected), true).unwrap(),
                HookOutput::PreToolUsePermission { .. }
            ));
        }
    }

    #[test]
    fn title_summary_guard_rejects_work_attached_to_pane_name() {
        let name = envelope_command("pane.name", "{}");
        for command in [
            format!("{name}\ncargo test -p gwt"),
            name.replacen("gwtd", "gwtd > source.txt", 1),
        ] {
            assert!(
                matches!(
                    evaluate_title_summary_guard(&bash_event(&command), true).unwrap(),
                    HookOutput::PreToolUsePermission { .. }
                ),
                "startup exemption must not admit work: {command}"
            );
        }
    }

    #[test]
    fn title_summary_guard_allows_execution_blocked_before_identity_is_set() {
        let command = envelope_command("execution.blocked", r#"{"reason":"identity unavailable"}"#);
        assert_eq!(
            evaluate_title_summary_guard(&bash_event(&command), true).unwrap(),
            HookOutput::Silent
        );
        assert!(matches!(
            evaluate_title_summary_guard(
                &bash_event(&format!("{command}\ncargo test -p gwt")),
                true
            )
            .unwrap(),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn title_summary_guard_allows_installed_gwtd_json_envelope_workspace_update_command() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "GWT_BIN_PATH=/Applications/GWT.app/Contents/MacOS/gwtd /Applications/GWT.app/Contents/MacOS/gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"workspace.update\",\"params\":{\"purpose\":\"Agent title visibility\",\"current_focus\":\"Fix title visibility\"}}\nJSON"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert_eq!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::Silent
        );
    }

    #[test]
    fn title_summary_guard_blocks_installed_legacy_argv_title_update_command() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "GWT_BIN_PATH=/Applications/GWT.app/Contents/MacOS/gwtd /Applications/GWT.app/Contents/MacOS/gwtd workspace update --agent-session sess-1 --current-focus 'Fix title visibility' --title-summary 'Agent title visibility'"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert!(matches!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn title_summary_guard_blocks_chained_work_after_title_update() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"workspace.update\",\"params\":{\"purpose\":\"Agent title visibility\",\"current_focus\":\"Fix title visibility\"}}\nJSON\n&& cargo test -p gwt"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert!(matches!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn title_summary_guard_allows_read_only_exploration_before_identity_is_set() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "rg -n title_summary crates/gwt/src"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert_eq!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::Silent
        );
    }

    #[test]
    fn title_summary_guard_allows_json_envelope_read_before_identity_is_set() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"issue.view\",\"params\":{\"number\":3253}}\nJSON"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert_eq!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::Silent
        );
    }

    #[test]
    fn title_summary_guard_allows_execution_status_before_identity_is_set() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"execution.status\",\"params\":{}}\nJSON"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert_eq!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::Silent
        );
    }

    #[test]
    fn title_summary_guard_allows_pm_status_before_identity_is_set() {
        // SPEC-3431: pm.status is read-only diagnostics and must work before
        // the session identity or an owner is established.
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"pm.status\",\"params\":{}}\nJSON"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert_eq!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::Silent
        );
    }

    #[test]
    fn pm_plan_operations_preserve_identity_and_mutation_boundaries() {
        for (operation, admitted) in [
            ("pm.plan.status", true),
            ("pm.plan.receipts", true),
            ("pm.plan.apply", false),
            ("pm.request_tasks.read", true),
            ("pm.request_tasks.apply", false),
            ("pm.request_tasks.capture", false),
            ("pm.request_tasks.sync", false),
            ("pm.request_tasks.request_change", false),
            ("pm.shared_work.change", false),
            ("pm.team_question", true),
            ("pm.team_question.change", false),
            ("pm.team_work", true),
            ("pm.team_work.change", false),
        ] {
            let event = HookEvent {
                tool_name: Some("Bash".to_string()),
                tool_input: Some(serde_json::json!({
                    "command": envelope_command(operation, "{}")
                })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };
            assert_eq!(is_read_only_json_envelope_operation(operation), admitted);
            assert_eq!(identity_gate_admits_operation(operation), admitted);
            assert_eq!(
                evaluate_title_summary_guard(&event, true).expect("guard output")
                    == HookOutput::Silent,
                admitted,
                "{operation}"
            );
        }
    }

    /// Issue #4533 (AC-5/AC-6): the operations `execution.status` advertises in
    /// `available_recoveries` must survive the gate. Denying them closed the
    /// interlock the issue reports — the refusal text named the exit and the
    /// gate held that exit shut.
    #[test]
    fn title_summary_guard_allows_execution_recovery_operations_before_identity_is_set() {
        for command in [
            envelope_command("execution.adopt", r#"{"reason":"relaunch takeover"}"#),
            envelope_command("execution.repair", r#"{"reason":"integrity failure"}"#),
            envelope_command("execution.rebind", r#"{"previous_worktree":"/old/repo"}"#),
            envelope_command("execution.reopen", r#"{"reason":"blocker resolved"}"#),
            envelope_command(
                "execution.settle_delivered",
                r#"{"reason":"closed owner is already pushed"}"#,
            ),
            envelope_command(
                "pr.create_from_ci",
                r#"{"base":"develop","head":"work/issue-4214","head_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","title":"fix: delivery","body":"User Verification Result: n/a (autonomous)"}"#,
            ),
            envelope_command(
                "execution.release_prepared",
                r#"{"reason":"stale fence","operation_id":"op-1"}"#,
            ),
            envelope_command("workspace.work_repair", r#"{"work_id":"existing-work"}"#),
            envelope_command(
                "workspace.reopen",
                r#"{"reason":"resume premature completion","observed_done_event_id":"done-event"}"#,
            ),
            envelope_command(
                "workspace.repair_close_proof",
                r#"{"reason":"restore durable close proof"}"#,
            ),
        ] {
            assert_eq!(
                evaluate_title_summary_guard(&bash_event(&command), true).expect("guard output"),
                HookOutput::Silent,
                "{command}"
            );
        }

        // `available_recoveries` can also name the verification pair. Those are
        // not exempt — they run the whole matrix and mint a session-bound
        // record — so the contract is that lifting the gate reaches them. Fix
        // that half too, or the escape is only half an escape.
        for command in [
            envelope_command("verify.plan", r#"{"derive":true}"#),
            envelope_command("verify.run", r#"{"commands":["cargo test -p gwt"]}"#),
        ] {
            assert!(
                matches!(
                    evaluate_title_summary_guard(&bash_event(&command), true)
                        .expect("guard output"),
                    HookOutput::PreToolUsePermission { .. }
                ),
                "verification stays gated: {command}"
            );
            assert_eq!(
                evaluate_title_summary_guard(&bash_event(&command), false).expect("guard output"),
                HookOutput::Silent,
                "lifting the gate must reach it: {command}"
            );
        }
    }

    /// Issue #4533 (AC-3): a gated session must still be able to record why it
    /// is stuck, or the next generation walks into the same trap.
    #[test]
    fn title_summary_guard_allows_memory_add_before_identity_is_set() {
        let command = envelope_command(
            "memory.add",
            r#"{"title":"identity gate interlock","context":"gate","learning":"x","future_action":"y"}"#,
        );

        assert_eq!(
            evaluate_title_summary_guard(&bash_event(&command), true).expect("guard output"),
            HookOutput::Silent,
            "{command}"
        );
    }

    /// Issue #5078 (AC-3): the PM escalation path is never closed by the gate,
    /// while ordinary Board reporting still waits for the identity.
    #[test]
    fn title_summary_guard_allows_pm_escalation_before_identity_is_set() {
        for command in [
            envelope_command("board.post", r#"{"kind":"blocked","body":"stuck"}"#),
            envelope_command("issue.comment", r#"{"number":5078,"body":"stuck"}"#),
        ] {
            assert_eq!(
                evaluate_title_summary_guard(&bash_event(&command), true).expect("guard output"),
                HookOutput::Silent,
                "{command}"
            );
        }
        let status = envelope_command("board.post", r#"{"kind":"status","body":"progress"}"#);
        assert!(matches!(
            evaluate_title_summary_guard(&bash_event(&status), true).expect("guard output"),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    /// Issue #4533 (AC-2): the recorded decision is that a bookkeeping-only
    /// shell commit stays behind the gate. A `chore(work):` subject bounds the
    /// message, never the index, so exempting it would carry arbitrary
    /// production edits through the gate.
    #[test]
    fn title_summary_guard_still_blocks_bookkeeping_only_commits() {
        for command in [
            "git add .gwt/work/events && git commit -m 'chore(work): receipt'",
            "git commit -m 'chore(work): receipt'",
            "git push origin HEAD",
        ] {
            assert!(
                matches!(
                    evaluate_title_summary_guard(&bash_event(command), true).expect("guard output"),
                    HookOutput::PreToolUsePermission { .. }
                ),
                "{command}"
            );
        }
    }

    /// Issue #4533 (AC-5): the exemption is scoped to the recovery and
    /// bookkeeping operations. Every other execution operation still waits for
    /// the identity.
    #[test]
    fn title_summary_guard_exemption_does_not_open_the_rest_of_the_execution_surface() {
        for command in [
            envelope_command("execution.complete", "{}"),
            envelope_command("build.abort", r#"{"spec":4610,"reason":"gate"}"#),
            envelope_command("build.start", r#"{"spec":4533}"#),
            envelope_command("pr.create", r#"{"title":"x"}"#),
        ] {
            assert!(
                matches!(
                    evaluate_title_summary_guard(&bash_event(&command), true)
                        .expect("guard output"),
                    HookOutput::PreToolUsePermission { .. }
                ),
                "{command}"
            );
        }
    }

    /// Issue #4533 (AC-4): the full interlock, end to end.
    ///
    /// Reproduce the state the issue reports — identity gate closed, Work
    /// event store dirty, the session holding a foreign/terminal Execution
    /// Control Record — and assert the two halves now agree: the refusal names
    /// an ordered escape, and every operation it names clears the gate.
    #[test]
    fn identity_gate_and_dirty_work_event_store_no_longer_interlock() {
        use crate::cli::verification_record::{
            work_event_settlement_blocker_description_with_gate, WorkEventPathState,
            WorkEventSettlementBlocker,
        };

        let blocker = WorkEventSettlementBlocker::PathDirty {
            states: vec![WorkEventPathState::Untracked],
        };
        let refusal = work_event_settlement_blocker_description_with_gate(&blocker, true, None);

        // The refusal still demands the commit, but no longer demands it
        // silently behind a gate that forbids it.
        assert!(refusal.contains("chore(work):"), "{refusal}");
        assert!(refusal.contains("identity gate is closed"), "{refusal}");
        for step in [
            "`execution.adopt`",
            "`workspace.ensure`",
            "`workspace.update`",
            "`memory.add`",
        ] {
            assert!(
                refusal.contains(step),
                "escape step {step} missing:\n{refusal}"
            );
        }
        let adopt_at = refusal.find("`execution.adopt`").expect("adopt step");
        let ensure_at = refusal.find("`workspace.ensure`").expect("ensure step");
        let update_at = refusal.find("`workspace.update`").expect("update step");
        assert!(
            adopt_at < ensure_at && ensure_at < update_at,
            "the escape must be ordered adopt -> ensure -> update:\n{refusal}"
        );

        // Every escape step the refusal names must actually clear the gate.
        let worktree_dir = tempfile::tempdir().expect("worktree");
        let worktree = worktree_dir.path();
        let gated = WorkflowContext::unknown().with_title_summary_missing(true);
        for command in [
            envelope_command(
                "execution.adopt",
                r#"{"reason":"inherited blocked record"}"#,
            ),
            envelope_command(
                "workspace.ensure",
                r#"{"purpose":"Issue 4533","current_focus":"gate escape"}"#,
            ),
            envelope_command(
                "workspace.update",
                r#"{"purpose":"Issue 4533","current_focus":"gate escape"}"#,
            ),
            envelope_command(
                "memory.add",
                r#"{"title":"identity gate interlock","context":"c","learning":"l","future_action":"f"}"#,
            ),
        ] {
            assert_eq!(
                evaluate_with_context(&bash_event(&command), worktree, &gated)
                    .expect("guard output"),
                HookOutput::Silent,
                "the refusal names this escape step, so the gate must allow it: {command}"
            );
        }

        // With the gate open the refusal stays exactly as it was.
        let ungated = work_event_settlement_blocker_description_with_gate(&blocker, false, None);
        assert!(!ungated.contains("identity gate"), "{ungated}");
        assert!(refusal.starts_with(&ungated), "{refusal}\n---\n{ungated}");
    }

    #[test]
    fn title_summary_guard_allows_read_only_git_config_before_identity_is_set() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "git config --list --show-origin"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert_eq!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::Silent
        );
    }

    #[test]
    fn title_summary_guard_allows_read_only_git_remote_before_identity_is_set() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "git remote -v"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert_eq!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::Silent
        );
    }

    #[test]
    fn title_summary_guard_allows_read_only_git_after_global_options() {
        for command in [
            "git -C /tmp/repository log -1",
            "git -c color.ui=false status --short",
            "git --no-pager log -1",
            "git -P show --stat HEAD",
            "git -C /tmp/repository -c color.ui=false --no-pager log -1",
        ] {
            let event = HookEvent {
                tool_name: Some("Bash".to_string()),
                tool_input: Some(serde_json::json!({ "command": command })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };

            assert_eq!(
                evaluate_title_summary_guard(&event, true).expect("guard output"),
                HookOutput::Silent,
                "{command}"
            );
        }
    }

    #[test]
    fn title_summary_guard_allows_read_only_git_branch_queries_before_identity_is_set() {
        for command in [
            "git branch --contains HEAD",
            "git branch --points-at HEAD",
            "git branch --list 'work/*'",
            "git branch --merged main",
            "git branch --no-merged origin/develop",
            "git branch --format=%(refname:short)",
            "git branch --sort=-committerdate",
            "git branch -a",
            "git branch -v",
            "git branch -avv --contains HEAD",
            "git branch -l 'work/*'",
            "git branch -i --list 'foo*'",
            "git branch --no-list",
            "git branch -l --no-list",
            "git branch new-work --list",
        ] {
            let event = HookEvent {
                tool_name: Some("Bash".to_string()),
                tool_input: Some(serde_json::json!({
                    "command": command
                })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };

            assert!(
                evaluate_title_summary_guard(&event, true).expect("guard output")
                    == HookOutput::Silent,
                "{command}"
            );
        }
    }

    #[test]
    fn title_summary_guard_blocks_mutating_exploration_like_sed_in_place() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "sed -i '' 's/a/b/' README.md"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert!(matches!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn title_summary_guard_blocks_mutating_find_delete() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "find target -name '*.tmp' -delete"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert!(matches!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn title_summary_guard_blocks_mutating_git_config() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "git config user.name Codex"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert!(matches!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn title_summary_guard_blocks_mutating_git_remote() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "git remote add origin https://example.com/repo.git"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert!(matches!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn title_summary_guard_blocks_mutating_git_branch() {
        for command in [
            "git branch new-work",
            "git branch -D old-work",
            "git branch -df old-work",
            "git branch -l --no-list new-work",
            "git branch -l new-work HEAD --no-list",
            "git branch --list new-work --no-list",
        ] {
            let event = HookEvent {
                tool_name: Some("Bash".to_string()),
                tool_input: Some(serde_json::json!({
                    "command": command
                })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };

            assert!(
                matches!(
                    evaluate_title_summary_guard(&event, true).expect("guard output"),
                    HookOutput::PreToolUsePermission { .. }
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn title_summary_guard_blocks_board_posts_without_title_summary() {
        let event = HookEvent {
            tool_name: Some("Bash".to_string()),
            tool_input: Some(serde_json::json!({
                "command": "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"board.post\",\"params\":{\"kind\":\"status\",\"body\":\"Starting implementation\"}}\nJSON"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert!(matches!(
            evaluate_title_summary_guard(&event, true).expect("guard output"),
            HookOutput::PreToolUsePermission { .. }
        ));
    }

    #[test]
    fn title_summary_guard_is_silent_after_agent_title_is_set() {
        let event = HookEvent {
            tool_name: Some("Edit".to_string()),
            tool_input: Some(serde_json::json!({
                "file_path": "crates/gwt/src/lib.rs"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        assert_eq!(
            evaluate_title_summary_guard(&event, false).expect("guard output"),
            HookOutput::Silent
        );
    }

    #[test]
    fn evaluate_with_context_blocks_mutating_tools_until_pending_discussion_goal_starts() {
        fn pending_goal() -> PendingDiscussionGoal {
            PendingDiscussionGoal {
                proposal_label: "Proposal A".to_string(),
                proposal_title: "Goal handoff".to_string(),
                condition: "verification handoff ready with User Verification Result recorded"
                    .to_string(),
            }
        }

        let repo = tempfile::tempdir().expect("repo");

        let event = HookEvent {
            tool_name: Some("Edit".to_string()),
            tool_input: Some(serde_json::json!({
                "file_path": "crates/gwt/src/lib.rs"
            })),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };

        let output = evaluate_with_context(
            &event,
            repo.path(),
            &WorkflowContext::unknown().with_pending_discussion_goal(Some(pending_goal())),
        )
        .expect("guard output");

        let HookOutput::PreToolUsePermission { detail, .. } = output else {
            panic!("expected pending goal guard");
        };
        assert!(
            detail.contains("pending gwt-discussion Goal Start"),
            "{detail}"
        );
        assert!(detail.contains("create_goal"), "{detail}");
        assert!(detail.contains("discuss.goal_started"), "{detail}");
        assert!(detail.contains("discuss.goal_skipped"), "{detail}");
        assert!(
            detail.contains("verification handoff ready with User Verification Result recorded"),
            "{detail}"
        );

        let allowed = HookEvent {
            tool_name: Some("create_goal".to_string()),
            tool_input: Some(serde_json::json!({})),
            transcript_path: None,
            active_skill: None,
            active_plugin: None,
            cwd: None,
        };
        assert_eq!(
            evaluate_with_context(
                &allowed,
                repo.path(),
                &WorkflowContext::unknown().with_pending_discussion_goal(Some(pending_goal())),
            )
            .expect("allowed output"),
            HookOutput::Silent
        );

        for command in [
            "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"discuss.goal_started\",\"params\":{\"proposal\":\"A\"}}\nJSON",
            "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"discuss.goal_failed\",\"params\":{\"proposal\":\"A\",\"reason\":\"cannot start\"}}\nJSON",
            "gwtd <<'JSON'\n{\"schema_version\":1,\"operation\":\"workspace.update\",\"params\":{\"purpose\":\"Goal setup\",\"current_focus\":\"Starting goal\"}}\nJSON",
        ] {
            let allowed = HookEvent {
                tool_name: Some("Bash".to_string()),
                tool_input: Some(serde_json::json!({ "command": command })),
                transcript_path: None,
                active_skill: None,
                active_plugin: None,
                cwd: None,
            };
            assert_eq!(
                evaluate_with_context(
                    &allowed,
                    repo.path(),
                    &WorkflowContext::unknown().with_pending_discussion_goal(Some(pending_goal())),
                )
                .expect("allowed JSON bookkeeping output"),
                HookOutput::Silent,
                "{command}"
            );
        }
    }
}
