//! Shared types for the `gwtd hook ...` CLI surface (SPEC #1942).
//!
//! This module defines the canonical vocabulary for hook dispatch:
//!
//! - [`HookKind`] — the enumerated hook name set.
//! - [`HookEvent`] — the stdin JSON payload fields hook policy evaluators use.
//! - [`HookOutput`] — the stdout JSON envelope hooks write when they need
//!   to deny a tool call, inject context, or show a system message.
//! - [`HookError`] — the error enum every hook handler returns.
//!
//! Individual hook handlers (runtime-state, block-*, forward) will live in
//! sibling files and consume these types.

// Issue #8141: `print!`-family macros panic when the agent window has already
// closed the stream. Use `diagnostics::stderr_line` for diagnostics.
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]

pub mod action_obligation_stop_check;
pub mod antigravity_event;
pub mod autonomous_question_guard;
pub mod block_bash_policy;
pub mod block_cd_command;
pub mod block_file_ops;
pub mod block_git_branch_ops;
pub mod block_git_dir_override;
mod block_git_push;
pub mod board_reminder;
pub(crate) mod branch_freshness;
mod commit_area_guard;
mod context;
pub mod coordination_event;
pub mod design_source_guard;
pub mod diagnostics;
mod direct_bans;
pub mod effect_classifier;
pub mod envelope;
pub mod event_dispatcher;
mod executed_commands;
pub mod execution_control_stop_check;
pub mod external_skill_conflicts;
pub mod forward;
pub mod health;
mod hook_origin;
mod identity;
pub mod known_workarounds;
mod overall_pm;
mod pm_answer_due;
mod pm_at_hand;
pub mod pm_loop_stop_check;
pub mod pm_question_guard;
pub(crate) mod pm_reporting;
mod pm_request_intake;
pub mod pm_source_guard;
pub mod pm_spec_survey;
pub(in crate::cli) mod pm_told;
mod powershell_envelope;
pub mod provider_event;
pub mod runtime_state;
pub mod segments;
pub mod skill_build_spec_stop_check;
pub mod skill_discussion_stop_check;
pub mod skill_plan_spec_stop_check;
pub mod skill_register_spec_stop_check;
pub(crate) mod spec_decision_guard;
pub mod state_file_stop_check;
mod user_rules;
pub mod work_event_settlement_stop_check;
pub mod workflow_policy;
mod workspace_identity;
pub(crate) use workspace_identity::register_session_in_projection;
pub mod worktree;

use std::io::{self, Read};

use serde::Deserialize;

pub use envelope::{HookOutput, IntentBoundaryEvent};
pub(crate) use identity::{
    resolve_hook_agent_session_id, GwtSessionId, HookAgentSessionId, HookSessionId, RawHookEvent,
};

/// SPEC-3431 FR-064: whether this hook is running for the resident PM.
///
/// The PM receives a byte-identical managed asset set to every other agent,
/// including the hooks — but it is not an implementation agent. It never
/// touches production code, never opens PRs, owns no Work item, and its window
/// title is fixed. Reminders and gates written for implementation sessions
/// either demand impossible settlements or bury the PM's actual contract under
/// instructions that outrank it.
///
/// Keyed on the worktree path rather than an environment variable, for the
/// same reason `worktree_form::is_ephemeral_intake_worktree` is: the decision
/// must be deterministic per worktree so an ambient value from another session
/// can never redirect policy.
pub(crate) fn is_resident_pm_worktree(worktree: &std::path::Path) -> bool {
    // Hooks may supply a nested cwd. Find the PM root without repeatedly
    // spawning git on the warm prompt path, and retain the full canonical
    // registry check so an ordinary branch named pm/worktree cannot match.
    worktree.ancestors().any(|ancestor| {
        if ancestor.file_name() != Some(std::ffi::OsStr::new("worktree"))
            || ancestor.parent().and_then(std::path::Path::file_name)
                != Some(std::ffi::OsStr::new("pm"))
        {
            return false;
        }
        if crate::pm_registry::is_pm_worktree(ancestor) {
            return true;
        }
        let canonical = dunce::canonicalize(ancestor).unwrap_or_else(|_| ancestor.to_path_buf());
        crate::pm_registry::is_canonical_pm_worktree(&canonical)
    })
}

fn resident_pm_prefs(worktree: &std::path::Path) -> Option<std::path::PathBuf> {
    worktree.ancestors().find_map(|root| {
        if !crate::pm_registry::is_canonical_pm_worktree(root) {
            return None;
        }
        Some(root.parent()?.parent()?.join("project-state/agents.json"))
    })
}

/// PM prompt context belongs to the registered Session, even when another
/// Session invokes a hook from the canonical PM worktree.
pub(crate) fn is_resident_pm_session(worktree: &std::path::Path, session_id: Option<&str>) -> bool {
    session_id.is_some_and(|id| {
        resident_pm_prefs(worktree)
            .is_some_and(|path| crate::pm_registry::session_is_registered_pm(&path, id))
    })
}

/// Every hook name exposed via `gwtd hook <name>`.
///
/// Adding a new variant requires updating [`HookKind::from_name`] and
/// the dispatch match in `cli::run_hook`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKind {
    Event,
    ProviderEvent,
    RuntimeState,
    CoordinationEvent,
    BoardReminder,
    BlockBashPolicy,
    WorkflowPolicy,
    Forward,
    RegisterCodexManagedHookTrust,
    RegisterCodexManagedProjectTrust,
    SkillDiscussionStopCheck,
    SkillPlanSpecStopCheck,
    SkillBuildSpecStopCheck,
    SkillRegisterSpecStopCheck,
}

impl HookKind {
    /// Parse a hook name exactly as it appears on the command line.
    ///
    /// Returns `None` for any unknown string; the caller is responsible
    /// for converting that into a [`HookError::UnknownHook`].
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "event" => Some(Self::Event),
            "provider-event" => Some(Self::ProviderEvent),
            "runtime-state" => Some(Self::RuntimeState),
            "coordination-event" => Some(Self::CoordinationEvent),
            "board-reminder" => Some(Self::BoardReminder),
            "block-bash-policy" => Some(Self::BlockBashPolicy),
            "workflow-policy" => Some(Self::WorkflowPolicy),
            "forward" => Some(Self::Forward),
            "register-codex-managed-hook-trust" => Some(Self::RegisterCodexManagedHookTrust),
            "register-codex-managed-project-trust" => Some(Self::RegisterCodexManagedProjectTrust),
            "skill-discussion-stop-check" => Some(Self::SkillDiscussionStopCheck),
            "skill-plan-spec-stop-check" => Some(Self::SkillPlanSpecStopCheck),
            "skill-build-spec-stop-check" => Some(Self::SkillBuildSpecStopCheck),
            "skill-register-spec-stop-check" => Some(Self::SkillRegisterSpecStopCheck),
            _ => None,
        }
    }
}

/// Hook event payload fields used by policy evaluators. Provider-owned
/// session identity is intentionally kept out of this permissive event shape;
/// managed hook paths must parse the raw payload and promote the raw
/// `session_id` into a required session id type before using it.
/// Parsed through `RawHookEvent` so a payload carrying both the snake_case
/// and camelCase spelling of a key is accepted (Issue #4768).
#[derive(Debug, Clone, Deserialize)]
#[serde(from = "RawHookEvent")]
pub struct HookEvent {
    pub tool_name: Option<String>,
    pub tool_input: Option<serde_json::Value>,
    pub transcript_path: Option<String>,
    pub cwd: Option<String>,
    /// Advisory provenance only; these fields never grant authority.
    pub active_skill: Option<String>,
    pub active_plugin: Option<String>,
}

impl HookEvent {
    pub fn read_from_str(input: &str) -> Result<Option<Self>, HookError> {
        if input.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_str(input)?))
    }

    /// Read a single JSON payload from stdin.
    ///
    /// - Empty stdin → `Ok(None)` (treated as a no-op by the caller).
    /// - Malformed JSON → `Err(HookError::Json)`.
    pub fn read_from_stdin() -> Result<Option<Self>, HookError> {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf)?;
        Self::read_from_str(&buf)
    }

    /// Shell text from Bash (`command`) or Codex exec_command (`cmd`).
    pub fn command(&self) -> Option<&str> {
        let input = self.tool_input.as_ref()?;
        input
            .get("command")
            .and_then(serde_json::Value::as_str)
            .or_else(|| input.get("cmd").and_then(serde_json::Value::as_str))
    }

    /// A shell tool can select a command directory independently of the hook
    /// cwd (`workdir` in Codex, Hermes Agent, OpenCode and OpenClaw).
    pub(super) fn command_workdir(&self) -> Option<std::path::PathBuf> {
        let workdir = self
            .tool_input
            .as_ref()
            .and_then(|input| input.get("workdir"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|workdir| !workdir.is_empty())?;
        Some(match self.cwd.as_deref() {
            Some(cwd) => std::path::Path::new(cwd).join(workdir),
            None => std::path::PathBuf::from(workdir),
        })
    }

    pub(super) fn command_cwd(&self, fallback: &std::path::Path) -> std::path::PathBuf {
        let cwd = self
            .cwd
            .as_deref()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| fallback.to_path_buf());
        match self.command_workdir() {
            Some(workdir) => cwd.join(workdir),
            None => cwd,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HookError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid hook event json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("coordination error: {0}")]
    Coordination(#[from] gwt_core::GwtError),
    #[error("unknown hook: {0}")]
    UnknownHook(String),
    #[error("missing environment variable: {0}")]
    MissingEnv(&'static str),
    #[error("invalid hook event: {0}")]
    InvalidEvent(String),
    /// A named dispatcher step failed (Issue #3541). Wraps the underlying
    /// error so diagnostics can attribute the failure to `event`/`handler`.
    #[error("hook handler {handler} failed: {source}")]
    HandlerFailure {
        event: String,
        handler: String,
        #[source]
        source: Box<HookError>,
    },
}

impl HookError {
    /// Whether the step gave up waiting for a lock that something else holds.
    pub(crate) fn is_lock_wait_expired(&self) -> bool {
        match self {
            Self::Io(error) => {
                error.kind() == std::io::ErrorKind::TimedOut
                    || gwt_core::operation_deadline::is_lock_contended(error)
            }
            Self::HandlerFailure { source, .. } => source.is_lock_wait_expired(),
            _ => false,
        }
    }

    pub fn handler_failure(self, event: &str, handler: &str) -> Self {
        match self {
            already @ Self::HandlerFailure { .. } => already,
            source => Self::HandlerFailure {
                event: event.to_string(),
                handler: handler.to_string(),
                source: Box::new(source),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// SPEC-1942 Phase 4: in-process hook dispatch + daemon-front-door bootstrap
// (moved here from cli.rs as part of family helper migration). All entry
// points stay reachable via super::hook::* from cli.rs and env.rs.
// ---------------------------------------------------------------------------

use gwt_github::SpecOpsError;

use crate::cli::CliEnv;

fn io_as_api_error(err: io::Error) -> SpecOpsError {
    SpecOpsError::LocalIo(err)
}

pub fn run_hook<E: CliEnv>(env: &mut E, name: &str, rest: &[String]) -> Result<i32, SpecOpsError> {
    run_daemon_hook(env, name, rest)
}

#[cfg(test)]
pub(crate) fn daemon_hook_argv(name: &str, rest: &[String]) -> Vec<String> {
    let mut argv = vec![
        "gwtd".to_string(),
        "__internal".to_string(),
        "daemon-hook".to_string(),
        name.to_string(),
    ];
    argv.extend(rest.iter().cloned());
    argv
}

#[cfg(test)]
pub(crate) fn write_internal_command_output<E: CliEnv>(
    env: &mut E,
    output: crate::cli::env::InternalCommandOutput,
) -> Result<i32, SpecOpsError> {
    env.stdout()
        .write_all(&output.stdout)
        .map_err(io_as_api_error)?;
    env.stdout().flush().map_err(io_as_api_error)?;
    env.stderr()
        .write_all(&output.stderr)
        .map_err(io_as_api_error)?;
    env.stderr().flush().map_err(io_as_api_error)?;
    Ok(output.status)
}

/// Prepare this process to act as the GUI front door for `project_root`.
///
/// The front door only converges managed hook assets. It deliberately leaves
/// the project's daemon endpoint slot alone (Issue #2338): the GUI serves no
/// IPC transport, so the `internal://gwt-front-door` sentinel it used to
/// persist here was unusable for every consumer that resolves the endpoint —
/// while overwriting a live `gwtd daemon start` endpoint, blocking a later
/// `gwtd daemon start`, and making `gwtd daemon status` report a daemon that
/// does not exist. Claiming, reusing and stale-cleaning that slot belongs to
/// the callers that actually speak the transport (`crates/gwt/src/cli/daemon`
/// and `crates/gwt/src/daemon_publisher.rs`), and filling it belongs to
/// [`crate::daemon_supervisor::DaemonSupervisor`], which is what actually
/// starts a daemon for this project (Issue #3633).
pub fn prepare_front_door_for_path(project_root: &std::path::Path) -> Result<(), String> {
    if !project_root.exists() {
        return Ok(());
    }

    refresh_managed_assets_for_hook_front_door(project_root)
}

pub(crate) fn refresh_managed_assets_for_hook_front_door(
    project_root: &std::path::Path,
) -> Result<(), String> {
    if gwt_git::Repository::discover(project_root).is_err() {
        return Ok(());
    }
    crate::managed_assets::refresh_existing_managed_gwt_assets_for_worktree(project_root)
        .map_err(|err| err.to_string())
}

/// A denial does not park an Issue. Report only the owning Session's observed
/// phase; missing identity or unreadable preferences cannot establish a park.
fn parked_owner_issue() -> Option<u64> {
    let session_id = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok()?;
    let session = gwt_agent::Session::load_and_migrate(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
    )
    .ok()?;
    let issue = session.linked_issue_number?;
    let prefs = crate::scheduler::load_scheduler_prefs(
        &crate::scheduler::scheduler_prefs_path_for_repo_path(&session.worktree_path),
    )
    .ok()?;
    prefs
        .autonomous_records
        .iter()
        .any(|record| {
            record.issue_number == issue
                && record.phase == crate::scheduler::AutonomousPhase::NeedsHuman
        })
        .then_some(issue)
}

fn serialize_completed_hook_output(
    output: &HookOutput,
    writer: &mut dyn std::io::Write,
) -> Result<gwt_agent::session::HookCompletionOutcome, HookError> {
    use gwt_agent::session::HookCompletionOutcome;
    output.serialize_to(writer)?;
    Ok(match output {
        HookOutput::PreToolUsePermission { .. } | HookOutput::StopBlock { .. } => {
            HookCompletionOutcome::Blocked
        }
        _ => HookCompletionOutcome::Normal,
    })
}

pub fn run_daemon_hook<E: CliEnv>(
    env: &mut E,
    name: &str,
    rest: &[String],
) -> Result<i32, SpecOpsError> {
    run_daemon_hook_inner(env, name, rest, true)
}

pub(crate) fn collect_daemon_hook<E: CliEnv>(
    env: &mut E,
    name: &str,
    rest: &[String],
) -> Result<i32, SpecOpsError> {
    run_daemon_hook_inner(env, name, rest, false)
}

fn run_daemon_hook_inner<E: CliEnv>(
    env: &mut E,
    name: &str,
    rest: &[String],
    publish_completion: bool,
) -> Result<i32, SpecOpsError> {
    use crate::cli::hook::{
        antigravity_event, block_bash_policy, event_dispatcher, known_workarounds, provider_event,
        runtime_state, skill_build_spec_stop_check, skill_discussion_stop_check,
        skill_plan_spec_stop_check, skill_register_spec_stop_check, workflow_policy, HookKind,
        HookOutput,
    };

    let Some(kind) = HookKind::from_name(name) else {
        let _ = writeln!(env.stderr(), "gwtd hook: unknown hook '{name}'");
        return Ok(2);
    };
    if matches!(
        kind,
        HookKind::Event | HookKind::ProviderEvent | HookKind::BoardReminder
    ) {
        if let Some(path) = resident_pm_prefs(env.repo_path()) {
            // An unconverted registration cannot be treated as an ordinary Session.
            crate::agent_registry::require_pm_storage_ready(&path).map_err(io_as_api_error)?;
        }
    }
    let stdin = env.read_stdin().map_err(io_as_api_error)?;

    fn emit_hook_output<E: CliEnv>(env: &mut E, output: &HookOutput) -> i32 {
        write_hook_output(env, output)
            .map(|(code, _)| code)
            .unwrap_or_else(|code| code)
    }
    /// Issue #3541: an event only counts as completed once its protocol
    /// output has been written, so stamp the runtime state on `Ok` only.
    fn emit_event_output<E: CliEnv>(
        env: &mut E,
        output: &HookOutput,
        completion: Option<runtime_state::HookCompletionContext>,
    ) -> i32 {
        match write_hook_output(env, output) {
            Ok((code, outcome)) => {
                if let Some(completion) = completion {
                    completion.record(outcome);
                }
                code
            }
            Err(code) => code,
        }
    }
    /// `Ok(exit_code)` when the envelope reached stdout, `Err(1)` otherwise.
    fn write_hook_output<E: CliEnv>(
        env: &mut E,
        output: &HookOutput,
    ) -> Result<(i32, gwt_agent::session::HookCompletionOutcome), i32> {
        // Issue #4542: denials are constructed in a dozen gates but serialized
        // only here, so the known-workaround advisory attaches once and every
        // present and future gate inherits it. It is fail-open by construction:
        // a missing index, an exhausted budget or an unwritable ledger returns
        // the gate's own text untouched, so this can never turn a denial into
        // an error or a stall.
        let repo_root = env.repo_path().to_path_buf();
        let output = &known_workarounds::augment_denial(&repo_root, output.clone());
        match serialize_completed_hook_output(output, env.stdout()) {
            Ok(outcome) => {
                if let HookOutput::PreToolUsePermission { deny_reason, .. } = output {
                    // Grok's gate-hook runner uses exit 2 for denial but reads
                    // the user-visible reason from stderr's first line rather
                    // than Claude's hookSpecificOutput JSON envelope.
                    let headline = deny_reason.lines().next().unwrap_or(deny_reason).trim();
                    // Grok truncates the first stderr line to 256 characters.
                    // Keep each gate's recovery in that bounded prefix; the
                    // full provider-neutral detail remains in stdout for
                    // adapters that consume the structured envelope.
                    // Name which kind of gate this is, so the agent never has
                    // to infer a park from a gate it can clear itself.
                    let grok_reason = match parked_owner_issue() {
                        Some(issue) => format!(
                            "{headline}. Issue #{issue} is parked in NeedsHuman: a human must decide before it continues."
                        ),
                        None => format!(
                            "{headline}. This denial does not park the Issue; clear the stated gate and keep working."
                        ),
                    };
                    let _ = writeln!(env.stderr(), "{grok_reason}");
                }
                Ok((output.exit_code(), outcome))
            }
            Err(err) => {
                let _ = writeln!(env.stderr(), "gwtd hook: failed to serialize output: {err}");
                Err(1)
            }
        }
    }
    /// Legacy per-kind hooks (runtime-state, forward, ...) keep the plain
    /// ledger row from Issue #3778; the event dispatcher uses
    /// `emit_event_error` below for handler-attributed diagnostics.
    fn emit_hook_error<E: CliEnv>(env: &mut E, name: &str, err: impl std::fmt::Display) -> i32 {
        let message = gwt_core::error_ledger::sanitize_error_message(&format!("{err}"));
        crate::error_report::report_error_and_publish(
            gwt_core::error_ledger::ErrorKind::HookFailure,
            format!("{name}: {message}"),
            gwt_core::error_ledger::ErrorTarget {
                session_id: gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok(),
                project_root: Some(env.repo_path().display().to_string()),
                ..gwt_core::error_ledger::ErrorTarget::default()
            },
        );
        let _ = writeln!(env.stderr(), "gwtd hook {name}: {message}");
        1
    }
    /// Issue #3541: persist the failure with event/handler context in the
    /// host error ledger and tell the user where it is and that no Board /
    /// Issue report has been sent for it.
    fn emit_event_error<E: CliEnv>(env: &mut E, name: &str, event: &str, err: &HookError) -> i32 {
        use gwt_core::error_ledger::{sanitize_error_message, ErrorKind, ErrorTarget};

        let (event, handler, detail) = match err {
            HookError::HandlerFailure {
                event,
                handler,
                source,
            } => (event.as_str(), handler.as_str(), source.to_string()),
            other => (event, "dispatch", other.to_string()),
        };
        let detail = sanitize_error_message(&detail);
        let linked_issue = runtime_state::linked_issue_from_env();
        let context = std::collections::BTreeMap::from([
            ("event".to_string(), event.to_string()),
            ("handler".to_string(), handler.to_string()),
            ("exit_status".to_string(), "1".to_string()),
            ("fail_open".to_string(), "false".to_string()),
        ]);
        let recorded = crate::error_report::report_error_and_publish_with_context(
            ErrorKind::HookFailure,
            format!("{event}/{handler}: {detail}"),
            ErrorTarget {
                issue: linked_issue,
                session_id: gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok(),
                project_root: Some(env.repo_path().display().to_string()),
                ..ErrorTarget::default()
            },
            context,
        );
        let diagnostic = match recorded {
            Some(record) => format!("errors.list id={}", record.id),
            None => {
                "errors.list (row not appended: recent duplicate or ledger unavailable)".to_string()
            }
        };
        let report_target = linked_issue
            .map(|number| format!("Board/Issue #{number}"))
            .unwrap_or_else(|| "Board/owning Issue".to_string());
        let _ = writeln!(
            env.stderr(),
            "gwtd hook {name}: {event}/{handler} failed: {detail} | diagnostic={diagnostic} report_status=not_sent report_target={report_target}"
        );
        1
    }

    match kind {
        HookKind::Event => {
            let Some(event) = rest.first() else {
                let _ = writeln!(env.stderr(), "gwtd hook event: missing <event> argument");
                return Ok(2);
            };
            let cwd = env.repo_path().to_path_buf();
            let current_session = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok();
            let (dispatch_result, completion) = event_dispatcher::dispatch_observed(
                event,
                &stdin,
                &cwd,
                current_session.as_deref(),
            );
            match dispatch_result {
                Ok(output) => Ok(emit_event_output(
                    env,
                    &output,
                    if publish_completion { completion } else { None },
                )),
                Err(err) => {
                    let code = emit_event_error(env, name, event, &err);
                    match (event == "PreToolUse")
                        .then(|| block_bash_policy::refusal_after_a_failed_check(&stdin))
                        .flatten()
                    {
                        Some(refusal) => Ok(emit_hook_output(env, &refusal)),
                        None => Ok(code),
                    }
                }
            }
        }
        HookKind::ProviderEvent => {
            let Some(provider) = rest.first() else {
                let _ = writeln!(
                    env.stderr(),
                    "gwtd hook provider-event: missing <provider> argument"
                );
                return Ok(2);
            };
            let Some(native_event) = rest.get(1) else {
                let _ = writeln!(
                    env.stderr(),
                    "gwtd hook provider-event: missing <native-event> argument"
                );
                return Ok(2);
            };
            let cwd = env.repo_path().to_path_buf();
            let current_session = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok();
            if provider == antigravity_event::PROVIDER {
                let (result, completion) = antigravity_event::dispatch_observed(
                    native_event,
                    &stdin,
                    &cwd,
                    current_session.as_deref(),
                );
                let output = match result {
                    Ok(output) => output,
                    Err(err) => {
                        let event = format!("{provider}:{native_event}");
                        let code = emit_event_error(env, name, &event, &err);
                        match antigravity_event::refusal_after_a_failed_check(native_event, &stdin)
                        {
                            Some(refusal) => refusal,
                            None => return Ok(code),
                        }
                    }
                };
                let output = known_workarounds::augment_denial(&cwd, output);
                return Ok(
                    match antigravity_event::write_answer(&output, env.stdout()) {
                        Ok(outcome) => {
                            if let Some(completion) = completion.filter(|_| publish_completion) {
                                completion.record(outcome);
                            }
                            0
                        }
                        Err(err) => {
                            let _ = writeln!(
                                env.stderr(),
                                "gwtd hook: failed to serialize output: {err}"
                            );
                            1
                        }
                    },
                );
            }
            let (dispatch_result, completion) = provider_event::dispatch_observed(
                provider,
                native_event,
                &stdin,
                &cwd,
                current_session.as_deref(),
            );
            match dispatch_result {
                Ok(output) => Ok(emit_event_output(
                    env,
                    &output,
                    if publish_completion { completion } else { None },
                )),
                Err(err) => {
                    let code =
                        emit_event_error(env, name, &format!("{provider}:{native_event}"), &err);
                    match provider_event::refusal_after_a_failed_check(
                        provider,
                        native_event,
                        &stdin,
                    ) {
                        Some(refusal) => Ok(emit_hook_output(env, &refusal)),
                        None => Ok(code),
                    }
                }
            }
        }
        HookKind::RuntimeState => {
            let Some(event) = rest.first() else {
                let _ = writeln!(
                    env.stderr(),
                    "gwtd hook runtime-state: missing <event> argument"
                );
                return Ok(2);
            };
            match crate::daemon_runtime::handle_runtime_state(event, &stdin) {
                Ok(()) => Ok(0),
                Err(err) => Ok(emit_hook_error(env, name, err)),
            }
        }
        HookKind::CoordinationEvent => {
            let Some(event) = rest.first() else {
                let _ = writeln!(
                    env.stderr(),
                    "gwtd hook coordination-event: missing <event> argument"
                );
                return Ok(2);
            };
            match crate::daemon_runtime::handle_coordination_event(event, &stdin) {
                Ok(()) => Ok(0),
                Err(err) => Ok(emit_hook_error(env, name, err)),
            }
        }
        HookKind::BoardReminder => {
            let Some(event) = rest.first() else {
                let _ = writeln!(
                    env.stderr(),
                    "gwtd hook board-reminder: missing <event> argument"
                );
                return Ok(2);
            };
            match crate::cli::hook::board_reminder::handle_with_input(event, &stdin) {
                Ok(output) => Ok(emit_hook_output(env, &output)),
                Err(err) => Ok(emit_hook_error(env, name, err)),
            }
        }
        HookKind::BlockBashPolicy => match block_bash_policy::handle_with_input(&stdin) {
            Ok(output) => Ok(emit_hook_output(env, &output)),
            Err(err) => Ok(emit_hook_error(env, name, err)),
        },
        HookKind::WorkflowPolicy => match workflow_policy::handle_with_input(&stdin) {
            Ok(output) => Ok(emit_hook_output(env, &output)),
            Err(err) => Ok(emit_hook_error(env, name, err)),
        },
        HookKind::Forward => match crate::daemon_runtime::handle_forward(&stdin) {
            Ok(()) => Ok(0),
            Err(err) => Ok(emit_hook_error(env, name, err)),
        },
        HookKind::RegisterCodexManagedHookTrust => {
            let project_root = option_value(rest, "--project-root")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| env.repo_path().to_path_buf());
            let Some(codex_config_path) = option_value(rest, "--codex-config")
                .map(std::path::PathBuf::from)
                .or_else(default_codex_config_path)
            else {
                let _ = writeln!(
                    env.stderr(),
                    "hook.register_codex_managed_hook_trust: missing --codex-config and home directory is unavailable"
                );
                return Ok(2);
            };
            let discovery_mode = match option_value(rest, "--codex-hook-discovery") {
                Some(value) => match gwt_skills::CodexHookDiscoveryMode::from_cli_value(value) {
                    Some(mode) => mode,
                    None => {
                        let _ = writeln!(
                            env.stderr(),
                            "hook.register_codex_managed_hook_trust: invalid --codex-hook-discovery '{}'",
                            value
                        );
                        return Ok(2);
                    }
                },
                // The operator supplied a project, not a provider version.
                // Verify both files just as launch does; otherwise a linked
                // worktree's local hooks can remain unregistered after success.
                None => gwt_skills::CodexHookDiscoveryMode::Both,
            };
            // #3967: compare against the binary managed hook generation embeds,
            // resolved the same way materialization resolves it. Guessing here
            // is what left every hook untrusted for a gwt started from a
            // development build.
            let expected_hook_bin = match crate::managed_assets::managed_hook_bin() {
                Ok(hook_bin) => hook_bin,
                Err(err) => return Ok(emit_hook_error(env, name, err)),
            };
            match gwt_skills::register_codex_managed_hook_trust_for_mode_with_expected_bin(
                &project_root,
                &codex_config_path,
                discovery_mode,
                Some(expected_hook_bin.as_str()),
            ) {
                Ok(report) => {
                    let _ = writeln!(
                        env.stdout(),
                        "trusted {} gwt-managed Codex hooks",
                        report.trusted_entries.len()
                    );
                    // #3967 AC-4: a silent success here is how an operator was
                    // told the pre-registration had worked while Codex was
                    // still going to stop the launch. Report the hooks gwt
                    // could not vouch for, and fail — this is the front door an
                    // operator runs to check a real machine.
                    match report.hooks_need_review_reason() {
                        Some(reason) => {
                            let _ = writeln!(env.stdout(), "{reason}");
                            Ok(1)
                        }
                        None => Ok(0),
                    }
                }
                Err(err) => Ok(emit_hook_error(env, name, err)),
            }
        }
        HookKind::RegisterCodexManagedProjectTrust => {
            let project_root = option_value(rest, "--project-root")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| env.repo_path().to_path_buf());
            let explicit_config =
                option_value(rest, "--codex-config").map(std::path::PathBuf::from);
            let docker_local = option_value(rest, "--runtime-target") == Some("docker");
            let codex_config_path = if docker_local {
                if explicit_config.is_some() {
                    return Err(io_as_api_error(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "Docker-local project trust derives its config from the effective environment; --codex-config is not accepted",
                    )));
                }
                default_codex_config_path()
            } else {
                let stable_config =
                    crate::managed_assets::process_stable_codex_config_path_for_worktree_with(
                        &project_root,
                        gwt_core::env::var_os("CODEX_HOME").as_deref(),
                        gwt_core::paths::home_dir().as_deref(),
                    );
                if let Some(explicit_config) = explicit_config {
                    if !explicit_config.is_absolute() {
                        return Err(io_as_api_error(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "project trust is limited to the process-stable/default Host Codex config",
                        )));
                    }
                    let Some(stable_config) = stable_config else {
                        return Err(io_as_api_error(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "project trust is limited to the process-stable/default Host Codex config",
                        )));
                    };
                    if !crate::managed_assets::codex_config_paths_equivalent(
                        &explicit_config,
                        &stable_config,
                    ) {
                        return Err(io_as_api_error(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "project trust is limited to the process-stable/default Host Codex config",
                        )));
                    }
                    Some(stable_config)
                } else {
                    stable_config
                }
            };
            let Some(codex_config_path) = codex_config_path else {
                let _ = writeln!(
                    env.stderr(),
                    "hook.register_codex_managed_project_trust: process-stable/default Codex config is unavailable"
                );
                return Ok(2);
            };
            match gwt_skills::register_codex_managed_project_trust(
                &project_root,
                &codex_config_path,
            ) {
                Ok(report) => {
                    let _ = writeln!(
                        env.stdout(),
                        "trusted gwt-managed Codex worktree {}",
                        report.project_path.display()
                    );
                    Ok(0)
                }
                Err(err) => Err(io_as_api_error(err)),
            }
        }
        HookKind::SkillDiscussionStopCheck => {
            let cwd = env.repo_path().to_path_buf();
            let current_session = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok();
            let output = skill_discussion_stop_check::handle_with_input(
                &cwd,
                &stdin,
                current_session.as_deref(),
            );
            Ok(emit_hook_output(env, &output))
        }
        HookKind::SkillPlanSpecStopCheck => {
            let cwd = env.repo_path().to_path_buf();
            let current_session = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok();
            let output = skill_plan_spec_stop_check::handle_with_input(
                &cwd,
                &stdin,
                current_session.as_deref(),
            );
            Ok(emit_hook_output(env, &output))
        }
        HookKind::SkillBuildSpecStopCheck => {
            let cwd = env.repo_path().to_path_buf();
            let current_session = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok();
            let output = skill_build_spec_stop_check::handle_with_input(
                &cwd,
                &stdin,
                current_session.as_deref(),
            );
            Ok(emit_hook_output(env, &output))
        }
        HookKind::SkillRegisterSpecStopCheck => {
            let cwd = env.repo_path().to_path_buf();
            let current_session = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok();
            let output = skill_register_spec_stop_check::handle_with_input(
                &cwd,
                &stdin,
                current_session.as_deref(),
            );
            Ok(emit_hook_output(env, &output))
        }
    }
}

fn option_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

pub(super) fn append_codex_trust_health_for_doctor(
    input: &health::ManagedHookHealthInput,
    health: &mut health::ManagedHookHealth,
) -> serde_json::Value {
    let runtime = crate::pm_registry::pm_runtime_dir_for_pm_worktree(&input.worktree_root);
    let root = runtime.as_deref().unwrap_or(&input.worktree_root);
    // Runtime inactivity is independent of materialization. A shared hooks
    // file alone must still not activate an unmaterialized linked worktree.
    let expected_hook_paths = crate::managed_assets::managed_codex_hook_paths(root);
    if !root.join(".codex").exists()
        && (health.status == health::ManagedHookHealthStatus::Inactive
            || !expected_hook_paths.iter().any(|path| path.exists()))
    {
        return serde_json::Value::Null;
    }
    let mut audit = serde_json::json!({
        "discovery_mode": crate::managed_assets::MANAGED_CODEX_HOOK_DISCOVERY_MODE.as_cli_value(),
        "expected_hook_paths": expected_hook_paths,
        "trust": null,
        "error": null,
        "recovery": "Run hook.doctor with repair:true for managed configuration, then hook.register_codex_managed_hook_trust; trust registration and launch require separate verification.",
    });
    let Some(config_path) = default_codex_config_path() else {
        audit["error"] = serde_json::json!("Codex hook trust config path is unavailable");
        health
            .issues
            .push("Codex hook trust config path is unavailable".to_string());
        if health.status != health::ManagedHookHealthStatus::Degraded {
            health.status = health::ManagedHookHealthStatus::NeedsAttention;
        }
        return audit;
    };
    let expected = input
        .expected_hook_bin
        .clone()
        .or_else(|| crate::managed_assets::managed_hook_bin().ok());
    let issue = match gwt_skills::inspect_codex_managed_hook_trust_for_mode_with_expected_bin(
        root,
        &config_path,
        crate::managed_assets::MANAGED_CODEX_HOOK_DISCOVERY_MODE,
        expected.as_deref(),
    ) {
        Ok(report) => {
            let issue = report.hooks_need_review_reason();
            audit["trust"] = serde_json::json!(report);
            issue
        }
        Err(error) => {
            let issue = format!(
                "Codex hook trust inspection failed for {} (config {}): {error}",
                root.display(),
                config_path.display()
            );
            audit["error"] = serde_json::json!(issue);
            Some(issue)
        }
    };
    if let Some(issue) = issue {
        health.issues.push(issue);
        if health.status != health::ManagedHookHealthStatus::Degraded {
            health.status = health::ManagedHookHealthStatus::NeedsAttention;
        }
    }
    audit
}

fn default_codex_config_path() -> Option<std::path::PathBuf> {
    gwt_core::env::var_os("CODEX_HOME")
        .filter(|home| !home.is_empty())
        .map(std::path::PathBuf::from)
        .map(|home| home.join("config.toml"))
        .or_else(|| {
            gwt_core::paths::gwt_home()
                .parent()
                .map(|home| home.join(".codex/config.toml"))
        })
}

#[cfg(test)]
mod tests {
    use gwt_agent::{GWT_SESSION_ID_ENV, GWT_SESSION_RUNTIME_PATH_ENV};
    use gwt_core::test_support::ScopedEnvOverride;

    fn with_delivery_source(test: impl FnOnce(&std::path::Path, &std::path::Path)) {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(root.path().join("home"));
        let worktree = root.path().join("repo");
        std::fs::create_dir(&worktree).unwrap();
        let session = gwt_agent::Session::new(&worktree, "fixture", gwt_agent::AgentId::ClaudeCode);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        session.save(&sessions).unwrap();
        let runtime = gwt_agent::runtime_state_path(&sessions, &session.id);
        gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running)
            .save(&runtime)
            .unwrap();
        let _sid = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session.id);
        let _runtime = ScopedEnvOverride::set(GWT_SESSION_RUNTIME_PATH_ENV, &runtime);
        test(&worktree, &runtime);
    }

    #[test]
    fn failed_missing_legacy_begin_cannot_fall_back_to_a_second_publication() {
        with_delivery_source(|worktree, runtime| {
            std::fs::remove_file(runtime).unwrap();
            let sessions = gwt_agent::sessions_dir_from_runtime_path(runtime).unwrap();
            let id = gwt_core::env::var(GWT_SESSION_ID_ENV).unwrap();
            let metadata = sessions.join(format!("{id}.toml"));
            let before = std::fs::read(&metadata).unwrap();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let holder = std::thread::spawn(move || {
                gwt_agent::with_session_path_lease(&sessions, &id, |_| {
                    ready_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                })
                .unwrap();
            });
            ready_rx.recv().unwrap();
            let completion =
                super::runtime_state::begin_hook_event(worktree, "Stop", "{}").unwrap();
            release_tx.send(()).unwrap();
            holder.join().unwrap();
            assert!(
                super::runtime_state::handle_with_input_owned("Stop", "{}", Some(&completion))
                    .unwrap()
                    .is_none()
            );
            completion.record(gwt_agent::session::HookCompletionOutcome::Normal);
            assert!(!runtime.exists());
            assert_eq!(std::fs::read(&metadata).unwrap(), before);

            let fresh = super::runtime_state::begin_hook_event(worktree, "Stop", "{}").unwrap();
            assert!(
                super::runtime_state::handle_with_input_owned("Stop", "{}", Some(&fresh))
                    .unwrap()
                    .is_some()
            );
            fresh.record(gwt_agent::session::HookCompletionOutcome::Normal);
            let legacy = gwt_agent::SessionRuntimeState::load(runtime).unwrap();
            assert!(legacy.last_completed_hook_event_at.is_some());
            assert!(
                !legacy.is_current_normal_stop(),
                "legacy output remains uncertified"
            );
        });
    }

    #[test]
    fn late_same_status_hook_output_cannot_complete_the_next_event() {
        with_delivery_source(|worktree, runtime| {
            struct OverlappingOutput<'a> {
                worktree: &'a std::path::Path,
                runtime: &'a std::path::Path,
                next_event: Option<Vec<u8>>,
            }
            impl std::io::Write for OverlappingOutput<'_> {
                fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                    if self.next_event.is_none() {
                        let mut next = crate::cli::TestEnv::new(self.worktree.to_path_buf());
                        next.stdin = serde_json::json!({"tool_name":"Bash",
                            "tool_input":{"command":"gh issue edit 2 --title blocked"}})
                        .to_string();
                        let (code, _) = crate::cli::run_collect(
                            &mut next,
                            crate::cli::CliCommand::Hook(crate::cli::HookCommand::InternalDaemon {
                                name: "event".into(),
                                rest: vec!["PreToolUse".into()],
                            }),
                        )
                        .unwrap();
                        assert_eq!(code, 2);
                        self.next_event = Some(std::fs::read(self.runtime)?);
                    }
                    Ok(bytes.len())
                }
                fn flush(&mut self) -> std::io::Result<()> {
                    Ok(())
                }
            }
            let mut env = crate::cli::TestEnv::new(worktree.to_path_buf());
            env.stdin = serde_json::json!({"tool_name":"Bash",
                "tool_input":{"command":"gh issue edit 1 --title blocked"}})
            .to_string();
            let mut sink = OverlappingOutput {
                worktree,
                runtime,
                next_event: None,
            };
            let mut overlapping = crate::cli::env::StdoutCaptureEnv {
                inner: &mut env,
                stdout: &mut sink,
            };
            assert_eq!(
                crate::cli::dispatch(
                    &mut overlapping,
                    &["gwtd", "hook", "event", "PreToolUse"].map(str::to_string)
                ),
                2
            );
            assert_eq!(
                std::fs::read(runtime).unwrap(),
                sink.next_event
                    .expect("event B began during event A's real output"),
                "event A must not publish completion into the same-status event B"
            );
        });
    }

    #[test]
    fn real_protocol_stdout_failure_does_not_publish_completion() {
        with_delivery_source(|worktree, runtime| {
            let mut env = crate::cli::TestEnv::new(worktree.to_path_buf());
            env.stdin = serde_json::json!({"tool_name":"Bash","tool_input":{"command":"gh issue edit 1 --title blocked"}}).to_string();
            struct BrokenPipe;
            impl std::io::Write for BrokenPipe {
                fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "fixture stdout closed",
                    ))
                }
                fn flush(&mut self) -> std::io::Result<()> {
                    Ok(())
                }
            }
            let mut sink = BrokenPipe;
            let mut failing = crate::cli::env::StdoutCaptureEnv {
                inner: &mut env,
                stdout: &mut sink,
            };
            assert_eq!(
                crate::cli::dispatch(
                    &mut failing,
                    &["gwtd", "hook", "event", "PreToolUse"].map(str::to_string)
                ),
                1
            );
            let state = gwt_agent::SessionRuntimeState::load(runtime).unwrap();
            assert!(state.last_completed_hook_event_at.is_none());
            assert!(state.last_completed_hook_outcome.is_none());
        });
    }

    #[test]
    fn collecting_protocol_bytes_alone_does_not_publish_completion() {
        with_delivery_source(|worktree, runtime| {
            let mut env = crate::cli::TestEnv::new(worktree.to_path_buf());
            env.stdin = serde_json::json!({"tool_name":"Bash","tool_input":{"command":"gh issue edit 1 --title blocked"}}).to_string();
            let (code, output) = crate::cli::run_collect(
                &mut env,
                crate::cli::CliCommand::Hook(crate::cli::HookCommand::InternalDaemon {
                    name: "event".into(),
                    rest: vec!["PreToolUse".into()],
                }),
            )
            .unwrap();
            assert_eq!(code, 2);
            assert!(output.contains("permissionDecision"));
            let state = gwt_agent::SessionRuntimeState::load(runtime).unwrap();
            assert!(state.last_completed_hook_event_at.is_none());
            assert!(state.last_completed_hook_outcome.is_none());
        });
    }

    #[test]
    fn handler_failure_leaves_a_writable_source_without_completion() {
        with_delivery_source(|worktree, runtime| {
            assert!(super::runtime_state::capture_hook_completion(worktree).is_some());
            let before = std::fs::read(runtime).unwrap();
            let mut env = crate::cli::TestEnv::new(worktree.to_path_buf());
            env.stdin = "{".into();
            assert_eq!(
                crate::cli::dispatch(
                    &mut env,
                    &["gwtd", "hook", "event", "PostToolUse"].map(str::to_string)
                ),
                1
            );
            assert!(String::from_utf8_lossy(&env.stderr).contains("PostToolUse/runtime-state"));
            assert_eq!(std::fs::read(runtime).unwrap(), before);
            // The unchanged bytes are meaningful even though this destination
            // could have accepted an erroneous completion write.
            std::fs::OpenOptions::new()
                .write(true)
                .open(runtime)
                .unwrap();
        });
    }

    #[test]
    fn completion_outcome_uses_actual_protocol_output_and_requires_successful_serialization() {
        use super::{serialize_completed_hook_output, HookOutput};
        use gwt_agent::session::HookCompletionOutcome::{Blocked, Normal};
        for (output, expected, exit) in [
            (HookOutput::Silent, Normal, 0),
            (HookOutput::SystemMessage("context".into()), Normal, 0),
            (
                HookOutput::PreToolUseAdditionalContext("context".into()),
                Normal,
                0,
            ),
            (
                HookOutput::StopBlock {
                    reason: "continue".into(),
                },
                Blocked,
                0,
            ),
            (
                HookOutput::PreToolUsePermission {
                    summary: "deny".into(),
                    detail: "detail".into(),
                    deny_reason: "deny".into(),
                },
                Blocked,
                2,
            ),
        ] {
            assert_eq!(output.exit_code(), exit);
            assert_eq!(
                serialize_completed_hook_output(&output, &mut Vec::new()).unwrap(),
                expected
            );
        }
        struct RejectOutput;
        impl std::io::Write for RejectOutput {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("fixture serialization failure"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        assert!(serialize_completed_hook_output(
            &HookOutput::StopBlock {
                reason: "continue".into()
            },
            &mut RejectOutput
        )
        .is_err());
    }

    // -------------------------------------------------------------------
    // SPEC-1942 SC-025 follow-up: hook-family helper tests relocated
    // from cli.rs. Use the shared commands_for_event helper.
    // -------------------------------------------------------------------

    use std::fs;

    use gwt_skills::settings_local::ScopedHookBin;
    use tempfile::tempdir;

    use crate::cli::env::{InternalCommandOutput, TestEnv};
    use crate::cli::test_support::commands_for_event;

    use super::*;

    /// Issue #4768: policy hooks parse the same Grok payload that carries
    /// `toolName` and `tool_name` together.
    #[test]
    fn hook_event_accepts_grok_payload_with_both_key_spellings() {
        let event = HookEvent::read_from_str(
            r#"{"sessionId":"g","session_id":"g","toolName":"run_command","tool_name":"Bash","toolInput":{"command":"pwd"},"tool_input":{"command":"ls"}}"#,
        )
        .unwrap()
        .unwrap();

        assert_eq!(event.tool_name.as_deref(), Some("Bash"));
        assert_eq!(event.command(), Some("ls"));
    }

    #[test]
    fn pm_hook_refuses_unmigrated_registration_before_dispatch() {
        let temp = tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let store = gwt_core::paths::gwt_projects_dir().join("123456789abcdef0");
        let nested = store.join("pm/worktree/nested");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(store.join("project-state")).unwrap();
        fs::write(store.join("project-state/pm.json"), "{}").unwrap();
        let mut env = TestEnv::new(nested);
        for (kind, event) in [
            ("event", "SessionStart"),
            ("board-reminder", "SessionStart"),
            ("board-reminder", "UserPromptSubmit"),
        ] {
            let err = run_daemon_hook(&mut env, kind, &[event.to_string()]).unwrap_err();
            assert!(
                err.to_string().contains("migration"),
                "{kind} {event}: {err}"
            );
        }
    }

    #[test]
    fn resident_pm_policy_recognizes_nested_cwd_only_under_canonical_pm_worktree() {
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let pm = gwt_core::paths::gwt_projects_dir().join("repo-hash/pm/worktree");
        let nested = pm.join("crates/gwt/src");
        fs::create_dir_all(&nested).expect("nested PM cwd");

        assert!(is_resident_pm_worktree(&pm));
        assert!(is_resident_pm_worktree(&nested));
        assert!(is_resident_pm_worktree(
            &dunce::canonicalize(&nested).expect("canonical cwd")
        ));
        assert!(!is_resident_pm_worktree(
            &temp.path().join("production/pm/worktree/crates/gwt/src")
        ));
    }

    #[test]
    fn invalid_hook_event_is_written_to_the_error_ledger() {
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let mut env = TestEnv::new(temp.path().to_path_buf());
        let code =
            run_daemon_hook(&mut env, "event", &["NotARealEvent".to_string()]).expect("run hook");
        assert_eq!(code, 1);
        let listed = gwt_core::error_ledger::list_since(None).expect("list");
        assert!(
            listed.iter().any(|row| {
                row.kind == gwt_core::error_ledger::ErrorKind::HookFailure
                    && row.message.contains("NotARealEvent")
            }),
            "hook failure must land in the error ledger: {listed:?}"
        );
    }

    /// Issue #4542 AC-1/AC-2: the known-workaround advisory hangs off the one
    /// place every gate's denial is serialized. This asserts both halves of
    /// that wiring from the outside: the funnel really runs the advisory (the
    /// occurrence ledger gained this signature), and a repository with neither
    /// corpus still emits the gate's own denial, unchanged and well-formed,
    /// instead of an error.
    #[test]
    fn denials_run_the_known_workaround_advisory_and_stay_intact_without_a_corpus() {
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let mut env = TestEnv::new(temp.path().to_path_buf());
        env.stdin = serde_json::json!({
            "tool_name": "Write",
            "tool_input": {
                "file_path": temp
                    .path()
                    .join(".gwt/skill-state/execution-control.json")
                    .display()
                    .to_string()
            },
        })
        .to_string();

        let code = run_daemon_hook(&mut env, "workflow-policy", &[]).expect("run hook");

        assert_eq!(code, 2, "the trusted-state write guard must still deny");
        let stdout = String::from_utf8(env.stdout.clone()).expect("utf8 stdout");
        let json: serde_json::Value = serde_json::from_str(stdout.trim()).expect("deny envelope");
        let reason = json["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .expect("deny reason");
        assert_eq!(json["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(
            reason.starts_with(
                "Execution/evidence state files are written only by their canonical operations"
            ),
            "the gate's own summary must survive the advisory: {reason}"
        );
        assert!(
            !reason.contains("Known workarounds"),
            "no corpus means no advisory, not a broken denial: {reason}"
        );

        let ledger = gwt_core::paths::gwt_work_notes_dir(temp.path()).join("deny-signatures.json");
        let recorded = fs::read_to_string(&ledger).unwrap_or_else(|err| {
            panic!(
                "the denial funnel must count the block signature at {}: {err}",
                ledger.display()
            )
        });
        assert!(
            recorded.contains("execution evidence state files written only canonical operations"),
            "the normalized block signature must be the ledger key: {recorded}"
        );
    }

    #[test]
    fn gui_front_door_does_not_bootstrap_project_index_before_server_start() {
        let source = include_str!("mod.rs");
        let front_door = source
            .split_once("pub fn prepare_front_door_for_path")
            .expect("front-door function must exist")
            .1
            .split_once("pub(crate) fn refresh_managed_assets_for_hook_front_door")
            .expect("managed-assets function must follow the front door")
            .0;

        assert!(
            !front_door.contains("bootstrap_project_index_for_"),
            "GUI front door must not block server startup on Project Index bootstrap"
        );
    }

    /// Build a daemon-shaped endpoint for `project_root` owned by `pid` and
    /// persist it into the isolated gwt home, returning its path.
    fn seed_daemon_endpoint(
        project_root: &std::path::Path,
        pid: u32,
        bind: &str,
    ) -> std::path::PathBuf {
        let scope = gwt_core::daemon::RuntimeScope::from_project_root(
            project_root,
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .expect("runtime scope");
        let endpoint_path = scope.endpoint_path(&gwt_core::paths::gwt_home());
        let endpoint = gwt_core::daemon::DaemonEndpoint::new(
            scope,
            pid,
            bind.to_string(),
            "daemon-auth-token".to_string(),
            "9.9.9".to_string(),
        );
        gwt_core::daemon::persist_endpoint(&endpoint_path, &endpoint).expect("persist endpoint");
        endpoint_path
    }

    fn read_endpoint(path: &std::path::Path) -> gwt_core::daemon::DaemonEndpoint {
        let payload = fs::read(path)
            .unwrap_or_else(|err| panic!("endpoint must exist at {}: {err}", path.display()));
        serde_json::from_slice(&payload).expect("endpoint json")
    }

    /// Issue #2338: launching the GUI front door on a project whose
    /// `gwtd daemon start` is already running must not touch the daemon's
    /// persisted endpoint. The front door serves no IPC transport, so a
    /// sentinel written into that slot silently breaks every consumer that
    /// resolves the endpoint while the daemon process is still alive.
    #[cfg(unix)]
    #[test]
    fn gui_front_door_leaves_a_running_daemons_endpoint_untouched() {
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let project = temp.path().join("project");
        fs::create_dir_all(&project).expect("project dir");

        // A live PID that is not this process: the narrow
        // `|pid| pid == std::process::id()` predicate classified exactly this
        // case as dead and deleted the endpoint file.
        let daemon_pid = std::os::unix::process::parent_id();
        let socket = temp.path().join("daemon.sock");
        let endpoint_path =
            seed_daemon_endpoint(&project, daemon_pid, &socket.display().to_string());
        let before = read_endpoint(&endpoint_path);

        prepare_front_door_for_path(&project).expect("front door preparation");

        let after = read_endpoint(&endpoint_path);
        assert_eq!(
            before, after,
            "GUI front door must not rewrite a running daemon's endpoint"
        );
        assert_eq!(after.pid, daemon_pid);
        assert_eq!(after.bind, socket.display().to_string());
    }

    /// The front door owns no daemon slot at all: it neither claims a free one
    /// nor performs stale cleanup on a dead owner's endpoint. Both of those
    /// belong to the callers that actually speak the daemon transport
    /// (`gwtd daemon start` / `status` / the publisher).
    #[test]
    fn gui_front_door_never_manages_the_daemon_endpoint_slot() {
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));

        let empty_slot = temp.path().join("empty-slot");
        fs::create_dir_all(&empty_slot).expect("empty slot project dir");
        let empty_scope = gwt_core::daemon::RuntimeScope::from_project_root(
            &empty_slot,
            gwt_core::daemon::RuntimeTarget::Host,
        )
        .expect("runtime scope");
        let empty_endpoint_path = empty_scope.endpoint_path(&gwt_core::paths::gwt_home());

        prepare_front_door_for_path(&empty_slot).expect("front door preparation");

        assert!(
            !empty_endpoint_path.exists(),
            "GUI front door must not claim a free daemon endpoint slot at {}",
            empty_endpoint_path.display()
        );

        let stale_slot = temp.path().join("stale-slot");
        fs::create_dir_all(&stale_slot).expect("stale slot project dir");
        let stale_path = seed_daemon_endpoint(&stale_slot, i32::MAX as u32, "/nonexistent.sock");
        let before = read_endpoint(&stale_path);

        prepare_front_door_for_path(&stale_slot).expect("front door preparation");

        let after = read_endpoint(&stale_path);
        assert_eq!(
            before, after,
            "stale endpoint cleanup belongs to the daemon transport callers"
        );
    }

    #[test]
    fn daemon_hook_argv_and_internal_command_output_preserve_streams() {
        let argv = daemon_hook_argv(
            "runtime-state",
            &["start".to_string(), "--json".to_string()],
        );
        assert_eq!(
            argv,
            vec![
                "gwtd".to_string(),
                "__internal".to_string(),
                "daemon-hook".to_string(),
                "runtime-state".to_string(),
                "start".to_string(),
                "--json".to_string(),
            ]
        );

        let temp = tempdir().expect("tempdir");
        let mut env = TestEnv::new(temp.path().to_path_buf());
        let status = write_internal_command_output(
            &mut env,
            InternalCommandOutput {
                status: 7,
                stdout: b"stdout-bytes".to_vec(),
                stderr: b"stderr-bytes".to_vec(),
            },
        )
        .unwrap();

        assert_eq!(status, 7);
        assert_eq!(env.stdout, b"stdout-bytes");
        assert_eq!(env.stderr, b"stderr-bytes");
    }

    #[test]
    fn hook_front_door_refresh_migrates_stale_multi_hook_settings() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().expect("tempdir");
        let status = gwt_core::process::hidden_command("git")
            .arg("init")
            .arg("-q")
            .current_dir(temp.path())
            .status()
            .expect("git init");
        assert!(status.success(), "git init failed");

        let hook_bin = temp.path().join("bin/gwtd");
        fs::create_dir_all(hook_bin.parent().unwrap()).expect("create bin dir");
        fs::write(&hook_bin, "#!/bin/sh\n").expect("write hook bin");
        let _hook_bin = ScopedHookBin::set(&hook_bin);

        let settings_path = temp.path().join(".claude/settings.local.json");
        fs::create_dir_all(settings_path.parent().unwrap()).expect("create .claude");
        fs::write(
            &settings_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "hooks": {
                    "PreToolUse": [
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": "'/tmp/bunx-old/gwtd' hook runtime-state PreToolUse",
                                    "type": "command"
                                }
                            ]
                        },
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": "'/tmp/bunx-old/gwtd' hook forward",
                                    "type": "command"
                                }
                            ]
                        },
                        {
                            "matcher": "*",
                            "hooks": [
                                {
                                    "command": "'/tmp/bunx-old/gwtd' hook workflow-policy",
                                    "type": "command"
                                }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .expect("write stale settings");

        refresh_managed_assets_for_hook_front_door(temp.path()).expect("refresh hook assets");

        let content = fs::read_to_string(&settings_path).expect("read settings");
        let value: serde_json::Value = serde_json::from_str(&content).expect("settings json");
        let commands = commands_for_event(&value, "PreToolUse");
        assert_eq!(
            commands.len(),
            1,
            "stale split hook entries must collapse to one dispatcher: {commands:?}"
        );
        assert!(
            commands[0].contains(" hook event PreToolUse"),
            "dispatcher command expected, got: {commands:?}"
        );
        assert!(
            !content.contains("/tmp/bunx-old"),
            "stale temporary hook binary path must be removed, got: {content}"
        );
    }

    #[test]
    fn provider_event_normalizes_hermes_hook_payloads_to_canonical_events() {
        let normalized = provider_event::normalize_provider_payload(
            "hermes",
            "pre_tool_call",
            r#"{"tool_name":"terminal","tool_input":{"command":"git status"},"session_id":"h-1","cwd":"/repo"}"#,
        )
        .expect("normalize hermes pre_tool_call");

        assert_eq!(normalized.event, "PreToolUse");
        assert_eq!(normalized.payload["tool_name"], "Bash");
        assert_eq!(normalized.payload["native_tool_name"], "terminal");
        assert_eq!(normalized.payload["tool_input"]["command"], "git status");
        assert_eq!(normalized.payload["session_id"], "h-1");
        assert_eq!(normalized.payload["cwd"], "/repo");
    }

    #[test]
    fn provider_event_maps_prompt_and_stop_boundaries() {
        let cases = [
            ("opencode", "chat.message", "UserPromptSubmit"),
            ("opencode", "session.compacted", "SessionStart"),
            ("opencode", "session.idle", "Stop"),
            ("openclaw", "before_prompt_build", "UserPromptSubmit"),
            ("openclaw", "before_agent_finalize", "Stop"),
            ("openclaw", "agent_end", "Stop"),
            ("openclaw", "session_end", "Stop"),
            ("hermes", "pre_llm_call", "UserPromptSubmit"),
            ("hermes", "post_llm_call", "Stop"),
            ("hermes", "on_session_end", "Stop"),
        ];

        for (provider, native, expected) in cases {
            let normalized = provider_event::normalize_provider_payload(provider, native, "{}")
                .unwrap_or_else(|err| panic!("{provider}:{native}: {err}"));
            assert_eq!(normalized.event, expected, "{provider}:{native}");
        }
    }
}
