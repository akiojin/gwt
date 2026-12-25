//! CLI command models used behind `gwtd` JSON envelope operations.
//!
//! SPEC-12 Phase 6: when the gwt binary is invoked with arguments starting
//! with `issue`, we treat it as a CLI call rather than a GUI launch. This
//! module owns argv parsing, dispatches to the high-level SPEC operations in
//! `gwt-github`, and writes the result to stdout/stderr.

pub(crate) mod action_obligation;
mod actions;
pub(crate) mod artifact_operability;
mod board;
pub(crate) mod branch;
mod build;
mod commands;
mod completion_pr;
mod concern;
pub mod daemon;
pub(crate) mod decision;
pub mod delivered_owner;
pub(crate) mod delivery_paths;
mod diagnostics;
mod discuss;
pub(crate) mod discussion;
mod env;
pub mod execution_state;
mod feedback;
mod feedback_owner_bootstrap;
#[cfg(any(windows, test))]
mod feedback_supervisor;
mod fleet;
mod fleet_disposition;
mod github_budget;
pub mod governance;
pub mod gwtd_resolver;
pub mod hook;
pub mod host_contract;
mod host_operation;
pub(crate) mod index;
pub(crate) mod intake_inspection;
pub(crate) mod intake_outcome;
pub(crate) mod issue;
pub use mobile::MobileCommand;
pub use {feedback::user_report, issue::force_stop_project_launch};
mod issue_spec;
mod json_envelope;
pub mod launch_packet;
pub(crate) mod memory;
mod mobile;
pub mod open;
pub mod operation_catalog;
pub(crate) mod operation_warnings;
mod pane;
pub(crate) mod perf;
pub mod permission_readiness;
mod plan;
mod pm;
pub(crate) use pm::caller_is_registered_pm;
pub mod pm_authorization;
pub mod pm_overall;
mod pr;
mod project_execution_policy;
mod provider_reset;
pub(crate) mod register;
mod release;
mod reliability;
pub(crate) mod search;
mod skill_state_runtime;
pub(crate) mod spec_artifact_lint;
#[cfg(test)]
mod test_support;
mod title_summary_guard;
pub mod tray;
pub mod trusted_store;
pub mod update;
pub mod verification_lease;
pub mod verification_record;
pub(crate) mod verify_derivation;
mod work_event_reconcile;
mod workflow;
pub(crate) mod workspace;
pub(crate) mod worktree_gc;

use std::{io, path::PathBuf};

/// Private fixed-binary feedback roles run before normal CLI initialization.
/// Invalid frames and unsupported platforms fail without diagnostics or hooks.
pub fn run_feedback_private_role(argv: &[String]) -> Option<i32> {
    match argv.get(1).map(String::as_str)? {
        "--gwt-feedback-supervisor" | "--gwt-feedback-sender" => {
            #[cfg(windows)]
            {
                feedback_owner_bootstrap::clear_git_selectors_for_private_role();
                Some(feedback_supervisor::run(argv))
            }
            #[cfg(not(windows))]
            {
                Some(1)
            }
        }
        _ => None,
    }
}

pub use actions::{ActionsCommand, ActionsDispatchCall, ActionsRerunTarget, ReleasePolicyContext};
pub use board::{BoardCommand, BoardPostCommand};
pub use commands::{
    CriterionJudgment, IssueBodyEdit, IssueCommand, IssueLabelAction, IssueMonitorPriorityPosition,
    PrCommand, StartGateAction,
};
pub use completion_pr::CompletionPrCandidate;
pub use diagnostics::DiagnosticsCommand;
pub use discuss::DiscussAction;
pub use discussion::DiscussionCommand;
pub(crate) use env::ClientRef;
pub use env::{dispatch, CliEnv, DefaultCliEnv, TargetIssueCreateCall, TestEnv};
use gwt_github::{ApiError, SpecOpsError};
pub use index::{IndexCommand, IndexScope};
pub use memory::MemoryCommand;
pub(crate) use pm::session_is_registered_pm;
pub use pr::head_check::HeadCheck as PrHeadCheck;
pub use pr::types::{
    LinkedPrSummary, PrCheckItem, PrChecksSummary, PrCreateCall, PrEditCall, PrReview,
    PrReviewThread, PrReviewThreadComment, PrUpdateBranchOutcome, PrUpdateBranchResult,
};
pub use search::SearchCommand;
pub(crate) use title_summary_guard::validate_title_summary_work_name;
pub use workspace::WorkspaceCommand;

/// Dispatch already-read stdin through the standard JSON envelope path.
pub fn dispatch_json_input<E: CliEnv>(env: &mut E, prog: &str, input: &str) -> i32 {
    json_envelope::dispatch_input(env, prog, input, None)
}

/// Top-level argv parse result for the CLI. SPEC-1942 FR-088〜092: each top
/// verb maps to one family-typed inner enum, so the parent enum stays compact
/// variants and dispatch becomes a nested match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Feedback(feedback::FeedbackCommand),
    ProviderReset(provider_reset::ProviderResetCommand),
    Issue(IssueCommand),
    Pr(PrCommand),
    Actions(ActionsCommand),
    AgentRegistry(AgentRegistryCommand),
    Board(BoardCommand),
    /// Issue #3970: `branch.prune_merged` merged remote-branch sweep.
    Branch(branch::BranchCommand),
    /// Issue #4009: `worktree.gc_build_artifacts` build-cache reclaim.
    Worktree(worktree_gc::WorktreeCommand),
    Hook(HookCommand),
    Index(IndexCommand),
    /// SPEC-3248 P7A: `intake.outcome.record` JSON operation (FR-012).
    Intake(intake_outcome::IntakeCommand),
    Diagnostics(DiagnosticsCommand),
    Memory(MemoryCommand),
    /// Issue #7742: the gwtd decision queue (`decision.*`).
    Decision(decision::DecisionCommand),
    Concern(Box<concern::ConcernCommand>),
    Discuss(DiscussCommand),
    Discussion(DiscussionCommand),
    /// SPEC-3248 P8a: execution settlement, adoption, and verified recovery.
    Execution(execution_state::ExecutionCommand),
    Plan(PlanCommand),
    Build(BuildCommand),
    Register(RegisterCommand),
    Mobile(MobileCommand),
    Update(UpdateCommand),
    PmAuthorization(pm_authorization::PmAuthorizationCommand),
    /// A screen action the PM asks the running gwt to perform.
    HostOperation(host_operation::HostOperationCommand),
    /// SPEC-3248 P8b: `verify.run` tool-generated verification records.
    Verify(verification_record::VerifyCommand),
    /// SPEC #3576: `verify.lease.*` host-wide heavy verification serialization.
    VerifyLease(verification_lease::VerificationLeaseCommand),
    Daemon(DaemonCommand),
    Workspace(WorkspaceCommand),
    Workflow(WorkflowCommand),
    Pane(PaneCommand),
    Fleet(fleet_disposition::FleetCommand),
    /// SPEC #3700 FR-007: `perf.summary` / `perf.violations` read operations.
    Perf(perf::PerfCommand),
    /// SPEC-3431: `pm.*` PM agent diagnostics.
    Pm(pm::PmCommand),
    /// SPEC #2920 FR-006: `gwt open` reads tray lock + opens browser.
    Open(open::OpenArgs),
    ProjectControl(open::ProjectControlCommand),
    /// SPEC-1942 US-15: `search` JSON operation.
    Search(SearchCommand),
    GithubBudget(github_budget::GithubBudgetCommand),
    /// Issue #3516: `release.*` interrupted-release standing check.
    Release(release::ReleaseCommand),
}

/// Common Agent registry diagnosis and explicitly observed recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentRegistryCommand {
    Status { source_key: Option<String> },
    Reconcile(Box<crate::agent_registry::RegistryReconcileRequest>),
    RestoreSchema3,
    RestoreSchema4,
    RestoreSchema5,
    RestoreClosedHistory,
}

/// SPEC-2077 command model for `daemon.*` JSON operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonCommand {
    /// `daemon.start` — bootstrap and serve the runtime daemon.
    Start {
        startup_intent: gwt_core::daemon::DaemonStartIntent,
    },
    /// `daemon.status` — print whether a daemon is registered for cwd scope.
    Status,
    /// `daemon.stop_seats` — end every agent that a seat host keeps running,
    /// in all projects, also when no daemon is left to end it.
    StopSeats,
    /// `daemon.subscribe` — connect to the running daemon,
    /// subscribe to one or more broadcast channels, and print received events
    /// to stdout one JSON line at a time. Useful for debugging the Phase H1+
    /// fan-out pipeline.
    Subscribe {
        channels: Vec<String>,
        /// SPEC-3431 FR-141: optional explicit project daemon authority for the
        /// event stream; `None` preserves the legacy cwd-derived scope.
        project_root: Option<PathBuf>,
        /// SPEC-3431 FR-025: bound the read so an unattended caller can run
        /// subscribe → reconcile in a loop without an external supervisor.
        timeout_seconds: Option<u64>,
    },
}

/// SPEC-1942 command model for managed hook argv transport and internal daemon hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookCommand {
    /// Managed hook argv entry.
    Run { name: String, rest: Vec<String> },
    /// `gwtd __internal daemon-hook <name> [args...]` — hidden helper.
    InternalDaemon { name: String, rest: Vec<String> },
    /// `hook.health` — read-only managed hook health projection.
    Health {
        runtime_state_path: Option<PathBuf>,
        profile_path: Option<PathBuf>,
        expected_hook_bin: Option<String>,
    },
    /// `hook.doctor` — managed hook health projection with optional repair.
    Doctor {
        purpose: Option<hook::health::HookDoctorPurpose>,
        runtime_state_path: Option<PathBuf>,
        profile_path: Option<PathBuf>,
        expected_hook_bin: Option<String>,
        repair: bool,
    },
}

/// SPEC-1942 command model for update and internal updater operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCommand {
    /// Read the app-wide update preference and this project's update drain.
    SettingsStatus { project_root: Option<PathBuf> },
    /// Update check-only mode.
    CheckOnly,
    /// Check and, with approval, download and apply.
    Apply,
    /// `gwtd __internal apply-update ...`.
    InternalApply { rest: Vec<String> },
    /// `gwtd __internal run-installer ...`.
    InternalRunInstaller { rest: Vec<String> },
}

/// SPEC-1942 command model for `discuss.*`. Backed by the legacy
/// [`DiscussAction`] alias to keep call-sites stable.
pub type DiscussCommand = DiscussAction;

/// SPEC-1942 command model for `plan.*`. Backed by [`SkillStateAction`].
pub type PlanCommand = SkillStateAction;

/// SPEC-1942 command model for `build.*`. Backed by [`SkillStateAction`].
pub type BuildCommand = SkillStateAction;

/// SPEC-2784 command model for `register.*`. Same skill-state lifecycle.
pub type RegisterCommand = SkillStateAction;
/// Issue #3267: command model for the `workflow.bypass` JSON operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowCommand {
    /// `workflow.bypass` — arm or clear the self session's owner-guard bypass.
    Bypass { mode: workflow::WorkflowBypassMode },
}

/// SPEC-1935 / Issue #2529: command model for `gwt-agent` pane inspection and lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneCommand {
    /// `pane.list`.
    List,
    /// Read-only health census, independent of GUI dispatch.
    Health { id: Option<String> },
    /// Assign the authenticated producing Session's own stable Agent name.
    Name { candidate: String },
    /// `pane.read`.
    Read { id: String, lines: usize },
    /// `pane.close` / `pane.stop`.
    Close { id: String },
    /// Preview or recover automatic restores in an explicit start-time interval.
    Recover {
        started_after: String,
        started_before: String,
        apply: bool,
    },
    /// `pane.send` (SPEC-3050: self-only injection
    /// into the calling agent's own pane).
    Send { id: Option<String>, text: String },
    /// `pm.message.send` (SPEC-3431 FR-111 / T-206): PM-privileged delivery
    /// into another agent pane of the same project. The authenticated server
    /// principal is the sole caller authority; `project_root` only selects an
    /// explicit project view with the same semantics as `pm.status`.
    PmSend {
        project_root: Option<String>,
        id: String,
        text: String,
        operation_id: Option<String>,
    },
}
/// Sub-action for `plan.*` / `build.*` (SPEC-1935 FR-014q/r).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillStateAction {
    Start { spec: u64 },
    Phase { spec: u64, label: String },
    Complete { spec: u64, pr: Option<u64> },
    Abort { spec: u64, reason: Option<String> },
}

/// Errors surfaced by argv parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliParseError {
    Usage,
    InvalidJson(String),
    /// Fixed diagnostic: safe to display even when caller input must be redacted.
    InvalidVerificationMode,
    /// Params diagnostic built only from operation and schema-owned field
    /// names, so it is safe to display under the redacting safe intake.
    InvalidParams(String),
    InvalidNumber(String),
    MissingFlag(&'static str),
    InvalidValue {
        flag: &'static str,
        reason: &'static str,
    },
    UnknownSubcommand(String),
}

impl std::fmt::Display for CliParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CliParseError::InvalidJson(message) => write!(f, "invalid JSON envelope: {message}"),
            CliParseError::InvalidParams(message) => write!(f, "{message}"),
            CliParseError::InvalidVerificationMode => {
                write!(f, "verify.plan mode must be full or pre-pr")
            }
            CliParseError::Usage => write!(
                f,
                "usage: gwtd < stdin JSON envelope; e.g. {{\"schema_version\":1,\"operation\":\"workspace.update\",\"params\":{{\"status\":\"active\",\"summary\":\"<summary>\"}}}}. Managed hook transport remains gwtd hook event <Event>."
            ),
            CliParseError::InvalidNumber(s) => write!(f, "invalid issue number: {s}"),
            CliParseError::MissingFlag(flag) => write!(f, "missing required flag: {flag}"),
            CliParseError::InvalidValue { flag, reason } => {
                write!(f, "invalid value for {flag}: {reason}")
            }
            // Issue #4449 AC-4: a mistyped operation answers with the names it
            // could have meant. The bare wording stays the first line, so log
            // greps still match; the candidates follow it. `workspace.prune`
            // is a real refusal message's recommendation that does not exist,
            // and three agents lost over an hour to it before anyone found
            // `workspace.projection_prune` by reading the dispatch source.
            CliParseError::UnknownSubcommand(s) => {
                write!(f, "{}", operation_catalog::unknown_subcommand_message(s))
            }
        }
    }
}

impl std::error::Error for CliParseError {}

/// Determine whether the given argv (starting at the program name) should be
/// handled as a CLI invocation. Returns `true` when argv[1..] begins with
/// a supported top-level CLI verb such as `issue`, `pr`, `actions`, `board`,
/// `hook`, `discuss`, `plan`, `build`, `pane`, `update`, or `__internal`. The GUI
/// launcher keeps its legacy behaviour (positional repo path) for any other
/// shape.
pub fn should_dispatch_cli(args: &[String]) -> bool {
    args.get(1)
        .map(|s| {
            matches!(
                s.as_str(),
                "issue"
                    | "pr"
                    | "actions"
                    | "board"
                    | "hook"
                    | "update"
                    | "__internal"
                    | "index"
                    | "diagnostics"
                    | "memory"
                    | "lessons"
                    | "discuss"
                    | "discussion"
                    | "plan"
                    | "build"
                    | "register"
                    | "daemon"
                    | "workspace"
                    | "pane"
                    | "open"
                    | "search"
            )
        })
        .unwrap_or(false)
}

/// Parse an argv slice into a [`CliCommand`]. The slice should start from
/// the first post-subcommand argument — i.e. if the caller received
/// `["gwt", "issue", "spec", "2001"]`, they pass `["spec", "2001"]`.
pub fn parse_issue_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    issue::parse(args).map(CliCommand::Issue)
}

/// Parse a legacy `pr ...` argv slice into a [`CliCommand`].
pub fn parse_pr_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    pr::parse(args).map(CliCommand::Pr)
}

/// Parse a legacy `actions ...` argv slice into a [`CliCommand`].
pub fn parse_actions_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    actions::parse(args).map(CliCommand::Actions)
}

/// Parse a legacy `board ...` argv slice into a [`CliCommand`].
pub fn parse_board_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    board::parse(args).map(CliCommand::Board)
}

/// Parse a legacy `index ...` argv slice into a [`CliCommand`].
pub fn parse_index_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    index::parse(args).map(CliCommand::Index)
}

/// Parse a legacy `diagnostics ...` argv slice into a [`CliCommand`].
pub fn parse_diagnostics_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    diagnostics::parse(args).map(CliCommand::Diagnostics)
}

/// Parse a legacy `memory ...` / `lessons ...` argv slice into a [`CliCommand`].
pub fn parse_memory_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    memory::parse(args).map(CliCommand::Memory)
}

/// Parse a legacy `discussion ...` argv slice into a [`CliCommand`].
pub fn parse_discussion_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    discussion::parse(args).map(CliCommand::Discussion)
}

/// Parse a legacy `daemon ...` argv slice into a [`CliCommand`] (SPEC-2077).
pub fn parse_daemon_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    daemon::parse(args).map(CliCommand::Daemon)
}

/// Parse a legacy `workspace ...` argv slice into a [`CliCommand`].
pub fn parse_workspace_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    workspace::parse(args).map(CliCommand::Workspace)
}

/// Parse a legacy `pane ...` argv slice into a [`CliCommand`].
pub fn parse_pane_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    pane::parse(args).map(CliCommand::Pane)
}

fn expect_flag(arg: Option<&String>, expected: &'static str) -> Result<(), CliParseError> {
    match arg.map(String::as_str) {
        Some(flag) if flag == expected => Ok(()),
        Some(flag) => Err(CliParseError::UnknownSubcommand(flag.to_string())),
        None => Err(CliParseError::MissingFlag(expected)),
    }
}

fn parse_required_number(arg: Option<&String>) -> Result<u64, CliParseError> {
    let value = arg.ok_or(CliParseError::Usage)?;
    value
        .parse()
        .map_err(|_| CliParseError::InvalidNumber(value.clone()))
}

fn ensure_no_remaining_args<'a>(
    mut args: impl Iterator<Item = &'a String>,
) -> Result<(), CliParseError> {
    if args.next().is_some() {
        return Err(CliParseError::Usage);
    }
    Ok(())
}

/// Parse the tail of a managed hook argv slice into a
/// [`CliCommand::Hook`] holding [`HookCommand::Run`].
///
/// SPEC #1942 (CORE-CLI): managed hook argv transport is the single entry
/// point for every in-binary hook handler. The known hook names are:
///
/// - `runtime-state <event>`
/// - `block-bash-policy`
/// - `forward <target>`
///
/// Unknown names still parse (we don't maintain an allowlist here) so that
/// newly added hooks don't need parser changes. Validation happens in
/// [`crate::cli::hook::run_hook`].
pub fn parse_hook_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    let (head, rest) = args.split_first().ok_or(CliParseError::Usage)?;
    Ok(CliCommand::Hook(HookCommand::Run {
        name: head.clone(),
        rest: rest.to_vec(),
    }))
}

/// Parse legacy discuss argv (SPEC-1935 FR-014p).
pub fn parse_discuss_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    discuss::parse(args).map(CliCommand::Discuss)
}

/// Parse legacy plan argv (SPEC-1935 FR-014q).
pub fn parse_plan_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    parse_skill_state_args(args).map(CliCommand::Plan)
}

/// Parse legacy build argv (SPEC-1935 FR-014r).
pub fn parse_build_args(args: &[String]) -> Result<CliCommand, CliParseError> {
    parse_skill_state_args(args).map(CliCommand::Build)
}

pub(crate) fn parse_skill_state_args(args: &[String]) -> Result<SkillStateAction, CliParseError> {
    let (head, rest) = args.split_first().ok_or(CliParseError::Usage)?;
    match head.as_str() {
        "start" => {
            let spec = parse_named_u64(rest, "--spec")?;
            Ok(SkillStateAction::Start { spec })
        }
        "phase" => {
            let spec = parse_named_u64(rest, "--spec")?;
            let label = parse_named_string(rest, "--label")?;
            Ok(SkillStateAction::Phase { spec, label })
        }
        "complete" => {
            let spec = parse_named_u64(rest, "--spec")?;
            Ok(SkillStateAction::Complete { spec, pr: None })
        }
        "abort" => {
            let spec = parse_named_u64(rest, "--spec")?;
            let reason = parse_optional_named_string(rest, "--reason");
            Ok(SkillStateAction::Abort { spec, reason })
        }
        other => Err(CliParseError::UnknownSubcommand(other.to_string())),
    }
}

fn parse_named_string(args: &[String], flag: &'static str) -> Result<String, CliParseError> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            let value = args.get(i + 1).ok_or(CliParseError::MissingFlag(flag))?;
            return Ok(value.clone());
        }
        i += 1;
    }
    Err(CliParseError::MissingFlag(flag))
}

fn parse_optional_named_string(args: &[String], flag: &'static str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            return args.get(i + 1).cloned();
        }
        i += 1;
    }
    None
}

fn parse_named_u64(args: &[String], flag: &'static str) -> Result<u64, CliParseError> {
    let raw = parse_named_string(args, flag)?;
    raw.parse().map_err(|_| CliParseError::InvalidNumber(raw))
}

/// Dispatch a parsed [`CliCommand`] against the given [`CliEnv`].
///
/// SPEC-1942 family-nested form: each parent variant carries the family enum
/// and we delegate to the matching family module's `run`.
///
/// We collect output into a String buffer first so the family run's borrow of
/// `env.client()` does not conflict with the mutable borrow required by
/// `env.stdout()` at write time.
pub(crate) fn run_collect<E: CliEnv>(
    env: &mut E,
    cmd: CliCommand,
) -> Result<(i32, String), SpecOpsError> {
    let mut out = String::new();
    let code = match cmd {
        CliCommand::Feedback(inner) => feedback::run(env, inner, &mut out)?,
        CliCommand::Issue(inner) => issue::run(env, inner, &mut out)?,
        CliCommand::Pr(inner) => pr::run(env, inner, &mut out)?,
        CliCommand::Actions(inner) => actions::run(env, inner, &mut out)?,
        CliCommand::AgentRegistry(command) => {
            let status = match command {
                AgentRegistryCommand::Status { source_key } => {
                    crate::agent_registry::status(source_key.as_deref())
                }
                AgentRegistryCommand::Reconcile(request) => {
                    crate::agent_registry::reconcile(&request)
                }
                AgentRegistryCommand::RestoreSchema3 => crate::agent_registry::restore_schema3(),
                AgentRegistryCommand::RestoreSchema4 => crate::agent_registry::restore_schema4(),
                AgentRegistryCommand::RestoreSchema5 => crate::agent_registry::restore_schema5(),
                AgentRegistryCommand::RestoreClosedHistory => {
                    crate::agent_registry::restore_closed_histories()
                }
            }
            .map_err(io_as_api_error)?;
            out.push_str(&serde_json::to_string_pretty(&status).map_err(serde_as_api_error)?);
            out.push('\n');
            0
        }
        CliCommand::Board(inner) => board::run(env, inner, &mut out)?,
        CliCommand::Branch(inner) => branch::run(env, inner, &mut out)?,
        CliCommand::Worktree(inner) => worktree_gc::run(env, inner, &mut out)?,
        CliCommand::Index(inner) => index::run(env, inner, &mut out)?,
        CliCommand::Intake(inner) => intake_outcome::run(env, inner, &mut out)?,
        CliCommand::Memory(inner) => memory::run(env, inner, &mut out)?,
        CliCommand::Decision(inner) => decision::run(env, inner, &mut out)?,
        CliCommand::Concern(inner) => concern::run(env, *inner, &mut out)?,
        CliCommand::Discuss(action) => discuss::run(env, action, &mut out)?,
        CliCommand::Discussion(inner) => discussion::run(env, inner, &mut out)?,
        CliCommand::Execution(inner) => execution_state::run(env, inner, &mut out)?,
        CliCommand::Verify(inner) => verification_record::run(env, inner, &mut out)?,
        CliCommand::VerifyLease(inner) => verification_lease::run(env, inner, &mut out)?,
        CliCommand::GithubBudget(inner) => github_budget::run(env, inner, &mut out)?,
        CliCommand::Release(inner) => release::run(env, inner, &mut out)?,
        CliCommand::Plan(action) => plan::run(env, action, &mut out)?,
        CliCommand::Build(action) => build::run(env, action, &mut out)?,
        CliCommand::Register(action) => register::run(env, action, &mut out)?,
        CliCommand::Hook(HookCommand::Run { name, rest }) => {
            let mut hook_stdout = Vec::new();
            let code = {
                let mut capture = env::StdoutCaptureEnv {
                    inner: env,
                    stdout: &mut hook_stdout,
                };
                hook::collect_daemon_hook(&mut capture, &name, &rest)?
            };
            out.push_str(&String::from_utf8_lossy(&hook_stdout));
            return Ok((code, out));
        }
        CliCommand::Hook(HookCommand::InternalDaemon { name, rest }) => {
            let mut hook_stdout = Vec::new();
            let code = {
                let mut capture = env::StdoutCaptureEnv {
                    inner: env,
                    stdout: &mut hook_stdout,
                };
                hook::collect_daemon_hook(&mut capture, &name, &rest)?
            };
            out.push_str(&String::from_utf8_lossy(&hook_stdout));
            return Ok((code, out));
        }
        CliCommand::Hook(HookCommand::Health {
            runtime_state_path,
            profile_path,
            expected_hook_bin,
        }) => {
            let mut input = hook::health::ManagedHookHealthInput::new(env.repo_path());
            if let Some(path) = runtime_state_path {
                input = input.with_runtime_state_path(path);
            }
            if let Some(path) = profile_path {
                input = input.with_profile_path(path);
            }
            if let Some(bin) = expected_hook_bin {
                input = input.with_expected_hook_bin(bin);
            }
            let health = hook::health::read_managed_hook_health(&input);
            out.push_str(&serde_json::to_string_pretty(&health).map_err(serde_as_api_error)?);
            out.push('\n');
            0
        }
        CliCommand::Hook(HookCommand::Doctor {
            purpose,
            runtime_state_path,
            profile_path,
            expected_hook_bin,
            repair,
        }) => {
            let worktree = if purpose == Some(hook::health::HookDoctorPurpose::ManagedBrowser) {
                gwt_core::paths::resolve_current_worktree_root(env.repo_path())
            } else {
                env.repo_path().to_path_buf()
            };
            let mut input = hook::health::ManagedHookHealthInput::new(&worktree);
            if let Some(path) = runtime_state_path {
                input = input.with_runtime_state_path(path);
            }
            if let Some(path) = profile_path {
                input = input.with_profile_path(path);
            }
            if let Some(bin) = expected_hook_bin {
                input = input.with_expected_hook_bin(bin);
            }
            let payload =
                hook::health::read_hook_doctor(&input, repair, purpose).map_err(io_as_api_error)?;
            out.push_str(&serde_json::to_string_pretty(&payload).map_err(serde_as_api_error)?);
            out.push('\n');
            0
        }
        CliCommand::Diagnostics(inner) => diagnostics::run(env, inner, &mut out)?,
        CliCommand::PmAuthorization(inner) => pm_authorization::run(env, inner, &mut out)?,
        CliCommand::HostOperation(inner) => host_operation::run(env, inner, &mut out)?,
        CliCommand::Mobile(inner) => mobile::run(inner, &mut out)?,
        CliCommand::Update(UpdateCommand::SettingsStatus { project_root }) => {
            update::run_settings_status(env, project_root.as_deref(), &mut out)?
        }
        CliCommand::Update(UpdateCommand::CheckOnly) => {
            std::process::exit(update::run(update::UpdateRunMode::CheckOnly));
        }
        CliCommand::Update(UpdateCommand::Apply) => {
            std::process::exit(update::run(update::UpdateRunMode::Apply));
        }
        CliCommand::Update(UpdateCommand::InternalApply { rest }) => {
            std::process::exit(update::run_internal_apply_update(&rest));
        }
        CliCommand::Update(UpdateCommand::InternalRunInstaller { rest }) => {
            std::process::exit(update::run_internal_run_installer(&rest));
        }
        CliCommand::Daemon(inner) => daemon::run(env, inner, &mut out)?,
        CliCommand::Workspace(inner) => workspace::run(env, inner, &mut out)?,
        CliCommand::Workflow(inner) => workflow::run(env, inner, &mut out)?,
        CliCommand::Pane(inner) => pane::run(env, inner, &mut out)?,
        CliCommand::Fleet(inner) => fleet_disposition::run(env, inner, &mut out)?,
        CliCommand::ProviderReset(inner) => provider_reset::run(env, inner, &mut out)?,
        CliCommand::Perf(inner) => perf::run(env, inner, &mut out)?,
        CliCommand::Pm(inner) => pm::run(env, inner, &mut out)?,
        CliCommand::Open(args) => open::run(env, args, &mut out)?,
        CliCommand::ProjectControl(command) => open::run_control(env, command, &mut out)?,
        CliCommand::Search(inner) => search::run(env, inner, &mut out)?,
    };
    Ok((code, out))
}

pub fn run<E: CliEnv>(env: &mut E, cmd: CliCommand) -> Result<i32, SpecOpsError> {
    let cmd = match cmd {
        CliCommand::Hook(
            HookCommand::Run { name, rest } | HookCommand::InternalDaemon { name, rest },
        ) => {
            // Completion means delivery to the actual protocol sink, not to
            // run_collect's intermediate buffer.
            return hook::run_daemon_hook(env, &name, &rest);
        }
        other => other,
    };
    let (code, out) = run_collect(env, cmd)?;
    env.stdout()
        .write_all(out.as_bytes())
        .map_err(io_as_api_error)?;
    Ok(code)
}

/// An `io::Error` from code that may have been talking to GitHub. A kind only
/// this machine produces stays local; the rest is a network failure. Code that
/// never leaves the machine uses [`SpecOpsError::LocalIo`] directly.
fn io_as_api_error(err: io::Error) -> SpecOpsError {
    use io::ErrorKind;
    match err.kind() {
        ErrorKind::NotFound
        | ErrorKind::AlreadyExists
        | ErrorKind::PermissionDenied
        | ErrorKind::InvalidInput
        | ErrorKind::InvalidData
        | ErrorKind::WouldBlock => SpecOpsError::LocalIo(err),
        _ => SpecOpsError::from(ApiError::Network(err.to_string())),
    }
}

fn serde_as_api_error(err: serde_json::Error) -> SpecOpsError {
    SpecOpsError::Operation(err.to_string())
}

#[cfg(test)]
pub(crate) fn fake_gh_test_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

#[cfg(test)]
mod family_split_tests;

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use gwt_github::{IssueNumber, IssueSnapshot, IssueState};

    use super::*;

    #[test]
    fn render_helpers_include_issue_pr_and_review_details() {
        let mut out = String::new();
        let issue = crate::cli::test_support::sample_issue_snapshot();
        let pr = crate::cli::test_support::sample_pr_status();

        crate::cli::issue::render_issue(&mut out, &issue);
        crate::cli::issue::render_issue_comments(&mut out, &issue);
        crate::cli::issue::render_linked_prs(
            &mut out,
            &[LinkedPrSummary {
                number: 128,
                title: "Enforce coverage".to_string(),
                state: "OPEN".to_string(),
                url: pr.url.clone(),
                will_close_target: true,
                merged_at: None,
            }],
        );
        crate::cli::pr::render_pr(&mut out, &pr);
        crate::cli::pr::render_pr_checks(
            &mut out,
            &PrChecksSummary {
                summary: "All checks passed".to_string(),
                ci_status: "SUCCESS".to_string(),
                merge_status: "MERGEABLE".to_string(),
                review_status: "APPROVED".to_string(),
                check_counts: None,
                required_pending_count: None,
                checks: vec![PrCheckItem {
                    name: "CI".to_string(),
                    state: "COMPLETED".to_string(),
                    conclusion: "SUCCESS".to_string(),
                    url: "https://github.com/akiojin/gwt/actions/runs/1".to_string(),
                    started_at: "2026-04-20T00:00:00Z".to_string(),
                    completed_at: "2026-04-20T00:01:00Z".to_string(),
                    workflow: "coverage".to_string(),
                    is_required: None,
                }],
            },
        );
        crate::cli::pr::render_pr_reviews(
            &mut out,
            &[PrReview {
                id: "review-1".to_string(),
                state: "APPROVED".to_string(),
                author: "reviewer".to_string(),
                submitted_at: "2026-04-20T02:00:00Z".to_string(),
                body: "Looks good.".to_string(),
            }],
        );
        crate::cli::pr::render_pr_review_threads(
            &mut out,
            &[PrReviewThread {
                comments: vec![PrReviewThreadComment {
                    id: "comment-1".to_string(),
                    body: "Please add a push gate.".to_string(),
                    created_at: "2026-04-20T03:00:00Z".to_string(),
                    updated_at: "2026-04-20T03:00:00Z".to_string(),
                    author: "reviewer".to_string(),
                }],
                ..crate::cli::test_support::sample_thread()
            }],
        );

        assert!(out.contains("#42 [OPEN] Coverage gate"));
        assert!(out.contains("labels: design, coverage"));
        assert!(out.contains("=== comment:7 (2026-04-20T01:00:00Z) ==="));
        assert!(out.contains("#128 [OPEN] Enforce coverage"));
        assert!(out.contains("ci: SUCCESS"));
        assert!(out.contains("merge_state: CLEAN"));
        assert!(out.contains("workflow: coverage"));
        assert!(out.contains("=== review:review-1 [APPROVED] by reviewer"));
        assert!(out.contains(
            "=== thread:thread-1 resolved=false outdated=false path=src/lib.rs line=12 ==="
        ));
    }

    #[test]
    fn cache_and_parse_helpers_cover_fallback_paths() {
        let temp = tempdir().expect("tempdir");
        let number = IssueNumber(77);
        let linked_prs = vec![LinkedPrSummary {
            number: 9,
            title: "Hook coverage".to_string(),
            state: "MERGED".to_string(),
            url: "https://github.com/akiojin/gwt/pull/9".to_string(),
            will_close_target: true,
            merged_at: None,
        }];

        assert!(
            crate::cli::issue::read_linked_prs_cache(temp.path(), number)
                .unwrap()
                .is_none()
        );
        crate::cli::issue::write_linked_prs_cache(temp.path(), number, &linked_prs).unwrap();
        assert_eq!(
            crate::cli::issue::read_linked_prs_cache(temp.path(), number).unwrap(),
            Some(linked_prs)
        );

        assert_eq!(
            crate::cli::pr::extract_pr_url(
                "note\n https://github.com/akiojin/gwt/pull/55 \nignored"
            ),
            Some("https://github.com/akiojin/gwt/pull/55".to_string())
        );
        assert_eq!(
            crate::cli::pr::parse_pr_number_from_url("https://github.com/akiojin/gwt/pull/55/"),
            Some(55)
        );
        assert_eq!(
            crate::cli::pr::parse_available_fields("error\nAvailable fields:\n  number\n  title\n"),
            vec!["number".to_string(), "title".to_string()]
        );

        let checks = crate::cli::pr::parse_pr_checks_items_json(
            r#"[{"name":"coverage","status":"IN_PROGRESS","bucket":"pending","link":"https://example.com/check"}]"#,
        )
        .unwrap();
        assert_eq!(checks[0].state, "IN_PROGRESS");
        assert_eq!(checks[0].conclusion, "pending");
        assert_eq!(checks[0].url, "https://example.com/check");
    }

    #[test]
    fn parse_and_guard_helpers_cover_additional_error_paths() {
        assert!(should_dispatch_cli(&[
            "gwt".to_string(),
            "issue".to_string()
        ]));
        assert!(!should_dispatch_cli(&[
            "gwt".to_string(),
            "help".to_string()
        ]));

        let check = "--check".to_string();
        assert!(expect_flag(Some(&check), "--check").is_ok());
        assert!(expect_flag(Some(&check), "--refresh").is_err());

        let number = "42".to_string();
        let bad_number = "abc".to_string();
        assert_eq!(parse_required_number(Some(&number)).unwrap(), 42);
        assert!(parse_required_number(Some(&bad_number)).is_err());
        assert!(ensure_no_remaining_args([].iter()).is_ok());
        assert!(ensure_no_remaining_args([check].iter()).is_err());

        assert!(matches!(parse_hook_args(&[]), Err(CliParseError::Usage)));
        assert_eq!(
            crate::cli::issue::issue_state_label(IssueState::Closed),
            "CLOSED"
        );
        assert!(io_as_api_error(io::Error::other("boom"))
            .to_string()
            .contains("boom"));
        // A failure of this machine alone is not reported as the network's.
        let local = io_as_api_error(io::Error::new(io::ErrorKind::NotFound, "no such file"));
        assert!(matches!(local, SpecOpsError::LocalIo(_)));
        assert_eq!(local.to_string(), "no such file");
        assert!(crate::cli::pr::edit_or_create_repo_guard("", "repo").is_err());
        assert!(crate::cli::pr::edit_or_create_repo_guard("akiojin", "gwt").is_ok());
    }

    #[test]
    fn render_helpers_cover_empty_states_and_url_parsing_fallbacks() {
        let issue = IssueSnapshot {
            comments: Vec::new(),
            ..crate::cli::test_support::sample_issue_snapshot()
        };
        let mut out = String::new();

        crate::cli::issue::render_issue_comments(&mut out, &issue);
        crate::cli::issue::render_linked_prs(&mut out, &[]);
        crate::cli::pr::render_pr_checks(
            &mut out,
            &PrChecksSummary {
                summary: "pending".to_string(),
                ci_status: "PENDING".to_string(),
                merge_status: "UNKNOWN".to_string(),
                review_status: "PENDING".to_string(),
                check_counts: None,
                required_pending_count: None,
                checks: Vec::new(),
            },
        );
        crate::cli::pr::render_pr_reviews(&mut out, &[]);
        crate::cli::pr::render_pr_review_threads(&mut out, &[]);

        assert!(out.contains("no comments"));
        assert!(out.contains("no linked pull requests"));
        assert!(out.contains("no checks"));
        assert!(out.contains("no reviews"));
        assert!(out.contains("no review threads"));
        assert_eq!(crate::cli::pr::extract_pr_url("no pull request here"), None);
        assert_eq!(
            crate::cli::pr::parse_pr_number_from_url(
                "https://github.com/akiojin/gwt/pull/not-a-number"
            ),
            None
        );
        assert!(crate::cli::pr::parse_available_fields("plain error").is_empty());
        assert_eq!(
            crate::cli::pr::parse_available_fields(
                "oops\nAvailable fields:\n  number\n\n  title\n"
            ),
            vec!["number".to_string(), "title".to_string()]
        );
    }
}
