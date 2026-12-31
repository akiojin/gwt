//! `gwtd hook runtime-state <event>` — write a tiny JSON state file that
//! tells the Branches tab whether the agent session is currently running
//! or waiting for user input.
//!
//! Ported from the retired external runtime hook and now used as the
//! managed runtime hook implementation wired from settings.

use std::{
    cell::Cell,
    io,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(test)]
use gwt_agent::persist_agent_session_id;
use gwt_agent::{
    persist_session_hook_metadata_with_wait, AgentStatus, PendingDiscussionResume, Session,
    SessionExecutionIdentity, SessionRuntimeState,
};
use gwt_core::operation_deadline;
use serde::Serialize;

use super::{
    resolve_hook_agent_session_id, GwtSessionId, HookAgentSessionId, HookError, HookSessionId,
    RawHookEvent,
};
use crate::discussion_resume::load_pending_resume;
use crate::window_state::window_state_for_hook_event;

const HOOK_SESSION_METADATA_LEASE_WAIT: Duration = Duration::from_millis(25);
// Leave room for runtime publication and prompt context within the dispatcher
// deadline.
const PROMPT_RUNTIME_SESSION_LEASE_WAIT: Duration = Duration::from_millis(150);
// PR dispatch can hold the Session lease across GitHub I/O. Give tool hooks
// time to publish their lifetime after the observed 2.131s hold (Issue #7605).
// A lost Stop is worse than a lost tool event, because nothing follows it.
const TOOL_RUNTIME_SESSION_LEASE_WAIT: Duration = Duration::from_secs(5);
const OWNED_RUNTIME_SESSION_LEASE_WAIT: Duration = Duration::from_secs(2);
// Native startup identity is a mandatory durable commit, so use the normal
// Session transaction's bounded wait rather than fail-open bookkeeping's budget.
const SESSION_START_METADATA_LEASE_WAIT: Duration = OWNED_RUNTIME_SESSION_LEASE_WAIT;

/// A read-only snapshot, never an execution grant. Completion and doctor compare
/// this existing Session/process identity again before publishing evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CurrentHookContext {
    pub identity: SessionExecutionIdentity,
    pub runtime_path: PathBuf,
    pub incarnation: u64,
    host_started_at: u64,
    child_pid: u32,
    child_started_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HookContextError {
    Missing,
    Unreadable,
    Foreign,
}

pub(crate) fn current_hook_context(
    worktree: &Path,
) -> Result<(CurrentHookContext, SessionRuntimeState), HookContextError> {
    use HookContextError::{Foreign, Missing, Unreadable};
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    let id = GwtSessionId::from_env().ok_or(Missing)?;
    gwt_agent::validate_session_id_path_component(id.as_str()).map_err(|_| Foreign)?;
    let sessions = gwt_core::paths::gwt_sessions_dir();
    let session =
        Session::load(&sessions.join(format!("{}.toml", id.as_str()))).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Missing
            } else {
                Unreadable
            }
        })?;
    if session.id != id.as_str()
        || std::fs::canonicalize(&session.worktree_path).map_err(|_| Unreadable)?
            != std::fs::canonicalize(&worktree).map_err(|_| Unreadable)?
    {
        return Err(Foreign);
    }
    let identity = SessionExecutionIdentity::from_session(&session)
        .map_err(|_| Foreign)?
        .ok_or(Missing)?;
    let path = gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV)
        .map(PathBuf::from)
        .ok_or(Missing)?;
    let host_pid = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|p| p.to_str())
        .and_then(|p| p.parse::<u32>().ok())
        .filter(|p| *p > 0)
        .ok_or(Foreign)?;
    let expected = gwt_agent::runtime_state_path_for_pid(&sessions, host_pid, id.as_str());
    if std::fs::canonicalize(&path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            Missing
        } else {
            Unreadable
        }
    })? != std::fs::canonicalize(expected).map_err(|_| Unreadable)?
    {
        return Err(Foreign);
    }
    let runtime = SessionRuntimeState::load(&path).map_err(|_| Unreadable)?;
    let incarnation = runtime
        .runtime_incarnation
        .filter(|n| *n > 0)
        .ok_or(Missing)?;
    let host_started_at = runtime.host_started_at.ok_or(Missing)?;
    let child_pid = runtime.child_pid.filter(|p| *p > 0).ok_or(Missing)?;
    let child_started_at = runtime.child_started_at.ok_or(Missing)?;
    if runtime.execution_identity.as_ref() != Some(&identity)
        || !owner_runs_or_is_replaced(host_pid, host_started_at, id.as_str(), child_pid)
        || crate::process::host_process_start_time(child_pid) != Some(child_started_at)
        || !crate::process::is_runtime_descendant_of(std::process::id(), child_pid)
    {
        return Err(Foreign);
    }
    Ok((
        CurrentHookContext {
            identity,
            runtime_path: path,
            incarnation,
            host_started_at,
            child_pid,
            child_started_at,
        },
        runtime,
    ))
}

/// The recorded owner runs, or its agent sits in a seat host and waits for the
/// next one (seat-host FR-036). A turn that ends in between is recorded where
/// that owner finds it. Once it took the agent over, the record has moved, and
/// nothing at the old place is current any more.
fn owner_runs_or_is_replaced(
    host_pid: u32,
    host_started_at: u64,
    session_id: &str,
    child_pid: u32,
) -> bool {
    crate::process::host_process_start_time(host_pid) == Some(host_started_at)
        || crate::seat_host::holds_agent(session_id, child_pid)
}

/// The JSON shape the Branches tab polls from `$GWT_SESSION_RUNTIME_PATH`.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct RuntimeState {
    pub status: String,
    pub updated_at: String,
    pub last_activity_at: String,
    pub source_event: String,
    #[serde(default)]
    pub pending_discussion: Option<PendingDiscussionResume>,
}

/// Map a hook event name to the runtime status it should produce.
///
/// Returns `None` for event names that settings_local.rs should never
/// forward to this handler. Callers translate `None` into a
/// [`HookError::InvalidEvent`].
pub fn status_for_event(event: &str) -> Option<&'static str> {
    match window_state_for_hook_event(event)? {
        crate::persistence::WindowState::Running => Some("Running"),
        crate::persistence::WindowState::Starting => Some("Starting"),
        crate::persistence::WindowState::Idle => Some("Idle"),
        crate::persistence::WindowState::Waiting => Some("Waiting"),
        crate::persistence::WindowState::Stopped => Some("Stopped"),
        crate::persistence::WindowState::Error => Some("Error"),
        crate::persistence::WindowState::Interrupted => Some("Interrupted"),
    }
}

/// Serialize a [`RuntimeState`] for the given event and write it atomically
/// to `path`. On success, no `.tmp-*` siblings remain.
pub fn write_for_event(path: &Path, event: &str) -> Result<(), HookError> {
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let session = current_session_from_env(&sessions_dir);
    let pending_discussion = session.as_ref().and_then(|session| {
        pending_discussion_for_session(&sessions_dir, &session.id)
            .ok()
            .flatten()
    });

    write_for_event_with_pending_discussion(path, event, pending_discussion)?;

    Ok(())
}

fn write_for_event_with_pending_discussion(
    path: &Path,
    event: &str,
    pending_discussion: Option<PendingDiscussionResume>,
) -> Result<(), HookError> {
    let status =
        status_for_event(event).ok_or_else(|| HookError::InvalidEvent(event.to_string()))?;
    write_state_with_status(path, event, status, pending_discussion, None)
}

fn write_state_with_status(
    path: &Path,
    event: &str,
    status: &str,
    pending_discussion: Option<PendingDiscussionResume>,
    tool_use_id: Option<&str>,
) -> Result<(), HookError> {
    let _writer = gwt_agent::session::runtime_writer_lease(path)?;
    let _publication = gwt_agent::session::runtime_publication_lease(path)?;
    write_state_under_runtime_leases(path, event, status, pending_discussion, tool_use_id, None)
}

fn write_state_under_runtime_leases(
    path: &Path,
    event: &str,
    status: &str,
    pending_discussion: Option<PendingDiscussionResume>,
    tool_use_id: Option<&str>,
    observation: Option<&gwt_agent::session::CurrentHookEventObservation>,
) -> Result<(), HookError> {
    write_state_with_left_work(
        path,
        event,
        status,
        pending_discussion,
        (tool_use_id, None),
        observation,
    )
}

fn write_state_with_left_work(
    path: &Path,
    event: &str,
    status: &str,
    pending_discussion: Option<PendingDiscussionResume>,
    (tool_use_id, left_work_going): (Option<&str>, Option<bool>),
    observation: Option<&gwt_agent::session::CurrentHookEventObservation>,
) -> Result<(), HookError> {
    let previous = SessionRuntimeState::load(path).ok();
    // Only the end of a turn says it, and it holds until the next one.
    let left_work_going = match event {
        "SessionStart" => None,
        "Stop" if left_work_going.is_some() => left_work_going,
        _ => previous.as_ref().and_then(|state| state.left_work_going),
    };
    let mut active_tool_calls = previous
        .as_ref()
        .and_then(|state| state.active_tool_calls.clone());
    match (event, tool_use_id) {
        ("SessionStart" | "Stop" | "Interrupt", _) => active_tool_calls = Some(Default::default()),
        ("PreToolUse", Some(id)) => {
            active_tool_calls
                .get_or_insert_with(Default::default)
                .insert(id.to_string());
        }
        ("PostToolUse", Some(id)) => {
            if let Some(calls) = active_tool_calls.as_mut() {
                calls.remove(id);
            }
        }
        // Providers without call ids cannot establish a complete active set.
        ("PreToolUse" | "PostToolUse", None) => active_tool_calls = None,
        _ => {}
    }
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    let state = RuntimeState {
        status: status.to_string(),
        updated_at: now.clone(),
        last_activity_at: now,
        source_event: event.to_string(),
        pending_discussion,
    };

    let mut value = serde_json::to_value(&state)?;
    let object = value
        .as_object_mut()
        .expect("RuntimeState serializes as an object");
    if let Some(observation) = observation {
        object.insert(
            "current_hook_event".into(),
            serde_json::to_value(observation)?,
        );
    }
    if let Some(calls) = active_tool_calls {
        object.insert(
            "active_tool_calls".to_string(),
            serde_json::to_value(calls)?,
        );
    }
    if let Some(left) = left_work_going {
        object.insert("left_work_going".to_string(), left.into());
    }
    if let Some(previous) = previous {
        if let Some(identity) = previous.execution_identity {
            object.insert(
                "execution_identity".to_string(),
                serde_json::to_value(identity)?,
            );
        }
        if let Some(incarnation) = previous.runtime_incarnation {
            object.insert(
                "runtime_incarnation".to_string(),
                serde_json::to_value(incarnation)?,
            );
        }
        // Issue #4643: the launch's process identity outlives every hook
        // event. Dropping it left the sweep with nothing but a live Host to
        // judge by, so closed panes kept their worktrees forever.
        for (key, value) in [
            ("host_started_at", previous.host_started_at),
            ("child_pid", previous.child_pid.map(u64::from)),
            ("child_started_at", previous.child_started_at),
        ] {
            if let Some(value) = value {
                object.insert(key.to_string(), serde_json::Value::from(value));
            }
        }
        if let Some(completed_at) = previous.last_completed_hook_event_at {
            object.insert(
                "last_completed_hook_event_at".to_string(),
                serde_json::to_value(completed_at)?,
            );
        }
        if let Some(outcome) = previous.last_completed_hook_outcome {
            object.insert(
                "last_completed_hook_outcome".to_string(),
                serde_json::to_value(outcome)?,
            );
        }
    }
    let bytes = serde_json::to_vec_pretty(&value)?;
    // Issue #3777: this file is pure liveness for the Branches tab and every
    // hook event rewrites it, so waiting for the device buys nothing while
    // costing the prompt its budget (522ms measured on a stalled Windows
    // runner). The rename still publishes it whole.
    gwt_github::cache::write_atomic_with_durability(
        path,
        &bytes,
        gwt_github::cache::Durability::RenameOnly,
    )?;
    Ok(())
}

/// Captured before dispatch; an old completion cannot stamp a successor runtime.
#[derive(Debug, Clone)]
pub(crate) struct HookCompletionContext {
    sessions_dir: PathBuf,
    session_id: String,
    runtime_path: PathBuf,
    worktree: PathBuf,
    exact: Option<CurrentHookContext>,
    native: Option<NativeHookCompletionContext>,
    observation: Option<gwt_agent::session::CurrentHookEventObservation>,
    /// What the sidecar named when this Stop arrived, for a second try.
    before: Option<gwt_agent::session::CurrentHookEventObservation>,
    pending_bound: Cell<bool>,
    begin_succeeded: Cell<bool>,
    runtime_published: Cell<bool>,
    certified: Cell<bool>,
    ordinary_unbound: bool,
    initially_missing: bool,
}

// The native producer regression holds only its own accepted completion, after
// protocol serialization and before any completion lease is reacquired.
#[cfg(any(test, feature = "test-gh-guard"))]
type CompletionTestKey = (PathBuf, String);
#[cfg(any(test, feature = "test-gh-guard"))]
type CompletionTestHooks = std::collections::HashMap<CompletionTestKey, Box<dyn FnOnce() + Send>>;
#[cfg(any(test, feature = "test-gh-guard"))]
fn completion_test_hooks() -> &'static std::sync::Mutex<CompletionTestHooks> {
    static HOOKS: std::sync::OnceLock<std::sync::Mutex<CompletionTestHooks>> =
        std::sync::OnceLock::new();
    HOOKS.get_or_init(Default::default)
}
#[cfg(any(test, feature = "test-gh-guard"))]
pub struct HookCompletionTestGuard(CompletionTestKey);
#[cfg(any(test, feature = "test-gh-guard"))]
impl Drop for HookCompletionTestGuard {
    fn drop(&mut self) {
        completion_test_hooks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}
#[cfg(any(test, feature = "test-gh-guard"))]
pub fn set_hook_completion_test_hook(
    worktree: &Path,
    session_id: &str,
    hook: impl FnOnce() + Send + 'static,
) -> HookCompletionTestGuard {
    let key = (
        std::fs::canonicalize(worktree).unwrap(),
        session_id.to_owned(),
    );
    assert!(completion_test_hooks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key.clone(), Box::new(hook))
        .is_none());
    HookCompletionTestGuard(key)
}

/// Physical lifecycle evidence for the registered resident PM without an
/// Execution binding. This permits completion publication only; it never
/// supplies the execution authority required by `current_hook_context`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NativeHookCompletionContext {
    incarnation: u64,
    host_started_at: u64,
    child_pid: u32,
    child_started_at: u64,
}

fn native_hook_completion_context(
    path: &Path,
    worktree: &Path,
    session_id: &str,
) -> Option<NativeHookCompletionContext> {
    if !crate::pm_registry::is_canonical_pm_worktree(worktree) {
        return None;
    }
    let store = worktree.parent()?.parent()?;
    let registration = crate::pm_registry::load_pm_prefs(&store.join("project-state/agents.json"))
        .ok()?
        .registration?;
    if registration.session_id != session_id
        || std::fs::canonicalize(&registration.worktree_path).ok()?
            != std::fs::canonicalize(worktree).ok()?
    {
        return None;
    }
    physical_hook_completion_context(path)
}

fn physical_hook_completion_context(path: &Path) -> Option<NativeHookCompletionContext> {
    let runtime = SessionRuntimeState::load(path).ok()?;
    if runtime.execution_identity.is_some() {
        return None;
    }
    let host_pid = path.parent()?.file_name()?.to_str()?.parse::<u32>().ok()?;
    let context = NativeHookCompletionContext {
        incarnation: runtime.runtime_incarnation.filter(|n| *n > 0)?,
        host_started_at: runtime.host_started_at?,
        child_pid: runtime.child_pid.filter(|pid| *pid > 0)?,
        child_started_at: runtime.child_started_at?,
    };
    let session_id = path.file_stem()?.to_str()?;
    if !owner_runs_or_is_replaced(
        host_pid,
        context.host_started_at,
        session_id,
        context.child_pid,
    ) || crate::process::host_process_start_time(context.child_pid)
        != Some(context.child_started_at)
        || (context.child_pid != std::process::id()
            && !crate::process::is_descendant_of(std::process::id(), context.child_pid)
                .unwrap_or(false))
    {
        return None;
    }
    Some(context)
}

#[cfg(test)]
pub(crate) fn capture_hook_completion(worktree: &Path) -> Option<HookCompletionContext> {
    capture_hook_source(worktree, false)
}

fn capture_hook_source(worktree: &Path, ordinary_unbound: bool) -> Option<HookCompletionContext> {
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    let id = GwtSessionId::from_env()?;
    gwt_agent::validate_session_id_path_component(id.as_str()).ok()?;
    let path = PathBuf::from(gwt_core::env::var_os(
        gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
    )?);
    let sessions = gwt_agent::sessions_dir_from_runtime_path(&path)?;
    let pid = path.parent()?.file_name()?.to_str()?.parse::<u32>().ok()?;
    if pid == 0 || path != gwt_agent::runtime_state_path_for_pid(&sessions, pid, id.as_str()) {
        return None;
    }
    let session = Session::load(&sessions.join(format!("{}.toml", id.as_str()))).ok()?;
    if session.id != id.as_str()
        || std::fs::canonicalize(&session.worktree_path).ok()?
            != std::fs::canonicalize(&worktree).ok()?
    {
        return None;
    }
    let initially_missing = !path.try_exists().ok()?;
    let mut native = None;
    let exact = match SessionExecutionIdentity::from_session(&session).ok()? {
        Some(_) => Some(current_hook_context(&worktree).ok()?.0),
        None => {
            // Preserve #3541 for known legacy Sessions. A native unbound
            // Session needs exact physical proof, while a corrupt bound
            // identity is never downgraded to this path.
            if path.exists() {
                let runtime = SessionRuntimeState::load(&path).ok()?;
                if runtime.execution_identity.is_some() {
                    return None;
                }
                if runtime.runtime_incarnation.is_some()
                    || runtime.host_started_at.is_some()
                    || runtime.child_pid.is_some()
                    || runtime.child_started_at.is_some()
                {
                    native = Some(if ordinary_unbound {
                        physical_hook_completion_context(&path)?
                    } else {
                        native_hook_completion_context(&path, &worktree, id.as_str())?
                    });
                }
            }
            None
        }
    };
    Some(HookCompletionContext {
        sessions_dir: sessions,
        session_id: id.as_str().to_string(),
        runtime_path: path,
        worktree,
        exact,
        native,
        observation: None,
        before: None,
        pending_bound: Cell::new(false),
        begin_succeeded: Cell::new(false),
        runtime_published: Cell::new(false),
        certified: Cell::new(false),
        ordinary_unbound,
        initially_missing,
    })
}

/// Bind one valid aggregate event before policy runs, without starting a tool
/// lifetime or changing Session metadata. A failed begin is never retried by
/// the later runtime step; only a Stop may [`HookCompletionContext::begin_again`].
pub(crate) fn begin_hook_event(
    worktree: &Path,
    event: &str,
    input: &str,
) -> Option<HookCompletionContext> {
    RawHookEvent::read_from_str(input).ok()?;
    let observation = gwt_agent::session::CurrentHookEventObservation::pending(event)?;
    let mut context = capture_hook_source(worktree, true)?;
    context.observation = Some(observation);
    if event == "Stop" {
        context.before = context.published_event();
    }
    context.begin(|_| true);
    Some(context)
}

impl HookCompletionContext {
    /// The event the sidecar names now. Writers replace the file whole, so it
    /// is read without their lease.
    fn published_event(&self) -> Option<gwt_agent::session::CurrentHookEventObservation> {
        SessionRuntimeState::load(&self.runtime_path)
            .ok()?
            .current_hook_event
    }

    fn begin(&self, may_begin: impl FnOnce(&SessionRuntimeState) -> bool) {
        let published = self.with_current_runtime(false, |_, runtime| {
            let Some(runtime) = runtime else {
                return Ok(Some(false));
            };
            if !may_begin(runtime) {
                return Ok(None);
            }
            let mut value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&self.runtime_path)?)?;
            value["current_hook_event"] = serde_json::to_value(&self.observation)?;
            gwt_github::cache::write_atomic_with_durability(
                &self.runtime_path,
                &serde_json::to_vec_pretty(&value)?,
                gwt_github::cache::Durability::RenameOnly,
            )?;
            Ok(Some(true))
        });
        match published {
            Ok(Some(Some(pending_bound))) => {
                self.begin_succeeded.set(true);
                self.pending_bound.set(pending_bound);
            }
            Err(error) => {
                if let Some(id) = GwtSessionId::from_env() {
                    log_session_metadata_error("observe hook for session metadata", &id, &error);
                }
            }
            Ok(_) => {}
        }
    }

    pub(crate) fn began(&self) -> bool {
        self.begin_succeeded.get()
    }

    /// Try the begin of a Stop once more after its lock was busy. An event that
    /// arrived in the meantime is newer than this Stop and stays.
    pub(crate) fn begin_again(&self) {
        self.begin(|runtime| runtime.current_hook_event == self.before);
    }

    fn with_current_runtime<T>(
        &self,
        require_pending: bool,
        operation: impl FnOnce(&Session, Option<&SessionRuntimeState>) -> io::Result<T>,
    ) -> io::Result<Option<T>> {
        if require_pending && self.observation.is_some() && !self.begin_succeeded.get() {
            return Ok(None);
        }
        let event = self
            .observation
            .as_ref()
            .map_or("completion", |observation| observation.event.as_str());
        let wait = match event {
            "UserPromptSubmit" => PROMPT_RUNTIME_SESSION_LEASE_WAIT,
            "PreToolUse" | "PostToolUse" | "Stop" | "Interrupt" => TOOL_RUNTIME_SESSION_LEASE_WAIT,
            _ => OWNED_RUNTIME_SESSION_LEASE_WAIT,
        };
        let deadline = operation_deadline::now() + wait;
        let deadline = operation_deadline::current().map_or(deadline, |outer| outer.min(deadline));
        gwt_agent::session::with_named_session_path_lease_until(
            &self.sessions_dir,
            &self.session_id,
            &format!("hook runtime-state {event}"),
            deadline,
            |state| {
                let gwt_agent::SessionPathState::Present(session) = state else {
                    return Ok(None);
                };
                let identity =
                    SessionExecutionIdentity::from_session(&session).map_err(io::Error::other)?;
                if session.id != self.session_id
                    || identity.as_ref() != self.exact.as_ref().map(|context| &context.identity)
                    || std::fs::canonicalize(&session.worktree_path)?
                        != std::fs::canonicalize(&self.worktree)?
                {
                    return Ok(None);
                }
                let _writer = match gwt_agent::session::runtime_writer_lease(&self.runtime_path) {
                    Err(error)
                        if error.kind() == io::ErrorKind::TimedOut
                            && require_pending
                            && self
                                .observation
                                .as_ref()
                                .is_some_and(|event| event.event == "UserPromptSubmit") =>
                    {
                        tracing::warn!(session_id = %self.session_id, %error, "prompt runtime publication skipped");
                        return Ok(None);
                    }
                    lease => lease?,
                };
                let _publication =
                    gwt_agent::session::runtime_publication_lease(&self.runtime_path)?;
                let runtime = match SessionRuntimeState::load(&self.runtime_path) {
                    Ok(runtime) => Some(runtime),
                    Err(error)
                        if error.kind() == io::ErrorKind::NotFound
                            && self.initially_missing
                            && self.exact.is_none()
                            && self.native.is_none() =>
                    {
                        None
                    }
                    Err(error) => return Err(error),
                };
                if let Some(expected) = self.exact.as_ref() {
                    if current_hook_context(&self.worktree)
                        .ok()
                        .as_ref()
                        .map(|pair| &pair.0)
                        != Some(expected)
                    {
                        return Ok(None);
                    }
                } else if let Some(expected) = self.native.as_ref() {
                    let observed = if self.ordinary_unbound {
                        physical_hook_completion_context(&self.runtime_path)
                    } else {
                        native_hook_completion_context(
                            &self.runtime_path,
                            &self.worktree,
                            &self.session_id,
                        )
                    };
                    if observed.as_ref() != Some(expected) {
                        return Ok(None);
                    }
                } else if runtime.as_ref().is_some_and(|runtime| {
                    runtime.execution_identity.is_some()
                        || runtime.runtime_incarnation.is_some()
                        || runtime.host_started_at.is_some()
                        || runtime.child_pid.is_some()
                        || runtime.child_started_at.is_some()
                }) {
                    return Ok(None);
                }
                if require_pending {
                    match runtime.as_ref() {
                        Some(runtime)
                            if self.pending_bound.get()
                                && runtime.current_hook_event.as_ref()
                                    == self.observation.as_ref()
                                && self
                                    .observation
                                    .as_ref()
                                    .is_some_and(|event| event.outcome.is_none()) => {}
                        None if self.initially_missing && !self.pending_bound.get() => {}
                        _ => return Ok(None),
                    }
                }
                operation(&session, runtime.as_ref()).map(Some)
            },
        )
    }

    pub(crate) fn runtime_was_published(&self) -> bool {
        self.runtime_published.get()
    }

    fn accept_runtime_publication(
        &self,
        result: io::Result<Option<(Session, bool)>>,
    ) -> Result<Option<Session>, HookError> {
        self.runtime_published.set(false);
        self.certified.set(false);
        match result? {
            Some((prepared, metadata_saved)) => {
                // A callback result alone cannot certify an uncertain outer lease.
                self.pending_bound.set(true);
                self.runtime_published.set(true);
                self.certified.set(metadata_saved && self.exact.is_some());
                Ok(Some(prepared))
            }
            None => Ok(None),
        }
    }

    pub(crate) fn finish_stop(&self, blocked: bool) -> Result<Option<Session>, HookError> {
        if self
            .observation
            .as_ref()
            .is_none_or(|event| event.event != "Stop")
        {
            return Ok(None);
        }
        let result = self.with_current_runtime(true, |current, runtime| {
            if runtime.is_none() { return Ok(None); }
            let persisted = if blocked {
                gwt_agent::session::persist_session_blocked_stop_under_lease(
                    &self.sessions_dir, &self.session_id,
                )
            } else {
                gwt_agent::session::persist_session_completed_stop_under_lease(
                    &self.sessions_dir, &self.session_id,
                )
            };
            let (session, saved) = match persisted {
                Ok(session) => (session, true),
                Err(error) => {
                    tracing::warn!(session_id = %self.session_id, %error, "hook Stop metadata was not saved");
                    (current.clone(), false)
                }
            };
            if blocked {
                let pending = load_pending_resume(&session.worktree_path).ok().flatten();
                write_state_under_runtime_leases(
                    &self.runtime_path, "Stop", "Running", pending, None, self.observation.as_ref(),
                ).map_err(io::Error::other)?;
            }
            Ok(Some((session, saved)))
        });
        match result {
            Ok(Some(Some((session, saved)))) => {
                if !saved {
                    self.certified.set(false);
                }
                Ok(Some(session))
            }
            Ok(_) => {
                self.certified.set(false);
                Ok(None)
            }
            Err(error) => {
                self.certified.set(false);
                // Preserve the completed-Stop callback's fail-open bookkeeping.
                // An uncertain outer lease never triggers a second write.
                if blocked {
                    return Err(error.into());
                }
                tracing::warn!(session_id = %self.session_id, %error, "hook Stop metadata was not saved");
                Ok(None)
            }
        }
    }

    /// Keep the existing Session -> writer -> publication lock order. An
    /// unavailable observation leaves the previous pair unchanged.
    pub(crate) fn record(self, outcome: gwt_agent::session::HookCompletionOutcome) {
        // A prompt can return Board context after runtime publication times out.
        // Its protocol output must not advance the runtime completion receipt.
        if !self.runtime_was_published()
            && self
                .observation
                .as_ref()
                .is_some_and(|event| event.event == "UserPromptSubmit")
        {
            return;
        }
        #[cfg(any(test, feature = "test-gh-guard"))]
        if self.exact.is_some() && self.begin_succeeded.get() && self.pending_bound.get() {
            let hook = completion_test_hooks()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&(self.worktree.clone(), self.session_id.clone()));
            if let Some(hook) = hook {
                hook();
            }
        }
        let _ = self.with_current_runtime(self.observation.is_some(), |_, runtime| {
            let Some(runtime) = runtime else {
                return Ok(());
            };
            // A legacy capture has no event association and cannot complete
            // or invalidate an owned event published after that capture.
            if self.observation.is_none() && runtime.current_hook_event.is_some() {
                return Ok(());
            }
            // Preserve other sidecar fields, including fields from newer
            // producers, while publishing timestamp/outcome atomically.
            let mut value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&self.runtime_path)?)?;
            value["last_completed_hook_event_at"] =
                serde_json::to_value(gwt_core::timestamp::UtcTimestamp::now())?;
            value["last_completed_hook_outcome"] = serde_json::to_value(outcome)?;
            if let Some(mut observation) = self.observation.clone() {
                if self.certified.get() && self.exact.is_some() {
                    observation.outcome = Some(outcome);
                    value["current_hook_event"] = serde_json::to_value(observation)?;
                } else {
                    value
                        .as_object_mut()
                        .expect("runtime object")
                        .remove("current_hook_event");
                }
            }
            let bytes = serde_json::to_vec_pretty(&value)?;
            gwt_github::cache::write_atomic(&self.runtime_path, &bytes)
        });
    }
}

#[cfg(test)]
fn record_hook_event_completed_from_env() {
    let Some(path) =
        gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV).map(PathBuf::from)
    else {
        return;
    };
    let Some(session) = current_session_from_env(&sessions_dir_for_runtime_path(&path)) else {
        return;
    };
    if let Some(context) = capture_hook_completion(&session.worktree_path) {
        context.record(gwt_agent::session::HookCompletionOutcome::Normal);
    }
}

/// The Issue linked to the current managed session, when its metadata is
/// readable. Used to name the report target of a hook failure (Issue #3541).
pub(crate) fn linked_issue_from_env() -> Option<u64> {
    let gwt_session_id = GwtSessionId::from_env()?;
    let sessions_dir = gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV)
        .map(PathBuf::from)
        .map(|path| sessions_dir_for_runtime_path(&path))
        .unwrap_or_else(gwt_core::paths::gwt_sessions_dir);
    current_session_for_id(&sessions_dir, &gwt_session_id)?.linked_issue_number
}

fn pending_discussion_for_session(
    sessions_dir: &Path,
    session_id: &str,
) -> io::Result<Option<PendingDiscussionResume>> {
    let session = Session::load_and_migrate(&sessions_dir.join(format!("{session_id}.toml")))?;
    load_pending_resume(&session.worktree_path)
}

fn current_session_from_env(sessions_dir: &Path) -> Option<Session> {
    let session_id = GwtSessionId::from_env()?;
    current_session_for_id(sessions_dir, &session_id)
}

fn current_session_for_id(sessions_dir: &Path, gwt_session_id: &GwtSessionId) -> Option<Session> {
    let path = sessions_dir.join(format!("{}.toml", gwt_session_id.as_str()));
    if !path.exists() {
        return None;
    }
    match Session::load_and_migrate(&path) {
        Ok(session) => Some(session),
        Err(error) => {
            crate::cli::hook::diagnostics::stderr_line(format_args!(
                "gwtd hook runtime-state: failed to load session metadata {}: {error}",
                path.display()
            ));
            None
        }
    }
}

#[cfg(test)]
fn sync_agent_session_id(
    sessions_dir: &Path,
    gwt_session_id: &GwtSessionId,
    agent_session_id: &HookSessionId,
) -> io::Result<()> {
    persist_agent_session_id(
        sessions_dir,
        gwt_session_id.as_str(),
        agent_session_id.as_str(),
    )
}

fn agent_session_id_needs_sync(
    session: Option<&Session>,
    agent_session_id: &HookSessionId,
) -> bool {
    session.and_then(Session::exact_resume_session_id) != Some(agent_session_id.as_str())
}

fn validated_hook_agent_session_id(
    event: &str,
    gwt_session_id: &GwtSessionId,
    session: Option<&Session>,
    hook_event: Option<&RawHookEvent>,
) -> Result<Option<HookSessionId>, HookError> {
    match resolve_hook_agent_session_id(session, hook_event) {
        HookAgentSessionId::Provided(session_id) => Ok(Some(session_id)),
        HookAgentSessionId::MissingRequiredForCodex => {
            // Fail open, mirroring daemon_runtime::live_event_agent_session_id.
            // Codex omits a usable session_id on tool-use events (PreToolUse /
            // PostToolUse), but the id was already captured at SessionStart and
            // persisted in the session .toml. Returning Ok(None) skips
            // sync_agent_session_id (so the persisted id is preserved and the
            // "agent-session" placeholder is never written) while the caller
            // still writes runtime state and records the hook event. Failing
            // closed here surfaces "hook exited with code 1" to the user on
            // every tool call for no functional gain. Only warn when there is
            // genuinely no persisted id to fall back to.
            if session.and_then(Session::exact_resume_session_id).is_none() {
                log_missing_codex_hook_session_id(event, gwt_session_id, session, hook_event);
            }
            Ok(None)
        }
        HookAgentSessionId::MissingOptional => Ok(None),
    }
}

fn log_missing_codex_hook_session_id(
    event: &str,
    gwt_session_id: &GwtSessionId,
    session: Option<&Session>,
    hook_event: Option<&RawHookEvent>,
) {
    let persisted_agent_session_id = session
        .and_then(gwt_agent::Session::exact_resume_session_id)
        .unwrap_or("-");
    let tool_name = hook_event.and_then(RawHookEvent::tool_name).unwrap_or("-");
    crate::cli::hook::diagnostics::stderr_line(format_args!(
        "gwtd hook runtime-state: missing Codex hook session_id event={event} gwt_session_id={} persisted_agent_session_id={persisted_agent_session_id} tool_name={tool_name}",
        gwt_session_id.as_str()
    ));
}

fn log_session_metadata_error(action: &str, gwt_session_id: &GwtSessionId, error: &io::Error) {
    crate::cli::hook::diagnostics::stderr_line(format_args!(
        "gwtd hook runtime-state: failed to {action} session metadata gwt_session_id={}: {error}",
        gwt_session_id.as_str()
    ));
}

#[cfg(test)]
fn sync_coordination_for_session(_session: &Session, _event: &str) {}

/// Production entry point. Reads `$GWT_SESSION_RUNTIME_PATH` and delegates
/// to [`write_for_event`]. An unset env var is a silent no-op so that
/// sessions launched outside of gwt (e.g. a raw `claude` invocation) are
/// not broken by a hook we shipped.
pub fn handle(event: &str) -> Result<(), HookError> {
    if gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV).is_none() {
        return Ok(());
    }
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    handle_with_input(event, &input)
}

pub fn handle_with_input(event: &str, input: &str) -> Result<(), HookError> {
    handle_with_input_prepared(event, input).map(|_| ())
}

pub(crate) fn handle_with_input_prepared(
    event: &str,
    input: &str,
) -> Result<Option<Session>, HookError> {
    handle_with_input_inner(event, input, None)
}

pub(crate) fn handle_with_input_owned(
    event: &str,
    input: &str,
    completion: Option<&HookCompletionContext>,
) -> Result<Option<Session>, HookError> {
    if let Some(completion) = completion {
        completion.runtime_published.set(false);
        completion.certified.set(false);
        handle_with_input_inner(event, input, Some(completion))
    } else {
        // Preserve parsing and the supplied SessionStart identity postcondition,
        // but never downgrade an unknown aggregate source to a legacy writer.
        let hook_event = RawHookEvent::read_from_str(input)?;
        let Some(path) = gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV) else {
            return Ok(None);
        };
        let path = PathBuf::from(path);
        let id = GwtSessionId::required_from_env(event)?;
        let session = current_session_for_id(&sessions_dir_for_runtime_path(&path), &id);
        let provider =
            validated_hook_agent_session_id(event, &id, session.as_ref(), hook_event.as_ref())?;
        validate_persisted_session_start(event, &id, provider.as_ref(), session.as_ref())?;
        // Retain runtime-state I/O diagnostics without writing or certifying
        // an unknown source. A missing sidecar remains a no-op.
        match std::fs::read(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(session)
    }
}

/// The tool call an event is about, and what goes on after a turn.
fn said_by_hook(event: Option<&RawHookEvent>) -> (Option<&str>, Option<bool>) {
    event.map_or((None, None), |event| {
        (event.tool_use_id(), event.left_work_going())
    })
}

fn handle_with_input_inner(
    event: &str,
    input: &str,
    completion: Option<&HookCompletionContext>,
) -> Result<Option<Session>, HookError> {
    let Some(runtime_path) = gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV) else {
        return Ok(None);
    };
    let runtime_path = PathBuf::from(runtime_path);
    let hook_event = if input.trim().is_empty() {
        None
    } else {
        RawHookEvent::read_from_str(input)?
    };
    let sessions_dir = sessions_dir_for_runtime_path(&runtime_path);
    let gwt_session_id = GwtSessionId::required_from_env(event)?;
    let mut session = timed_substage(event, "runtime-state/session-load", || {
        current_session_for_id(&sessions_dir, &gwt_session_id)
    });
    let agent_session_id = validated_hook_agent_session_id(
        event,
        &gwt_session_id,
        session.as_ref(),
        hook_event.as_ref(),
    )?;
    if let Some(completion) = completion {
        if runtime_path != completion.runtime_path
            || gwt_session_id.as_str() != completion.session_id
        {
            return Ok(None);
        }
        // Issue #7142: profile the owned publication, which carries the
        // Session/runtime leases and identity re-proof before the live notice.
        let published = timed_substage(event, "runtime-state/completion-publish", || {
            completion.with_current_runtime(true, |current, _| {
                let persisted = persist_hook_metadata(
                    &sessions_dir,
                    &gwt_session_id,
                    event,
                    agent_session_id.as_ref(),
                    current,
                    true,
                );
                let (prepared, metadata_saved) = match persisted {
                    Ok(prepared) => (prepared, true),
                    Err(error) => {
                        log_session_metadata_error(
                            "record hook metadata for",
                            &gwt_session_id,
                            &error,
                        );
                        if event == "SessionStart" && agent_session_id.is_some() {
                            return Err(error);
                        }
                        (current.clone(), false)
                    }
                };
                validate_persisted_session_start(
                    event,
                    &gwt_session_id,
                    agent_session_id.as_ref(),
                    Some(&prepared),
                )
                .map_err(io::Error::other)?;
                let pending = load_pending_resume(&prepared.worktree_path).ok().flatten();
                let status = status_for_event(event)
                    .ok_or_else(|| io::Error::other(format!("invalid hook event: {event}")))?;
                write_state_with_left_work(
                    &runtime_path,
                    event,
                    status,
                    pending,
                    said_by_hook(hook_event.as_ref()),
                    completion.observation.as_ref(),
                )
                .map_err(io::Error::other)?;
                Ok((prepared, metadata_saved))
            })
        });
        return completion.accept_runtime_publication(published);
    }
    if session.is_some() {
        let persisted = timed_substage(event, "runtime-state/session-metadata", || {
            persist_hook_metadata(
                &sessions_dir,
                &gwt_session_id,
                event,
                agent_session_id.as_ref(),
                session.as_ref().expect("present Session"),
                false,
            )
        });
        match persisted {
            Ok(updated) => session = Some(updated),
            Err(error) => {
                log_session_metadata_error("record hook metadata for", &gwt_session_id, &error);
                if event == "SessionStart" && agent_session_id.is_some() {
                    return Err(error.into());
                }
            }
        }
    }

    validate_persisted_session_start(
        event,
        &gwt_session_id,
        agent_session_id.as_ref(),
        session.as_ref(),
    )?;

    let pending_discussion = timed_substage(event, "runtime-state/pending-resume", || {
        session
            .as_ref()
            .and_then(|session| load_pending_resume(&session.worktree_path).ok().flatten())
    });
    timed_substage(event, "runtime-state/state-write", || {
        let status =
            status_for_event(event).ok_or_else(|| HookError::InvalidEvent(event.to_string()))?;
        let _writer = gwt_agent::session::runtime_writer_lease(&runtime_path)?;
        let _publication = gwt_agent::session::runtime_publication_lease(&runtime_path)?;
        write_state_with_left_work(
            &runtime_path,
            event,
            status,
            pending_discussion,
            said_by_hook(hook_event.as_ref()),
            None,
        )
    })
    .map(|_| session)
}

fn persist_hook_metadata(
    sessions: &Path,
    id: &GwtSessionId,
    event: &str,
    provider: Option<&HookSessionId>,
    session: &Session,
    under_lease: bool,
) -> io::Result<Session> {
    let root = session.project_state_root.is_none().then(|| {
        crate::agent_project_state::canonical_project_state_root_for_session(
            session,
            &session.worktree_path,
        )
    });
    let provider = provider.filter(|provider| {
        event == "SessionStart" || agent_session_id_needs_sync(Some(session), provider)
    });
    if under_lease {
        gwt_agent::session::persist_session_hook_metadata_under_lease(
            sessions,
            id.as_str(),
            event,
            provider.map(HookSessionId::as_str),
            root.as_deref(),
        )
    } else {
        persist_session_hook_metadata_with_wait(
            sessions,
            id.as_str(),
            event,
            provider.map(HookSessionId::as_str),
            root.as_deref(),
            if event == "SessionStart" && provider.is_some() {
                SESSION_START_METADATA_LEASE_WAIT
            } else {
                HOOK_SESSION_METADATA_LEASE_WAIT
            },
        )
    }
}

fn validate_persisted_session_start(
    event: &str,
    id: &GwtSessionId,
    provider: Option<&HookSessionId>,
    session: Option<&Session>,
) -> Result<(), HookError> {
    if event == "SessionStart"
        && provider.is_some_and(|expected| {
            session.and_then(Session::exact_resume_session_id) != Some(expected.as_str())
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            session_start_persisted_id_missing_message(id.as_str()),
        )
        .into());
    }
    Ok(())
}

/// Time one `runtime-state` substage into the opt-in hook profile.
///
/// Issue #3777: the aggregate `runtime-state` record hides which of the two
/// durable writes, the Session read, or the pending-resume read consumes the
/// UserPromptSubmit budget, and the slow mode only reproduces on Windows CI.
/// The handler names stay on the content-free allowlist in [`super::diagnostics`].
fn timed_substage<T>(event: &str, handler: &'static str, work: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let value = work();
    super::diagnostics::record_handler_duration(event, handler, started.elapsed(), "ok");
    value
}

pub(crate) fn session_start_agent_session_diagnostic(input: &str) -> Option<String> {
    let runtime_path = gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV)?;
    let runtime_path = PathBuf::from(runtime_path);
    let sessions_dir = sessions_dir_for_runtime_path(&runtime_path);
    let gwt_session_id = GwtSessionId::from_env()?;
    let hook_event = match RawHookEvent::read_from_str(input) {
        Ok(event) => event,
        Err(_) => return None,
    };
    let session = current_session_for_id(&sessions_dir, &gwt_session_id);
    match resolve_hook_agent_session_id(session.as_ref(), hook_event.as_ref()) {
        HookAgentSessionId::Provided(expected) => {
            let Some(session) = current_session_for_id(&sessions_dir, &gwt_session_id) else {
                return Some(session_start_persisted_id_missing_message(
                    gwt_session_id.as_str(),
                ));
            };
            if session.exact_resume_session_id() == Some(expected.as_str()) {
                None
            } else {
                Some(session_start_persisted_id_missing_message(
                    gwt_session_id.as_str(),
                ))
            }
        }
        HookAgentSessionId::MissingRequiredForCodex | HookAgentSessionId::MissingOptional => Some(
            session_start_provider_id_missing_message(gwt_session_id.as_str()),
        ),
    }
}

fn session_start_provider_id_missing_message(gwt_session_id: &str) -> String {
    format!(
        "gwt could not associate this agent session because SessionStart did not include a provider session id.\n\
\n\
GWT session: {gwt_session_id}\n\
Expected: Claude Code / Codex SessionStart must provide a concrete provider session id so gwt can persist it as agent_session_id and session_history.\n\
Impact: this Work cannot be treated as resumable until the provider session id is captured."
    )
}

fn session_start_persisted_id_missing_message(gwt_session_id: &str) -> String {
    format!(
        "gwt could not associate this agent session because the provider session id from SessionStart was not persisted into session metadata.\n\
\n\
GWT session: {gwt_session_id}\n\
Expected: SessionStart should write agent_session_id and session_history before Workspace registration.\n\
Impact: this Work cannot be treated as resumable until session metadata is repaired."
    )
}

pub fn record_completed_stop_from_env() -> Result<(), HookError> {
    let Some(gwt_session_id) = GwtSessionId::from_env() else {
        return Ok(());
    };
    let sessions_dir = gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV)
        .map(PathBuf::from)
        .map(|path| sessions_dir_for_runtime_path(&path))
        .unwrap_or_else(gwt_core::paths::gwt_sessions_dir);
    if let Err(error) =
        gwt_agent::persist_session_completed_stop(&sessions_dir, gwt_session_id.as_str())
    {
        log_session_metadata_error("record completed Stop for", &gwt_session_id, &error);
    }
    Ok(())
}

pub fn record_blocked_stop_from_env() -> Result<(), HookError> {
    let Some(gwt_session_id) = GwtSessionId::from_env() else {
        return Ok(());
    };
    let Some(runtime_path) = gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV) else {
        return Ok(());
    };
    let runtime_path = PathBuf::from(runtime_path);
    let sessions_dir = sessions_dir_for_runtime_path(&runtime_path);
    let session = current_session_for_id(&sessions_dir, &gwt_session_id);
    if session.is_some() {
        if let Err(error) = gwt_agent::update_session_if_changed(
            &sessions_dir,
            gwt_session_id.as_str(),
            |session| {
                session.record_hook_status(AgentStatus::Running);
                Ok(())
            },
        ) {
            log_session_metadata_error("restore blocked Stop status for", &gwt_session_id, &error);
        }
    }
    let pending_discussion = session.as_ref().and_then(|session| {
        pending_discussion_for_session(&sessions_dir, &session.id)
            .ok()
            .flatten()
    });
    write_state_with_status(&runtime_path, "Stop", "Running", pending_discussion, None)
}

fn sessions_dir_for_runtime_path(runtime_path: &Path) -> PathBuf {
    gwt_agent::sessions_dir_from_runtime_path(runtime_path)
        .unwrap_or_else(gwt_core::paths::gwt_sessions_dir)
}

#[cfg(test)]
mod tests {
    use fs2::FileExt;
    use gwt_agent::{AgentId, Session, GWT_SESSION_ID_ENV};
    use gwt_core::coordination::{coordination_events_segments_dir, load_snapshot};
    use gwt_core::test_support::ScopedEnvOverride;
    use std::fs::OpenOptions;
    use std::time::Duration;

    use super::*;

    fn env_lock() -> gwt_core::test_support::EnvLockGuard {
        crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn runtime_state_env_lock_shares_crate_wide_env_lock() {
        let global = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (tx, rx) = std::sync::mpsc::channel();

        let handle = std::thread::spawn(move || {
            started_tx.send(()).expect("send lock attempt started");
            let _lock = env_lock();
            tx.send(()).expect("send lock acquired");
        });

        gwt_core::test_support::recv_event(&started_rx, "the env lock probe thread starting");
        assert!(
            // test-hygiene: allow-wall-clock-deadline Observes that the probe has not acquired the lock this thread holds; a slow probe only lengthens the absence, so load cannot fail it.
            rx.recv_timeout(Duration::from_millis(50)).is_err(), // test-hygiene: allow-short-duration Negative observation window; a longer window only slows the test.
            "runtime_state tests must wait on the crate-wide env lock"
        );
        drop(global);
        handle.join().expect("env lock probe thread");
    }

    fn assert_no_board_entries_or_events(root: &std::path::Path) {
        let snapshot = load_snapshot(root).unwrap();
        assert!(snapshot.board.entries.is_empty());
        let event_lines = std::fs::read_dir(coordination_events_segments_dir(root))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
            .map(|entry| {
                std::fs::read_to_string(entry.path())
                    .unwrap()
                    .lines()
                    .count()
            })
            .sum::<usize>();
        assert_eq!(event_lines, 0);
    }

    #[test]
    fn pending_discussion_for_session_reads_active_discussion_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let worktree = dir.path().join("wt-feature");
        let discussion_path = gwt_core::paths::gwt_repo_local_discussions_path(&worktree);
        std::fs::create_dir_all(discussion_path.parent().unwrap()).unwrap();
        std::fs::write(
            discussion_path,
            r#"## Discussion TODO

### Proposal A - Hook-driven resume [active]
- Summary:
- Open Questions:
- Dependency Checks:
- Deferred Decisions:
- Next Question: Should SessionStart surface the proposal?
- Promotable Changes:
"#,
        )
        .unwrap();

        let session = Session::new(&worktree, "feature", AgentId::Codex);
        session.save(&sessions_dir).unwrap();

        let pending = pending_discussion_for_session(&sessions_dir, &session.id).unwrap();

        assert_eq!(
            pending,
            Some(PendingDiscussionResume {
                proposal_label: "Proposal A".to_string(),
                proposal_title: "Hook-driven resume".to_string(),
                next_question: Some("Should SessionStart surface the proposal?".to_string()),
            })
        );
    }

    #[test]
    fn write_for_event_with_pending_discussion_persists_resume_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime-state.json");

        write_for_event_with_pending_discussion(
            &path,
            "Stop",
            Some(PendingDiscussionResume {
                proposal_label: "Proposal A".to_string(),
                proposal_title: "Hook-driven resume".to_string(),
                next_question: Some("Should SessionStart surface the proposal?".to_string()),
            }),
        )
        .unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        let state: RuntimeState = serde_json::from_str(&raw).unwrap();
        assert_eq!(state.status, "Idle");
        assert_eq!(state.source_event, "Stop");
        assert_eq!(
            state.pending_discussion,
            Some(PendingDiscussionResume {
                proposal_label: "Proposal A".to_string(),
                proposal_title: "Hook-driven resume".to_string(),
                next_question: Some("Should SessionStart surface the proposal?".to_string()),
            })
        );
    }

    #[test]
    fn hook_runtime_update_preserves_exact_execution_proof_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime-state.json");
        let mut session = Session::new(dir.path(), "work/issue-3547", AgentId::Codex);
        session.project_state_root = Some(dir.path().to_path_buf());
        session.repo_hash = Some("repo-hook-proof".to_string());
        session.linked_issue_number = Some(3547);
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: "repo-hook-proof".to_string(),
            owner_kind: "issue".to_string(),
            owner_number: 3547,
            identity: gwt_agent::ExecutionBindingIdentity {
                generation_id: "generation-hook-proof".to_string(),
                binding_id: "binding-hook-proof".to_string(),
                ledger_head_hash: "head-hook-proof".to_string(),
            },
            capability_generation: 3,
        };
        session.set_execution_binding(Some(binding)).unwrap();
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let mut runtime =
            gwt_agent::SessionRuntimeState::for_execution(AgentStatus::Running, &identity, 41);
        runtime.host_started_at = Some(1_000);
        runtime.child_pid = Some(4_242);
        runtime.child_started_at = Some(2_000);
        runtime.save(&path).unwrap();

        write_for_event_with_pending_discussion(&path, "Stop", None).unwrap();

        let updated = gwt_agent::SessionRuntimeState::load(&path).unwrap();
        assert_eq!(updated.execution_identity.as_ref(), Some(&identity));
        assert_eq!(updated.runtime_incarnation, Some(41));
        // Issue #4643: the PTY child identity is the only sidecar-local
        // evidence that the launch has ended; a hook event must not erase it.
        assert_eq!(updated.host_started_at, Some(1_000));
        assert_eq!(updated.child_pid, Some(4_242));
        assert_eq!(updated.child_started_at, Some(2_000));
        assert_eq!(updated.source_event.as_deref(), Some("Stop"));
    }

    #[test]
    fn owned_hook_current_completion_requires_its_own_successful_runtime_step() {
        use gwt_agent::session::HookCompletionOutcome::{Blocked, Normal};
        super::super::health::browser_preflight_tests::with_source(
            |input, session, path, original| {
                let sessions = gwt_core::paths::gwt_sessions_dir();
                let session_path = sessions.join(format!("{}.toml", session.id));
                let session_before = std::fs::read(&session_path).unwrap();
                let early = begin_hook_event(&input.worktree_root, "PreToolUse", "{}").unwrap();
                let pending = SessionRuntimeState::load(path).unwrap();
                assert_eq!(pending.status, original.status);
                assert_eq!(pending.active_tool_calls, original.active_tool_calls);
                assert_eq!(std::fs::read(&session_path).unwrap(), session_before);
                assert!(!pending.is_current_normal_stop());
                early.record(Blocked);
                let denied = SessionRuntimeState::load(path).unwrap();
                assert!(denied.current_hook_event.is_none());
                assert_eq!(denied.last_completed_hook_outcome, Some(Blocked));

                let normal = begin_hook_event(&input.worktree_root, "Stop", "{}").unwrap();
                handle_with_input_owned("Stop", "{}", Some(&normal)).unwrap();
                normal.finish_stop(false).unwrap();
                let replay = normal.clone();
                normal.record(Normal);
                assert!(SessionRuntimeState::load(path)
                    .unwrap()
                    .is_current_normal_stop());
                let completed = std::fs::read(path).unwrap();
                replay.record(Normal);
                assert_eq!(
                    std::fs::read(path).unwrap(),
                    completed,
                    "duplicate output is a raw no-op"
                );

                let a = begin_hook_event(&input.worktree_root, "Stop", "{}").unwrap();
                let b = begin_hook_event(&input.worktree_root, "Stop", "{}").unwrap();
                handle_with_input_owned("Stop", "{}", Some(&b)).unwrap();
                let newer_runtime = std::fs::read(path).unwrap();
                let newer_session = std::fs::read(&session_path).unwrap();
                assert!(handle_with_input_owned("Stop", "{}", Some(&a))
                    .unwrap()
                    .is_none());
                assert!(a.finish_stop(false).unwrap().is_none());
                assert!(a.finish_stop(true).unwrap().is_none());
                assert!(!a.runtime_was_published());
                a.record(Blocked);
                assert_eq!(std::fs::read(path).unwrap(), newer_runtime);
                assert_eq!(std::fs::read(&session_path).unwrap(), newer_session);
                b.record(Normal);
                assert!(SessionRuntimeState::load(path)
                    .unwrap()
                    .is_current_normal_stop());

                write_for_event(path, "PostToolUse").unwrap();
                let raw = SessionRuntimeState::load(path).unwrap();
                assert!(raw.current_hook_event.is_none());
                assert_eq!(raw.last_completed_hook_outcome, Some(Normal));
            },
        );
    }

    fn raw_monitor_input_fences_hook(pending: bool, test_name: &str) {
        use gwt_agent::session::HookCompletionOutcome::Normal;
        use std::sync::{atomic::AtomicBool, Arc, Mutex, RwLock};

        let wait_for = |path: &Path| {
            // test-hygiene: allow-wall-clock-deadline Markers establish ordering; this only bounds a missing child.
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while !path.exists() {
                assert!(
                    // test-hygiene: allow-wall-clock-deadline Markers establish ordering; bound a missing child.
                    std::time::Instant::now() < deadline,
                    "missing actor marker: {path:?}"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        if let Some(directory) = std::env::var_os("GWT_TEST_RAW_MONITOR_HOOK_ACTOR") {
            let directory = PathBuf::from(directory);
            wait_for(&directory.join("go"));
            let sessions = gwt_core::paths::gwt_sessions_dir();
            let id = GwtSessionId::from_env().unwrap();
            let session = Session::load(&sessions.join(format!("{}.toml", id.as_str()))).unwrap();
            let completion = begin_hook_event(&session.worktree_path, "Stop", "{}").unwrap();
            assert!(handle_with_input_owned("Stop", "{}", Some(&completion))
                .unwrap()
                .is_some());
            let pending_completion = if pending {
                Some(completion)
            } else {
                completion.finish_stop(false).unwrap();
                completion.record(Normal);
                None
            };
            std::fs::write(directory.join("ready"), b"").unwrap();
            wait_for(&directory.join("complete"));
            if let Some(completion) = pending_completion {
                assert!(completion.finish_stop(false).unwrap().is_none());
                completion.record(Normal);
            } else {
                let successor = begin_hook_event(&session.worktree_path, "Stop", "{}").unwrap();
                handle_with_input_owned("Stop", "{}", Some(&successor)).unwrap();
                successor.finish_stop(false).unwrap();
                successor.record(Normal);
            }
            std::fs::write(directory.join("done"), b"").unwrap();
            return;
        }

        super::super::health::browser_preflight_tests::with_source(
            |input, session, path, original| {
                let directory = path.parent().unwrap().join("raw-monitor-hook-actor");
                std::fs::create_dir(&directory).unwrap();
                let home = gwt_core::test_support::gwt_home_override().unwrap();
                let handle = Arc::new(
                    gwt_terminal::PtyHandle::spawn(gwt_terminal::pty::SpawnConfig {
                        command: std::env::current_exe()
                            .unwrap()
                            .to_string_lossy()
                            .into_owned(),
                        args: vec!["--exact".into(), test_name.into(), "--nocapture".into()],
                        cols: 80,
                        rows: 24,
                        env: [
                            ("HOME".into(), home.to_string_lossy().into_owned()),
                            ("USERPROFILE".into(), home.to_string_lossy().into_owned()),
                            (GWT_SESSION_ID_ENV.into(), session.id.clone()),
                            (
                                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV.into(),
                                path.to_string_lossy().into_owned(),
                            ),
                            (
                                "GWT_TEST_RAW_MONITOR_HOOK_ACTOR".into(),
                                directory.to_string_lossy().into_owned(),
                            ),
                        ]
                        .into_iter()
                        .collect(),
                        remove_env: Vec::new(),
                        cwd: Some(input.worktree_root.clone()),
                    })
                    .unwrap(),
                );
                let mut runtime = original.clone();
                runtime.child_pid = handle.process_id();
                runtime.child_started_at = runtime
                    .child_pid
                    .and_then(crate::process::host_process_start_time);
                assert!(runtime.child_started_at.is_some());
                runtime.save(path).unwrap();
                let entry = Arc::new(crate::project_runtime::agent_dispatch::PtyWriterEntry {
                    project_key: gwt_core::paths::project_scope_hash(&input.worktree_root),
                    handle: handle.clone(),
                    current: Arc::new(AtomicBool::new(true)),
                    monitor_runtime: Some(
                        crate::monitor_duplicate_runtime::MonitorRuntimeRegistration {
                            window_id: "raw-monitor-source".into(),
                            session_id: session.id.clone(),
                            issue_number: session.linked_issue_number.unwrap(),
                            worktree_path: session.worktree_path.clone(),
                            project_root: input.worktree_root.clone(),
                            sessions_dir: gwt_core::paths::gwt_sessions_dir(),
                            incarnation: 17,
                            review_dispatch: false,
                        },
                    ),
                    pm_delivery_replay: Mutex::new(None),
                });
                let writers = Arc::new(RwLock::new(std::collections::HashMap::from([(
                    "raw-monitor-source".into(),
                    entry.clone(),
                )])));
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // With no terminal frontend, answer ConPTY's startup cursor query.
                    #[cfg(windows)]
                    handle.write_input(b"\x1b[1;1R").unwrap();
                    std::fs::write(directory.join("go"), b"").unwrap();
                    wait_for(&directory.join("ready"));
                    let before = std::fs::read(path).unwrap();
                    let observed: SessionRuntimeState = serde_json::from_slice(&before).unwrap();
                    assert_eq!(observed.is_current_normal_stop(), !pending);
                    assert!(observed.current_hook_event.is_some());
                    let session_path =
                        gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", session.id));
                    let session_before = std::fs::read(&session_path).unwrap();
                    let revision = handle.ordinary_input_revision().unwrap();
                    crate::project_runtime::agent_dispatch::write_current_raw_input(
                        &writers,
                        "raw-monitor-source",
                        &entry,
                        b"raw input\r\n",
                    )
                    .unwrap();
                    assert_eq!(handle.ordinary_input_revision(), Some(revision + 1));
                    assert!(!handle.has_unsent_user_input());
                    let invalidated = std::fs::read(path).unwrap();
                    let mut expected: serde_json::Value = serde_json::from_slice(&before).unwrap();
                    expected
                        .as_object_mut()
                        .unwrap()
                        .remove("current_hook_event");
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&invalidated).unwrap(),
                        expected,
                        "accepted raw input removes only current observation"
                    );
                    assert_eq!(std::fs::read(&session_path).unwrap(), session_before);
                    std::fs::write(directory.join("complete"), b"").unwrap();
                    wait_for(&directory.join("done"));
                    if pending {
                        assert_eq!(
                            std::fs::read(path).unwrap(),
                            invalidated,
                            "late Stop completion cannot restore current or change history"
                        );
                        assert_eq!(std::fs::read(&session_path).unwrap(), session_before);
                    } else {
                        let successor = SessionRuntimeState::load(path).unwrap();
                        assert!(successor.is_current_normal_stop());
                        assert_ne!(successor.current_hook_event, observed.current_hook_event);
                    }
                }));
                assert!(
                    crate::session_finalizer::kill_and_reap(&handle, "raw-monitor-source").unwrap()
                );
                handle.release_descriptors();
                if let Err(panic) = result {
                    std::panic::resume_unwind(panic);
                }
            },
        );
    }

    #[test]
    fn raw_monitor_input_invalidates_completed_stop_until_genuine_successor() {
        raw_monitor_input_fences_hook(false,
            "cli::hook::runtime_state::tests::raw_monitor_input_invalidates_completed_stop_until_genuine_successor");
    }

    #[test]
    fn raw_monitor_input_prevents_pending_stop_completion_from_restoring_current() {
        raw_monitor_input_fences_hook(true,
            "cli::hook::runtime_state::tests::raw_monitor_input_prevents_pending_stop_completion_from_restoring_current");
    }

    // Source-side acceptance callbacks below are not physical PTY delivery proof.
    #[test]
    fn monitor_prompt_acceptance_invalidates_completed_stop_until_a_new_hook() {
        use gwt_agent::session::HookCompletionOutcome::Normal;
        super::super::health::browser_preflight_tests::with_source(|input, session, path, _| {
            let sessions = gwt_core::paths::gwt_sessions_dir();
            let registration = crate::monitor_duplicate_runtime::MonitorRuntimeRegistration {
                window_id: "input-fence-source".into(),
                session_id: session.id.clone(),
                issue_number: session.linked_issue_number.unwrap(),
                worktree_path: session.worktree_path.clone(),
                project_root: input.worktree_root.clone(),
                sessions_dir: sessions.clone(),
                incarnation: 17,
                review_dispatch: false,
            };
            let normal = begin_hook_event(&input.worktree_root, "Stop", "{}").unwrap();
            handle_with_input_owned("Stop", "{}", Some(&normal)).unwrap();
            normal.finish_stop(false).unwrap();
            normal.record(Normal);
            assert!(SessionRuntimeState::load(path)
                .unwrap()
                .is_current_normal_stop());
            let session_path = sessions.join(format!("{}.toml", session.id));
            let session_before = std::fs::read(&session_path).unwrap();
            let mut expected: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            expected
                .as_object_mut()
                .unwrap()
                .remove("current_hook_event");
            let mut accepted = 0;
            crate::monitor_duplicate_runtime::with_monitor_prompt_acceptance(
                &registration,
                std::process::id(),
                None,
                || {
                    assert!(SessionRuntimeState::load(path)?
                        .current_hook_event
                        .is_none());
                    accepted += 1;
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(accepted, 1);
            assert!(!SessionRuntimeState::load(path)
                .unwrap()
                .is_current_normal_stop());
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap(),
                expected,
                "acceptance changes only current observation, preserving history, timestamps and identity",
            );
            assert_eq!(std::fs::read(&session_path).unwrap(), session_before);
            let invalidated = std::fs::read(path).unwrap();
            crate::monitor_duplicate_runtime::with_monitor_prompt_acceptance(
                &registration,
                std::process::id(),
                None,
                || Ok(()),
            )
            .unwrap();
            assert_eq!(
                std::fs::read(path).unwrap(),
                invalidated,
                "already-unknown current is a raw no-op"
            );
            let successor = begin_hook_event(&input.worktree_root, "Stop", "{}").unwrap();
            handle_with_input_owned("Stop", "{}", Some(&successor)).unwrap();
            successor.finish_stop(false).unwrap();
            successor.record(Normal);
            assert!(SessionRuntimeState::load(path)
                .unwrap()
                .is_current_normal_stop());
        });
    }

    #[test]
    fn monitor_prompt_acceptance_under_session_lease_fences_pending_stop_completion() {
        use gwt_agent::session::HookCompletionOutcome::Normal;
        super::super::health::browser_preflight_tests::with_source(|input, session, path, _| {
            let sessions = gwt_core::paths::gwt_sessions_dir();
            let registration = crate::monitor_duplicate_runtime::MonitorRuntimeRegistration {
                window_id: "input-fence-source".into(),
                session_id: session.id.clone(),
                issue_number: session.linked_issue_number.unwrap(),
                worktree_path: session.worktree_path.clone(),
                project_root: input.worktree_root.clone(),
                sessions_dir: sessions.clone(),
                incarnation: 17,
                review_dispatch: false,
            };
            let pending = begin_hook_event(&input.worktree_root, "Stop", "{}").unwrap();
            handle_with_input_owned("Stop", "{}", Some(&pending)).unwrap();
            assert!(pending.runtime_was_published());
            assert!(SessionRuntimeState::load(path)
                .unwrap()
                .current_hook_event
                .is_some());
            let mut accepted = false;
            gwt_agent::with_session_lease(&sessions, &session.id, |current| {
                let identity = gwt_agent::SessionExecutionIdentity::from_session(current)
                    .map_err(io::Error::other)?
                    .unwrap();
                crate::monitor_duplicate_runtime::with_monitor_prompt_acceptance(
                    &registration,
                    std::process::id(),
                    Some(
                        crate::monitor_duplicate_runtime::HeldMonitorPromptSession::Bound(
                            &identity,
                        ),
                    ),
                    || {
                        assert!(SessionRuntimeState::load(path)?
                            .current_hook_event
                            .is_none());
                        accepted = true;
                        Ok(())
                    },
                )
            })
            .unwrap();
            assert!(accepted);
            let after_acceptance = std::fs::read(path).unwrap();
            let session_path = sessions.join(format!("{}.toml", session.id));
            let session_after_acceptance = std::fs::read(&session_path).unwrap();
            assert!(pending.finish_stop(false).unwrap().is_none());
            pending.record(Normal);
            assert_eq!(
                std::fs::read(path).unwrap(),
                after_acceptance,
                "old completion cannot restore current or rewrite history"
            );
            assert_eq!(
                std::fs::read(&session_path).unwrap(),
                session_after_acceptance
            );
            assert!(!SessionRuntimeState::load(path)
                .unwrap()
                .is_current_normal_stop());
            let successor = begin_hook_event(&input.worktree_root, "Stop", "{}").unwrap();
            handle_with_input_owned("Stop", "{}", Some(&successor)).unwrap();
            successor.finish_stop(false).unwrap();
            successor.record(Normal);
            assert!(SessionRuntimeState::load(path)
                .unwrap()
                .is_current_normal_stop());
        });
    }

    #[test]
    fn monitor_prompt_acceptance_preserves_input_capable_unbound_resume() {
        super::super::health::browser_preflight_tests::with_source(
            |input, session, _, original| {
                let sessions = gwt_core::paths::gwt_sessions_dir();
                let mut unbound =
                    Session::new(&session.worktree_path, &session.branch, AgentId::Codex);
                unbound.linked_issue_number = session.linked_issue_number;
                unbound.agent_session_id = Some("native-unbound-resume".into());
                unbound.launch_route = gwt_agent::LaunchRoute::Autonomous;
                unbound.save(&sessions).unwrap();
                let path = gwt_agent::runtime_state_path(&sessions, &unbound.id);
                let mut runtime = original.clone();
                runtime.execution_identity = None;
                runtime.save(&path).unwrap();
                let registration = crate::monitor_duplicate_runtime::MonitorRuntimeRegistration {
                    window_id: "unbound-input-source".into(),
                    session_id: unbound.id.clone(),
                    issue_number: unbound.linked_issue_number.unwrap(),
                    worktree_path: unbound.worktree_path.clone(),
                    project_root: input.worktree_root.clone(),
                    sessions_dir: sessions.clone(),
                    incarnation: 17,
                    review_dispatch: false,
                };
                let before = std::fs::read(&path).unwrap();
                let session_path = sessions.join(format!("{}.toml", unbound.id));
                let session_before = std::fs::read(&session_path).unwrap();
                let mut accepted = false;
                crate::monitor_duplicate_runtime::with_monitor_prompt_acceptance(
                    &registration,
                    std::process::id(),
                    None,
                    || {
                        accepted = true;
                        Ok(())
                    },
                )
                .expect("unbound Resume remains input-capable and cannot authorize Switch");
                assert!(accepted);
                gwt_agent::with_session_lease(&sessions, &unbound.id, |current| {
                    crate::monitor_duplicate_runtime::with_monitor_prompt_acceptance(
                        &registration,
                        std::process::id(),
                        Some(
                            crate::monitor_duplicate_runtime::HeldMonitorPromptSession::Unbound(
                                current,
                            ),
                        ),
                        || Ok(()),
                    )
                })
                .expect("the matching unbound exclusion is reused without nested acquisition");
                assert_eq!(std::fs::read(&path).unwrap(), before);
                assert_eq!(std::fs::read(&session_path).unwrap(), session_before);
            },
        );
    }

    #[test]
    fn four_owned_hooks_publish_after_contended_session_leases_during_pm_reads() {
        use gwt_core::operation_deadline::{
            NamedFileLock, ScopedNamedLockContentionObserver, ScopedOperationClock,
            ScopedOperationDeadline,
        };
        use std::sync::{mpsc, Barrier};

        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        let agents: Vec<_> = [
            "PreToolUse",
            "PostToolUse",
            "UserPromptSubmit",
            "PreToolUse",
        ]
        .into_iter()
        .map(|event| {
            let session = Session::new(dir.path(), "feature/demo", AgentId::ClaudeCode);
            session.save(&sessions).unwrap();
            let runtime_path = gwt_agent::runtime_state_path(&sessions, &session.id);
            let observation =
                gwt_agent::session::CurrentHookEventObservation::pending(event).unwrap();
            write_state_under_runtime_leases(
                &runtime_path,
                "PreToolUse",
                "Running",
                None,
                Some("prior"),
                Some(&observation),
            )
            .unwrap();
            HookCompletionContext {
                sessions_dir: sessions.clone(),
                session_id: session.id,
                runtime_path,
                worktree: dir.path().to_path_buf(),
                exact: None,
                native: None,
                observation: Some(observation),
                before: None,
                pending_bound: Cell::new(true),
                begin_succeeded: Cell::new(true),
                runtime_published: Cell::new(false),
                certified: Cell::new(false),
                ordinary_unbound: true,
                initially_missing: false,
            }
        })
        .collect();
        let session_paths: Vec<_> = agents
            .iter()
            .map(|hook| sessions.join(format!("{}.toml", hook.session_id)))
            .collect();
        let start_hooks = Barrier::new(agents.len());
        let held_hooks: Vec<_> = agents
            .into_iter()
            .map(|hook| {
                let lock_path = sessions.join(format!(".{}.lock", hook.session_id));
                let holder = NamedFileLock::acquire(&lock_path, "session metadata update").unwrap();
                (hook, lock_path, holder)
            })
            .collect();
        let (poll_pm, reads) = mpsc::channel::<mpsc::Sender<()>>();
        let read_sessions = |poll_pm: &mpsc::Sender<_>| {
            let (done, seen) = mpsc::channel();
            poll_pm.send(done).unwrap();
            seen.recv().unwrap();
        };
        let results = std::thread::scope(|scope| {
            scope.spawn(move || {
                for finished in reads {
                    // Monitor status reads the same atomic Session snapshots while
                    // the writers hold their leases.
                    for path in &session_paths {
                        assert!(matches!(
                            gwt_agent::session::inspect_session_path(path),
                            gwt_agent::SessionPathState::Present(_)
                        ));
                    }
                    finished.send(()).unwrap();
                }
            });
            let workers = held_hooks
                .into_iter()
                .map(|(hook, lock_path, holder)| {
                    let poll_pm = poll_pm.clone();
                    let start_hooks = &start_hooks;
                    scope.spawn(move || {
                        start_hooks.wait();
                        read_sessions(&poll_pm);
                        let start = gwt_core::operation_deadline::now();
                        let _clock = ScopedOperationClock::set(start);
                        let event = hook.observation.as_ref().unwrap().event.as_str();
                        let _deadline = (event == "UserPromptSubmit").then(|| {
                            ScopedOperationDeadline::enter(
                                start + super::super::event_dispatcher::USER_PROMPT_SUBMIT_HOOK_DEADLINE,
                            )
                        });
                        let advanced_clock = std::rc::Rc::new(Cell::new(None));
                        let after_contention = advanced_clock.clone();
                        let _observer = ScopedNamedLockContentionObserver::set(&lock_path, move || {
                            read_sessions(&poll_pm);
                            // Release only after the failed 25ms window and within
                            // the aggregate prompt's existing 200ms deadline.
                            after_contention.set(Some(ScopedOperationClock::set(
                                start + Duration::from_millis(100),
                            )));
                            drop(holder);
                        });
                        let result = hook.with_current_runtime(true, |session, _| {
                            let session = gwt_agent::session::persist_session_hook_metadata_under_lease(
                                &hook.sessions_dir,
                                &session.id,
                                event,
                                None,
                                None,
                            )?;
                            let tool = if event == "PostToolUse" { "prior" } else { "next" };
                            write_state_under_runtime_leases(
                                &hook.runtime_path,
                                event,
                                "Running",
                                None,
                                Some(tool),
                                hook.observation.as_ref(),
                            )
                            .map_err(io::Error::other)?;
                            Ok((session, true))
                        });
                        let published = hook.accept_runtime_publication(result)?;
                        assert_eq!(
                            published.unwrap().last_hook_event.as_deref(),
                            Some(event)
                        );
                        let runtime = SessionRuntimeState::load(&hook.runtime_path)?;
                        assert_eq!(runtime.source_event.as_deref(), Some(event));
                        let calls = runtime.active_tool_calls.unwrap();
                        assert_eq!(calls.contains("prior"), event != "PostToolUse");
                        assert_eq!(calls.contains("next"), event == "PreToolUse");
                        drop(advanced_clock.take());
                        Ok::<(), HookError>(())
                    })
                })
                .collect::<Vec<_>>();
            drop(poll_pm);
            workers
                .into_iter()
                .map(|worker| worker.join())
                .collect::<Vec<_>>()
        });
        for result in results {
            result.unwrap().unwrap();
        }
    }

    #[test]
    fn tool_hooks_publish_after_observed_pr_mutation_lease_hold() {
        use gwt_core::operation_deadline::{
            ScopedNamedLockContentionObserver, ScopedOperationClock,
        };
        use gwt_core::test_support::{gwt_home_override, ScopedGwtHome};
        use std::{rc::Rc, sync::mpsc};

        super::super::health::browser_preflight_tests::with_source(|input, session, path, _| {
            let home = gwt_home_override().unwrap();
            let sessions = gwt_core::paths::gwt_sessions_dir();
            let lock_path = sessions.join(format!(".{}.lock", session.id));
            let binding = session.execution_binding.as_ref().unwrap();
            let payload = r#"{"tool_use_id":"issue-7605-tool"}"#;

            for event in ["PreToolUse", "PostToolUse"] {
                let completion = begin_hook_event(&input.worktree_root, event, payload).unwrap();
                let (lease_state, wait_for_lease_state) = mpsc::channel();
                let (release, wait_for_release) = mpsc::channel();
                let published = std::thread::scope(|scope| {
                    let home = &home;
                    let sessions = &sessions;
                    scope.spawn(move || {
                        let _home = ScopedGwtHome::set(home);
                        let dispatched = crate::cli::execution_state::with_current_pr_mutation_execution_binding_lease(
                            sessions,
                            binding,
                            || {
                                lease_state.send(()).unwrap();
                                wait_for_release.recv().unwrap();
                            },
                        )
                        .unwrap();
                        assert_eq!(dispatched, Some(()));
                        lease_state.send(()).unwrap();
                    });
                    wait_for_lease_state
                        .recv()
                        .expect("PR mutation holds the Session lease");
                    let started = operation_deadline::now();
                    let _clock = ScopedOperationClock::set(started);
                    let advanced_clock = Rc::new(Cell::new(None));
                    let after_contention = advanced_clock.clone();
                    let observer = ScopedNamedLockContentionObserver::set(&lock_path, move || {
                        after_contention.set(Some(ScopedOperationClock::set(
                            started + Duration::from_millis(2_131),
                        )));
                        release.send(()).unwrap();
                        wait_for_lease_state
                            .recv()
                            .expect("PR mutation released the lease");
                    });
                    let result = handle_with_input_owned(event, payload, Some(&completion));
                    drop(observer);
                    assert!(advanced_clock.take().is_some(), "the hook must contend");
                    result
                });

                let published = published.unwrap().expect("publish after PR mutation");
                assert_eq!(published.last_hook_event.as_deref(), Some(event));
                assert!(completion.runtime_was_published());
                let runtime = SessionRuntimeState::load(path).unwrap();
                assert_eq!(runtime.source_event.as_deref(), Some(event));
                assert_eq!(
                    runtime
                        .active_tool_calls
                        .unwrap()
                        .contains("issue-7605-tool"),
                    event == "PreToolUse"
                );
            }
        });
    }

    #[test]
    fn owned_hook_outer_lease_error_after_callback_cannot_certify_output() {
        super::super::health::browser_preflight_tests::with_source(|input, _, path, _| {
            let completion = begin_hook_event(&input.worktree_root, "Stop", "{}").unwrap();
            let mut called = false;
            let result = completion.with_current_runtime(true, |session, _| {
                called = true;
                Ok((session.clone(), true))
            });
            assert!(called);
            assert!(matches!(result, Ok(Some(_))));
            // This is a controlled outer-boundary error, not an OS unlock fault.
            let outer =
                result.and_then(|_| Err(io::Error::other("outer lease result unavailable")));
            assert!(completion.accept_runtime_publication(outer).is_err());
            assert!(!completion.runtime_was_published());
            completion.record(gwt_agent::session::HookCompletionOutcome::Normal);
            assert!(!SessionRuntimeState::load(path)
                .unwrap()
                .is_current_normal_stop());
        });
    }

    #[cfg(windows)]
    #[test]
    fn owned_hook_metadata_rename_failure_stays_fail_open_without_certification() {
        use std::os::windows::fs::OpenOptionsExt;
        super::super::health::browser_preflight_tests::with_source(|input, session, path, _| {
            let completion = begin_hook_event(&input.worktree_root, "Stop", "{}").unwrap();
            let metadata = gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", session.id));
            let before = std::fs::read(&metadata).unwrap();
            // Allow reads/writes, but deny the real atomic destination rename.
            let held = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(3)
                .open(&metadata)
                .unwrap();
            assert!(handle_with_input_owned("Stop", "{}", Some(&completion))
                .unwrap()
                .is_some());
            assert_eq!(std::fs::read(&metadata).unwrap(), before);
            assert_eq!(
                SessionRuntimeState::load(path).unwrap().status,
                AgentStatus::Idle
            );
            drop(held);
            completion.record(gwt_agent::session::HookCompletionOutcome::Normal);
            assert!(!SessionRuntimeState::load(path)
                .unwrap()
                .is_current_normal_stop());
        });
    }

    #[cfg(windows)]
    #[test]
    fn owned_hook_runtime_rename_failure_cannot_certify_output() {
        use std::os::windows::fs::OpenOptionsExt;
        super::super::health::browser_preflight_tests::with_source(|input, _, path, _| {
            let completion = begin_hook_event(&input.worktree_root, "Stop", "{}").unwrap();
            let before = std::fs::read(path).unwrap();
            let held = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(3)
                .open(path)
                .unwrap();
            assert!(handle_with_input_owned("Stop", "{}", Some(&completion)).is_err());
            assert_eq!(std::fs::read(path).unwrap(), before);
            assert!(!completion.runtime_was_published());
            drop(held);
            completion.record(gwt_agent::session::HookCompletionOutcome::Normal);
            assert!(!SessionRuntimeState::load(path)
                .unwrap()
                .is_current_normal_stop());
        });
    }

    #[test]
    fn status_for_event_maps_idle_and_running_lifecycle_events() {
        assert_eq!(status_for_event("SessionStart"), Some("Idle"));
        assert_eq!(status_for_event("UserPromptSubmit"), Some("Running"));
        assert_eq!(status_for_event("PreToolUse"), Some("Running"));
        assert_eq!(status_for_event("PostToolUse"), Some("Running"));
        assert_eq!(status_for_event("Stop"), Some("Idle"));
    }

    /// A Stop that lost the race for the lock used to leave the pane Running.
    #[test]
    fn a_stop_that_waited_in_vain_can_begin_again_unless_something_newer_came() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let worktree = dir.path().join("repo");
        std::fs::create_dir(&worktree).unwrap();
        let session = Session::new(&worktree, "feature/demo", AgentId::ClaudeCode);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        session.save(&sessions).unwrap();
        let path = gwt_agent::runtime_state_path(&sessions, &session.id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session.id);
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, path.as_os_str());
        let run = |event: &str| {
            let context = begin_hook_event(&worktree, event, "{}").unwrap();
            handle_with_input_owned(event, "{}", Some(&context)).unwrap();
        };
        let blocked_stop = || {
            let _held = gwt_agent::session::runtime_writer_lease(&path).unwrap();
            // test-hygiene: allow-wall-clock-deadline Already expired, so the held lease is refused at once.
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                std::time::Instant::now(),
            );
            begin_hook_event(&worktree, "Stop", "{}").unwrap()
        };
        let status = || SessionRuntimeState::load(&path).unwrap().status;

        run("UserPromptSubmit");
        let stop = blocked_stop();
        assert!(!stop.began());
        stop.begin_again();
        assert!(stop.began());
        handle_with_input_owned("Stop", "{}", Some(&stop)).unwrap();
        assert_eq!(status(), AgentStatus::Idle);

        run("UserPromptSubmit");
        let stale = blocked_stop();
        run("PreToolUse");
        stale.begin_again();
        assert!(!stale.began());
        handle_with_input_owned("Stop", "{}", Some(&stale)).unwrap();
        assert_eq!(status(), AgentStatus::Running);
    }

    #[test]
    fn unbound_native_hook_completion_is_fenced_without_execution_authority() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path());
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let worktree = crate::pm_registry::pm_worktree_path_for_repo_path(&repo);
        std::fs::create_dir_all(&worktree).unwrap();
        let session = Session::new(&worktree, "work/pm", AgentId::ClaudeCode);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        session.save(&sessions).unwrap();
        let path = gwt_agent::runtime_state_path(&sessions, &session.id);
        let pid = std::process::id();
        let started_at = crate::process::host_process_start_time(pid).unwrap();
        let mut runtime = SessionRuntimeState::new(AgentStatus::Idle);
        runtime.runtime_incarnation = Some(7);
        runtime.host_started_at = Some(started_at);
        runtime.child_pid = Some(pid);
        runtime.child_started_at = Some(started_at);
        runtime.save(&path).unwrap();
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session.id);
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, path.as_os_str());

        assert_eq!(
            current_hook_context(&worktree).unwrap_err(),
            HookContextError::Missing
        );
        assert!(
            capture_hook_completion(&worktree).is_none(),
            "an unregistered unbound Session has no completion authority"
        );
        let prefs_path = worktree
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("project-state/agents.json");
        crate::pm_registry::try_register_pm(
            &prefs_path,
            crate::pm_registry::PmRegistration {
                session_id: session.id.clone(),
                agent_id: "claude".into(),
                worktree_path: worktree.display().to_string(),
                created_at: None,
                consecutive_crashes: 0,
                next_not_before: None,
            },
            |_| false,
        )
        .unwrap();
        let completion = capture_hook_completion(&worktree)
            .expect("native completion needs physical process proof, not an execution grant");
        completion.record(gwt_agent::session::HookCompletionOutcome::Normal);
        assert!(SessionRuntimeState::load(&path)
            .unwrap()
            .last_completed_hook_event_at
            .is_some());

        runtime.save(&path).unwrap();
        let stale = capture_hook_completion(&worktree).unwrap();
        runtime.runtime_incarnation = Some(8);
        runtime.save(&path).unwrap();
        stale.record(gwt_agent::session::HookCompletionOutcome::Normal);
        assert!(SessionRuntimeState::load(&path)
            .unwrap()
            .last_completed_hook_event_at
            .is_none());
        runtime.host_started_at = Some(started_at + 1);
        runtime.save(&path).unwrap();
        assert!(
            capture_hook_completion(&worktree).is_none(),
            "a foreign process-start identity cannot publish completion"
        );
        // Its owner is gone, but it sits in a seat host and gets another one.
        let seat = |session_id: &str, child_pid: u32| {
            let dir = gwt_core::paths::gwt_seats_dir().join("seat");
            std::fs::create_dir_all(&dir).unwrap();
            let record = gwt_terminal::seat_host::SeatRecord {
                protocol: 1,
                version: "test".into(),
                seat_id: "seat".into(),
                socket: dir.join("socket"),
                token: "test".into(),
                host_pid: 1,
                child_pid,
                started_at_ms: 1,
                labels: [("session_id".to_string(), session_id.to_string())].into(),
            };
            let file = dir.join(gwt_terminal::seat_host::SeatRecord::FILE_NAME);
            std::fs::write(&file, serde_json::to_vec(&record).unwrap()).unwrap();
            file
        };
        for (session_id, child_pid) in [("another", pid), (session.id.as_str(), pid + 1)] {
            seat(session_id, child_pid);
            assert!(
                capture_hook_completion(&worktree).is_none(),
                "another agent sits there"
            );
        }
        let file = seat(&session.id, pid);
        let stop = begin_hook_event(&worktree, "Stop", "{}").unwrap();
        handle_with_input_owned("Stop", "{}", Some(&stop)).unwrap();
        assert!(stop.runtime_was_published(), "the next owner hears of it");
        stop.record(gwt_agent::session::HookCompletionOutcome::Normal);
        let ended = SessionRuntimeState::load(&path).unwrap();
        assert_eq!(ended.status, AgentStatus::Idle);
        assert!(ended.last_completed_hook_event_at.is_some());
        std::fs::remove_file(file).unwrap();
        runtime.host_started_at = Some(started_at);
        runtime.save(&path).unwrap();
        let revoked = capture_hook_completion(&worktree).unwrap();
        crate::pm_registry::deregister_pm(&prefs_path, &session.id).unwrap();
        revoked.record(gwt_agent::session::HookCompletionOutcome::Normal);
        assert!(SessionRuntimeState::load(&path)
            .unwrap()
            .last_completed_hook_event_at
            .is_none());
    }

    #[test]
    fn active_tool_calls_follow_identified_provider_lifecycle() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime-state.json");
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "tool-lifecycle");
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, path.as_os_str());

        for (event, id, expected) in [
            ("UserPromptSubmit", None, "null"),
            ("SessionStart", None, "[]"),
            ("PreToolUse", Some("a"), r#"["a"]"#),
            ("PreToolUse", Some("a"), r#"["a"]"#),
            ("PreToolUse", Some("b"), r#"["a","b"]"#),
            ("PostToolUse", Some("other"), r#"["a","b"]"#),
            ("PostToolUse", Some("a"), r#"["b"]"#),
            ("UserPromptSubmit", None, r#"["b"]"#),
            ("PostToolUse", Some("b"), "[]"),
            ("PreToolUse", Some("c"), r#"["c"]"#),
            ("Stop", None, "[]"),
            ("PreToolUse", None, "null"),
            ("PostToolUse", Some("c"), "null"),
            ("PreToolUse", Some("d"), r#"["d"]"#),
            ("PostToolUse", None, "null"),
        ] {
            let input = serde_json::json!({"tool_use_id": id}).to_string();
            handle_with_input(event, &input).unwrap();
            let state: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(
                state["active_tool_calls"].to_string(),
                expected,
                "{event} {input}"
            );
        }
    }

    /// agent-seat-and-conversation FR-039: a turn that ended while a command
    /// of its own runs, or that comes back at a time, left work.
    #[test]
    fn the_end_of_a_turn_records_what_goes_on_without_it() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime-state.json");
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "left-work");
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, path.as_os_str());
        let captured =
            include_str!("../../../tests/fixtures/hook_payloads/claude/2.1.332/Stop.json");
        let stop = |tasks: serde_json::Value, timers: serde_json::Value| {
            let mut payload: serde_json::Value = serde_json::from_str(captured).unwrap();
            // The captured conversation is not the one of this test's Session.
            payload.as_object_mut().unwrap().remove("session_id");
            payload["background_tasks"] = tasks;
            payload["session_crons"] = timers;
            payload.to_string()
        };
        let one = serde_json::json!([{"id": "a"}]);
        let none = serde_json::json!([]);
        for (event, input, expected) in [
            ("SessionStart", "{}".to_string(), None),
            ("Stop", stop(none.clone(), none.clone()), Some(false)),
            ("Stop", stop(one.clone(), none.clone()), Some(true)),
            ("PostToolUse", "{}".to_string(), Some(true)),
            ("Stop", stop(none.clone(), one.clone()), Some(true)),
            ("Stop", stop(none.clone(), none.clone()), Some(false)),
            ("SessionStart", "{}".to_string(), None),
            ("Stop", "{}".to_string(), None),
        ] {
            handle_with_input(event, &input).unwrap();
            let state = SessionRuntimeState::load(&path).unwrap();
            assert_eq!(state.left_work_going, expected, "{event} {input}");
        }
    }

    #[test]
    fn event_state_preserves_the_completion_timestamp_and_outcome_together() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime.json");
        let mut state = SessionRuntimeState::new(AgentStatus::Running);
        state.last_completed_hook_event_at = Some(gwt_core::timestamp::UtcTimestamp::now());
        state.last_completed_hook_outcome =
            Some(gwt_agent::session::HookCompletionOutcome::Blocked);
        state.save(&path).unwrap();
        write_state_with_status(&path, "PostToolUse", "Running", None, None).unwrap();
        let updated = SessionRuntimeState::load(&path).unwrap();
        assert_eq!(
            updated.last_completed_hook_event_at,
            state.last_completed_hook_event_at
        );
        assert_eq!(
            updated.last_completed_hook_outcome,
            state.last_completed_hook_outcome
        );
    }

    #[test]
    fn concurrent_tool_hooks_and_completion_share_the_runtime_writer_lease() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new(dir.path(), "work/issue-6622", AgentId::ClaudeCode);
        session.id = "parallel-tools".to_string();
        session.save(dir.path()).unwrap();
        let path = gwt_agent::runtime_state_path(dir.path(), "parallel-tools");
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "parallel-tools");
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, path.as_os_str());
        write_for_event(&path, "SessionStart").unwrap();
        let ready = std::sync::Barrier::new(4);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let writer = gwt_agent::session::runtime_writer_lease(&path).unwrap();
            for id in [Some("a"), Some("b"), None] {
                let (path, ready, done) = (&path, &ready, done_tx.clone());
                scope.spawn(move || {
                    ready.wait();
                    if let Some(id) = id {
                        write_state_with_status(path, "PreToolUse", "Running", None, Some(id))
                            .unwrap();
                    } else {
                        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "parallel-tools");
                        let _runtime =
                            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, path);
                        record_hook_event_completed_from_env();
                    }
                    done.send(()).unwrap();
                });
            }
            ready.wait();
            // test-hygiene: allow-wall-clock-deadline This negative receipt probe checks native writer-lock exclusion; successful publication is joined after releasing the lock.
            assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());
            drop(writer);
        });
        let state = SessionRuntimeState::load(&path).unwrap();
        assert_eq!(
            state.active_tool_calls,
            Some(["a".into(), "b".into()].into())
        );
        assert!(state.last_completed_hook_event_at.is_some());
    }

    #[test]
    fn handle_with_input_ignores_corrupt_session_metadata() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(sessions_dir.join("session-corrupt.toml"), "odex\"").unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, "session-corrupt");
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-corrupt");
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str(),
        );

        handle_with_input("PostToolUse", "{}").expect("corrupt metadata must not fail the hook");

        let raw = std::fs::read_to_string(&runtime_path).unwrap();
        let state: RuntimeState = serde_json::from_str(&raw).unwrap();
        assert_eq!(state.status, "Running");
        assert_eq!(state.source_event, "PostToolUse");
    }

    #[test]
    fn session_start_rejects_corrupt_metadata_with_provider_identity() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(
            sessions_dir.join("session-corrupt.toml"),
            "started_at = \"2026-06-16T04:30:00.\n320310Z\"",
        )
        .unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, "session-corrupt");
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-corrupt");
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str(),
        );

        handle_with_input("SessionStart", r#"{"session_id":"agent-123"}"#)
            .expect_err("SessionStart must not accept an uncommitted provider identity");
        assert!(
            !runtime_path.exists(),
            "failed identity must not publish Idle"
        );
    }

    #[test]
    fn session_start_rejects_failed_identity_commit_under_session_lease() {
        let _lock = env_lock();
        let _forward_url = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_URL_ENV);
        let _forward_token = ScopedEnvOverride::unset(gwt_agent::GWT_HOOK_FORWARD_TOKEN_ENV);
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join("sessions");
        let mut session = Session::new(dir.path(), "work/issue-5102", AgentId::Codex);
        session.agent_session_id = Some("source-provider-5102".to_string());
        session.save(&sessions_dir).unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session.id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session.id);
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);

        // A held canonical lease rejects a nested writer deterministically;
        // no wall-clock ordering is needed to exercise persistence failure.
        gwt_agent::with_session_path_lease(&sessions_dir, &session.id, |_| {
            crate::daemon_runtime::handle_runtime_state(
                "SessionStart",
                r#"{"session_id":"provider-5102"}"#,
            )
            .expect_err("a failed identity commit must not reach hook-live success");
            Ok(())
        })
        .unwrap();

        let loaded = Session::load(&sessions_dir.join(format!("{}.toml", session.id))).unwrap();
        assert_eq!(loaded.agent_session_id, session.agent_session_id);
        assert!(!runtime_path.exists());
    }

    #[test]
    fn session_start_diagnostic_rejects_a_different_persisted_provider_id() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join("sessions");
        let mut session = Session::new(dir.path(), "work/issue-5102", AgentId::ClaudeCode);
        session.agent_session_id = Some("source-provider-5102".to_string());
        session.save(&sessions_dir).unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session.id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session.id);
        let _runtime =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, &runtime_path);

        assert!(
            session_start_agent_session_diagnostic(r#"{"session_id":"provider-5102"}"#).is_some(),
            "an old resume handle does not prove the supplied identity was committed"
        );
    }

    #[test]
    fn record_completed_stop_fails_open_when_session_metadata_is_corrupt() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(sessions_dir.join("session-corrupt.toml"), "169630Z\"").unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, "session-corrupt");
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, "session-corrupt");
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str(),
        );

        handle_with_input("Stop", "{}").expect("Stop sidecar write must succeed");
        record_completed_stop_from_env()
            .expect("completed-stop metadata update must fail open on corrupt TOML");

        let raw = std::fs::read_to_string(&runtime_path).unwrap();
        let state: RuntimeState = serde_json::from_str(&raw).unwrap();
        assert_eq!(state.status, "Idle");
        assert_eq!(state.source_event, "Stop");
    }

    #[test]
    fn sync_coordination_for_session_running_event_does_not_append_message() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new(dir.path(), "feature/demo", AgentId::Codex);

        sync_coordination_for_session(&session, "PreToolUse");

        assert_no_board_entries_or_events(dir.path());
    }

    #[test]
    fn sync_coordination_for_session_session_start_does_not_append_board_status_entry() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new(dir.path(), "feature/demo", AgentId::Codex);

        sync_coordination_for_session(&session, "SessionStart");

        assert_no_board_entries_or_events(dir.path());
    }

    #[test]
    fn sync_coordination_for_session_stop_does_not_append_board_status_entry() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new(dir.path(), "feature/demo", AgentId::Codex);

        sync_coordination_for_session(&session, "Stop");

        assert_no_board_entries_or_events(dir.path());
    }

    #[test]
    fn sync_coordination_for_session_skips_noop_status_updates() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new(dir.path(), "feature/demo", AgentId::Codex);

        sync_coordination_for_session(&session, "PreToolUse");
        sync_coordination_for_session(&session, "PostToolUse");

        assert_no_board_entries_or_events(dir.path());
    }

    /// SPEC-3966 AC-2: a Claude Code Session (the resident PM's agent) must
    /// come out of SessionStart with a resume handle written into its durable
    /// record. Everything above this hook — the PM restore path — reads the
    /// TOML, so the field has to survive a reload, not just an in-memory write.
    #[test]
    fn claude_session_start_persists_agent_session_id_into_session_toml() {
        let _lock = env_lock();
        for aggregate in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let sessions_dir = dir.path().join(".gwt").join("sessions");
            let worktree = dir.path().join("pm-worktree");
            std::fs::create_dir_all(&worktree).unwrap();
            let session = Session::new(&worktree, "work", AgentId::ClaudeCode);
            let session_id = session.id.clone();
            session.save(&sessions_dir).unwrap();
            assert!(
                Session::load(&sessions_dir.join(format!("{session_id}.toml")))
                    .unwrap()
                    .exact_resume_session_id()
                    .is_none(),
                "a freshly registered Session starts without a resume handle"
            );
            let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
            let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session_id.clone());
            let _runtime = ScopedEnvOverride::set(
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
                runtime_path.as_os_str().to_os_string(),
            );

            // A concurrent Session transaction can hold this same lease
            // while a restored provider reports its native conversation.
            let lease = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(sessions_dir.join(format!(".{session_id}.lock")))
                .unwrap();
            lease.lock_exclusive().unwrap();
            let release = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                lease.unlock().unwrap();
            });

            let input = r#"{"session_id":"pm-conversation-3966","cwd":"pm-worktree"}"#;
            let result = if aggregate {
                let completion = begin_hook_event(&worktree, "SessionStart", input)
                    .expect("current Session permits an owned startup hook");
                handle_with_input_owned("SessionStart", input, Some(&completion)).map(|_| ())
            } else {
                handle_with_input("SessionStart", input)
            };
            release.join().unwrap();
            result
                .expect("SessionStart must persist the provider conversation id after contention");

            let loaded = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();
            assert_eq!(
                loaded.exact_resume_session_id(),
                Some("pm-conversation-3966"),
                "the reloaded Session must expose the handle the restore path resumes from"
            );
            assert_eq!(
                loaded
                    .session_history
                    .iter()
                    .map(|entry| entry.agent_session_id.as_str())
                    .collect::<Vec<_>>(),
                vec!["pm-conversation-3966"],
            );
        }
    }

    #[test]
    fn sync_agent_session_id_persists_value_into_session_toml() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let session = Session::new(dir.path(), "feature/demo", AgentId::Codex);
        let session_id = session.id.clone();
        session.save(&sessions_dir).unwrap();
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session_id.clone());
        let gwt_session_id = GwtSessionId::from_env().unwrap();

        let agent_session_id = RawHookEvent::read_from_str(r#"{"session_id":"agent-123"}"#)
            .unwrap()
            .unwrap()
            .session_id()
            .unwrap();
        sync_agent_session_id(&sessions_dir, &gwt_session_id, &agent_session_id).unwrap();

        let loaded = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();
        assert_eq!(loaded.agent_session_id.as_deref(), Some("agent-123"));
    }

    #[test]
    fn sync_agent_session_id_does_not_clear_existing_value_when_hook_session_id_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let mut session = Session::new(dir.path(), "feature/demo", AgentId::Codex);
        session.agent_session_id = Some("agent-existing".to_string());
        let session_id = session.id.clone();
        session.save(&sessions_dir).unwrap();

        let parsed = RawHookEvent::read_from_str(r#"{"tool_name":"Bash"}"#)
            .unwrap()
            .unwrap()
            .session_id();
        assert!(parsed.is_none());

        let loaded = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();
        assert_eq!(loaded.agent_session_id.as_deref(), Some("agent-existing"));
    }

    #[test]
    fn codex_runtime_state_fails_open_when_hook_session_id_missing() {
        // A Codex tool-use payload without a session_id (the shape Codex
        // actually sends on PreToolUse/PostToolUse) must NOT break the tool
        // call. The agent_session_id was already captured at SessionStart, so
        // the hook fails open: it preserves the persisted id (never writing the
        // "agent-session" placeholder) and still records runtime state.
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).unwrap();

        let mut session = Session::new(&worktree, "feature/demo", AgentId::Codex);
        session.agent_session_id = Some("agent-existing".to_string());
        let session_id = session.id.clone();
        session.save(&sessions_dir).unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session_id.clone());
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str().to_os_string(),
        );
        let _codex_thread = ScopedEnvOverride::unset("CODEX_THREAD_ID");

        handle_with_input("PreToolUse", r#"{"tool_name":"Bash"}"#)
            .expect("missing Codex hook session_id must fail open, not break the tool call");

        let loaded = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();
        assert_eq!(loaded.agent_session_id.as_deref(), Some("agent-existing"));
        assert_eq!(loaded.last_hook_event.as_deref(), Some("PreToolUse"));

        let raw = std::fs::read_to_string(&runtime_path).expect("runtime state written");
        let state: RuntimeState = serde_json::from_str(&raw).unwrap();
        assert_eq!(state.status, "Running");
        assert_eq!(state.source_event, "PreToolUse");
    }

    #[test]
    fn user_prompt_submit_session_bookkeeping_fails_open_under_lease_contention() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).unwrap();

        let session = Session::new(&worktree, "feature/demo", AgentId::Codex);
        let session_id = session.id.clone();
        session.save(&sessions_dir).unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session_id.clone());
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str().to_os_string(),
        );

        let lease = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(sessions_dir.join(format!(".{session_id}.lock")))
            .unwrap();
        lease.lock_exclusive().unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            lease.unlock().unwrap();
        });

        handle_with_input("UserPromptSubmit", r#"{"session_id":"agent-new"}"#)
            .expect("contended bookkeeping must fail open");
        release.join().unwrap();

        // Assert the bound itself rather than how long the call happened to
        // take. The wall clock measures the runner as much as the code: under
        // CI's default parallelism this observed 259ms against a 200ms limit
        // even though the wait was clamped (Issue #3777, CI run 34490959331).
        // The hook waits `HOOK_SESSION_METADATA_LEASE_WAIT` for the Session
        // lease, so holding that constant below the 300ms the thread above
        // keeps the lease is what proves the hook cannot have waited the
        // contended lease out — and it stays true on a loaded runner.
        assert!(
            // test-hygiene: allow-short-duration Upper bound the production constant is compared against; nothing waits on it.
            HOOK_SESSION_METADATA_LEASE_WAIT <= Duration::from_millis(25),
            "the Session lease wait must stay clamped well under the contended \
             hold, otherwise UserPromptSubmit blocks on it: \
             {HOOK_SESSION_METADATA_LEASE_WAIT:?}"
        );
        let raw = std::fs::read_to_string(&runtime_path).expect("runtime state written");
        let state: RuntimeState = serde_json::from_str(&raw).unwrap();
        assert_eq!(state.status, "Running");
        assert_eq!(state.source_event, "UserPromptSubmit");
    }

    #[test]
    fn codex_runtime_state_fails_open_when_hook_session_id_blank() {
        // A blank session_id resolves to MissingRequiredForCodex with no
        // persisted id to fall back to. The hook must still fail open: write
        // runtime state and leave agent_session_id unset (never the placeholder
        // or the blank value).
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).unwrap();

        let session = Session::new(&worktree, "feature/demo", AgentId::Codex);
        let session_id = session.id.clone();
        session.save(&sessions_dir).unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session_id.clone());
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str().to_os_string(),
        );
        let _codex_thread = ScopedEnvOverride::unset("CODEX_THREAD_ID");

        handle_with_input("PostToolUse", r#"{"session_id":"   "}"#)
            .expect("blank Codex session_id must fail open");

        let loaded = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();
        assert_eq!(loaded.agent_session_id, None);

        let raw = std::fs::read_to_string(&runtime_path).expect("runtime state written");
        let state: RuntimeState = serde_json::from_str(&raw).unwrap();
        assert_eq!(state.status, "Running");
        assert_eq!(state.source_event, "PostToolUse");
    }

    #[test]
    fn managed_runtime_state_rejects_missing_gwt_session_id() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, "missing-gwt-session");
        let _session = ScopedEnvOverride::unset(GWT_SESSION_ID_ENV);
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str().to_os_string(),
        );

        let err = handle_with_input("PreToolUse", r#"{"session_id":"agent-123"}"#)
            .expect_err("managed hooks must include GWT_SESSION_ID");

        match err {
            HookError::InvalidEvent(message) => {
                assert!(message.contains("missing GWT_SESSION_ID"), "{message}");
            }
            other => panic!("expected InvalidEvent, got {other:?}"),
        }
        assert!(
            !runtime_path.exists(),
            "invalid managed identity must not write state"
        );
    }

    #[test]
    fn non_codex_runtime_state_allows_missing_hook_session_id_for_compatibility() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).unwrap();

        let session = Session::new(&worktree, "feature/demo", AgentId::ClaudeCode);
        let session_id = session.id.clone();
        session.save(&sessions_dir).unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session_id);
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str().to_os_string(),
        );

        handle_with_input("PreToolUse", r#"{"tool_name":"Bash"}"#).unwrap();

        assert!(runtime_path.exists());
    }

    #[test]
    fn runtime_state_persists_hook_lifecycle_to_session_toml() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).unwrap();

        let session = Session::new(&worktree, "feature/demo", AgentId::ClaudeCode);
        let session_id = session.id.clone();
        session.save(&sessions_dir).unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session_id.clone());
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str().to_os_string(),
        );

        handle_with_input("PreToolUse", r#"{"tool_name":"Bash"}"#).unwrap();
        let loaded = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();

        assert_eq!(loaded.last_hook_event.as_deref(), Some("PreToolUse"));
        assert!(loaded.last_hook_event_at.is_some());
        assert!(loaded.last_completed_stop_at.is_none());
        assert_eq!(loaded.status, gwt_agent::AgentStatus::Running);
        assert!(loaded.should_mark_interrupted_from_lifecycle());
    }

    /// Issue #4768: Grok Build sends every hook field under both its
    /// camelCase key and the Claude-compatible snake_case key. Both spellings
    /// in one payload must not fail the hook closed.
    #[test]
    fn runtime_state_records_grok_payload_carrying_both_key_spellings() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).unwrap();

        let session = Session::new(&worktree, "work/issue-277", AgentId::GrokBuild);
        let session_id = session.id.clone();
        session.save(&sessions_dir).unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session_id.clone());
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str().to_os_string(),
        );

        handle_with_input(
            "SessionStart",
            r#"{"hookEventName":"session_start","hook_event_name":"SessionStart","sessionId":"grok-conversation-4768","session_id":"grok-conversation-4768","cwd":"repo"}"#,
        )
        .expect("SessionStart with both session id spellings must succeed");
        handle_with_input(
            "PreToolUse",
            r#"{"hookEventName":"pre_tool_use","hook_event_name":"PreToolUse","sessionId":"grok-conversation-4768","session_id":"grok-conversation-4768","toolName":"run_command","tool_name":"Bash","toolInput":{"command":"ls"},"tool_input":{"command":"ls"}}"#,
        )
        .expect("PreToolUse with both key spellings must succeed");

        let loaded = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();
        assert_eq!(loaded.last_hook_event.as_deref(), Some("PreToolUse"));
        assert_eq!(
            loaded.exact_resume_session_id(),
            Some("grok-conversation-4768")
        );
    }

    #[test]
    fn runtime_state_records_completed_stop_as_clean_boundary() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join(".gwt").join("sessions");
        let worktree = dir.path().join("repo");
        std::fs::create_dir_all(&worktree).unwrap();

        let session = Session::new(&worktree, "feature/demo", AgentId::ClaudeCode);
        let session_id = session.id.clone();
        session.save(&sessions_dir).unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session_id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, session_id.clone());
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str().to_os_string(),
        );

        handle_with_input("Stop", r#"{}"#).unwrap();
        let stopped_before_completion =
            Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();
        assert!(stopped_before_completion.should_mark_interrupted_from_lifecycle());

        record_completed_stop_from_env().unwrap();
        let loaded = Session::load(&sessions_dir.join(format!("{session_id}.toml"))).unwrap();

        assert_eq!(loaded.last_hook_event.as_deref(), Some("Stop"));
        assert!(loaded.last_completed_stop_at.is_some());
        assert_eq!(serde_json::to_string(&loaded.status).unwrap(), "\"Idle\"");
        assert!(!loaded.should_mark_interrupted_from_lifecycle());
    }

    #[test]
    fn late_hooks_preserve_explicit_close_until_relaunch() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let sessions_dir = dir.path().join("sessions");
        let mut session = Session::new(dir.path(), "work/closed", AgentId::ClaudeCode);
        session.record_terminal_stop();
        session.save(&sessions_dir).unwrap();
        let path = sessions_dir.join(format!("{}.toml", session.id));
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, &session.id);
        let _session = ScopedEnvOverride::set(GWT_SESSION_ID_ENV, &session.id);
        let _runtime = ScopedEnvOverride::set(
            gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            runtime_path.as_os_str(),
        );

        for event in ["PostToolUse", "Stop"] {
            handle_with_input(event, "{}").unwrap();
            let loaded = Session::load(&path).unwrap();
            assert_eq!(loaded.status, AgentStatus::Stopped, "late {event}");
            assert_eq!(loaded.last_hook_event.as_deref(), Some(event));
        }
        record_completed_stop_from_env().unwrap();
        assert_eq!(Session::load(&path).unwrap().status, AgentStatus::Stopped);
        record_blocked_stop_from_env().unwrap();
        let closed = Session::load(&path).unwrap();
        assert_eq!(closed.status, AgentStatus::Stopped);
        assert!(!closed.restore_window_on_startup);

        // Explicit launch enables restore before the new child's hooks run.
        session.restore_window_on_startup = true;
        session.save(&sessions_dir).unwrap();
        record_blocked_stop_from_env().unwrap();
        assert_eq!(Session::load(&path).unwrap().status, AgentStatus::Running);
        handle_with_input("Stop", "{}").unwrap();
        record_completed_stop_from_env().unwrap();
        assert_eq!(Session::load(&path).unwrap().status, AgentStatus::Idle);
    }
}
