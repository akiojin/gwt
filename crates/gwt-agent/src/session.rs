//! Agent session persistence: save/load sessions as TOML files.

use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use fs2::FileExt;
use gwt_core::{
    file_version::FileVersion,
    operation_deadline::{self, NamedFileLock},
    timestamp::UtcTimestamp,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    launch::{normalize_launch_args, CodexSpeed, LaunchConfig, ManualLaunchRuntimeProof},
    types::{
        AgentId, AgentStatus, DockerLifecycleIntent, LaunchRoute, LaunchRuntimeTarget, SessionMode,
        WindowsShellKind,
    },
};

/// Idle duration (in seconds) after which a session is considered stopped.
const IDLE_TIMEOUT_SECS: i64 = 60;
const CODEX_PLACEHOLDER_SESSION_ID: &str = "agent-session";
const SESSION_LEASE_WAIT: Duration = Duration::from_secs(2);
/// Opens every refusal of a Session lease that another gwt operation holds.
pub const SESSION_LEASE_HELD: &str =
    "Session lease is held by another gwt operation; retry after it settles";
const SESSION_LEASE_POLL: Duration = Duration::from_millis(25);

std::thread_local! {
    static SESSION_LEASE_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

struct SessionLeaseThreadGuard;

impl SessionLeaseThreadGuard {
    fn enter() -> io::Result<Self> {
        SESSION_LEASE_DEPTH.with(|depth| {
            if depth.get() != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "nested Session lease is refused; retry after the current Session operation",
                ));
            }
            depth.set(1);
            Ok(Self)
        })
    }
}

impl Drop for SessionLeaseThreadGuard {
    fn drop(&mut self) {
        SESSION_LEASE_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// Return whether this thread already holds a Session persistence lease.
///
/// Owner+Session transactions use this to reject the reverse Session→owner
/// acquisition order before taking the owner lease.
#[doc(hidden)]
pub fn current_thread_holds_session_lease() -> bool {
    SESSION_LEASE_DEPTH.with(|depth| depth.get() != 0)
}

/// Environment variable injected into agent PTYs so hooks can identify the
/// backing gwt session.
pub const GWT_SESSION_ID_ENV: &str = "GWT_SESSION_ID";
/// One-time challenge injected only for a Prepared Continue work launch.
///
/// The candidate returns it with its authenticated SessionStart event. The
/// coordinating Host consumes it before committing generation/Work state.
pub const GWT_CONTINUE_WORK_READY_NONCE_ENV: &str = "GWT_CONTINUE_WORK_READY_TOKEN";
/// Environment variable injected into agent PTYs so hooks can write the
/// matching runtime sidecar without discovering gwt paths on their own.
pub const GWT_SESSION_RUNTIME_PATH_ENV: &str = "GWT_SESSION_RUNTIME_PATH";
/// Environment variable injected into agent PTYs so skills can locate the
/// gwt binary for calling gwtd CLI (GitHub operations, etc.).
pub const GWT_BIN_PATH_ENV: &str = "GWT_BIN_PATH";
/// Loopback endpoint used by daemon-owned hook live events.
pub const GWT_HOOK_FORWARD_URL_ENV: &str = "GWT_HOOK_FORWARD_URL";
/// Bearer token paired with [`GWT_HOOK_FORWARD_URL_ENV`] and authenticated
/// agent-listener pane WebSockets.
pub const GWT_HOOK_FORWARD_TOKEN_ENV: &str = "GWT_HOOK_FORWARD_TOKEN";
/// Explicit WebSocket endpoint used by `gwtd pane.*` operations.
///
/// Managed Host and container launches use the capability-authenticated agent
/// listener together with [`GWT_HOOK_FORWARD_TOKEN_ENV`]. Host keeps the
/// listener's loopback URL while containers use their runtime host alias. The
/// endpoint stays separate from [`GWT_HOOK_FORWARD_URL_ENV`] so clients never
/// derive one route from the other.
pub const GWT_PANE_WS_URL_ENV: &str = "GWT_PANE_WS_URL";

/// One agent-tool conversation session observed for a gwt session (a Work, in
/// the Workspace → Work → Session model). Claude Code / Codex can split a
/// single launch into multiple conversation UUIDs (`/clear`, context-limit,
/// resume fork); each distinct UUID is appended here forward-only by
/// [`persist_agent_session_id`] instead of overwriting `agent_session_id`, so
/// the projection can render the full Session list under a Work.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSessionHistoryEntry {
    pub agent_session_id: String,
    pub started_at: UtcTimestamp,
}

/// Durable launch-time binding for a Docker-backed Session.
///
/// The runtime worktree path is the exact container cwd passed to
/// `docker compose exec -w`. The Project State scope hash identifies the
/// canonical host-side `~/.gwt/projects/<scope>/project-state` directory
/// without requiring that host path to be visible inside the container.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DockerRuntimeBinding {
    pub runtime_worktree_path: PathBuf,
    pub project_state_scope_hash: String,
}

/// Stable prefix of the owner-mismatch binding refusal.
///
/// Issue #3489: the refusal fires before the PTY starts, so the launch layer
/// recognises it through this prefix to attach the recovery route the pane
/// otherwise never shows.
pub const EXECUTION_BINDING_OWNER_MISMATCH: &str =
    "execution binding owner does not match the linked Session owner";

/// Non-secret identity of one owner-scoped Execution generation.
///
/// The owner ledger remains authoritative. This value is only a durable
/// Session projection used to reject stale panes and predecessor evidence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutionBindingIdentity {
    pub generation_id: String,
    pub binding_id: String,
    pub ledger_head_hash: String,
}

/// Durable, non-secret projection from a gwt Session to its producing
/// Execution generation.
///
/// Bearer capabilities, provider conversation ids, Host routes, and readiness
/// nonces must remain process-local and are intentionally absent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionExecutionBinding {
    pub schema_version: u32,
    pub session_id: String,
    pub repo_hash: String,
    pub owner_kind: String,
    pub owner_number: u64,
    pub identity: ExecutionBindingIdentity,
    pub capability_generation: u64,
}

impl SessionExecutionBinding {
    pub const CURRENT_SCHEMA_VERSION: u32 = 1;
}

/// Exact, non-secret identity of one durable producing Session incarnation.
///
/// This allowlist is the single canonical field set used by destructive
/// Session cleanup CAS operations. Mutable runtime state, bearer material,
/// provider conversation ids, process ids, and activity timestamps are
/// intentionally excluded.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionExecutionIdentity {
    pub session_id: String,
    pub worktree_path: PathBuf,
    pub project_state_root: Option<PathBuf>,
    pub repo_hash: Option<String>,
    pub branch: String,
    pub agent_id: AgentId,
    pub linked_issue_number: Option<u64>,
    pub execution_binding: SessionExecutionBinding,
}

/// Durable cross-process fence for an in-place Active Session relaunch.
///
/// The owner and Session leases serialize creation with terminal successor
/// settlement. A marker survives process failure, so an uncertain launch can
/// never be mistaken for an exact terminal holder until recovery clears it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionActiveLaunchHandshake {
    pub schema_version: u32,
    pub nonce: String,
    pub execution_identity: SessionExecutionIdentity,
    pub host_pid: u32,
    pub host_started_at: u64,
    #[serde(default)]
    pub phase: SessionActiveLaunchPhase,
    pub created_at: UtcTimestamp,
}

impl SessionActiveLaunchHandshake {
    pub const CURRENT_SCHEMA_VERSION: u32 = 2;
}

/// Durable progress of one exact Active Session launch.
///
/// `LegacyUnclassified` exists only so a phase-less schema-v1 marker remains
/// deserializable. Validation rejects it, keeping recovery fail-closed instead
/// of guessing whether a child was spawned before the Host crashed.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionActiveLaunchPhase {
    #[default]
    LegacyUnclassified,
    PreSpawn,
    ChildSpawned {
        child_pid: u32,
        child_started_at: u64,
    },
}

/// Durable cross-process fence for one exact manual Session handoff.
///
/// The marker shares the Session lease with Active launch handshakes so the
/// two ownership transitions cannot be prepared concurrently. The host start
/// identity disambiguates PID reuse after a coordinator process restart.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionManualHandoffFence {
    pub schema_version: u32,
    pub nonce: String,
    pub execution_identity: SessionExecutionIdentity,
    pub host_pid: u32,
    pub host_started_at: u64,
    pub created_at: UtcTimestamp,
}

impl SessionManualHandoffFence {
    pub const CURRENT_SCHEMA_VERSION: u32 = 1;
}

impl SessionExecutionIdentity {
    /// Capture the canonical identity fields against an explicit binding.
    ///
    /// Launch preparation uses this before the binding is persisted, while
    /// recovery uses [`Self::from_session`] after loading the durable Session.
    pub fn for_binding(
        session: &Session,
        binding: &SessionExecutionBinding,
    ) -> Result<Self, String> {
        validate_session_execution_binding(session, binding)?;
        Ok(Self {
            session_id: session.id.clone(),
            worktree_path: session.worktree_path.clone(),
            project_state_root: session.project_state_root.clone(),
            repo_hash: session.repo_hash.clone(),
            branch: session.branch.clone(),
            agent_id: session.agent_id.clone(),
            linked_issue_number: session.linked_issue_number,
            execution_binding: binding.clone(),
        })
    }

    pub fn from_session(session: &Session) -> Result<Option<Self>, String> {
        session
            .execution_binding
            .as_ref()
            .map(|binding| Self::for_binding(session, binding))
            .transpose()
    }
}

/// Exact classification of one durable Session path without following a
/// directory entry before deciding whether it exists.
///
/// A dangling symlink is [`SessionPathState::Error`], not
/// [`SessionPathState::Missing`]: `symlink_metadata` proves that an entry is
/// present, and any subsequent load failure must retain that evidence.
#[derive(Debug)]
pub enum SessionPathState {
    Missing,
    Present(Box<Session>),
    Error(io::Error),
}

/// Legacy package runner identity retained for persisted Session compatibility.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolRuntimeRunnerKind {
    Npx,
}

/// Legacy resolution reason retained for persisted Session compatibility.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolRuntimeResolutionReason {
    RequestedSelector,
    InstalledFallback,
    LegacyMigration,
}

/// Legacy package provenance retained for persisted Session compatibility.
///
/// Absolute executable paths are intentionally excluded so a Session can be
/// resumed after the npm installation or machine-local PATH changes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolRuntimeProvenance {
    pub schema_version: u32,
    pub official_package: String,
    pub requested_selector: String,
    pub resolved_exact_version: String,
    pub runner_kind: ToolRuntimeRunnerKind,
    pub resolution_reason: ToolRuntimeResolutionReason,
}

impl ToolRuntimeProvenance {
    pub const CURRENT_SCHEMA_VERSION: u32 = 1;
}

/// Inspect one Session path while preserving present-but-unreadable entries.
#[must_use]
pub fn inspect_session_path(path: &Path) -> SessionPathState {
    match fs::symlink_metadata(path) {
        Ok(_) => match Session::load(path) {
            Ok(session) => SessionPathState::Present(Box::new(session)),
            Err(error) => SessionPathState::Error(error),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => SessionPathState::Missing,
        Err(error) => SessionPathState::Error(error),
    }
}

/// How a Session's window was opened, independently of its execution authority.
/// Legacy records remain unknown so recovery never treats history as proof of
/// an automatic restore.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionLaunchOrigin {
    #[default]
    Unknown,
    Launch,
    AutomaticRestore,
    UserRestart,
}

/// Account and credential location selected for this launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionAccount {
    pub account_id: String,
    /// Environment variable name for selecting the credential home.
    pub env_key: String,
    /// `None` uses the tool's default credential home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_home: Option<String>,
    /// Opaque fingerprint of the provider account signed in when the
    /// conversation started. It holds no token. `None` means the owner was
    /// not confirmed, so the conversation is never resumed automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_identity: Option<String>,
}

impl ExecutionAccount {
    /// Stands for the variable of a credential home where the work runs on a
    /// model server, which has none.
    const MODEL_SERVER: &'static str = "GWT_MODEL_SERVER";

    pub fn model_server(id: impl Into<String>) -> Self {
        Self {
            account_id: id.into(),
            env_key: Self::MODEL_SERVER.into(),
            credential_home: None,
            owner_identity: None,
        }
    }

    /// Whether this is a server the user gave the address of. What was said
    /// there never goes on at a maker's service by itself.
    pub fn is_model_server(&self) -> bool {
        self.env_key == Self::MODEL_SERVER
    }
}

/// Why a session runs on its account, as known when it was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountChoice {
    /// The launch named the account: a person did, or the work stays where it
    /// was before.
    Asked,
    /// Its conversation belongs to that account.
    Conversation,
    /// The account before it reached its limit.
    AfterLimit,
    /// No other account of the tool may be used.
    Only,
    /// It comes first in the order of the accounts.
    First,
    /// The accounts of the tool take turns, and it was the next one.
    Turn,
    /// The accounts before it have less left than new work needs.
    Room,
    /// None has as much left as new work needs; it has the most.
    MostLeft,
    /// The account that gwt would have picked could not be used, for example
    /// because it is signed out.
    NextUsable,
}

/// Reason the account changed when starting a session again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountSwitchReason {
    RateLimit,
    Manual,
}

/// A dated change between account ids for a provider conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSwitch {
    pub from: String,
    pub to: String,
    pub reason: AccountSwitchReason,
    pub at: UtcTimestamp,
}

/// Another model than the requested one ran in a session (Issue #9052).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSubstitution {
    /// A model name, or the series of a level the tool did not list.
    pub requested: String,
    /// `None` while only the tool knows which model it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<String>,
}

fn saved_docker_lifecycle_intent<'de, D>(deserializer: D) -> Result<DockerLifecycleIntent, D::Error>
where
    D: serde::Deserializer<'de>,
{
    DockerLifecycleIntent::deserialize(deserializer)
        .map(DockerLifecycleIntent::without_one_time_action)
}

/// Represents a single agent session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub worktree_path: PathBuf,
    /// Canonical Project State root for Workspace / Agent projection data.
    ///
    /// `worktree_path` is the process cwd, but gwt-managed worktrees may share
    /// one Workspace Home Project State. Agent title updates must write to that
    /// canonical root so GUI panes and `workspace.update` observe the same
    /// projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_state_root: Option<PathBuf>,
    #[serde(default)]
    pub repo_hash: Option<String>,
    pub branch: String,
    pub agent_id: AgentId,
    /// Stable, gwt-assigned window name, distinct from the provider identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// Project roster identity, preserved across provider conversations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_member_id: Option<String>,
    /// Issue #9052: the proficiency level that chose `model`, with the
    /// revision of the table that named it. Absent when something else did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_rank: Option<String>,
    /// The gwt Session whose unfinished work this one took over because the
    /// tool before it reached its usage limit (Issue #9052).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took_over_from: Option<String>,
    /// Issue #9052: the last time another model stood in for the requested
    /// one, by a downgrade gwt was allowed or by the tool itself. Kept after
    /// the requested model returns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_substitution: Option<ModelSubstitution>,
    pub agent_session_id: Option<String>,
    /// Forward-only history of agent-tool conversation sessions (the Session
    /// level of Workspace → Work → Session). Appended by
    /// [`persist_agent_session_id`] the first time a new `agent_session_id` is
    /// observed. Empty for sessions persisted before this field existed.
    #[serde(default)]
    pub session_history: Vec<AgentSessionHistoryEntry>,
    pub status: AgentStatus,
    pub tool_version: Option<String>,
    /// Legacy selector retained for reading historical Sessions; new launches do not write it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_version_selector: Option<String>,
    /// Legacy package identity retained only for historical Session roundtrips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_runtime_provenance: Option<ToolRuntimeProvenance>,
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_level: Option<String>,
    #[serde(default)]
    pub session_mode: SessionMode,
    #[serde(default)]
    pub skip_permissions: bool,
    #[serde(default)]
    pub fast_mode: bool,
    /// Legacy Codex-only compatibility field. Deserialization still accepts
    /// this key so older session TOML restores retain Fast mode intent.
    #[serde(default)]
    pub codex_fast_mode: bool,
    #[serde(default)]
    pub runtime_target: LaunchRuntimeTarget,
    #[serde(default)]
    pub docker_service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker_runtime_binding: Option<DockerRuntimeBinding>,
    /// Optional producing authority projection. Legacy and unbound Resume
    /// Sessions keep this absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_binding: Option<SessionExecutionBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_account: Option<ExecutionAccount>,
    /// The boost its work started with. It goes on after the boost is over,
    /// but moves by itself only to an account that a boost may use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boost: Option<String>,
    /// Read it with [`Session::account_choice`]. `None` for a session from
    /// before gwt kept it, or without an account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    execution_account_choice: Option<AccountChoice>,
    /// [`AccountChoice::Turn`]. It stands apart, since a gwt from before it
    /// could read no Session that names it as the choice.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    execution_account_took_turn: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub account_switches: Vec<AccountSwitch>,
    /// Never a one-time `Restart` / `Recreate`, also when an older record on
    /// disk still names one.
    #[serde(default, deserialize_with = "saved_docker_lifecycle_intent")]
    pub docker_lifecycle_intent: DockerLifecycleIntent,
    /// The place was chosen for this work alone: a launch that runs where the
    /// project's last one ran does not look at it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub place_once: bool,
    #[serde(default)]
    pub linked_issue_number: Option<u64>,
    /// Independent review dispatch, distinct from a producing agent session.
    #[serde(default)]
    pub review_dispatch: bool,
    /// Issue #4217 FR-002: who started this session. Stamped by the launcher,
    /// which is the only party that knows; every gate that used to sniff
    /// `GWT_AUTONOMOUS_EXECUTION` reads this instead. Absent in legacy records,
    /// which therefore keep the human-gated `Manual` behavior.
    #[serde(default)]
    pub launch_route: LaunchRoute,
    #[serde(default)]
    pub launch_origin: SessionLaunchOrigin,
    /// Predecessor gwt Session id, distinct from the provider conversation id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_source_session_id: Option<String>,
    /// The Session this one carried on before it was opened again under its own
    /// id: its source is itself from then on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried_on_from: Option<String>,
    #[serde(default)]
    pub launch_command: String,
    #[serde(default)]
    pub launch_args: Vec<String>,
    /// Non-secret effective Codex authentication root captured at launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_auth_root: Option<crate::CodexAuthRoot>,
    /// GUI window lifecycle flag used by startup restore. Conversation
    /// history alone must not reopen a window after the user closed it.
    #[serde(default)]
    pub restore_window_on_startup: bool,
    /// Consecutive mid-turn interruptions; two exhaust the automatic retry budget.
    #[serde(default)]
    pub consecutive_interruptions: u8,
    /// Active backend override id, if any (SPEC-1921 FR-102).
    /// `None` means the agent launched against its default upstream
    /// (no env override). Set only for built-in agents that support
    /// Backend Override (Claude Code / Codex in the 2026-05-18 amendment).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_id: Option<String>,
    #[serde(default)]
    pub windows_shell: Option<WindowsShellKind>,
    /// Schema version of this persisted session. SPEC-1921 Phase 53 / FR-066:
    /// bumped by `Session::migrate_legacy_launch_args` so migrations are
    /// idempotent. Legacy TOML files without this field deserialize as `0`.
    #[serde(default)]
    pub schema_version: u32,
    pub created_at: UtcTimestamp,
    pub updated_at: UtcTimestamp,
    pub last_activity_at: UtcTimestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook_event: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hook_event_at: Option<UtcTimestamp>,
    /// How long the tool was at work, in milliseconds. The time it waited for a
    /// person, a limit or a check is not in it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub worked_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_completed_stop_at: Option<UtcTimestamp>,
    /// Exit code reported by the agent's PTY child the last time it was reaped
    /// (Issue #3341). `1` alongside [`Self::last_exit_signal`] means signal
    /// death; `0` with no signal means the agent shut itself down cleanly,
    /// which is what a mid-turn disappearance looks like from gwt's side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exit_code: Option<u32>,
    /// Platform signal name that terminated the last PTY child, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exit_signal: Option<String>,
    /// When the exit was observed, not when it was persisted — the gap between
    /// the two has already been misread as a much later death.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exited_at: Option<UtcTimestamp>,
    pub display_name: String,
}

/// Durable receipt of one agent PTY child exit, mirroring
/// `gwt_terminal::PaneExit` across the crate boundary (Issue #3341).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionExitReceipt {
    pub exit_code: u32,
    pub signal: Option<String>,
    pub exited_at: UtcTimestamp,
}

/// Lightweight runtime state updated by hook events while the PTY is alive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingDiscussionResume {
    pub proposal_label: String,
    pub proposal_title: String,
    #[serde(default)]
    pub next_question: Option<String>,
}

/// Protocol outcome of a completed managed hook, independent of its exit code.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HookCompletionOutcome {
    Normal,
    Blocked,
}

/// One internally correlated hook invocation, separate from completion history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CurrentHookEventObservation {
    pub correlation_id: String,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<HookCompletionOutcome>,
}

impl CurrentHookEventObservation {
    pub fn pending(event: &str) -> Option<Self> {
        hook_event_status(event)?;
        Some(Self {
            correlation_id: Uuid::new_v4().to_string(),
            event: event.to_string(),
            outcome: None,
        })
    }

    pub fn is_valid(&self) -> bool {
        let Ok(id) = Uuid::parse_str(&self.correlation_id) else {
            return false;
        };
        id.get_version_num() == 4
            && id.get_variant() == uuid::Variant::RFC4122
            && id.to_string() == self.correlation_id
            && hook_event_status(&self.event).is_some()
    }
}

/// Lightweight runtime state updated by hook events while the PTY is alive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionRuntimeState {
    pub status: AgentStatus,
    pub updated_at: UtcTimestamp,
    pub last_activity_at: UtcTimestamp,
    /// Exact durable producing Session represented by this runtime sidecar.
    /// Legacy and hook-only sidecars omit it and therefore cannot authorize a
    /// destructive terminal handoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_identity: Option<SessionExecutionIdentity>,
    /// Process-local PTY identity paired with [`Self::execution_identity`].
    /// A reused window id receives a new value, fencing late predecessor
    /// events from terminalizing its successor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_incarnation: Option<u64>,
    /// OS start timestamp for the Host process named by the sidecar's PID
    /// namespace. Recovery compares both values before trusting that namespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_started_at: Option<u64>,
    /// OS process identity for the PTY child. The start timestamp prevents a
    /// recycled PID from keeping an abandoned launch fence alive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_started_at: Option<u64>,
    #[serde(default)]
    pub source_event: Option<String>,
    /// Accepted provider tool calls awaiting a matching completion event.
    /// `None` preserves legacy/unknown observation; an empty set confirms
    /// that no identified tool call remains in flight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool_calls: Option<BTreeSet<String>>,
    /// Whether the last finished turn left something of the agent's going: a
    /// command in the background, or a time at which it goes on by itself.
    /// `None` when its CLI does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_work_going: Option<bool>,
    /// When the most recent managed hook event finished successfully,
    /// protocol output included (Issue #3541). `hook.health` compares it with
    /// the newest hook failure to tell "recovered" from "unresolved".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_completed_hook_event_at: Option<UtcTimestamp>,
    /// Missing in old sidecars; absence is never evidence of a normal outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_completed_hook_outcome: Option<HookCompletionOutcome>,
    /// Missing, pending and malformed observations cannot certify a current Stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_hook_event: Option<CurrentHookEventObservation>,
    #[serde(default)]
    pub pending_discussion: Option<PendingDiscussionResume>,
}

/// Whether gwt session `current` carries on what `earlier` was doing: both ran
/// one conversation, or one was restored from the other or took its unfinished
/// work over, directly or through sessions in between.
pub fn session_continues(sessions_dir: &Path, current: &str, earlier: &str) -> bool {
    /// More restores in a row than a conversation has, against a loop.
    const LONGEST_CHAIN: usize = 64;
    let load = |id: &str| {
        validate_session_id_path_component(id).ok()?;
        Session::load(&sessions_dir.join(format!("{id}.toml"))).ok()
    };
    let Some(mut session) = load(current) else {
        return false;
    };
    if load(earlier).is_some_and(|earlier| {
        earlier.agent_id == session.agent_id
            && earlier.exact_resume_session_id().is_some()
            && earlier.exact_resume_session_id() == session.exact_resume_session_id()
    }) {
        return true;
    }
    for _ in 0..LONGEST_CHAIN {
        let Some(source) = session.carries_on() else {
            return false;
        };
        if source == earlier {
            return true;
        }
        let Some(next) = load(&source) else {
            return false;
        };
        session = next;
    }
    false
}

impl Session {
    /// The Session whose work this one carries on.
    pub fn carries_on(&self) -> Option<String> {
        let restored_from = self.restore_source_session_id.as_ref();
        restored_from
            .filter(|source| **source != self.id)
            .or(self.carried_on_from.as_ref())
            .or(self.took_over_from.as_ref())
            .cloned()
    }

    /// What the session asked for when it runs another model now, given the
    /// model its transcript names (Issue #9052).
    pub fn model_substituted_for(&self, observed: Option<&str>) -> Option<String> {
        // A downgrade is known from the launch, whatever runs since.
        if let Some(recorded) = self
            .model_substitution
            .as_ref()
            .filter(|recorded| self.model.as_ref() != Some(&recorded.requested))
        {
            return Some(recorded.requested.clone());
        }
        let requested = self.model.as_deref()?;
        gwt_core::usage::runs_another_model(requested, observed?).then(|| requested.to_string())
    }

    /// Current persisted session schema version. SPEC-1921 Phase 53 / FR-066.
    /// Bump when adding a new migration in `migrate_legacy_launch_args` and
    /// ensure the new migration is idempotent relative to this value.
    pub const CURRENT_SCHEMA_VERSION: u32 = 5;

    /// Create a new session with a generated UUID.
    pub fn new(
        worktree_path: impl Into<PathBuf>,
        branch: impl Into<String>,
        agent_id: AgentId,
    ) -> Self {
        let worktree_path = worktree_path.into();
        let now = UtcTimestamp::now();
        let display_name = agent_id.display_name().to_string();
        let repo_hash = gwt_core::repo_hash::detect_repo_hash(&worktree_path)
            .map(|hash| hash.as_str().to_string());
        Self {
            id: Uuid::new_v4().to_string(),
            worktree_path,
            project_state_root: None,
            repo_hash,
            branch: branch.into(),
            agent_id,
            agent_name: None,
            agent_member_id: None,
            model_rank: None,
            took_over_from: None,
            model_substitution: None,
            agent_session_id: None,
            session_history: Vec::new(),
            status: AgentStatus::Unknown,
            tool_version: None,
            tool_version_selector: None,
            tool_runtime_provenance: None,
            model: None,
            reasoning_level: None,
            session_mode: SessionMode::Normal,
            skip_permissions: false,
            fast_mode: false,
            codex_fast_mode: false,
            runtime_target: LaunchRuntimeTarget::Host,
            docker_service: None,
            docker_runtime_binding: None,
            execution_binding: None,
            execution_account: None,
            boost: None,
            execution_account_choice: None,
            execution_account_took_turn: false,
            account_switches: Vec::new(),
            docker_lifecycle_intent: DockerLifecycleIntent::Connect,
            linked_issue_number: None,
            place_once: false,
            review_dispatch: false,
            launch_route: LaunchRoute::Manual,
            launch_origin: SessionLaunchOrigin::Launch,
            restore_source_session_id: None,
            carried_on_from: None,
            launch_command: String::new(),
            launch_args: Vec::new(),
            codex_auth_root: None,
            restore_window_on_startup: false,
            consecutive_interruptions: 0,
            backend_id: None,
            windows_shell: None,
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            created_at: now,
            updated_at: now,
            last_activity_at: now,
            last_hook_event: None,
            last_hook_event_at: None,
            worked_ms: 0,
            last_completed_stop_at: None,
            last_exit_code: None,
            last_exit_signal: None,
            last_exited_at: None,
            display_name,
        }
    }

    /// Create a persisted session snapshot from a prepared launch config.
    ///
    /// The launch command/args are captured from the prepared Host command.
    /// Docker still persists the logical agent command before `compose exec`
    /// is applied.
    pub fn from_launch_config(
        worktree_path: impl Into<PathBuf>,
        branch: impl Into<String>,
        config: &LaunchConfig,
    ) -> Self {
        let mut session = Self::new(worktree_path, branch, config.agent_id.clone());
        session.display_name = config.display_name.clone();
        session.tool_version = config.tool_version.clone();
        session.model = config.model.clone();
        session.reasoning_level = config.reasoning_level.clone();
        session.session_mode = config.session_mode;
        session.skip_permissions = config.skip_permissions;
        session.fast_mode = config.fast_mode;
        session.codex_fast_mode = config.codex_fast_mode;
        session.runtime_target = config.runtime_target;
        session.docker_service = config.docker_service.clone();
        session.place_once = config.place_once;
        session.docker_lifecycle_intent = config.docker_lifecycle_intent.without_one_time_action();
        session.linked_issue_number = config.linked_issue_number;
        session.review_dispatch = config
            .env_vars
            .get("GWT_REVIEW_DISPATCH")
            .is_some_and(|value| value.trim() == "1");
        session.launch_route = config.launch_route;
        session.launch_command = config.command.clone();
        session.launch_args = config.args.clone();
        session.codex_auth_root = config.validated_codex_auth_root_for_cwd(&session.worktree_path);
        session.windows_shell = config.windows_shell;
        session.update_status(AgentStatus::Running);
        session
    }

    /// Bind this Docker Session to the exact runtime cwd used by
    /// `docker compose exec -w` and to the canonical host Project State
    /// scope selected at launch.
    pub fn bind_docker_runtime(
        &mut self,
        runtime_worktree_path: impl Into<PathBuf>,
        project_state_root: &Path,
    ) -> Result<(), String> {
        let runtime_worktree_path = runtime_worktree_path.into();
        validate_docker_runtime_worktree_path(&runtime_worktree_path)?;
        self.docker_runtime_binding = Some(DockerRuntimeBinding {
            runtime_worktree_path,
            project_state_scope_hash: gwt_core::paths::project_scope_hash(project_state_root)
                .as_str()
                .to_string(),
        });
        Ok(())
    }

    /// Set or clear the Session's non-secret Execution generation projection.
    ///
    /// Validation binds every identity component back to the durable Session
    /// before persistence. The owner ledger, not this projection, authorizes
    /// mutations.
    pub fn set_execution_binding(
        &mut self,
        binding: Option<SessionExecutionBinding>,
    ) -> Result<(), String> {
        if let Some(binding) = binding.as_ref() {
            validate_session_execution_binding(self, binding)?;
        }
        if self.execution_binding == binding {
            return Ok(());
        }
        if let (Some(current), Some(next)) = (self.execution_binding.as_ref(), binding.as_ref()) {
            if next.capability_generation < current.capability_generation {
                return Err(format!(
                    "execution binding capability generation downgrade is forbidden: current {}, requested {}",
                    current.capability_generation, next.capability_generation
                ));
            }
            if next.capability_generation == current.capability_generation {
                return Err(
                    "changed execution authority must advance capability generation".to_string(),
                );
            }
        }
        self.execution_binding = binding;
        self.updated_at = UtcTimestamp::now();
        Ok(())
    }

    /// Update the session status and touch timestamps.
    pub fn update_status(&mut self, status: AgentStatus) {
        self.status = status;
        let now = UtcTimestamp::now();
        self.updated_at = now;
        if matches!(
            status,
            AgentStatus::Running | AgentStatus::Idle | AgentStatus::WaitingInput
        ) {
            self.last_activity_at = now;
        }
    }

    /// Record how this session's PTY child ended (Issue #3341).
    ///
    /// Deliberately leaves [`Self::status`] alone: the exit receipt is
    /// evidence about the child process, while the status is decided by the
    /// teardown path that also classifies recovery. Writing both here would
    /// let a late receipt overwrite a status the runtime already settled.
    pub fn record_process_exit(&mut self, receipt: &SessionExitReceipt) {
        self.last_exit_code = Some(receipt.exit_code);
        self.last_exit_signal = receipt.signal.clone();
        self.last_exited_at = Some(receipt.exited_at);
        self.updated_at = UtcTimestamp::now();
    }

    /// Whether the agent ended by itself, with exit code 0, before it finished
    /// its turn. A Session cut off by the end of gwt keeps its restore flag.
    pub fn ended_mid_turn(&self) -> bool {
        self.status == AgentStatus::Interrupted
            && !self.restore_window_on_startup
            && self.last_exit_code == Some(0)
    }

    /// Whether the last sign of the agent is that somebody cut its turn off.
    pub fn interrupted_in_its_terminal(&self) -> bool {
        self.last_hook_event.as_deref() == Some("Interrupt")
    }

    /// Whether the end of the process left a turn unfinished: the last sign is
    /// from inside a turn, and nobody closed the agent.
    pub fn cut_off_at_work(&self) -> bool {
        let in_turn = self.last_hook_event.as_deref().and_then(hook_event_status)
            == Some(AgentStatus::Running);
        self.restore_window_on_startup
            && in_turn
            && self.last_hook_event_at > self.last_completed_stop_at
    }

    /// Apply hook status without reviving an explicitly stopped or closed Session.
    /// Explicit launch enables restore before the new child's hooks run.
    pub fn record_hook_status(&mut self, status: AgentStatus) {
        if self.ended_mid_turn()
            || self.status == AgentStatus::Stopped && !self.restore_window_on_startup
        {
            return;
        }
        self.update_status(status);
    }

    /// Why the session runs on its account.
    pub fn account_choice(&self) -> Option<AccountChoice> {
        match self.execution_account_took_turn {
            true => Some(AccountChoice::Turn),
            false => self.execution_account_choice,
        }
    }

    pub fn set_account_choice(&mut self, choice: Option<AccountChoice>) {
        self.execution_account_took_turn = choice == Some(AccountChoice::Turn);
        self.execution_account_choice = choice.filter(|choice| *choice != AccountChoice::Turn);
    }

    /// Add the time since the last hook while the tool was at work. A tool that
    /// says nothing for longer than [`LONGEST_STEP_MS`] may have stopped.
    fn count_work_until(&mut self, now: UtcTimestamp) {
        let Some(last) = self
            .last_hook_event_at
            .filter(|_| self.status == AgentStatus::Running)
        else {
            return;
        };
        let step = now.signed_duration_since(last).whole_milliseconds();
        self.worked_ms += u64::try_from(step).unwrap_or(0).min(LONGEST_STEP_MS);
    }

    /// Persist that a managed runtime hook was observed for this session.
    pub fn record_hook_event(&mut self, event: &str) {
        let now = UtcTimestamp::now();
        self.count_work_until(now);
        self.last_hook_event = Some(event.to_string());
        self.last_hook_event_at = Some(now);
        self.updated_at = now;
        if let Some(status) = hook_event_status(event) {
            self.record_hook_status(status);
        }
    }

    /// Persist that the latest Stop hook was allowed to complete.
    pub fn record_completed_stop(&mut self) {
        self.consecutive_interruptions = 0;
        let now = UtcTimestamp::now();
        self.count_work_until(now);
        self.last_completed_stop_at = Some(now);
        self.updated_at = now;
        if self.last_hook_event.as_deref() != Some("Stop") {
            self.last_hook_event = Some("Stop".to_string());
            self.last_hook_event_at = Some(now);
        }
        self.record_hook_status(AgentStatus::Idle);
    }

    /// Record a process death without a completed Stop boundary.
    /// Persist with the existing Session update transaction before retrying.
    pub fn record_interruption(&mut self) {
        self.consecutive_interruptions = self.consecutive_interruptions.saturating_add(1).min(2);
        if self.interrupted_repeatedly() {
            self.restore_window_on_startup = false;
        }
        self.update_status(AgentStatus::Interrupted);
    }

    /// The conversation was interrupted again right after its one automatic
    /// resume. Only a person may resume it now.
    pub fn interrupted_repeatedly(&self) -> bool {
        self.consecutive_interruptions >= 2
    }

    /// Carry the retry budget into an exact automatic-resume successor before spawn.
    pub fn inherit_interruption_count(&mut self, source: &Self) {
        self.consecutive_interruptions = source.consecutive_interruptions.min(2);
    }

    /// Keep a stopped Session in history without granting startup restore authority.
    pub fn record_terminal_stop(&mut self) {
        self.restore_window_on_startup = false;
        self.update_status(AgentStatus::Stopped);
    }

    /// Reset the retry budget only after a manual exact resume reaches Running.
    pub fn record_manual_resume(&mut self) {
        self.consecutive_interruptions = 0;
        self.restore_window_on_startup = true;
        self.update_status(AgentStatus::Running);
    }

    /// Whether the latest hook lifecycle indicates the session did not reach a
    /// completed Stop boundary.
    pub fn should_mark_interrupted_from_lifecycle(&self) -> bool {
        if self.status == AgentStatus::Stopped {
            return false;
        }
        let Some(last_hook_event_at) = self.last_hook_event_at else {
            return false;
        };
        if self.last_hook_event.as_deref() != Some("Stop") {
            return true;
        }
        self.last_completed_stop_at
            .is_none_or(|completed_at| completed_at < last_hook_event_at)
    }

    pub fn interrupted_recovery_candidate(&self) -> bool {
        self.status == AgentStatus::Interrupted && self.worktree_path.exists()
    }

    pub fn exact_auto_resume_candidate(&self) -> bool {
        matches!(
            self.status,
            AgentStatus::Running
                | AgentStatus::Idle
                | AgentStatus::WaitingInput
                | AgentStatus::Interrupted
        ) && self.has_lifecycle_recovery_evidence()
            && self.worktree_path.exists()
            && self.has_exact_resume_session_id()
    }

    /// Whether the agent itself ever reported in.
    ///
    /// Both fields are written only by a delivered managed hook event
    /// ([`Session::record_hook_event`], [`Session::record_completed_stop`]),
    /// never by the launch path — `update_status(Running)` at spawn time moves
    /// `status` and `last_activity_at` and leaves these untouched. So this is
    /// the one durable reading that separates "the agent ran" from "a process
    /// was started for it", and it is the positive half of Issue #4200 AC-2:
    /// a holder with no lifecycle evidence at all never consumed a model turn.
    #[must_use]
    pub fn has_lifecycle_recovery_evidence(&self) -> bool {
        self.last_hook_event_at.is_some() || self.last_completed_stop_at.is_some()
    }

    pub fn exact_resume_session_id(&self) -> Option<&str> {
        self.agent_session_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .filter(|value| {
                !(matches!(self.agent_id, AgentId::Codex) && *value == CODEX_PLACEHOLDER_SESSION_ID)
            })
    }

    fn has_exact_resume_session_id(&self) -> bool {
        self.exact_resume_session_id().is_some()
    }

    /// True when `id` is a conversation handle gwt can hand the agent CLI as a
    /// `--resume` target — non-empty and not the Codex placeholder. Used to gate
    /// per-Session Resume: a Session row whose conversation is not resumable
    /// shows no Resume control (history-only) instead of a button that silently
    /// fails. Generic per-Session inspection only rejects structurally unusable
    /// ids and leaves provider validation to the CLI. Producing Continue work
    /// performs its separate, read-only provider-store preflight before it
    /// prepares a successor generation, so a missing or foreign conversation
    /// can fall back without leaving a partial generation.
    pub fn is_resumable_conversation(&self, id: &str) -> bool {
        let id = id.trim();
        !(id.is_empty()
            || (matches!(self.agent_id, AgentId::Codex) && id == CODEX_PLACEHOLDER_SESSION_ID))
    }

    /// Resolve the agent-side resume handle for a Workspace → Work → Session
    /// resume. When `requested` names a specific Session (a conversation UUID
    /// from [`Session::session_history`]) that conversation is resumed;
    /// otherwise it falls back to the latest captured handle
    /// ([`Session::exact_resume_session_id`], the plain Work resume). Blank or
    /// Codex-placeholder requests are ignored so they fall back to the latest
    /// handle instead of trying to resume an unusable id.
    pub fn resume_session_id_for(&self, requested: Option<&str>) -> Option<String> {
        if let Some(requested) = requested.filter(|value| self.is_resumable_conversation(value)) {
            return Some(requested.trim().to_string());
        }
        self.exact_resume_session_id().map(str::to_string)
    }

    /// Check if the session should be marked as stopped due to idle timeout.
    pub fn should_mark_stopped(&self) -> bool {
        if self.status == AgentStatus::Stopped {
            return false;
        }
        let elapsed = UtcTimestamp::now().whole_seconds_since(self.last_activity_at);
        elapsed >= IDLE_TIMEOUT_SECS
    }

    /// Save the session to a TOML file under the given directory.
    /// File is written to `<dir>/<session_id>.toml`.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        validate_session_id_path_component(&self.id)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let content = serialize_session_toml(self)?;
        with_session_lock(dir, &self.id, "Session::save", None, || {
            write_session_toml_atomic(&session_file_path(dir, &self.id), &content)
        })
    }

    /// Create this Session only while its durable path is genuinely absent.
    ///
    /// A present or unreadable same-id entry is never replaced. Prepared
    /// execution launches use this as their materialization commit point.
    pub fn save_if_absent(&self, dir: &Path) -> std::io::Result<bool> {
        validate_session_id_path_component(&self.id)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let content = serialize_session_toml(self)?;
        with_session_lock(dir, &self.id, "Session::save_if_absent", None, || {
            let path = session_file_path(dir, &self.id);
            match inspect_session_path(&path) {
                SessionPathState::Missing => {
                    write_session_toml_atomic(&path, &content)?;
                    Ok(true)
                }
                SessionPathState::Present(_) => Ok(false),
                SessionPathState::Error(error) => Err(error),
            }
        })
    }

    /// Persist mutable Session fields only while the durable producing
    /// incarnation still has the exact expected non-secret identity.
    ///
    /// Missing, unbound, invalid, or replaced entries fail closed without
    /// recreating or rewriting the path.
    pub fn save_if_execution_identity_matches(
        &self,
        dir: &Path,
        expected: &SessionExecutionIdentity,
    ) -> std::io::Result<bool> {
        validate_session_id_path_component(&self.id)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        if self.id != expected.session_id
            || expected.execution_binding.session_id != expected.session_id
            || SessionExecutionIdentity::from_session(self)
                .ok()
                .flatten()
                .as_ref()
                != Some(expected)
        {
            return Ok(false);
        }
        let content = serialize_session_toml(self)?;
        let operation = "Session::save_if_execution_identity_matches";
        with_session_lock(dir, &self.id, operation, None, || {
            let path = session_file_path(dir, &self.id);
            let durable = match inspect_session_path(&path) {
                SessionPathState::Present(session) => session,
                SessionPathState::Missing => return Ok(false),
                SessionPathState::Error(error) => return Err(error),
            };
            if SessionExecutionIdentity::from_session(&durable)
                .ok()
                .flatten()
                .as_ref()
                != Some(expected)
            {
                return Ok(false);
            }
            write_session_toml_atomic(&path, &content)?;
            Ok(true)
        })
    }

    /// Persist this Session only when the durable value still equals the
    /// caller's complete pre-mutation snapshot.
    ///
    /// This is the migration CAS for legacy unbound Sessions, which cannot
    /// yet carry a [`SessionExecutionIdentity`]. Comparing every canonical
    /// field prevents a stale clone from overwriting concurrent runtime or
    /// ownership updates while adding the first execution binding.
    pub fn save_if_unchanged(&self, dir: &Path, expected: &Session) -> std::io::Result<bool> {
        validate_session_id_path_component(&self.id)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        if self.id != expected.id {
            return Ok(false);
        }
        let content = serialize_session_toml(self)?;
        let expected_content = serialize_session_toml(expected)?;
        with_session_lock(dir, &self.id, "Session::save_if_unchanged", None, || {
            self.commit_if_unchanged_under_lease(dir, &content, &expected_content)
        })
    }

    /// Use the caller's already-held lease for this exact Session, retaining
    /// the ordinary canonical snapshot CAS instead of entering a nested lease.
    pub fn save_if_unchanged_under_lease(
        &self,
        dir: &Path,
        expected: &Session,
    ) -> std::io::Result<bool> {
        require_current_thread_session_lease()?;
        validate_session_id_path_component(&self.id)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        if self.id != expected.id {
            return Ok(false);
        }
        self.commit_if_unchanged_under_lease(
            dir,
            &serialize_session_toml(self)?,
            &serialize_session_toml(expected)?,
        )
    }

    fn commit_if_unchanged_under_lease(
        &self,
        dir: &Path,
        content: &str,
        expected_content: &str,
    ) -> std::io::Result<bool> {
        require_current_thread_session_lease()?;
        let path = session_file_path(dir, &self.id);
        let durable = match inspect_session_path(&path) {
            SessionPathState::Present(session) => session,
            SessionPathState::Missing => return Ok(false),
            SessionPathState::Error(error) => return Err(error),
        };
        if serialize_session_toml(&durable)? != expected_content {
            return Ok(false);
        }
        write_session_toml_atomic(&path, content)?;
        Ok(true)
    }

    /// Create this Session when absent, or replace one exact pre-mutation
    /// snapshot. Any same-id value with different durable contents is
    /// retained byte-identically.
    pub fn save_if_absent_or_unchanged(
        &self,
        dir: &Path,
        expected: &Session,
    ) -> std::io::Result<bool> {
        validate_session_id_path_component(&self.id)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        if self.id != expected.id {
            return Ok(false);
        }
        let content = serialize_session_toml(self)?;
        let expected_content = serialize_session_toml(expected)?;
        let operation = "Session::save_if_absent_or_unchanged";
        with_session_lock(dir, &self.id, operation, None, || {
            let path = session_file_path(dir, &self.id);
            match inspect_session_path(&path) {
                SessionPathState::Missing => {}
                SessionPathState::Present(session)
                    if serialize_session_toml(&session)? == expected_content => {}
                SessionPathState::Present(_) => return Ok(false),
                SessionPathState::Error(error) => return Err(error),
            }
            write_session_toml_atomic(&path, &content)?;
            Ok(true)
        })
    }

    /// Deserialize a session from a TOML file verbatim. SPEC-1921 FR-066:
    /// `load` must not silently rewrite `launch_args`. Callers that need
    /// legacy migration applied should use [`Session::load_and_migrate`].
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let stamp = FileVersion::read(path);
        if let Some(session) = stamp
            .as_ref()
            .and_then(|stamp| loaded_sessions().get(path, stamp))
        {
            return Ok(session);
        }
        let session = Self::parse_file(path)?;
        if let Some(stamp) = stamp.filter(FileVersion::is_settled) {
            loaded_sessions().insert(path, stamp, session.clone());
        }
        Ok(session)
    }

    fn parse_file(path: &Path) -> std::io::Result<Self> {
        #[cfg(test)]
        SESSION_FILE_PARSES.with(|count| count.set(count.get() + 1));
        let content = std::fs::read_to_string(path)?;
        let mut session: Self = toml::from_str(&content).map_err(|error| {
            tracing::warn!(path = %path.display(), %error, "Cannot load session; leaving it unchanged");
            std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
        })?;
        session.normalize_fast_mode_fields();
        Ok(session)
    }

    pub(crate) fn from_toml_value(value: toml::Value) -> Result<Self, toml::de::Error> {
        let mut session: Self = value.try_into()?;
        session.normalize_fast_mode_fields();
        Ok(session)
    }

    /// Load a session and apply any pending legacy migrations. Production
    /// call sites (runtime hooks, daemon, wizard Quick Start, board view)
    /// should prefer this over [`Session::load`] so legacy TOML files get
    /// their default `launch_args` filled in. SPEC-1921 FR-066.
    pub fn load_and_migrate(path: &Path) -> std::io::Result<Self> {
        let mut session = Self::load(path)?;
        session.migrate_legacy_launch_args();
        Ok(session)
    }

    /// Idempotent migration helper for pre-Phase-53 session TOML files.
    /// Walks the `schema_version` forward to
    /// [`Session::CURRENT_SCHEMA_VERSION`], injecting any missing canonical
    /// launch args (such as Codex's inline and selection-UI defaults) along the way.
    pub fn migrate_legacy_launch_args(&mut self) {
        if self.schema_version < 1 {
            // Schema 0 -> 1: apply canonical default args at the correct
            // runner prefix position so legacy sessions written before
            // SPEC-1921 FR-064 pick up canonical defaults (Issue #2091).
            normalize_launch_args(&self.agent_id, &self.launch_command, &mut self.launch_args);
            self.schema_version = 1;
        }

        if self.schema_version < 2 {
            scrub_legacy_codex_feature_enablement(
                &self.agent_id,
                &mut self.launch_args,
                "codex_hooks",
            );
            self.schema_version = 2;
        }

        if self.schema_version < 3 {
            if self.worktree_path.exists()
                && !matches!(self.status, AgentStatus::Stopped | AgentStatus::Unknown)
            {
                self.status = AgentStatus::Interrupted;
            }
            self.schema_version = 3;
        }

        if self.schema_version < 4 {
            // Schema 3 -> 4: codex-cli removed the `goals` feature flag, and it
            // rejects unknown `--enable` values before reading the config, so a
            // persisted session replaying it dies with
            // `Unknown feature flag: goals` (Issue #4127).
            scrub_legacy_codex_feature_enablement(&self.agent_id, &mut self.launch_args, "goals");
            self.schema_version = 4;
        }

        if self.schema_version < 5 {
            // Schema 4 -> 5: older Sessions have no interruption streak.
            // Keep the existing identity, lifecycle evidence, and restore policy.
            self.consecutive_interruptions = 0;
            self.schema_version = 5;
        }
    }

    fn normalize_fast_mode_fields(&mut self) {
        if self.codex_fast_mode {
            self.fast_mode = true;
        }
    }

    pub fn fast_mode_enabled(&self) -> bool {
        self.fast_mode || self.codex_fast_mode
    }

    /// Restore the explicitly selected Codex tier from the persisted command.
    /// Older boolean-only sessions retain their effective Off behavior.
    pub fn codex_speed(&self) -> CodexSpeed {
        if self.agent_id != AgentId::Codex {
            return CodexSpeed::Off;
        }
        self.launch_args
            .windows(2)
            .filter(|pair| matches!(pair[0].as_str(), "-c" | "--config"))
            .filter_map(|pair| pair[1].strip_prefix("service_tier="))
            .next_back()
            .map(|tier| match tier.trim_matches(['\"', '\'']) {
                "fast" | "priority" => CodexSpeed::Fast,
                "ultrafast" => CodexSpeed::Ultrafast,
                _ => CodexSpeed::Off,
            })
            .unwrap_or_default()
    }
}

fn validate_session_execution_binding(
    session: &Session,
    binding: &SessionExecutionBinding,
) -> Result<(), String> {
    if binding.schema_version != SessionExecutionBinding::CURRENT_SCHEMA_VERSION {
        return Err(format!(
            "unsupported execution binding schema version: {}",
            binding.schema_version
        ));
    }
    if binding.session_id != session.id {
        return Err("execution binding session does not match the durable Session".to_string());
    }
    if session.repo_hash.as_deref() != Some(binding.repo_hash.as_str()) {
        return Err(
            "execution binding repository does not match the durable Session repository"
                .to_string(),
        );
    }
    if !matches!(binding.owner_kind.as_str(), "spec" | "issue") {
        return Err("execution binding owner kind must be `spec` or `issue`".to_string());
    }
    if session.linked_issue_number != Some(binding.owner_number) {
        // Issue #3489: this refusal fires before the PTY starts, so its text is
        // the only thing the pane ever shows. Name both sides of the mismatch so
        // the operator can tell which Session and which owner disagree.
        let linked = session.linked_issue_number.map_or_else(
            || "no linked owner".to_string(),
            |number| format!("issue #{number}"),
        );
        return Err(format!(
            "{EXECUTION_BINDING_OWNER_MISMATCH}: Session {} is linked to {linked}, but the binding owns {} #{}",
            session.id, binding.owner_kind, binding.owner_number
        ));
    }
    if binding.identity.generation_id.trim().is_empty() {
        return Err("execution binding generation id must be non-empty".to_string());
    }
    if binding.identity.binding_id.trim().is_empty() {
        return Err("execution binding id must be non-empty".to_string());
    }
    if binding.identity.ledger_head_hash.trim().is_empty() {
        return Err("execution binding ledger head hash must be non-empty".to_string());
    }
    if binding.capability_generation == 0 {
        return Err("execution binding capability generation must be positive".to_string());
    }
    Ok(())
}

/// Validate the exact container cwd stored for a Docker-backed Session.
///
/// Container paths are POSIX paths on every host platform, including Windows.
/// Validate their string form instead of relying on host-native `Path`
/// semantics.
pub fn validate_docker_runtime_worktree_path(path: &Path) -> Result<(), String> {
    let Some(path) = path.to_str() else {
        return Err("Docker runtime worktree must be an absolute POSIX path".to_string());
    };
    let contains_unsafe_component = path
        .split('/')
        .skip(1)
        .any(|component| component.is_empty() || matches!(component, "." | ".."));
    if !path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || contains_unsafe_component
    {
        return Err(format!(
            "Docker runtime worktree must be an absolute POSIX path without traversal components: {path:?}"
        ));
    }
    Ok(())
}

/// Validate a Session id before using it as one filesystem path component.
///
/// Existing opaque ids remain valid; this only rejects values that are empty,
/// special directory entries, separators, NUL-containing, or absolute/drive
/// paths on either POSIX or Windows.
pub fn validate_session_id_path_component(session_id: &str) -> Result<(), String> {
    let bytes = session_id.as_bytes();
    let is_windows_drive_path =
        bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if session_id.is_empty()
        || matches!(session_id, "." | "..")
        || session_id.contains('/')
        || session_id.contains('\\')
        || session_id.contains('\0')
        || is_windows_drive_path
    {
        return Err(format!(
            "Session id must be a safe path component: {session_id:?}"
        ));
    }
    Ok(())
}

fn session_file_path(dir: &Path, session_id: &str) -> PathBuf {
    dir.join(format!("{session_id}.toml"))
}

fn session_lock_path(dir: &Path, session_id: &str) -> PathBuf {
    dir.join(format!(".{session_id}.lock"))
}

fn serialize_session_toml(session: &Session) -> io::Result<String> {
    toml::to_string_pretty(session)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

fn with_session_lock<T>(
    dir: &Path,
    session_id: &str,
    operation: &str,
    deadline: Option<Instant>,
    action: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let _thread_guard = SessionLeaseThreadGuard::enter()?;
    fs::create_dir_all(dir)?;
    let lock = acquire_session_lock(dir, session_id, operation, deadline)?;
    let result = action();
    let unlocked = lock.unlock();
    result.and_then(|value| unlocked.map(|()| value))
}

fn acquire_session_lock(
    dir: &Path,
    session_id: &str,
    operation: &str,
    deadline: Option<Instant>,
) -> io::Result<NamedFileLock> {
    NamedFileLock::acquire_until(&session_lock_path(dir, session_id), operation, deadline).map_err(
        |error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                io::Error::new(error.kind(), format!("{SESSION_LEASE_HELD}: {error}"))
            } else {
                error
            }
        },
    )
}

/// Ordered Session path locks held until this guard is dropped.
/// Acquire owner leases first and do not persist these Sessions while held.
#[must_use]
pub struct SessionPathLeases {
    files: Vec<NamedFileLock>,
    _thread_guard: Option<SessionLeaseThreadGuard>,
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl SessionPathLeases {
    fn unlock(self) -> io::Result<()> {
        let mut result = Ok(());
        for file in self.files.into_iter().rev() {
            if let Err(error) = file.unlock() {
                if result.is_ok() {
                    result = Err(error);
                }
            }
        }
        result
    }
}

/// Hold sorted, deduplicated Session path leases across an external transaction.
/// An empty set takes no lock and may be used inside an existing Session lease.
#[track_caller]
pub fn acquire_session_path_leases(
    sessions_dir: &Path,
    session_ids: &[&str],
) -> io::Result<SessionPathLeases> {
    acquire_session_path_leases_until(
        sessions_dir,
        session_ids,
        &format!("Session transaction at {}", std::panic::Location::caller()),
        operation_deadline::now() + SESSION_LEASE_WAIT,
    )
}

/// Hold the per-Session lease while classifying its durable path and running
/// one operation without releasing the lease after a `Missing` observation.
///
/// Callers combining this with an owner ledger lease must acquire the owner
/// lease first and must not persist the same Session from `operation`.
#[track_caller]
pub fn with_session_path_lease<T, F>(
    sessions_dir: &Path,
    session_id: &str,
    operation: F,
) -> io::Result<T>
where
    F: FnOnce(SessionPathState) -> io::Result<T>,
{
    with_session_path_lease_wait(sessions_dir, session_id, SESSION_LEASE_WAIT, operation)
}

/// [`with_session_path_lease`] with an explicit wait bound for retry-aware
/// callers and deterministic contention tests.
#[track_caller]
pub fn with_session_path_lease_wait<T, F>(
    sessions_dir: &Path,
    session_id: &str,
    wait: Duration,
    operation: F,
) -> io::Result<T>
where
    F: FnOnce(SessionPathState) -> io::Result<T>,
{
    with_named_session_path_lease_until(
        sessions_dir,
        session_id,
        &format!("Session transaction at {}", std::panic::Location::caller()),
        operation_deadline::now() + wait,
        operation,
    )
}

/// Lease an exact Session path with an absolute wait limit and a diagnostic operation name.
pub fn with_named_session_path_lease_until<T>(
    sessions_dir: &Path,
    session_id: &str,
    operation_name: &str,
    deadline: Instant,
    operation: impl FnOnce(SessionPathState) -> io::Result<T>,
) -> io::Result<T> {
    let leases =
        acquire_session_path_leases_until(sessions_dir, &[session_id], operation_name, deadline)?;
    let result = operation(inspect_session_path(&session_file_path(
        sessions_dir,
        session_id,
    )));
    match leases.unlock() {
        Ok(()) => result,
        Err(unlock_error) => match result {
            Ok(_) => Err(unlock_error),
            Err(operation_error) => Err(operation_error),
        },
    }
}

fn acquire_session_path_leases_until(
    sessions_dir: &Path,
    session_ids: &[&str],
    operation: &str,
    deadline: Instant,
) -> io::Result<SessionPathLeases> {
    let ids: BTreeSet<_> = session_ids.iter().copied().collect();
    let mut leases = SessionPathLeases {
        files: Vec::new(),
        _thread_guard: if ids.is_empty() {
            None
        } else {
            Some(SessionLeaseThreadGuard::enter()?)
        },
        _not_send: std::marker::PhantomData,
    };
    if ids.is_empty() {
        return Ok(leases);
    }
    for id in &ids {
        validate_session_id_path_component(id)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    }
    fs::create_dir_all(sessions_dir)?;
    for id in ids {
        leases.files.push(acquire_session_lock(
            sessions_dir,
            id,
            operation,
            Some(deadline),
        )?);
    }
    Ok(leases)
}

/// Hold the per-Session lease while reading one exact durable Session and
/// running an already-authorized operation.
///
/// This is an exclusive, bounded lease because capability rotation and
/// Session persistence use the same lock file. Callers combining this with an
/// owner ledger lease must acquire the owner lease first and must not persist
/// the same Session from `operation`.
#[track_caller]
pub fn with_session_lease<T, F>(
    sessions_dir: &Path,
    session_id: &str,
    operation: F,
) -> io::Result<T>
where
    F: FnOnce(&Session) -> io::Result<T>,
{
    with_session_lease_wait(sessions_dir, session_id, SESSION_LEASE_WAIT, operation)
}

/// [`with_session_lease`] with an explicit wait bound for retry-aware callers
/// and deterministic contention tests.
#[track_caller]
pub fn with_session_lease_wait<T, F>(
    sessions_dir: &Path,
    session_id: &str,
    wait: Duration,
    operation: F,
) -> io::Result<T>
where
    F: FnOnce(&Session) -> io::Result<T>,
{
    with_named_session_lease_wait(
        sessions_dir,
        session_id,
        &format!("Session transaction at {}", std::panic::Location::caller()),
        wait,
        operation,
    )
}

/// Like [`with_session_lease_wait`] with a diagnostic name for the protected operation.
pub fn with_named_session_lease_wait<T>(
    sessions_dir: &Path,
    session_id: &str,
    operation_name: &str,
    wait: Duration,
    operation: impl FnOnce(&Session) -> io::Result<T>,
) -> io::Result<T> {
    with_named_session_path_lease_until(
        sessions_dir,
        session_id,
        operation_name,
        operation_deadline::now() + wait,
        |state| match state {
            SessionPathState::Present(session) => operation(&session),
            SessionPathState::Missing => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Session not found: {session_id}"),
            )),
            SessionPathState::Error(error) => Err(error),
        },
    )
}

/// Lease two distinct Sessions in lexical order under an already-held owner
/// lease. A single thread guard covers the pair; ordinary nested Session
/// leases remain forbidden. The callback receives Sessions in caller order.
#[track_caller]
pub fn with_session_pair_lease<T>(
    sessions_dir: &Path,
    session_ids: [&str; 2],
    operation: impl FnOnce([Session; 2]) -> io::Result<T>,
) -> io::Result<T> {
    let _thread_guard = SessionLeaseThreadGuard::enter()?;
    if session_ids[0] == session_ids[1] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Session pair must be distinct",
        ));
    }
    for id in session_ids {
        validate_session_id_path_component(id)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    }
    fs::create_dir_all(sessions_dir)?;
    let mut ordered = session_ids;
    ordered.sort_unstable();
    let deadline = operation_deadline::now() + SESSION_LEASE_WAIT;
    let operation_name = format!(
        "Session pair transaction at {}",
        std::panic::Location::caller()
    );
    let mut locks = Vec::with_capacity(2);
    for id in ordered {
        locks.push(acquire_session_lock(
            sessions_dir,
            id,
            &operation_name,
            Some(deadline),
        )?);
    }
    let sessions = [
        Session::load(&session_file_path(sessions_dir, session_ids[0]))?,
        Session::load(&session_file_path(sessions_dir, session_ids[1]))?,
    ];
    let result = operation(sessions);
    // File ownership is the RAII lock guard, including every early error.
    drop(locks);
    result
}

/// Finalize an exact observed runtime after its child exit was proved by the
/// caller. Supports unbound duplicate Sessions as well as bound ones. Both
/// durable snapshots must still match under the caller's Session lease.
pub fn persist_observed_session_runtime_stopped_under_lease(
    sessions_dir: &Path,
    expected: &Session,
    host_pid: u32,
    expected_runtime: &SessionRuntimeState,
) -> io::Result<bool> {
    require_current_thread_session_lease()?;
    validate_session_id_path_component(&expected.id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    if host_pid == 0
        || expected_runtime
            .runtime_incarnation
            .is_none_or(|value| value == 0)
        || expected_runtime
            .host_started_at
            .is_none_or(|value| value == 0)
        || expected_runtime.child_pid.is_none_or(|value| value == 0)
        || expected_runtime
            .child_started_at
            .is_none_or(|value| value == 0)
    {
        return Ok(false);
    }
    let path = session_file_path(sessions_dir, &expected.id);
    let mut current = Session::load(&path)?;
    if serialize_session_toml(&current)? != serialize_session_toml(expected)? {
        return Ok(false);
    }
    let runtime_path = runtime_state_path_for_pid(sessions_dir, host_pid, &expected.id);
    let writer = runtime_writer_lease(&runtime_path)?;
    let _publication = runtime_publication_lease(&runtime_path)?;
    let mut runtime = SessionRuntimeState::load(&runtime_path)?;
    if runtime.execution_identity != expected_runtime.execution_identity
        || runtime.runtime_incarnation != expected_runtime.runtime_incarnation
        || runtime.host_started_at != expected_runtime.host_started_at
        || runtime.child_pid != expected_runtime.child_pid
        || runtime.child_started_at != expected_runtime.child_started_at
    {
        return Ok(false);
    }
    current.update_status(AgentStatus::Stopped);
    current.restore_window_on_startup = false;
    runtime.status = AgentStatus::Stopped;
    runtime.updated_at = UtcTimestamp::now();
    write_session_toml_atomic(&path, &serialize_session_toml(&current)?)?;
    writer.save(&runtime)?;
    Ok(true)
}

fn write_session_toml_atomic(path: &Path, content: &str) -> io::Result<()> {
    write_session_toml_atomic_with_replace(path, content, |temporary, destination| {
        fs::rename(temporary, destination)
    })
}

/// Whether a Session write waits for the storage device before returning.
///
/// Issue #3777: `sync_all` is the only call in the atomic write that blocks on
/// the device, and a stalled Windows runner turned one Session write on the
/// UserPromptSubmit path into 192ms against a 200ms budget for the whole hook.
/// The hook only stamps `last_hook_event` / `updated_at` liveness there and the
/// next event rewrites it, so it takes [`SessionDurability::RenameOnly`]; every
/// other Session writer keeps waiting for the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionDurability {
    FlushToDevice,
    RenameOnly,
}

fn write_session_toml_atomic_with_durability(
    path: &Path,
    content: &str,
    durability: SessionDurability,
) -> io::Result<()> {
    match durability {
        SessionDurability::FlushToDevice => write_session_toml_atomic(path, content),
        SessionDurability::RenameOnly => {
            write_session_toml_unflushed_with_replace(path, content, |temporary, destination| {
                fs::rename(temporary, destination)
            })
        }
    }
}

fn write_session_toml_atomic_with_replace<F>(
    path: &Path,
    content: &str,
    replace: F,
) -> io::Result<()>
where
    F: FnOnce(&Path, &Path) -> io::Result<()>,
{
    write_session_toml_with_replace(path, content, SessionDurability::FlushToDevice, replace)
}

fn write_session_toml_unflushed_with_replace<F>(
    path: &Path,
    content: &str,
    replace: F,
) -> io::Result<()>
where
    F: FnOnce(&Path, &Path) -> io::Result<()>,
{
    write_session_toml_with_replace(path, content, SessionDurability::RenameOnly, replace)
}

fn write_session_toml_with_replace<F>(
    path: &Path,
    content: &str,
    durability: SessionDurability,
    replace: F,
) -> io::Result<()>
where
    F: FnOnce(&Path, &Path) -> io::Result<()>,
{
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "session TOML path must have a parent directory",
        )
    })?;
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("session.toml");
    let tmp_path = parent.join(format!(
        ".{file_name}.tmp-{}-{}",
        std::process::id(),
        Uuid::new_v4()
    ));

    let write_result = (|| -> io::Result<()> {
        let mut tmp = File::create(&tmp_path)?;
        tmp.write_all(content.as_bytes())?;
        match durability {
            SessionDurability::FlushToDevice => tmp.sync_all(),
            SessionDurability::RenameOnly => Ok(()),
        }
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(error);
    }

    if let Err(error) = replace(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(error);
    }

    match durability {
        SessionDurability::FlushToDevice => sync_parent_dir(parent),
        SessionDurability::RenameOnly => Ok(()),
    }
}

#[cfg(unix)]
fn sync_parent_dir(parent: &Path) -> io::Result<()> {
    File::open(parent)?.sync_all()
}

#[cfg(not(unix))]
fn sync_parent_dir(_parent: &Path) -> io::Result<()> {
    Ok(())
}

/// Load, mutate, and persist one session under a per-session file lock.
///
/// Production read-modify-write paths should use this helper instead of
/// loading a `Session` and later calling [`Session::save`], otherwise
/// concurrent hook/startup updates can still overwrite each other.
pub fn update_session<F>(sessions_dir: &Path, session_id: &str, mutate: F) -> io::Result<Session>
where
    F: FnOnce(&mut Session) -> io::Result<()>,
{
    validate_session_id_path_component(session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    with_session_lock(sessions_dir, session_id, "update_session", None, || {
        let path = session_file_path(sessions_dir, session_id);
        let mut session = Session::load_and_migrate(&path)?;
        mutate(&mut session)?;
        let content = serialize_session_toml(&session)?;
        write_session_toml_atomic(&path, &content)?;
        Ok(session)
    })
}

/// [`update_session`] with an explicit lease wait bound for latency-critical,
/// fail-open callers such as managed hook bookkeeping.
pub fn update_session_with_wait<F>(
    sessions_dir: &Path,
    session_id: &str,
    wait: Duration,
    mutate: F,
) -> io::Result<Session>
where
    F: FnOnce(&mut Session) -> io::Result<()>,
{
    update_session_with_wait_and_durability(
        sessions_dir,
        session_id,
        wait,
        SessionDurability::FlushToDevice,
        mutate,
    )
}

fn update_session_with_wait_and_durability<F>(
    sessions_dir: &Path,
    session_id: &str,
    wait: Duration,
    durability: SessionDurability,
    mutate: F,
) -> io::Result<Session>
where
    F: FnOnce(&mut Session) -> io::Result<()>,
{
    validate_session_id_path_component(session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let operation = "update_session_with_wait";
    let deadline = Some(operation_deadline::now() + wait);
    with_session_lock(sessions_dir, session_id, operation, deadline, || {
        let path = session_file_path(sessions_dir, session_id);
        let mut session = Session::load_and_migrate(&path)?;
        mutate(&mut session)?;
        let content = serialize_session_toml(&session)?;
        write_session_toml_atomic_with_durability(&path, &content, durability)?;
        Ok(session)
    })
}

/// Load and mutate one session under a per-session file lock, persisting it
/// only when migration or mutation changes its normalized value.
///
/// Comparing canonical values before and after mutation keeps comments,
/// formatting, and file identity intact for semantic no-ops while preserving
/// required schema migrations.
pub fn update_session_if_changed<F>(
    sessions_dir: &Path,
    session_id: &str,
    mutate: F,
) -> io::Result<Session>
where
    F: FnOnce(&mut Session) -> io::Result<()>,
{
    validate_session_id_path_component(session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let operation = "update_session_if_changed";
    with_session_lock(sessions_dir, session_id, operation, None, || {
        let path = session_file_path(sessions_dir, session_id);
        let mut session = Session::load(&path)?;
        let before = serialize_session_toml(&session)?;
        session.migrate_legacy_launch_args();
        mutate(&mut session)?;
        let after = serialize_session_toml(&session)?;
        if after != before {
            write_session_toml_atomic(&path, &after)?;
        }
        Ok(session)
    })
}

/// Mutate one Session only when its complete durable snapshot still matches
/// the caller's preflight value.
///
/// The callback runs while the per-Session lock is held. Callers may use this
/// to coordinate an owner-ledger commit with the Session publication, but
/// must acquire the owner lease before calling this helper. The Session write
/// happens only after the callback succeeds; a stale replacement reports
/// [`SessionSnapshotUpdateOutcome::SnapshotChanged`] without invoking the
/// callback or changing durable bytes.
#[must_use]
#[derive(Debug)]
pub enum SessionSnapshotUpdateOutcome<T> {
    SnapshotChanged,
    SnapshotUnreadable(io::Error),
    Updated(T),
    MutationFailed(io::Error),
}

pub fn update_session_if_unchanged_with<T, F>(
    sessions_dir: &Path,
    expected: &Session,
    mutate: F,
) -> io::Result<SessionSnapshotUpdateOutcome<T>>
where
    F: FnOnce(&mut Session) -> io::Result<T>,
{
    validate_session_id_path_component(&expected.id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let expected_content = serialize_session_toml(expected)?;
    update_session_if_matches_with(
        sessions_dir,
        expected,
        |current, _| Ok(serialize_session_toml(current)? == expected_content),
        mutate,
    )
}

/// Update the latest Session under the same bounded, atomic snapshot transaction
/// as [`update_session_if_unchanged_with`], using an operation-specific comparison.
/// The predicate runs before mutation under the lease; rejected or unreadable
/// snapshots never invoke `mutate`, and semantic no-ops preserve durable bytes.
pub fn update_session_if_matches_with<T, P, F>(
    sessions_dir: &Path,
    expected: &Session,
    matches: P,
    mutate: F,
) -> io::Result<SessionSnapshotUpdateOutcome<T>>
where
    P: FnOnce(&Session, &Session) -> io::Result<bool>,
    F: FnOnce(&mut Session) -> io::Result<T>,
{
    with_session_path_lease(sessions_dir, &expected.id, |state| {
        let path = session_file_path(sessions_dir, &expected.id);
        let mut session = match state {
            SessionPathState::Present(session) => *session,
            SessionPathState::Missing => return Ok(SessionSnapshotUpdateOutcome::SnapshotChanged),
            SessionPathState::Error(error) => {
                return Ok(SessionSnapshotUpdateOutcome::SnapshotUnreadable(error))
            }
        };
        if !matches(&session, expected)? {
            return Ok(SessionSnapshotUpdateOutcome::SnapshotChanged);
        }
        let before = serialize_session_toml(&session)?;
        let value = match mutate(&mut session) {
            Ok(value) => value,
            Err(error) => return Ok(SessionSnapshotUpdateOutcome::MutationFailed(error)),
        };
        let after = serialize_session_toml(&session)?;
        if after != before {
            write_session_toml_atomic(&path, &after)?;
        }
        Ok(SessionSnapshotUpdateOutcome::Updated(value))
    })
}

/// Remove one uncommitted Session only when its durable execution binding
/// still matches the exact Prepared candidate selected by the caller.
///
/// Runtime sidecars are deleted before the Session TOML (the commit marker),
/// so an interrupted cleanup remains retryable and can never delete a
/// replacement Session that reused the same public id with different
/// authority.
pub fn remove_session_if_execution_identity_matches(
    sessions_dir: &Path,
    session_id: &str,
    expected: &SessionExecutionIdentity,
) -> io::Result<bool> {
    remove_session_if_execution_identity_matches_with(sessions_dir, session_id, expected, || Ok(()))
}

/// Run the caller's cleanup commit and remove its candidate Session while the
/// same per-session lock protects the exact binding and Agent identity.
///
/// This closes the validator-to-cleanup race: a concurrent [`Session::save`]
/// cannot replace the Session after validation but before the durable cleanup
/// callback and unlink.
pub fn remove_session_if_execution_identity_matches_with<F>(
    sessions_dir: &Path,
    session_id: &str,
    expected: &SessionExecutionIdentity,
    before_remove: F,
) -> io::Result<bool>
where
    F: FnOnce() -> io::Result<()>,
{
    remove_session_if_execution_identity_matches_or_missing_inner(
        sessions_dir,
        session_id,
        expected,
        false,
        before_remove,
    )
}

/// Commit cleanup when the candidate is either still the exact Session or
/// was never materialized. Any existing non-matching Session fails closed.
pub fn remove_session_if_execution_identity_matches_or_missing_with<F>(
    sessions_dir: &Path,
    session_id: &str,
    expected: &SessionExecutionIdentity,
    before_remove: F,
) -> io::Result<bool>
where
    F: FnOnce() -> io::Result<()>,
{
    remove_session_if_execution_identity_matches_or_missing_inner(
        sessions_dir,
        session_id,
        expected,
        true,
        before_remove,
    )
}

fn remove_session_if_execution_identity_matches_or_missing_inner<F>(
    sessions_dir: &Path,
    session_id: &str,
    expected: &SessionExecutionIdentity,
    commit_if_missing: bool,
    before_remove: F,
) -> io::Result<bool>
where
    F: FnOnce() -> io::Result<()>,
{
    validate_session_id_path_component(session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    if expected.session_id != session_id
        || expected.execution_binding.session_id != expected.session_id
    {
        return Ok(false);
    }
    let operation = "remove_session_if_execution_identity_matches";
    with_session_lock(sessions_dir, session_id, operation, None, || {
        let path = session_file_path(sessions_dir, session_id);
        let session = match inspect_session_path(&path) {
            SessionPathState::Present(session) => session,
            SessionPathState::Missing => {
                if commit_if_missing {
                    before_remove()?;
                    return Ok(true);
                }
                return Ok(false);
            }
            SessionPathState::Error(error) => return Err(error),
        };
        let actual_identity = match SessionExecutionIdentity::from_session(&session) {
            Ok(Some(identity)) => identity,
            Ok(None) | Err(_) => return Ok(false),
        };
        if &actual_identity != expected {
            return Ok(false);
        }
        before_remove()?;

        let runtime_root = sessions_dir.join("runtime");
        match fs::symlink_metadata(&runtime_root) {
            Ok(_) => {
                for entry in fs::read_dir(&runtime_root)? {
                    let entry = entry?;
                    if !entry.file_type()?.is_dir()
                        || entry
                            .file_name()
                            .to_str()
                            .and_then(|value| value.parse::<u32>().ok())
                            .is_none()
                    {
                        continue;
                    }
                    let runtime_path = entry.path().join(format!("{session_id}.json"));
                    match fs::remove_file(runtime_path) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::remove_file(&path)?;
        #[cfg(unix)]
        File::open(
            path.parent()
                .ok_or_else(|| io::Error::other("Session path has no parent directory"))?,
        )?
        .sync_all()?;
        Ok(true)
    })
}

/// Drop every enablement of one Codex feature flag from a persisted
/// `launch_args`, in both the `--enable <feature>` and
/// `-c features.<feature>=true` spellings. Used when upstream codex-cli retires
/// a flag: it rejects unknown `--enable` values before reading the config, so a
/// stale arg makes the session unlaunchable rather than merely inert.
fn scrub_legacy_codex_feature_enablement(
    agent_id: &AgentId,
    args: &mut Vec<String>,
    feature: &str,
) {
    if !matches!(agent_id, AgentId::Codex) {
        return;
    }

    let mut cleaned = Vec::with_capacity(args.len());
    let mut index = 0;
    while index < args.len() {
        if let Some(next) = args.get(index + 1) {
            if should_strip_codex_feature_enablement(&args[index], next, feature) {
                index += 2;
                continue;
            }
        }
        cleaned.push(args[index].clone());
        index += 1;
    }

    *args = cleaned;
}

fn should_strip_codex_feature_enablement(flag: &str, value: &str, feature: &str) -> bool {
    (flag == "--enable" && value == feature)
        || (flag == "-c" && normalize_config_override(value) == format!("features.{feature}=true"))
}

fn normalize_config_override(value: &str) -> String {
    value.chars().filter(|c| !c.is_whitespace()).collect()
}

impl SessionRuntimeState {
    /// Create a new runtime state snapshot for the given status.
    pub fn new(status: AgentStatus) -> Self {
        let now = UtcTimestamp::now();
        Self {
            status,
            updated_at: now,
            last_activity_at: now,
            execution_identity: None,
            runtime_incarnation: None,
            host_started_at: None,
            child_pid: None,
            child_started_at: None,
            source_event: None,
            active_tool_calls: None,
            left_work_going: None,
            last_completed_hook_event_at: None,
            last_completed_hook_outcome: None,
            current_hook_event: None,
            pending_discussion: None,
        }
    }

    /// Create an exact runtime proof for one durable producing Session.
    pub fn for_execution(
        status: AgentStatus,
        identity: &SessionExecutionIdentity,
        incarnation: u64,
    ) -> Self {
        Self {
            execution_identity: Some(identity.clone()),
            runtime_incarnation: Some(incarnation),
            ..Self::new(status)
        }
    }

    /// Create exact Running proof including the PTY child process identity.
    pub fn for_execution_process(
        status: AgentStatus,
        identity: &SessionExecutionIdentity,
        incarnation: u64,
        host_started_at: u64,
        child_pid: u32,
        child_started_at: u64,
    ) -> Self {
        Self {
            host_started_at: Some(host_started_at),
            child_pid: Some(child_pid),
            child_started_at: Some(child_started_at),
            ..Self::for_execution(status, identity, incarnation)
        }
    }

    /// Create a runtime state snapshot from a supported hook event.
    pub fn from_hook_event(event: &str) -> Option<Self> {
        let status = hook_event_status(event)?;
        Some(Self {
            source_event: Some(event.to_string()),
            ..Self::new(status)
        })
    }

    /// A necessary observation for handoff, never a replacement for source,
    /// process, activity, input, checkpoint or native authority checks.
    pub fn is_current_normal_stop(&self) -> bool {
        self.current_hook_event.as_ref().is_some_and(|current| {
            current.is_valid()
                && current.event == "Stop"
                && current.outcome == Some(HookCompletionOutcome::Normal)
        })
    }

    /// Save the runtime state to a JSON sidecar file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        runtime_writer_lease(path)?.save(self)
    }

    fn save_under_writer(&self, path: &Path) -> std::io::Result<()> {
        let _publication = runtime_publication_lease(path)?;
        if Self::load(path).ok().as_ref() == Some(self) {
            return Ok(());
        }
        let mut replacement = self.clone();
        // Generic lifecycle/context writers cannot retain current certification
        // across a material change. Hook output publishes its owned receipt
        // explicitly under the same writer and publication leases.
        replacement.current_hook_event = None;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(&replacement)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let tmp_path = dir.join(format!(
            ".{}.tmp-{}",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("runtime.json"),
            Uuid::new_v4()
        ));

        {
            let mut tmp = std::fs::File::create(&tmp_path)?;
            tmp.write_all(content.as_bytes())?;
            tmp.write_all(b"\n")?;
            tmp.sync_all()?;
        }

        if let Err(error) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(error);
        }
        sync_parent_dir(dir)
    }

    /// Load the runtime state from a JSON sidecar file.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        serde_json::from_str(&content)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
    }
}

/// Retain this shared lease from reading a runtime sidecar through publishing
/// its replacement. GC takes the exclusive counterpart only during unlink.
/// Acquire after any Session lease; paths outside the PID runtime layout have
/// no namespace to collect and return `None`. Contention is bounded by the
/// existing Session persistence wait, rather than stalling a hook indefinitely.
pub fn runtime_publication_lease(path: &Path) -> io::Result<Option<File>> {
    let publication = path
        .parent()
        .and_then(Path::parent)
        .filter(|root| root.file_name().is_some_and(|name| name == "runtime"))
        .and_then(Path::parent)
        .map(crate::runtime_gc::runtime_publication_lock)
        .transpose()?;
    if let Some(publication) = publication.as_ref() {
        let deadline = Instant::now() + SESSION_LEASE_WAIT;
        loop {
            match FileExt::try_lock_shared(publication) {
                Ok(()) => break,
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        || error.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
                {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(error);
                    }
                    std::thread::sleep(
                        SESSION_LEASE_POLL.min(deadline.saturating_duration_since(now)),
                    );
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(publication)
}

/// Serialize one runtime sidecar's read-modify-write without waiting on the
/// durable Session metadata lease. Acquire after any Session lease and before
/// the shared GC publication lease. Keep lock files outside PID namespaces.
pub fn runtime_writer_lease(path: &Path) -> io::Result<RuntimeWriterLease> {
    let filename = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "runtime sidecar has no filename",
        )
    })?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut lock_name = std::ffi::OsString::from(".runtime-writer-");
    let lock_dir = match parent
        .parent()
        .filter(|root| root.file_name().is_some_and(|name| name == "runtime"))
    {
        Some(root) => {
            lock_name.push(parent.file_name().unwrap_or_default());
            lock_name.push("-");
            root.parent().unwrap_or(parent)
        }
        None => parent,
    };
    lock_name.push(filename);
    lock_name.push(".lock");
    fs::create_dir_all(lock_dir)?;
    let writer = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_dir.join(lock_name))?;
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        gwt_core::operation_deadline::now() + SESSION_LEASE_WAIT,
    );
    gwt_core::operation_deadline::lock_exclusive(&writer)?;
    Ok(RuntimeWriterLease {
        path: path.to_path_buf(),
        _writer: writer,
    })
}

/// A writer lease bound to the sidecar whose read-modify-write it protects.
pub struct RuntimeWriterLease {
    path: PathBuf,
    _writer: File,
}

impl RuntimeWriterLease {
    /// Publish while reusing this writer lease, without nested acquisition.
    pub fn save(&self, state: &SessionRuntimeState) -> io::Result<()> {
        state.save_under_writer(&self.path)
    }
}

/// Return the JSON sidecar path for a session runtime state record.
pub fn runtime_state_path(sessions_dir: &Path, session_id: &str) -> PathBuf {
    runtime_state_path_for_pid(sessions_dir, std::process::id(), session_id)
}

/// Return the runtime namespace directory for a specific gwt process id.
pub fn runtime_state_dir_for_pid(sessions_dir: &Path, pid: u32) -> PathBuf {
    sessions_dir.join("runtime").join(pid.to_string())
}

/// Return the JSON sidecar path for a session runtime state record scoped to a
/// specific gwt process id.
pub fn runtime_state_path_for_pid(sessions_dir: &Path, pid: u32, session_id: &str) -> PathBuf {
    runtime_state_dir_for_pid(sessions_dir, pid).join(format!("{session_id}.json"))
}

pub fn active_launch_handshake_path(sessions_dir: &Path, session_id: &str) -> PathBuf {
    sessions_dir
        .join("active-launch-handshakes")
        .join(format!("{session_id}.json"))
}

pub fn manual_handoff_path(sessions_dir: &Path, session_id: &str) -> PathBuf {
    sessions_dir
        .join("manual-handoffs")
        .join(format!("{session_id}.json"))
}

fn validate_active_launch_handshake(
    handshake: &SessionActiveLaunchHandshake,
    session_id: &str,
) -> io::Result<()> {
    let valid_phase = matches!(handshake.phase, SessionActiveLaunchPhase::PreSpawn)
        || matches!(
            handshake.phase,
            SessionActiveLaunchPhase::ChildSpawned {
                child_pid,
                child_started_at,
            } if child_pid > 0 && child_started_at > 0
        );
    if handshake.schema_version != SessionActiveLaunchHandshake::CURRENT_SCHEMA_VERSION
        || handshake.nonce.trim().is_empty()
        || handshake.execution_identity.session_id != session_id
        || handshake.host_pid == 0
        || handshake.host_started_at == 0
        || !valid_phase
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "active launch handshake is invalid",
        ));
    }
    Ok(())
}

fn validate_manual_handoff(
    handoff: &SessionManualHandoffFence,
    session_id: &str,
) -> io::Result<()> {
    if handoff.schema_version != SessionManualHandoffFence::CURRENT_SCHEMA_VERSION
        || handoff.nonce.trim().is_empty()
        || handoff.execution_identity.session_id != session_id
        || handoff.host_pid == 0
        || handoff.host_started_at == 0
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "manual Session handoff fence is invalid",
        ));
    }
    Ok(())
}

fn load_active_launch_handshake(
    sessions_dir: &Path,
    session_id: &str,
) -> io::Result<Option<SessionActiveLaunchHandshake>> {
    let path = active_launch_handshake_path(sessions_dir, session_id);
    match fs::read(&path) {
        Ok(bytes) => {
            let handshake: SessionActiveLaunchHandshake =
                serde_json::from_slice(&bytes).map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("active launch handshake is malformed: {error}"),
                    )
                })?;
            validate_active_launch_handshake(&handshake, session_id)?;
            Ok(Some(handshake))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn load_manual_handoff(
    sessions_dir: &Path,
    session_id: &str,
) -> io::Result<Option<SessionManualHandoffFence>> {
    let path = manual_handoff_path(sessions_dir, session_id);
    match fs::read(&path) {
        Ok(bytes) => {
            let handoff: SessionManualHandoffFence =
                serde_json::from_slice(&bytes).map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("manual Session handoff fence is malformed: {error}"),
                    )
                })?;
            validate_manual_handoff(&handoff, session_id)?;
            Ok(Some(handoff))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn save_json_fence(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Session fence has no parent"))?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("session-fence.json"),
        Uuid::new_v4()
    ));
    {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    sync_parent_dir(parent)
}

fn save_active_launch_handshake(
    sessions_dir: &Path,
    handshake: &SessionActiveLaunchHandshake,
) -> io::Result<()> {
    let path = active_launch_handshake_path(sessions_dir, &handshake.execution_identity.session_id);
    let bytes = serde_json::to_vec_pretty(handshake)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    save_json_fence(&path, &bytes)
}

fn save_manual_handoff(sessions_dir: &Path, handoff: &SessionManualHandoffFence) -> io::Result<()> {
    let path = manual_handoff_path(sessions_dir, &handoff.execution_identity.session_id);
    let bytes = serde_json::to_vec_pretty(handoff)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    save_json_fence(&path, &bytes)
}

/// Create a cross-process Active launch fence while the caller holds the
/// exact Session lease. Existing or malformed evidence fails closed.
pub fn begin_session_active_launch_handshake_under_lease(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
    nonce: &str,
    host_started_at: u64,
) -> io::Result<Option<SessionActiveLaunchHandshake>> {
    require_current_thread_session_lease()?;
    if nonce.trim().is_empty()
        || host_started_at == 0
        || exact_durable_session_under_lease(sessions_dir, expected)?.is_none()
    {
        return Ok(None);
    }
    if load_active_launch_handshake(sessions_dir, &expected.session_id)?.is_some()
        || load_manual_handoff(sessions_dir, &expected.session_id)?.is_some()
    {
        return Ok(None);
    }
    let handshake = SessionActiveLaunchHandshake {
        schema_version: SessionActiveLaunchHandshake::CURRENT_SCHEMA_VERSION,
        nonce: nonce.to_string(),
        execution_identity: expected.clone(),
        host_pid: std::process::id(),
        host_started_at,
        phase: SessionActiveLaunchPhase::PreSpawn,
        created_at: UtcTimestamp::now(),
    };
    save_active_launch_handshake(sessions_dir, &handshake)?;
    Ok(Some(handshake))
}

pub fn read_session_active_launch_handshake_under_lease(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
) -> io::Result<Option<SessionActiveLaunchHandshake>> {
    require_current_thread_session_lease()?;
    if exact_durable_session_under_lease(sessions_dir, expected)?.is_none() {
        return Ok(None);
    }
    match load_active_launch_handshake(sessions_dir, &expected.session_id)? {
        None => Ok(None),
        Some(handshake) if handshake.execution_identity == *expected => Ok(Some(handshake)),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "active launch handshake does not match the exact Session identity",
        )),
    }
}

/// Advance an exact Active launch marker from `PreSpawn` to `ChildSpawned`.
///
/// The complete previously-read marker is the CAS token. A stale/replaced
/// marker, changed durable Session, invalid child identity, or non-`PreSpawn`
/// phase returns `None` without rewriting the marker.
pub fn mark_session_active_launch_handshake_child_spawned_under_lease(
    sessions_dir: &Path,
    expected: &SessionActiveLaunchHandshake,
    child_pid: u32,
    child_started_at: u64,
) -> io::Result<Option<SessionActiveLaunchHandshake>> {
    require_current_thread_session_lease()?;
    if child_pid == 0
        || child_started_at == 0
        || expected.phase != SessionActiveLaunchPhase::PreSpawn
        || exact_durable_session_under_lease(sessions_dir, &expected.execution_identity)?.is_none()
    {
        return Ok(None);
    }
    let Some(current) =
        load_active_launch_handshake(sessions_dir, &expected.execution_identity.session_id)?
    else {
        return Ok(None);
    };
    if current != *expected {
        return Ok(None);
    }

    let mut updated = current;
    updated.phase = SessionActiveLaunchPhase::ChildSpawned {
        child_pid,
        child_started_at,
    };
    save_active_launch_handshake(sessions_dir, &updated)?;
    Ok(Some(updated))
}

pub fn session_active_launch_handshake_matches_under_lease(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
) -> io::Result<bool> {
    Ok(read_session_active_launch_handshake_under_lease(sessions_dir, expected)?.is_some())
}

/// Clear only the exact fence captured by the launch worker. A replacement
/// marker is never removed by a stale success/failure response.
pub fn clear_session_active_launch_handshake_under_lease(
    sessions_dir: &Path,
    expected: &SessionActiveLaunchHandshake,
) -> io::Result<bool> {
    require_current_thread_session_lease()?;
    if exact_durable_session_under_lease(sessions_dir, &expected.execution_identity)?.is_none() {
        return Ok(false);
    }
    let Some(current) =
        load_active_launch_handshake(sessions_dir, &expected.execution_identity.session_id)?
    else {
        return Ok(false);
    };
    if current != *expected {
        return Ok(false);
    }
    fs::remove_file(active_launch_handshake_path(
        sessions_dir,
        &expected.execution_identity.session_id,
    ))?;
    Ok(true)
}

/// Create one exact durable manual handoff fence while the Session lease is
/// held. Active launch and manual handoff fences are mutually exclusive.
pub fn begin_session_manual_handoff_under_lease(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
    nonce: &str,
    host_started_at: u64,
) -> io::Result<Option<SessionManualHandoffFence>> {
    require_current_thread_session_lease()?;
    if nonce.trim().is_empty()
        || host_started_at == 0
        || exact_durable_session_under_lease(sessions_dir, expected)?.is_none()
    {
        return Ok(None);
    }
    if load_active_launch_handshake(sessions_dir, &expected.session_id)?.is_some()
        || load_manual_handoff(sessions_dir, &expected.session_id)?.is_some()
    {
        return Ok(None);
    }
    let handoff = SessionManualHandoffFence {
        schema_version: SessionManualHandoffFence::CURRENT_SCHEMA_VERSION,
        nonce: nonce.to_string(),
        execution_identity: expected.clone(),
        host_pid: std::process::id(),
        host_started_at,
        created_at: UtcTimestamp::now(),
    };
    save_manual_handoff(sessions_dir, &handoff)?;
    Ok(Some(handoff))
}

/// Read a manual handoff fence only for the exact durable producing Session.
/// Malformed or foreign evidence fails closed instead of being ignored.
pub fn read_session_manual_handoff_under_lease(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
) -> io::Result<Option<SessionManualHandoffFence>> {
    require_current_thread_session_lease()?;
    if exact_durable_session_under_lease(sessions_dir, expected)?.is_none() {
        return Ok(None);
    }
    match load_manual_handoff(sessions_dir, &expected.session_id)? {
        None => Ok(None),
        Some(handoff) if handoff.execution_identity == *expected => Ok(Some(handoff)),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "manual Session handoff fence does not match the exact Session identity",
        )),
    }
}

pub fn session_manual_handoff_matches_under_lease(
    sessions_dir: &Path,
    expected: &SessionManualHandoffFence,
) -> io::Result<bool> {
    Ok(
        read_session_manual_handoff_under_lease(sessions_dir, &expected.execution_identity)?
            .as_ref()
            == Some(expected),
    )
}

/// Clear only the exact manual handoff fence observed by the caller. A stale
/// completion cannot remove a replacement fence or evidence for a replaced
/// durable Session.
pub fn clear_session_manual_handoff_under_lease(
    sessions_dir: &Path,
    expected: &SessionManualHandoffFence,
) -> io::Result<bool> {
    if !session_manual_handoff_matches_under_lease(sessions_dir, expected)? {
        return Ok(false);
    }
    fs::remove_file(manual_handoff_path(
        sessions_dir,
        &expected.execution_identity.session_id,
    ))?;
    Ok(true)
}

/// Recover the sessions directory from a runtime sidecar path like
/// `~/.gwt/sessions/runtime/<pid>/<session>.json`.
pub fn sessions_dir_from_runtime_path(runtime_path: &Path) -> Option<PathBuf> {
    runtime_path
        .parent()?
        .parent()?
        .parent()
        .map(std::path::Path::to_path_buf)
}

/// Reset the runtime namespace for the current gwt process.
pub fn reset_runtime_state_dir(sessions_dir: &Path) -> std::io::Result<()> {
    reset_runtime_state_dir_for_pid(sessions_dir, std::process::id())
}

/// Reset the runtime namespace for the provided gwt process id without
/// touching sibling PID namespaces.
pub fn reset_runtime_state_dir_for_pid(sessions_dir: &Path, pid: u32) -> std::io::Result<()> {
    let runtime_dir = runtime_state_dir_for_pid(sessions_dir, pid);
    if runtime_dir.exists() {
        std::fs::remove_dir_all(&runtime_dir)?;
    }
    std::fs::create_dir_all(&runtime_dir)
}

/// Persist a final session status into both the TOML metadata and the runtime
/// sidecar so future renders do not keep stale active states around.
pub fn persist_session_status(
    sessions_dir: &Path,
    session_id: &str,
    status: AgentStatus,
) -> std::io::Result<()> {
    validate_session_id_path_component(session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let operation = "persist_session_status";
    with_session_lock(sessions_dir, session_id, operation, None, || {
        let path = session_file_path(sessions_dir, session_id);
        let mut session = Session::load_and_migrate(&path)?;
        session.update_status(status);
        write_session_toml_atomic(&path, &serialize_session_toml(&session)?)?;
        let runtime_path = runtime_state_path(sessions_dir, session_id);
        let writer = runtime_writer_lease(&runtime_path)?;
        let _publication = runtime_publication_lease(&runtime_path)?;
        let mut runtime = SessionRuntimeState::load(&runtime_path)
            .unwrap_or_else(|_| SessionRuntimeState::new(status));
        runtime.status = status;
        runtime.updated_at = UtcTimestamp::now();
        runtime.last_activity_at = runtime.updated_at;
        writer.save(&runtime)
    })
}

/// Persist how one session's PTY child ended (Issue #3341).
///
/// Separate from [`persist_session_status`] on purpose: the status write is
/// decided by the teardown path and happens for explicit stops too, while this
/// receipt is only written when a child was actually reaped. Both use
/// [`update_session`], so calling them in either order preserves both values.
pub fn persist_session_exit(
    sessions_dir: &Path,
    session_id: &str,
    receipt: &SessionExitReceipt,
) -> std::io::Result<()> {
    update_session(sessions_dir, session_id, |session| {
        session.record_process_exit(receipt);
        Ok(())
    })?;
    Ok(())
}

fn validate_exact_runtime_proof_request(
    expected: &SessionExecutionIdentity,
    runtime_incarnation: u64,
) -> io::Result<bool> {
    validate_session_id_path_component(&expected.session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    if runtime_incarnation == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "runtime incarnation must be non-zero",
        ));
    }
    Ok(expected.execution_binding.session_id == expected.session_id)
}

fn exact_durable_session_under_lease(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
) -> io::Result<Option<Session>> {
    require_current_thread_session_lease()?;
    let session = match inspect_session_path(&session_file_path(sessions_dir, &expected.session_id))
    {
        SessionPathState::Present(session) => *session,
        SessionPathState::Missing => return Ok(None),
        SessionPathState::Error(error) => return Err(error),
    };
    Ok((SessionExecutionIdentity::from_session(&session)
        .ok()
        .flatten()
        .as_ref()
        == Some(expected))
    .then_some(session))
}

fn require_current_thread_session_lease() -> io::Result<()> {
    if current_thread_holds_session_lease() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "exact runtime persistence requires an existing Session lease",
        ))
    }
}

fn persist_session_running_state_if_execution_identity_matches_under_lease(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
    runtime_incarnation: u64,
    host_started_at: u64,
    child_pid: u32,
    child_started_at: u64,
) -> io::Result<bool> {
    if !validate_exact_runtime_proof_request(expected, runtime_incarnation)?
        || host_started_at == 0
        || child_pid == 0
        || child_started_at == 0
    {
        return Ok(false);
    }
    if exact_durable_session_under_lease(sessions_dir, expected)?.is_none() {
        return Ok(false);
    }
    let runtime_path = runtime_state_path(sessions_dir, &expected.session_id);
    let writer = runtime_writer_lease(&runtime_path)?;
    let _publication = runtime_publication_lease(&runtime_path)?;
    let mut runtime = SessionRuntimeState::for_execution_process(
        AgentStatus::Running,
        expected,
        runtime_incarnation,
        host_started_at,
        child_pid,
        child_started_at,
    );
    if let Ok(previous) = SessionRuntimeState::load(&runtime_path) {
        if previous.execution_identity.as_ref() == Some(expected)
            && previous.runtime_incarnation == Some(runtime_incarnation)
            && previous.host_started_at == Some(host_started_at)
            && previous.child_pid == Some(child_pid)
            && previous.child_started_at == Some(child_started_at)
        {
            runtime = previous;
        } else {
            runtime.last_completed_hook_event_at = previous.last_completed_hook_event_at;
            runtime.last_completed_hook_outcome = previous.last_completed_hook_outcome;
        }
    }
    writer.save(&runtime)?;
    Ok(true)
}

/// Publish the exact producing Session and process-local PTY incarnation only
/// while the durable Session still matches the identity captured by launch.
/// Missing, invalid, or replaced Sessions return `false` without replacing an
/// existing runtime sidecar.
pub fn persist_session_running_state_if_execution_identity_matches(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
    runtime_incarnation: u64,
    host_started_at: u64,
    child_pid: u32,
    child_started_at: u64,
) -> io::Result<bool> {
    if !validate_exact_runtime_proof_request(expected, runtime_incarnation)?
        || host_started_at == 0
        || child_pid == 0
        || child_started_at == 0
    {
        return Ok(false);
    }
    with_session_path_lease(sessions_dir, &expected.session_id, |_| {
        persist_session_running_state_if_execution_identity_matches_under_lease(
            sessions_dir,
            expected,
            runtime_incarnation,
            host_started_at,
            child_pid,
            child_started_at,
        )
    })
}

fn validate_terminal_runtime_status(status: AgentStatus) -> io::Result<()> {
    if !matches!(status, AgentStatus::Stopped | AgentStatus::Interrupted) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "exact runtime terminal proof requires Stopped or Interrupted status",
        ));
    }
    Ok(())
}

/// Persist exact terminal process evidence while the caller already holds the
/// matching Session lease. Owner+Session coordinators use this primitive to
/// preserve their owner-before-Session lock order without recursively taking
/// the Session lock.
pub fn persist_session_terminal_status_if_execution_identity_matches_under_lease(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
    runtime_incarnation: u64,
    status: AgentStatus,
) -> io::Result<bool> {
    require_current_thread_session_lease()?;
    validate_terminal_runtime_status(status)?;
    if !validate_exact_runtime_proof_request(expected, runtime_incarnation)? {
        return Ok(false);
    }
    let Some(mut session) = exact_durable_session_under_lease(sessions_dir, expected)? else {
        return Ok(false);
    };

    session.update_status(status);
    let session_content = serialize_session_toml(&session)?;
    let runtime_path = runtime_state_path(sessions_dir, &expected.session_id);
    let writer = runtime_writer_lease(&runtime_path)?;
    let _publication = runtime_publication_lease(&runtime_path)?;
    let mut runtime = SessionRuntimeState::for_execution(status, expected, runtime_incarnation);
    if let Ok(previous) = SessionRuntimeState::load(&runtime_path) {
        if previous.execution_identity.as_ref() == Some(expected)
            && previous.runtime_incarnation == Some(runtime_incarnation)
        {
            runtime = previous;
            runtime.status = status;
            runtime.updated_at = UtcTimestamp::now();
        } else {
            runtime.last_completed_hook_event_at = previous.last_completed_hook_event_at;
            runtime.last_completed_hook_outcome = previous.last_completed_hook_outcome;
        }
    }
    write_session_toml_atomic(
        &session_file_path(sessions_dir, &expected.session_id),
        &session_content,
    )?;
    writer.save(&runtime)?;
    Ok(true)
}

/// Clear or restore startup window recreation while the caller already holds
/// the exact producing Session lease. A replaced or unreadable same-id Session
/// is retained byte-for-byte and returns `false`.
pub fn persist_session_restore_window_on_startup_if_execution_identity_matches_under_lease(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
    restore: bool,
) -> io::Result<bool> {
    require_current_thread_session_lease()?;
    let Some(mut session) = exact_durable_session_under_lease(sessions_dir, expected)? else {
        return Ok(false);
    };
    if session.restore_window_on_startup == restore {
        return Ok(true);
    }
    session.restore_window_on_startup = restore;
    session.updated_at = UtcTimestamp::now();
    let content = serialize_session_toml(&session)?;
    write_session_toml_atomic(
        &session_file_path(sessions_dir, &expected.session_id),
        &content,
    )?;
    Ok(true)
}

/// Process-local convenience wrapper for callers that do not already hold the
/// Session lease.
pub fn persist_session_restore_window_on_startup_if_execution_identity_matches(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
    restore: bool,
) -> io::Result<bool> {
    with_session_path_lease(sessions_dir, &expected.session_id, |_| {
        persist_session_restore_window_on_startup_if_execution_identity_matches_under_lease(
            sessions_dir,
            expected,
            restore,
        )
    })
}

/// Persist terminal status for an exact runtime namespace while the caller
/// already holds the matching Session lease.
///
/// Unlike the process-local convenience API, recovery coordinators use the
/// explicit Host PID and incarnation captured by their liveness proof. The
/// remote sidecar must already match that proof; missing or replaced evidence
/// returns `false` without creating a terminal record in the caller's runtime
/// namespace.
pub fn persist_session_terminal_status_for_exact_runtime_under_lease(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
    runtime: ManualLaunchRuntimeProof,
    status: AgentStatus,
) -> io::Result<bool> {
    require_current_thread_session_lease()?;
    validate_terminal_runtime_status(status)?;
    if !validate_exact_runtime_proof_request(expected, runtime.runtime_incarnation)?
        || runtime.host_pid == 0
    {
        return Ok(false);
    }
    let Some(mut session) = exact_durable_session_under_lease(sessions_dir, expected)? else {
        return Ok(false);
    };
    let runtime_path =
        runtime_state_path_for_pid(sessions_dir, runtime.host_pid, &expected.session_id);
    let writer = runtime_writer_lease(&runtime_path)?;
    let _publication = runtime_publication_lease(&runtime_path)?;
    let mut exact_runtime = match SessionRuntimeState::load(&runtime_path) {
        Ok(runtime) => runtime,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if exact_runtime.execution_identity.as_ref() != Some(expected)
        || exact_runtime.runtime_incarnation != Some(runtime.runtime_incarnation)
    {
        return Ok(false);
    }

    session.update_status(status);
    exact_runtime.status = status;
    exact_runtime.updated_at = UtcTimestamp::now();
    let session_content = serialize_session_toml(&session)?;
    write_session_toml_atomic(
        &session_file_path(sessions_dir, &expected.session_id),
        &session_content,
    )?;
    writer.save(&exact_runtime)?;
    Ok(true)
}

/// Persist terminal process evidence only while the durable Session still has
/// the exact producing identity observed by the exiting runtime.
///
/// Callers must invoke this only after confirming that exact PTY process has
/// exited. Missing, unbound, invalid, or replaced Sessions return `false`
/// without rewriting either the Session TOML or runtime sidecar.
pub fn persist_session_terminal_status_if_execution_identity_matches(
    sessions_dir: &Path,
    expected: &SessionExecutionIdentity,
    runtime_incarnation: u64,
    status: AgentStatus,
) -> io::Result<bool> {
    validate_terminal_runtime_status(status)?;
    if !validate_exact_runtime_proof_request(expected, runtime_incarnation)? {
        return Ok(false);
    }
    with_session_path_lease(sessions_dir, &expected.session_id, |_| {
        persist_session_terminal_status_if_execution_identity_matches_under_lease(
            sessions_dir,
            expected,
            runtime_incarnation,
            status,
        )
    })
}

pub fn persist_session_hook_event(
    sessions_dir: &Path,
    session_id: &str,
    event: &str,
) -> std::io::Result<()> {
    update_session(sessions_dir, session_id, |session| {
        session.record_hook_event(event);
        Ok(())
    })
    .map(|_| ())
}

pub fn persist_session_completed_stop(
    sessions_dir: &Path,
    session_id: &str,
) -> std::io::Result<()> {
    validate_session_id_path_component(session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    with_session_lock(
        sessions_dir,
        session_id,
        "persist_session_completed_stop",
        None,
        || persist_session_completed_stop_under_lease(sessions_dir, session_id),
    )
    .map(|_| ())
}

/// Persist the original completed-Stop mutation while an owned hook keeps its
/// matching Session and runtime writer leases through the decision boundary.
pub fn persist_session_completed_stop_under_lease(
    sessions_dir: &Path,
    session_id: &str,
) -> io::Result<Session> {
    require_current_thread_session_lease()?;
    validate_session_id_path_component(session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let path = session_file_path(sessions_dir, session_id);
    let mut session = Session::load_and_migrate(&path)?;
    session.record_completed_stop();
    write_session_toml_atomic(&path, &serialize_session_toml(&session)?)?;
    Ok(session)
}

/// Restore a blocked Stop's Running metadata with the original semantic-no-op
/// behavior, without reacquiring an already-held Session lease.
pub fn persist_session_blocked_stop_under_lease(
    sessions_dir: &Path,
    session_id: &str,
) -> io::Result<Session> {
    require_current_thread_session_lease()?;
    validate_session_id_path_component(session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let path = session_file_path(sessions_dir, session_id);
    let mut session = Session::load(&path)?;
    let before = serialize_session_toml(&session)?;
    session.migrate_legacy_launch_args();
    session.record_hook_status(AgentStatus::Running);
    let after = serialize_session_toml(&session)?;
    if before != after {
        write_session_toml_atomic(&path, &after)?;
    }
    Ok(session)
}

/// Persist the backing agent session id into the session TOML so quick-start
/// flows can resume a concrete prior conversation instead of falling back to
/// a tool-global "last session" lookup.
pub fn persist_agent_session_id(
    sessions_dir: &Path,
    session_id: &str,
    agent_session_id: &str,
) -> std::io::Result<()> {
    let agent_session_id = agent_session_id.trim();
    if agent_session_id.is_empty() {
        return Ok(());
    }

    update_session(sessions_dir, session_id, |session| {
        apply_agent_session_id(session, agent_session_id);
        Ok(())
    })
    .map(|_| ())
}

fn apply_agent_session_id(session: &mut Session, agent_session_id: &str) {
    if session.agent_session_id.as_deref() == Some(agent_session_id) {
        return;
    }
    // Forward-only Session history: record each distinct conversation UUID the
    // first time we see it, before promoting it to the latest. Splits already
    // arrive via the SessionStart hook, so appending here (instead of
    // overwriting) is enough to reconstruct the full Session list under a Work.
    if !session
        .session_history
        .iter()
        .any(|entry| entry.agent_session_id == agent_session_id)
    {
        session.session_history.push(AgentSessionHistoryEntry {
            agent_session_id: agent_session_id.to_string(),
            started_at: UtcTimestamp::now(),
        });
    }
    session.agent_session_id = Some(agent_session_id.to_string());
}

/// Persist one hook event and an optional provider Session id under one
/// bounded lease. SessionStart with a supplied provider id uses the durable
/// durable Session transaction: readiness cannot precede its identity commit.
/// Other bookkeeping uses a bounded lease and returns `WouldBlock` unchanged
/// so latency-critical hooks can fail open within their wall-clock budget.
pub fn persist_session_hook_metadata_with_wait(
    sessions_dir: &Path,
    session_id: &str,
    event: &str,
    agent_session_id: Option<&str>,
    project_state_root: Option<&Path>,
    wait: Duration,
) -> io::Result<Session> {
    validate_session_id_path_component(session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let operation = "hook session metadata";
    let deadline = Some(operation_deadline::now() + wait);
    with_session_lock(sessions_dir, session_id, operation, deadline, || {
        persist_session_hook_metadata_under_lease(
            sessions_dir,
            session_id,
            event,
            agent_session_id,
            project_state_root,
        )
    })
}

/// The original hook metadata transaction, reusing the caller's Session lease.
/// Migration and SessionStart's supplied-provider-ID durability are unchanged.
pub fn persist_session_hook_metadata_under_lease(
    sessions_dir: &Path,
    session_id: &str,
    event: &str,
    agent_session_id: Option<&str>,
    project_state_root: Option<&Path>,
) -> io::Result<Session> {
    require_current_thread_session_lease()?;
    validate_session_id_path_component(session_id)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let agent_session_id = agent_session_id
        .map(str::trim)
        .filter(|agent_session_id| !agent_session_id.is_empty());
    let path = session_file_path(sessions_dir, session_id);
    let mut session = Session::load_and_migrate(&path)?;
    if let Some(agent_session_id) = agent_session_id {
        apply_agent_session_id(&mut session, agent_session_id);
    }
    if session.project_state_root.is_none() {
        session.project_state_root = project_state_root.map(Path::to_path_buf);
    }
    session.record_hook_event(event);
    let durability = if event == "SessionStart" && agent_session_id.is_some() {
        SessionDurability::FlushToDevice
    } else {
        // Issue #3777: liveness must not wait for the device inside the
        // UserPromptSubmit budget.
        SessionDurability::RenameOnly
    };
    write_session_toml_atomic_with_durability(
        &path,
        &serialize_session_toml(&session)?,
        durability,
    )?;
    Ok(session)
}

/// Persist or clear a Session's Execution generation projection under the
/// same per-Session lock used by hook and conversation metadata updates.
pub fn persist_session_execution_binding(
    sessions_dir: &Path,
    session_id: &str,
    binding: Option<SessionExecutionBinding>,
) -> std::io::Result<()> {
    update_session(sessions_dir, session_id, move |session| {
        session
            .set_execution_binding(binding)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    })
    .map(|_| ())
}

/// Atomically advance the process-local Host capability epoch projected into
/// one producing Session.
///
/// Every Host issuance gets a distinct durable epoch under the per-Session
/// lock. Unbound/legacy Sessions have no producing binding and therefore
/// cannot be promoted implicitly by capability issuance.
pub fn rotate_session_execution_capability(
    sessions_dir: &Path,
    session_id: &str,
) -> std::io::Result<SessionExecutionBinding> {
    let updated = update_session(sessions_dir, session_id, |session| {
        let mut binding = session.execution_binding.clone().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Session has no producing execution binding",
            )
        })?;
        binding.capability_generation =
            binding
                .capability_generation
                .checked_add(1)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "execution binding capability generation overflow",
                    )
                })?;
        session
            .set_execution_binding(Some(binding))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    })?;
    updated.execution_binding.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "capability rotation lost the producing execution binding",
        )
    })
}

/// Persist whether the GUI should recreate this session's agent window during
/// startup. This is intentionally separate from agent status/conversation
/// persistence so manual close can opt out without deleting history.
pub fn persist_session_restore_window_on_startup(
    sessions_dir: &Path,
    session_id: &str,
    restore: bool,
) -> std::io::Result<()> {
    update_session(sessions_dir, session_id, |session| {
        if session.restore_window_on_startup == restore {
            return Ok(());
        }
        session.restore_window_on_startup = restore;
        session.updated_at = UtcTimestamp::now();
        Ok(())
    })
    .map(|_| ())
}

/// One step of a tool, like a long build, that still counts as its work.
const LONGEST_STEP_MS: u64 = 60 * 60 * 1000;

fn is_zero(count: &u64) -> bool {
    *count == 0
}

fn hook_event_status(event: &str) -> Option<AgentStatus> {
    match event {
        "SessionStart" | "Stop" | "Interrupt" => Some(AgentStatus::Idle),
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" => Some(AgentStatus::Running),
        _ => None,
    }
}

/// Sessions as last parsed. The periodic readers of the live seats load the
/// same few files several times every few seconds (Issue #8121). Every load
/// compares the file's stamp again, so a write by any process is read.
#[derive(Default)]
struct LoadedSessions {
    files: std::collections::HashMap<PathBuf, LoadedSession>,
    /// Counts the uses, so that the files used last are known.
    uses: u64,
}

struct LoadedSession {
    stamp: FileVersion,
    session: Session,
    used: u64,
}

/// At the limit only the half that was used longest ago is forgotten. Forgetting
/// all of them parsed every file on each round once a host had a few more.
const LOADED_SESSIONS: usize = 2048;

fn loaded_sessions() -> std::sync::MutexGuard<'static, LoadedSessions> {
    static LOADED: std::sync::LazyLock<std::sync::Mutex<LoadedSessions>> =
        std::sync::LazyLock::new(Default::default);
    LOADED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl LoadedSessions {
    fn get(&mut self, path: &Path, stamp: &FileVersion) -> Option<Session> {
        self.uses += 1;
        let known = self.files.get_mut(path)?;
        known.used = self.uses;
        (known.stamp == *stamp).then(|| known.session.clone())
    }

    fn insert(&mut self, path: &Path, stamp: FileVersion, session: Session) {
        if self.files.len() >= LOADED_SESSIONS && !self.files.contains_key(path) {
            let mut uses: Vec<_> = self.files.values().map(|known| known.used).collect();
            let (_, middle, _) = uses.select_nth_unstable(LOADED_SESSIONS / 2);
            let middle = *middle;
            self.files.retain(|_, known| known.used >= middle);
        }
        self.uses += 1;
        let used = self.uses;
        let loaded = LoadedSession {
            stamp,
            session,
            used,
        };
        self.files.insert(path.to_path_buf(), loaded);
    }
}

#[cfg(test)]
thread_local! {
    static SESSION_FILE_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use gwt_core::{
        operation_deadline::ScopedNamedLockContentionObserver, test_support::recv_event,
    };

    use super::*;

    /// Issue #8121: an unchanged Session file is parsed once, and every
    /// change to it is read, whichever process wrote it.
    #[test]
    fn an_unchanged_session_file_is_parsed_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new("/tmp/wt", "main", AgentId::Codex);
        session.save(dir.path()).unwrap();
        let path = dir.path().join(format!("{}.toml", session.id));
        let age = |seconds: u64| {
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - Duration::from_secs(seconds))
                .unwrap();
        };
        let load = || {
            SESSION_FILE_PARSES.with(|count| count.set(0));
            let loaded = Session::load(&path).unwrap();
            (loaded, SESSION_FILE_PARSES.with(std::cell::Cell::get))
        };
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        assert_eq!(load().1, 1);
        assert_eq!(load().1, 1, "a file whose time may be written again");
        age(60);
        assert_eq!(load().1, 1);
        let (kept, parses) = load();
        assert_eq!(parses, 0);
        assert_eq!(kept.branch, "main");

        session.branch = "next".into();
        session.save(dir.path()).unwrap();
        let (changed, parses) = load();
        assert_eq!((changed.branch.as_str(), parses), ("next", 1));

        std::fs::remove_file(&path).unwrap();
        assert!(Session::load(&path).is_err());
    }

    /// With more files than were kept, each round parsed all of them.
    #[test]
    fn a_round_over_many_session_files_keeps_them_parsed() {
        let mut loaded = LoadedSessions::default();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("any");
        std::fs::write(&file, "one").unwrap();
        let stamp = FileVersion::read(&file).unwrap();
        let session = Session::new("/tmp/wt", "main", AgentId::Codex);
        let path = |index: usize| PathBuf::from(format!("{index}.toml"));
        for index in 0..LOADED_SESSIONS {
            loaded.insert(&path(index), stamp.clone(), session.clone());
        }
        for _ in 0..2 {
            for index in 0..LOADED_SESSIONS {
                assert!(loaded.get(&path(index), &stamp).is_some(), "{index}");
            }
        }
        std::fs::write(&file, "changed").unwrap();
        let changed = FileVersion::read(&file).unwrap();
        assert!(loaded.get(&path(0), &changed).is_none());
        // One more forgets files that were not used lately, and no others.
        assert!(loaded.get(&path(1), &stamp).is_some());
        let one_more = path(LOADED_SESSIONS);
        loaded.insert(&one_more, stamp.clone(), session.clone());
        for index in [1, LOADED_SESSIONS - 1, LOADED_SESSIONS] {
            assert!(loaded.get(&path(index), &stamp).is_some(), "{index}");
        }
        assert!(loaded.get(&path(2), &stamp).is_none());
        for index in 0..3 * LOADED_SESSIONS {
            loaded.insert(&path(index), stamp.clone(), session.clone());
        }
        assert!(loaded.files.len() <= LOADED_SESSIONS);
    }

    #[test]
    fn new_session_has_uuid_id() {
        let session = Session::new("/tmp/wt", "feature/test", AgentId::ClaudeCode);
        assert!(!session.id.is_empty());
        // Verify it's a valid UUID
        assert!(Uuid::parse_str(&session.id).is_ok());
    }

    #[test]
    fn codex_speed_restores_explicit_launch_args_and_keeps_legacy_bool_off() {
        let mut session = Session::new("/tmp/wt", "main", AgentId::Codex);
        session.codex_fast_mode = true;
        assert_eq!(session.codex_speed(), crate::CodexSpeed::Off);
        session.launch_args = vec!["-c".into(), "service_tier=ultrafast".into()];
        assert_eq!(session.codex_speed(), crate::CodexSpeed::Ultrafast);
        session.launch_args = vec!["--config".into(), "service_tier=fast".into()];
        assert_eq!(session.codex_speed(), crate::CodexSpeed::Fast);
        session.agent_id = AgentId::ClaudeCode;
        assert_eq!(session.codex_speed(), crate::CodexSpeed::Off);
    }

    #[test]
    fn new_session_defaults() {
        let session = Session::new("/tmp/wt", "main", AgentId::Codex);
        assert_eq!(session.status, AgentStatus::Unknown);
        assert_eq!(session.branch, "main");
        assert_eq!(session.agent_id, AgentId::Codex);
        assert_eq!(session.display_name, "Codex");
        assert!(session.agent_session_id.is_none());
        assert!(session.project_state_root.is_none());
        assert!(session.tool_version.is_none());
        assert!(session.tool_runtime_provenance.is_none());
        assert!(session.model.is_none());
        assert!(session.reasoning_level.is_none());
        assert!(!session.skip_permissions);
        assert!(!session.fast_mode);
        assert!(!session.codex_fast_mode);
        assert_eq!(
            serde_json::to_value(&session).unwrap()["review_dispatch"],
            false
        );
        assert_eq!(session.runtime_target, LaunchRuntimeTarget::Host);
        assert!(session.docker_service.is_none());
        assert!(session.docker_runtime_binding.is_none());
        assert_eq!(
            session.docker_lifecycle_intent,
            DockerLifecycleIntent::Connect
        );
        assert!(!session.restore_window_on_startup);
        // SPEC-1921 FR-102: new sessions default to no backend override.
        assert!(session.backend_id.is_none());
    }

    #[test]
    fn assigned_agent_name_survives_session_persistence_and_legacy_absence() {
        let session = Session::new("/tmp/wt", "main", AgentId::Codex);
        let mut value = serde_json::to_value(&session).unwrap();
        value["agent_name"] = serde_json::json!("ハヤテ");
        value["agent_member_id"] = serde_json::json!("stable-member");
        let named: Session = serde_json::from_value(value).unwrap();
        let persisted = toml::to_string(&named).unwrap();
        let restored: Session = toml::from_str(&persisted).unwrap();
        let mut value = serde_json::to_value(restored).unwrap();
        assert_eq!(value["agent_name"], "ハヤテ");
        assert_eq!(value["agent_member_id"], "stable-member");
        value.as_object_mut().unwrap().remove("agent_name");
        let legacy: Session = serde_json::from_value(value).unwrap();
        assert!(serde_json::to_value(legacy).unwrap()["agent_name"].is_null());
    }

    #[test]
    fn session_launch_origin_preserves_restore_provenance_and_defaults_legacy_to_unknown() {
        let session = Session::new("/tmp/wt", "main", AgentId::Codex);
        let mut value = serde_json::to_value(&session).expect("serialize Session");
        assert_eq!(value["launch_origin"], "launch");
        value["launch_origin"] = serde_json::json!("automatic_restore");
        value["restore_source_session_id"] = serde_json::json!("source-session");
        value["review_dispatch"] = serde_json::json!(true);
        let restored: Session = serde_json::from_value(value.clone()).expect("restore metadata");
        let persisted = toml::to_string(&restored).expect("persist restore metadata");
        let roundtrip: Session = toml::from_str(&persisted).expect("read restore metadata");
        let roundtrip = serde_json::to_value(roundtrip).expect("inspect restore metadata");
        assert_eq!(roundtrip["launch_origin"], "automatic_restore");
        assert_eq!(roundtrip["restore_source_session_id"], "source-session");
        assert_eq!(roundtrip["review_dispatch"], true);

        let legacy = value.as_object_mut().expect("Session object");
        legacy.remove("launch_origin");
        legacy.remove("restore_source_session_id");
        legacy.remove("review_dispatch");
        let legacy: Session = serde_json::from_value(value).expect("read legacy Session");
        let legacy = serde_json::to_value(legacy).expect("inspect legacy Session");
        assert_eq!(legacy["launch_origin"], "unknown");
        assert!(legacy["restore_source_session_id"].is_null());
        assert_eq!(legacy["review_dispatch"], false);
    }

    #[test]
    fn hook_metadata_backfills_project_state_root_without_overwriting_authority() {
        let sessions = tempfile::tempdir().expect("sessions dir");
        let worktree = sessions.path().join("worktree");
        let canonical = sessions.path().join("canonical");
        let replacement = sessions.path().join("replacement");
        let session = Session::new(&worktree, "work/issue-3777", AgentId::Codex);
        let session_id = session.id.clone();
        session.save(sessions.path()).expect("save Session");

        let updated = persist_session_hook_metadata_with_wait(
            sessions.path(),
            &session_id,
            "UserPromptSubmit",
            None,
            Some(&canonical),
            SESSION_LEASE_WAIT,
        )
        .expect("backfill canonical root");
        assert_eq!(
            updated.project_state_root.as_deref(),
            Some(canonical.as_path())
        );

        let preserved = persist_session_hook_metadata_with_wait(
            sessions.path(),
            &session_id,
            "UserPromptSubmit",
            None,
            Some(&replacement),
            SESSION_LEASE_WAIT,
        )
        .expect("preserve canonical root");
        assert_eq!(
            preserved.project_state_root.as_deref(),
            Some(canonical.as_path()),
            "later hook observations must not replace the launch authority"
        );
    }

    #[test]
    fn docker_runtime_binding_roundtrips_without_schema_bump() {
        let session = Session::new("/host/worktree", "work/docker-binding", AgentId::Codex);
        let schema_version = session.schema_version;
        let mut persisted = toml::to_string(&session).expect("serialize Session");
        persisted.push_str(
            "\n[docker_runtime_binding]\nruntime_worktree_path = \"/workspace/repo\"\nproject_state_scope_hash = \"0123456789abcdef\"\n",
        );

        let loaded: Session = toml::from_str(&persisted).expect("deserialize Docker binding");
        let loaded_binding = loaded
            .docker_runtime_binding
            .as_ref()
            .expect("deserialize Docker runtime binding");
        assert_eq!(
            loaded_binding.runtime_worktree_path,
            PathBuf::from("/workspace/repo")
        );
        assert_eq!(loaded_binding.project_state_scope_hash, "0123456789abcdef");
        let roundtrip = toml::to_string(&loaded).expect("reserialize Session");
        let value: toml::Value = toml::from_str(&roundtrip).expect("parse roundtrip TOML");
        let binding = value
            .get("docker_runtime_binding")
            .and_then(toml::Value::as_table)
            .expect("Docker runtime binding must remain persisted");

        assert_eq!(
            binding
                .get("runtime_worktree_path")
                .and_then(toml::Value::as_str),
            Some("/workspace/repo")
        );
        assert_eq!(
            binding
                .get("project_state_scope_hash")
                .and_then(toml::Value::as_str),
            Some("0123456789abcdef")
        );
        assert_eq!(loaded.schema_version, schema_version);
    }

    #[test]
    fn legacy_and_host_sessions_omit_docker_runtime_binding() {
        let legacy = r#"
id = "1d3d2d2d-3333-4444-5555-777777777778"
worktree_path = "/tmp/wt"
branch = "main"
agent_id = { type = "Codex" }
status = "WaitingInput"
created_at = "2026-05-18T00:00:00Z"
updated_at = "2026-05-18T00:00:00Z"
last_activity_at = "2026-05-18T00:00:00Z"
display_name = "Codex"
"#;
        let loaded: Session = toml::from_str(legacy).expect("deserialize legacy Session");
        assert!(loaded.docker_runtime_binding.is_none());
        let roundtrip = toml::to_string(&loaded).expect("serialize legacy Session");
        let host = toml::to_string(&Session::new("/tmp/wt", "main", AgentId::Codex))
            .expect("serialize Host Session");

        assert!(!roundtrip.contains("docker_runtime_binding"));
        assert!(!host.contains("docker_runtime_binding"));
    }

    fn test_session_execution_binding(session: &Session) -> SessionExecutionBinding {
        SessionExecutionBinding {
            schema_version: 1,
            session_id: session.id.clone(),
            repo_hash: session
                .repo_hash
                .clone()
                .expect("test Session must carry a repo hash"),
            owner_kind: "spec".to_string(),
            owner_number: session
                .linked_issue_number
                .expect("test Session must carry an owner"),
            identity: ExecutionBindingIdentity {
                generation_id: "generation-2".to_string(),
                binding_id: "binding-2".to_string(),
                ledger_head_hash: "ledger-head-2".to_string(),
            },
            capability_generation: 2,
        }
    }

    fn session_with_execution_owner() -> Session {
        let mut session = Session::new("/host/worktree", "work/issue-2359", AgentId::Codex);
        session.repo_hash = Some("repo-hash-2359".to_string());
        session.linked_issue_number = Some(2359);
        session
    }

    /// Issue #3341: an agent that dies mid-turn leaves nothing behind once the
    /// pane is gone. The exit receipt has to reach the durable Session so it
    /// survives a gwt restart and can be read back during triage.
    #[test]
    fn record_process_exit_keeps_a_clean_exit_receipt() {
        let mut session = Session::new("/tmp/wt", "main", AgentId::Codex);
        let exited_at = UtcTimestamp::now();

        session.record_process_exit(&SessionExitReceipt {
            exit_code: 0,
            signal: None,
            exited_at,
        });

        assert_eq!(session.last_exit_code, Some(0));
        assert_eq!(session.last_exit_signal, None);
        assert_eq!(session.last_exited_at, Some(exited_at));
    }

    #[test]
    fn record_process_exit_keeps_the_terminating_signal() {
        let mut session = Session::new("/tmp/wt", "main", AgentId::Codex);

        session.record_process_exit(&SessionExitReceipt {
            exit_code: 1,
            signal: Some("Killed: 9".to_string()),
            exited_at: UtcTimestamp::now(),
        });

        assert_eq!(session.last_exit_signal.as_deref(), Some("Killed: 9"));
    }

    #[test]
    fn new_session_has_no_exit_receipt() {
        let session = Session::new("/tmp/wt", "main", AgentId::Codex);

        assert_eq!(session.last_exit_code, None);
        assert_eq!(session.last_exit_signal, None);
        assert_eq!(session.last_exited_at, None);
    }

    /// Issue #3341: the receipt must round-trip through the TOML file, since
    /// the whole point is evidence that outlives the process that observed it.
    #[test]
    fn persist_session_exit_round_trips_through_the_session_toml() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = session_with_execution_owner();
        session.save(dir.path()).expect("save Session");
        let exited_at = "2017-01-01T00:59:60.125000001+0100".parse().unwrap();

        persist_session_exit(
            dir.path(),
            &session.id,
            &SessionExitReceipt {
                exit_code: 0,
                signal: None,
                exited_at,
            },
        )
        .expect("persist exit receipt");

        let path = session_file_path(dir.path(), &session.id);
        let persisted = fs::read_to_string(&path).expect("read Session TOML");
        assert!(persisted
            .lines()
            .any(|line| line == r#"last_exited_at = "2016-12-31T23:59:60.125000001Z""#));
        let reloaded = Session::load(&path).expect("reload persisted Session");
        assert_eq!(reloaded.last_exit_code, Some(0));
        assert_eq!(reloaded.last_exit_signal, None);
        assert_eq!(reloaded.last_exited_at, Some(exited_at));
    }

    /// Issue #3341: the exit receipt and the Stopped status are written by two
    /// separate calls on the same teardown path, so neither may erase the
    /// other.
    #[test]
    fn persist_session_exit_and_status_do_not_overwrite_each_other() {
        let dir = tempfile::tempdir().expect("tempdir");
        let session = session_with_execution_owner();
        session.save(dir.path()).expect("save Session");

        persist_session_exit(
            dir.path(),
            &session.id,
            &SessionExitReceipt {
                exit_code: 7,
                signal: None,
                exited_at: UtcTimestamp::now(),
            },
        )
        .expect("persist exit receipt");
        persist_session_status(dir.path(), &session.id, AgentStatus::Stopped)
            .expect("persist stopped status");

        let reloaded = Session::load(&session_file_path(dir.path(), &session.id))
            .expect("reload persisted Session");
        assert_eq!(reloaded.status, AgentStatus::Stopped);
        assert_eq!(reloaded.last_exit_code, Some(7));
    }

    #[test]
    fn save_if_absent_retains_existing_same_id_session_byte_identically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let candidate = session_with_execution_owner();
        let mut replacement = candidate.clone();
        replacement.agent_id = AgentId::Custom("replacement".to_string());
        replacement.save(dir.path()).expect("save replacement");
        let path = dir.path().join(format!("{}.toml", candidate.id));
        let before = fs::read(&path).expect("read replacement bytes");

        assert!(
            !candidate
                .save_if_absent(dir.path())
                .expect("classify present Session"),
            "a present same-id Session must reject create-if-absent"
        );
        assert_eq!(fs::read(path).expect("read retained replacement"), before);
    }

    #[test]
    fn save_if_execution_identity_matches_updates_exact_and_rejects_replacement() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut candidate = session_with_execution_owner();
        let binding = test_session_execution_binding(&candidate);
        candidate
            .set_execution_binding(Some(binding))
            .expect("bind candidate");
        candidate.save(dir.path()).expect("save exact candidate");
        let identity = SessionExecutionIdentity::from_session(&candidate)
            .expect("derive identity")
            .expect("bound identity");

        candidate.display_name = "Updated display".to_string();
        assert!(candidate
            .save_if_execution_identity_matches(dir.path(), &identity)
            .expect("save exact mutable update"));
        assert_eq!(
            Session::load(&dir.path().join(format!("{}.toml", candidate.id)))
                .expect("reload exact update")
                .display_name,
            "Updated display"
        );

        let mut replacement = candidate.clone();
        replacement.agent_id = AgentId::Custom("replacement".to_string());
        replacement.save(dir.path()).expect("save replacement");
        let path = dir.path().join(format!("{}.toml", candidate.id));
        let before = fs::read(&path).expect("read replacement bytes");
        candidate.display_name = "Must not persist".to_string();

        assert!(!candidate
            .save_if_execution_identity_matches(dir.path(), &identity)
            .expect("reject replacement"));
        assert_eq!(fs::read(path).expect("read retained replacement"), before);
    }

    #[test]
    fn held_lease_snapshot_cas_rejects_unleased_and_stale_name_writes() {
        let dir = tempfile::tempdir().unwrap();
        let original = Session::new(dir.path(), "main", AgentId::Codex);
        original.save(dir.path()).unwrap();
        let mut named = original.clone();
        named.agent_name = Some("Ada".into());
        assert!(named
            .save_if_unchanged_under_lease(dir.path(), &original)
            .is_err());
        with_session_lease(dir.path(), &original.id, |_| {
            assert!(named.save_if_unchanged_under_lease(dir.path(), &original)?);
            let mut stale = original.clone();
            stale.agent_name = Some("Bert".into());
            assert!(!stale.save_if_unchanged_under_lease(dir.path(), &original)?);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            Session::load(&dir.path().join(format!("{}.toml", original.id)))
                .unwrap()
                .agent_name,
            Some("Ada".into())
        );
    }

    #[test]
    fn save_if_unchanged_migrates_exact_unbound_session_and_rejects_stale_clone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let original = session_with_execution_owner();
        original.save(dir.path()).expect("save unbound Session");

        let mut migrated = original.clone();
        migrated
            .set_execution_binding(Some(test_session_execution_binding(&migrated)))
            .expect("bind migrated Session");
        assert!(migrated
            .save_if_unchanged(dir.path(), &original)
            .expect("migrate exact Session"));

        original.save(dir.path()).expect("restore unbound Session");
        let mut replacement = original.clone();
        replacement.display_name = "Concurrent replacement".to_string();
        replacement.save(dir.path()).expect("save replacement");
        let path = dir.path().join(format!("{}.toml", original.id));
        let before = fs::read(&path).expect("read replacement bytes");

        assert!(!migrated
            .save_if_unchanged(dir.path(), &original)
            .expect("reject stale clone"));
        assert_eq!(fs::read(path).expect("read retained replacement"), before);
    }

    #[test]
    fn save_if_absent_or_unchanged_creates_or_migrates_without_replacing_same_id_session() {
        let dir = tempfile::tempdir().expect("tempdir");
        let original = session_with_execution_owner();
        let mut migrated = original.clone();
        migrated
            .set_execution_binding(Some(test_session_execution_binding(&migrated)))
            .expect("bind migrated Session");

        assert!(migrated
            .save_if_absent_or_unchanged(dir.path(), &original)
            .expect("create missing Session"));
        fs::remove_file(dir.path().join(format!("{}.toml", original.id)))
            .expect("remove created Session");
        original
            .save(dir.path())
            .expect("save exact unbound Session");
        assert!(migrated
            .save_if_absent_or_unchanged(dir.path(), &original)
            .expect("migrate exact Session"));

        let mut replacement = original.clone();
        replacement.agent_id = AgentId::Custom("replacement".to_string());
        replacement.save(dir.path()).expect("save replacement");
        let path = dir.path().join(format!("{}.toml", original.id));
        let before = fs::read(&path).expect("read replacement bytes");
        assert!(!migrated
            .save_if_absent_or_unchanged(dir.path(), &original)
            .expect("reject replacement"));
        assert_eq!(fs::read(path).expect("read retained replacement"), before);
    }

    #[test]
    fn session_execution_binding_new_and_legacy_sessions_default_to_none() {
        let session = Session::new("/host/worktree", "work/legacy", AgentId::Codex);
        assert!(session.execution_binding.is_none());

        let legacy = r#"
id = "1d3d2d2d-3333-4444-5555-777777777779"
worktree_path = "/tmp/wt"
branch = "work/legacy"
agent_id = { type = "Codex" }
status = "WaitingInput"
created_at = "2026-07-24T00:00:00Z"
updated_at = "2026-07-24T00:00:00Z"
last_activity_at = "2026-07-24T00:00:00Z"
display_name = "Codex"
"#;
        let loaded: Session = toml::from_str(legacy).expect("deserialize legacy Session");
        assert!(
            loaded.execution_binding.is_none(),
            "legacy and unbound Resume sessions must remain non-producing"
        );
        assert!(
            !toml::to_string(&loaded)
                .expect("serialize legacy Session")
                .contains("execution_binding"),
            "optional projection must not be synthesized during a legacy read"
        );
    }

    #[test]
    fn session_execution_binding_roundtrips_without_schema_bump_and_is_secret_free() {
        let mut session = session_with_execution_owner();
        let session_schema_version = session.schema_version;
        let binding = test_session_execution_binding(&session);
        session
            .set_execution_binding(Some(binding.clone()))
            .expect("bind exact Session/owner/repository identity");

        let serialized = toml::to_string_pretty(&session).expect("serialize bound Session");
        let value: toml::Value = toml::from_str(&serialized).expect("parse Session TOML");
        let table = value
            .get("execution_binding")
            .and_then(toml::Value::as_table)
            .expect("execution binding table");
        let mut top_level_keys = table.keys().map(String::as_str).collect::<Vec<_>>();
        top_level_keys.sort_unstable();
        assert_eq!(
            top_level_keys,
            vec![
                "capability_generation",
                "identity",
                "owner_kind",
                "owner_number",
                "repo_hash",
                "schema_version",
                "session_id",
            ],
            "durable binding must contain only the exact non-secret allowlist"
        );
        let identity = table
            .get("identity")
            .and_then(toml::Value::as_table)
            .expect("execution identity table");
        let mut identity_keys = identity.keys().map(String::as_str).collect::<Vec<_>>();
        identity_keys.sort_unstable();
        assert_eq!(
            identity_keys,
            vec!["binding_id", "generation_id", "ledger_head_hash"]
        );
        for forbidden in [
            "bearer",
            "forward_token",
            "conversation",
            "host_url",
            "socket",
            "nonce",
        ] {
            assert!(
                !serialized.to_ascii_lowercase().contains(forbidden),
                "binding projection leaked forbidden field {forbidden}: {serialized}"
            );
        }

        let loaded: Session = toml::from_str(&serialized).expect("roundtrip bound Session");
        assert_eq!(loaded.execution_binding.as_ref(), Some(&binding));
        assert_eq!(loaded.schema_version, session_schema_version);
    }

    #[test]
    fn prepared_session_cleanup_requires_exact_binding_and_removes_runtime_sidecars() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        let binding = test_session_execution_binding(&session);
        session
            .set_execution_binding(Some(binding.clone()))
            .expect("bind Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("canonical Session identity")
            .expect("bound Session identity");
        session.save(dir.path()).expect("save bound Session");
        let current_runtime = runtime_state_path(dir.path(), &session.id);
        let foreign_runtime = runtime_state_path_for_pid(dir.path(), 424_242, &session.id);
        SessionRuntimeState::new(AgentStatus::Running)
            .save(&current_runtime)
            .expect("save current runtime");
        SessionRuntimeState::new(AgentStatus::Running)
            .save(&foreign_runtime)
            .expect("save foreign runtime");

        let mut mismatched = identity.clone();
        mismatched.execution_binding.identity.binding_id = "foreign-binding".to_string();
        assert!(
            !remove_session_if_execution_identity_matches(dir.path(), &session.id, &mismatched,)
                .expect("mismatched cleanup"),
            "a stale or foreign cleanup must be a zero-write refusal",
        );
        assert!(dir.path().join(format!("{}.toml", session.id)).exists());
        assert!(current_runtime.exists());
        assert!(foreign_runtime.exists());

        assert!(
            remove_session_if_execution_identity_matches(dir.path(), &session.id, &identity,)
                .expect("exact cleanup"),
            "the exact uncommitted Session must be removed",
        );
        assert!(!dir.path().join(format!("{}.toml", session.id)).exists());
        assert!(!current_runtime.exists());
        assert!(!foreign_runtime.exists());
        assert!(
            !remove_session_if_execution_identity_matches(dir.path(), &session.id, &identity,)
                .expect("idempotent missing cleanup"),
            "repeat cleanup must be an idempotent no-op",
        );
    }

    #[test]
    fn prepared_session_cleanup_retains_same_binding_with_different_agent_identity() {
        for (case_name, expected_agent, replacement_agent) in [
            (
                "codex-to-custom",
                AgentId::Codex,
                AgentId::Custom("review-bot".to_string()),
            ),
            (
                "custom-to-custom",
                AgentId::Custom("review-bot".to_string()),
                AgentId::Custom("release-bot".to_string()),
            ),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut session = session_with_execution_owner();
            session.agent_id = expected_agent.clone();
            let binding = test_session_execution_binding(&session);
            session
                .set_execution_binding(Some(binding.clone()))
                .expect("bind Session");
            let identity = SessionExecutionIdentity::from_session(&session)
                .expect("canonical Session identity")
                .expect("bound Session identity");
            session.save(dir.path()).expect("save bound Session");

            let mut replacement = session.clone();
            replacement.agent_id = replacement_agent;
            replacement
                .save(dir.path())
                .expect("replace Session behind the validator");
            let replacement_path = dir.path().join(format!("{}.toml", session.id));
            let replacement_before = fs::read(&replacement_path).expect("read replacement before");

            assert!(
                !remove_session_if_execution_identity_matches(dir.path(), &session.id, &identity,)
                    .expect("agent-mismatched cleanup"),
                "{case_name}: same binding must not authenticate a different Agent",
            );
            assert_eq!(
                fs::read(&replacement_path).expect("read retained replacement"),
                replacement_before,
                "{case_name}: replacement must be retained byte-identically",
            );

            session
                .save(dir.path())
                .expect("restore exact Agent Session");
            assert!(
                remove_session_if_execution_identity_matches(dir.path(), &session.id, &identity,)
                    .expect("exact Agent cleanup"),
                "{case_name}: matching Agent and binding must be removed",
            );
        }
    }

    #[test]
    fn prepared_session_cleanup_requires_every_stable_non_secret_session_anchor() {
        let mut original = session_with_execution_owner();
        original.project_state_root = Some(PathBuf::from("/host/project-state"));
        let binding = test_session_execution_binding(&original);
        original
            .set_execution_binding(Some(binding.clone()))
            .expect("bind Session");
        let identity = SessionExecutionIdentity::from_session(&original)
            .expect("canonical Session identity")
            .expect("bound Session identity");

        for (case_name, replacement) in [
            ("worktree-path", {
                let mut replacement = original.clone();
                replacement.worktree_path = PathBuf::from("/host/replacement-worktree");
                replacement
            }),
            ("project-state-root", {
                let mut replacement = original.clone();
                replacement.project_state_root = Some(PathBuf::from("/host/foreign-state"));
                replacement
            }),
            ("branch", {
                let mut replacement = original.clone();
                replacement.branch = "work/foreign".to_string();
                replacement
            }),
            ("repository-hash", {
                let mut replacement = original.clone();
                replacement.repo_hash = Some("foreign-repository".to_string());
                replacement
            }),
            ("linked-owner", {
                let mut replacement = original.clone();
                replacement.linked_issue_number = Some(9999);
                replacement
            }),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            original.save(dir.path()).expect("save exact Session");
            replacement
                .save(dir.path())
                .expect("replace Session behind validator");
            let replacement_path = dir.path().join(format!("{}.toml", original.id));
            let replacement_before = fs::read(&replacement_path).expect("read replacement");

            assert!(
                !remove_session_if_execution_identity_matches(dir.path(), &original.id, &identity,)
                    .expect("anchor-mismatched cleanup"),
                "{case_name}: a stable Session anchor mismatch must fail closed",
            );
            assert_eq!(
                fs::read(&replacement_path).expect("read retained replacement"),
                replacement_before,
                "{case_name}: replacement must remain byte-identical",
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn prepared_session_cleanup_retains_session_when_runtime_root_is_dangling() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        let binding = test_session_execution_binding(&session);
        session
            .set_execution_binding(Some(binding.clone()))
            .expect("bind Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("canonical Session identity")
            .expect("bound Session identity");
        session.save(dir.path()).expect("save Session");
        let session_path = dir.path().join(format!("{}.toml", session.id));
        let session_before = fs::read(&session_path).expect("read Session before cleanup");
        symlink(
            dir.path().join("missing-runtime-root"),
            dir.path().join("runtime"),
        )
        .expect("create dangling runtime root");

        assert!(
            remove_session_if_execution_identity_matches(dir.path(), &session.id, &identity,)
                .is_err(),
            "a dangling runtime entry must be an I/O failure, never an empty runtime root",
        );
        assert_eq!(
            fs::read(&session_path).expect("read retained Session"),
            session_before,
        );
    }

    #[cfg(unix)]
    #[test]
    fn prepared_session_cleanup_does_not_commit_for_dangling_main_session_path() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        let binding = test_session_execution_binding(&session);
        session
            .set_execution_binding(Some(binding))
            .expect("bind Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("canonical Session identity")
            .expect("bound Session identity");
        session.save(dir.path()).expect("save Session");
        let session_path = dir.path().join(format!("{}.toml", session.id));
        fs::remove_file(&session_path).expect("remove materialized Session");
        let missing_target = dir.path().join("missing-session-target");
        symlink(&missing_target, &session_path).expect("create dangling Session entry");
        let callback_ran = std::cell::Cell::new(false);

        let error = remove_session_if_execution_identity_matches_or_missing_with(
            dir.path(),
            &session.id,
            &identity,
            || {
                callback_ran.set(true);
                Ok(())
            },
        )
        .expect_err("a dangling Session entry must remain an unreadable present candidate");

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(
            !callback_ran.get(),
            "owner/Work cleanup must not commit for an unreadable Session entry",
        );
        assert!(fs::symlink_metadata(&session_path)
            .expect("dangling Session entry must remain")
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&session_path).unwrap(), missing_target);

        fs::remove_file(&session_path).expect("remove dangling Session entry");
        assert!(
            remove_session_if_execution_identity_matches_or_missing_with(
                dir.path(),
                &session.id,
                &identity,
                || {
                    callback_ran.set(true);
                    Ok(())
                },
            )
            .expect("truly missing candidate cleanup"),
            "a genuinely absent Session keeps the materialization-never-happened path",
        );
        assert!(callback_ran.get());
    }

    #[test]
    fn session_path_lease_reports_true_missing_without_releasing_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let session_id = "missing-path-lease";
        let observed =
            with_session_path_lease_wait(dir.path(), session_id, Duration::from_secs(1), |state| {
                Ok(matches!(state, SessionPathState::Missing))
            })
            .expect("inspect a genuinely missing Session under its lease");

        assert!(observed);
    }

    #[test]
    fn session_lease_error_identifies_the_metadata_writer_and_hold_time() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new(dir.path(), "work/metadata", AgentId::Codex);
        session.save(dir.path()).unwrap();
        let (locked, acquire) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();

        let error = std::thread::scope(|scope| {
            scope.spawn(|| {
                update_session_if_changed(dir.path(), &session.id, move |_| {
                    locked.send(()).unwrap();
                    released.recv().unwrap();
                    Ok(())
                })
                .unwrap();
            });
            acquire.recv().unwrap();
            let result =
                with_session_lease_wait(dir.path(), &session.id, Duration::ZERO, |_| Ok(()));
            release.send(()).unwrap();
            result.unwrap_err()
        });
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let error = error.to_string();
        assert!(
            error.contains("operation=update_session_if_changed"),
            "{error}"
        );
        let hold_time = error
            .split_whitespace()
            .find_map(|part| part.strip_prefix("elapsed_ms="))
            .unwrap();
        assert!(
            hold_time.trim_end_matches(',').parse::<u64>().is_ok(),
            "{error}"
        );
    }

    #[test]
    fn exact_snapshot_update_is_atomic_fail_closed_and_preserves_noop_bytes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = Session::new(dir.path(), "work/exact-update", AgentId::Codex);
        session.id = "exact-snapshot-update".to_string();
        session.save(dir.path()).expect("save Session");
        let path = dir.path().join(format!("{}.toml", session.id));
        let original = fs::read_to_string(&path).expect("read Session");
        fs::write(&path, format!("# retained comment\n{original}"))
            .expect("add non-semantic formatting");
        let expected = Session::load(&path).expect("load exact expected Session");
        let no_op_bytes = fs::read(&path).expect("read no-op baseline");

        assert!(matches!(
            update_session_if_unchanged_with(dir.path(), &expected, |_| Ok(()))
                .expect("run exact no-op"),
            SessionSnapshotUpdateOutcome::Updated(())
        ));
        assert_eq!(
            fs::read(&path).expect("read no-op result"),
            no_op_bytes,
            "a semantic no-op must retain the original TOML bytes"
        );

        assert!(matches!(
            update_session_if_unchanged_with(dir.path(), &expected, |current| {
                current.display_name = "Adopting Session".to_string();
                Ok(())
            })
            .expect("persist exact mutation"),
            SessionSnapshotUpdateOutcome::Updated(())
        ));
        let mutated = Session::load(&path).expect("load mutated Session");
        assert_eq!(mutated.display_name, "Adopting Session");

        let callback_ran = std::cell::Cell::new(false);
        assert!(matches!(
            update_session_if_unchanged_with(dir.path(), &expected, |_| {
                callback_ran.set(true);
                Ok(())
            })
            .expect("classify stale snapshot"),
            SessionSnapshotUpdateOutcome::SnapshotChanged
        ));
        assert!(!callback_ran.get());

        let before_error = fs::read(&path).expect("read callback-error baseline");
        assert!(matches!(
            update_session_if_unchanged_with(dir.path(), &mutated, |current| {
                current.display_name = "must not persist".to_string();
                Err::<(), _>(io::Error::other("simulated mutation failure"))
            })
            .expect("surface callback error separately"),
            SessionSnapshotUpdateOutcome::MutationFailed(error)
                if error.to_string() == "simulated mutation failure"
        ));
        assert_eq!(fs::read(&path).unwrap(), before_error);

        fs::write(&path, b"broken = [").expect("corrupt Session");
        callback_ran.set(false);
        assert!(matches!(
            update_session_if_unchanged_with(dir.path(), &mutated, |_| {
                callback_ran.set(true);
                Ok(())
            })
            .expect("classify unreadable snapshot"),
            SessionSnapshotUpdateOutcome::SnapshotUnreadable(_)
        ));
        assert!(!callback_ran.get());
        assert_eq!(fs::read(&path).unwrap(), b"broken = [");

        fs::remove_file(&path).expect("remove Session");
        callback_ran.set(false);
        assert!(matches!(
            update_session_if_unchanged_with(dir.path(), &mutated, |_| {
                callback_ran.set(true);
                Ok(())
            })
            .expect("classify missing snapshot"),
            SessionSnapshotUpdateOutcome::SnapshotChanged
        ));
        assert!(!callback_ran.get());
    }

    #[test]
    fn prepared_session_cleanup_runs_commit_only_for_exact_identity_and_retains_on_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        let binding = test_session_execution_binding(&session);
        session
            .set_execution_binding(Some(binding.clone()))
            .expect("bind Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("canonical Session identity")
            .expect("bound Session identity");
        session.save(dir.path()).expect("save Session");
        let path = dir.path().join(format!("{}.toml", session.id));
        let before = fs::read(&path).expect("read Session before");
        let callback_ran = std::cell::Cell::new(false);

        let result = remove_session_if_execution_identity_matches_with(
            dir.path(),
            &session.id,
            &identity,
            || {
                callback_ran.set(true);
                Err(io::Error::other("simulated cleanup commit failure"))
            },
        );

        assert!(result.is_err());
        assert!(callback_ran.get());
        assert_eq!(fs::read(&path).expect("read retained Session"), before);

        let mut foreign_identity = identity.clone();
        foreign_identity.agent_id = AgentId::Custom("review-bot".to_string());
        callback_ran.set(false);
        assert!(!remove_session_if_execution_identity_matches_with(
            dir.path(),
            &session.id,
            &foreign_identity,
            || {
                callback_ran.set(true);
                Ok(())
            },
        )
        .expect("foreign Agent refusal"));
        assert!(!callback_ran.get());
        assert_eq!(fs::read(&path).expect("read retained Session"), before);

        let panic_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = remove_session_if_execution_identity_matches_with(
                dir.path(),
                &session.id,
                &identity,
                || -> io::Result<()> { panic!("simulated cleanup callback panic") },
            );
        }));
        assert!(panic_result.is_err());
        assert_eq!(
            fs::read(&path).expect("read Session retained after callback panic"),
            before,
        );
        assert!(
            remove_session_if_execution_identity_matches(dir.path(), &session.id, &identity,)
                .expect("cleanup after callback panic"),
            "callback unwind must release the Session lock without deleting the candidate",
        );
        callback_ran.set(false);
        assert!(
            remove_session_if_execution_identity_matches_or_missing_with(
                dir.path(),
                &session.id,
                &identity,
                || {
                    callback_ran.set(true);
                    Ok(())
                },
            )
            .expect("commit cleanup for never-materialized candidate"),
        );
        assert!(callback_ran.get());
    }

    #[test]
    fn persist_session_execution_binding_is_atomic_idempotent_and_preserves_history() {
        let dir = tempfile::tempdir().expect("temp sessions dir");
        let mut session = session_with_execution_owner();
        session.agent_session_id = Some("conversation-current".to_string());
        session.session_history.push(AgentSessionHistoryEntry {
            agent_session_id: "conversation-current".to_string(),
            started_at: UtcTimestamp::now(),
        });
        session.record_hook_event("UserPromptSubmit");
        let expected_history = session.session_history.clone();
        let expected_hook = session.last_hook_event.clone();
        let binding = test_session_execution_binding(&session);
        let session_id = session.id.clone();
        session.save(dir.path()).expect("save Session");

        persist_session_execution_binding(dir.path(), &session_id, Some(binding.clone()))
            .expect("persist execution binding");
        let path = dir.path().join(format!("{session_id}.toml"));
        let first = fs::read_to_string(&path).expect("read first binding write");
        persist_session_execution_binding(dir.path(), &session_id, Some(binding.clone()))
            .expect("duplicate binding write is idempotent");
        let second = fs::read_to_string(&path).expect("read duplicate binding write");
        assert_eq!(
            first, second,
            "exact duplicate must not mutate Session TOML"
        );

        let loaded = Session::load(&path).expect("reload bound Session");
        assert_eq!(loaded.execution_binding.as_ref(), Some(&binding));
        assert_eq!(loaded.session_history, expected_history);
        assert_eq!(loaded.last_hook_event, expected_hook);
        assert!(
            fs::read_dir(dir.path())
                .expect("read sessions dir")
                .filter_map(Result::ok)
                .all(|entry| !entry.file_name().to_string_lossy().contains(".tmp-")),
            "atomic persistence must not leave temporary Session files"
        );

        persist_session_execution_binding(dir.path(), &session_id, None)
            .expect("clear producing binding for an unbound Resume");
        assert!(Session::load(&path)
            .expect("reload cleared Session")
            .execution_binding
            .is_none());
    }

    #[test]
    fn failed_atomic_session_replace_preserves_existing_record_and_cleans_temporary_file() {
        let dir = tempfile::tempdir().expect("temp sessions dir");
        let path = dir.path().join("candidate.toml");
        fs::write(&path, "old durable Session record").expect("seed existing Session record");

        let error = write_session_toml_atomic_with_replace(
            &path,
            "new Session record",
            |temporary, destination| {
                assert!(
                    temporary.exists(),
                    "temporary record must be durable before replace"
                );
                assert_eq!(
                    fs::read_to_string(destination).expect("read existing destination"),
                    "old durable Session record",
                    "replacement must never pre-delete the sole recovery record",
                );
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "simulated atomic replace failure",
                ))
            },
        )
        .expect_err("simulated replace failure must surface");

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            fs::read_to_string(&path).expect("read preserved destination"),
            "old durable Session record",
        );
        assert!(
            fs::read_dir(dir.path())
                .expect("read sessions dir")
                .filter_map(Result::ok)
                .all(|entry| !entry.file_name().to_string_lossy().contains(".tmp-")),
            "failed replacement must clean the uncommitted temporary record",
        );
    }

    #[test]
    fn persist_session_execution_binding_rejects_capability_generation_replay_or_downgrade() {
        let dir = tempfile::tempdir().expect("temp sessions dir");
        let session = session_with_execution_owner();
        let session_id = session.id.clone();
        let current = test_session_execution_binding(&session);
        session.save(dir.path()).expect("save Session");
        persist_session_execution_binding(dir.path(), &session_id, Some(current.clone()))
            .expect("persist current capability generation");
        let path = dir.path().join(format!("{session_id}.toml"));
        let bound_bytes = fs::read_to_string(&path).expect("read current binding");

        let mut replayed_epoch = current.clone();
        replayed_epoch.identity.ledger_head_hash = "different-ledger-head".to_string();
        let replay_error =
            persist_session_execution_binding(dir.path(), &session_id, Some(replayed_epoch))
                .expect_err("changed authority must advance capability generation");
        assert_eq!(replay_error.kind(), io::ErrorKind::InvalidInput);
        assert!(replay_error.to_string().contains("advance"));

        let mut downgraded = current;
        downgraded.capability_generation -= 1;
        let downgrade_error =
            persist_session_execution_binding(dir.path(), &session_id, Some(downgraded))
                .expect_err("capability generation downgrade must fail closed");
        assert_eq!(downgrade_error.kind(), io::ErrorKind::InvalidInput);
        assert!(downgrade_error.to_string().contains("downgrade"));
        assert_eq!(
            fs::read_to_string(&path).expect("read unchanged Session"),
            bound_bytes,
            "epoch replay/downgrade rejection must preserve Session bytes"
        );
    }

    #[test]
    fn rotate_session_execution_capability_is_atomic_monotonic_and_requires_binding() {
        let dir = tempfile::tempdir().expect("temp sessions dir");
        let session = session_with_execution_owner();
        let session_id = session.id.clone();
        let initial = test_session_execution_binding(&session);
        session.save(dir.path()).expect("save Session");
        persist_session_execution_binding(dir.path(), &session_id, Some(initial.clone()))
            .expect("persist initial binding");

        let first = rotate_session_execution_capability(dir.path(), &session_id)
            .expect("rotate first Host capability");
        let second = rotate_session_execution_capability(dir.path(), &session_id)
            .expect("rotate second Host capability");
        assert_eq!(first.identity, initial.identity);
        assert_eq!(second.identity, initial.identity);
        assert_eq!(
            first.capability_generation,
            initial.capability_generation + 1
        );
        assert_eq!(
            second.capability_generation,
            first.capability_generation + 1
        );

        let mut workers = Vec::new();
        for _ in 0..4 {
            let sessions_dir = dir.path().to_path_buf();
            let session_id = session_id.clone();
            workers.push(std::thread::spawn(move || {
                rotate_session_execution_capability(&sessions_dir, &session_id)
                    .expect("concurrent capability rotation")
                    .capability_generation
            }));
        }
        let mut generations = workers
            .into_iter()
            .map(|worker| worker.join().expect("join capability rotation"))
            .collect::<Vec<_>>();
        generations.sort_unstable();
        assert_eq!(
            generations,
            vec![
                second.capability_generation + 1,
                second.capability_generation + 2,
                second.capability_generation + 3,
                second.capability_generation + 4,
            ],
            "the per-Session lock must serialize Host capability epochs"
        );

        let unbound = session_with_execution_owner();
        let unbound_id = unbound.id.clone();
        unbound.save(dir.path()).expect("save unbound Session");
        let unbound_path = dir.path().join(format!("{unbound_id}.toml"));
        let before = fs::read_to_string(&unbound_path).expect("read unbound Session");
        let error = rotate_session_execution_capability(dir.path(), &unbound_id)
            .expect_err("an unbound Session cannot receive producing capability");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            fs::read_to_string(&unbound_path).expect("read unchanged unbound Session"),
            before
        );
    }

    #[test]
    fn session_lease_holds_epoch_rotation_until_authorized_operation_finishes() {
        let dir = tempfile::tempdir().expect("temp sessions dir");
        let session = session_with_execution_owner();
        let session_id = session.id.clone();
        let initial = test_session_execution_binding(&session);
        session.save(dir.path()).expect("save Session");
        persist_session_execution_binding(dir.path(), &session_id, Some(initial.clone()))
            .expect("persist initial binding");

        let (lease_acquired_tx, lease_acquired_rx) = std::sync::mpsc::sync_channel(1);
        let (release_lease_tx, release_lease_rx) = std::sync::mpsc::sync_channel(1);
        let sessions_dir = dir.path().to_path_buf();
        let leased_session_id = session_id.clone();
        let leased_binding = initial.clone();
        let lease_worker = std::thread::spawn(move || {
            with_session_lease_wait(
                &sessions_dir,
                &leased_session_id,
                std::time::Duration::from_secs(1),
                |locked| {
                    assert_eq!(
                        locked.execution_binding.as_ref(),
                        Some(&leased_binding),
                        "the leased read must observe the exact producing epoch"
                    );
                    lease_acquired_tx.send(()).expect("signal Session lease");
                    release_lease_rx.recv().expect("release Session lease");
                    Ok(())
                },
            )
            .expect("leased operation")
        });
        recv_event(&lease_acquired_rx, "the Session lease to be acquired");

        let (contended_tx, contended_rx) = std::sync::mpsc::sync_channel(1);
        let (rotation_tx, rotation_rx) = std::sync::mpsc::sync_channel(1);
        let sessions_dir = dir.path().to_path_buf();
        let rotated_session_id = session_id.clone();
        let rotation_worker = std::thread::spawn(move || {
            let _contention = ScopedNamedLockContentionObserver::set(
                &session_lock_path(&sessions_dir, &rotated_session_id),
                move || {
                    contended_tx
                        .send(())
                        .expect("report Session lease contention")
                },
            );
            let rotated = rotate_session_execution_capability(&sessions_dir, &rotated_session_id);
            rotation_tx.send(rotated).expect("report Host rotation");
        });
        recv_event(
            &contended_rx,
            "Host rotation to find the Session lease held",
        );
        assert!(
            matches!(
                rotation_rx.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            ),
            "Host epoch rotation must wait while an authorized operation holds the Session lease"
        );

        release_lease_tx.send(()).expect("release Session lease");
        lease_worker.join().expect("join leased operation");
        let rotated =
            recv_event(&rotation_rx, "Host rotation after release").expect("rotate Host epoch");
        rotation_worker.join().expect("join Host rotation");
        assert_eq!(
            rotated.capability_generation,
            initial.capability_generation + 1
        );
    }

    #[test]
    fn session_lease_contention_returns_retryable_timeout_then_succeeds() {
        let dir = tempfile::tempdir().expect("temp sessions dir");
        let session = session_with_execution_owner();
        let session_id = session.id.clone();
        session.save(dir.path()).expect("save Session");

        let (lease_acquired_tx, lease_acquired_rx) = std::sync::mpsc::sync_channel(1);
        let (release_lease_tx, release_lease_rx) = std::sync::mpsc::sync_channel(1);
        let sessions_dir = dir.path().to_path_buf();
        let leased_session_id = session_id.clone();
        let lease_worker = std::thread::spawn(move || {
            with_session_lease_wait(
                &sessions_dir,
                &leased_session_id,
                std::time::Duration::from_secs(1),
                |_| {
                    lease_acquired_tx.send(()).expect("signal Session lease");
                    // Hold the lease until both contended callers reported;
                    // the assertions check their results, not elapsed time.
                    recv_event(&release_lease_rx, "the contended callers to settle");
                    Ok(())
                },
            )
            .expect("hold Session lease")
        });
        recv_event(&lease_acquired_rx, "the Session lease to be acquired");

        let timeout = with_session_lease_wait(
            dir.path(),
            &session_id,
            std::time::Duration::from_millis(100),
            |_| Ok(()),
        )
        .expect_err("contended Session lease must return a bounded retry error");
        assert_eq!(timeout.kind(), io::ErrorKind::WouldBlock);
        assert!(timeout.to_string().contains("retry"));
        assert!(!timeout.to_string().contains(&session_id));

        let identity_commit = persist_session_hook_metadata_with_wait(
            dir.path(),
            &session_id,
            "SessionStart",
            Some("provider-bounded-start"),
            None,
            Duration::ZERO,
        );
        let _ = release_lease_tx.send(());
        lease_worker.join().expect("join Session lease holder");
        assert_eq!(
            identity_commit
                .expect_err("SessionStart identity commit must respect its lease wait")
                .kind(),
            io::ErrorKind::WouldBlock
        );
        with_session_lease_wait(
            dir.path(),
            &session_id,
            std::time::Duration::from_millis(100),
            |_| Ok(()),
        )
        .expect("retry succeeds after the concurrent lease is released");
    }

    #[test]
    fn persist_session_execution_binding_rejects_session_repo_owner_and_identity_mismatch() {
        let dir = tempfile::tempdir().expect("temp sessions dir");
        let session = session_with_execution_owner();
        let session_id = session.id.clone();
        session.save(dir.path()).expect("save Session");
        let path = dir.path().join(format!("{session_id}.toml"));
        let original = fs::read_to_string(&path).expect("read original Session");

        let mut cases = Vec::new();
        let mut wrong_session = test_session_execution_binding(&session);
        wrong_session.session_id = "different-session".to_string();
        cases.push(("session", wrong_session));
        let mut wrong_repo = test_session_execution_binding(&session);
        wrong_repo.repo_hash = "different-repo".to_string();
        cases.push(("repository", wrong_repo));
        let mut wrong_owner = test_session_execution_binding(&session);
        wrong_owner.owner_number = 3248;
        cases.push(("owner", wrong_owner));
        let mut wrong_kind = test_session_execution_binding(&session);
        wrong_kind.owner_kind = "workspace".to_string();
        cases.push(("owner kind", wrong_kind));
        let mut missing_generation = test_session_execution_binding(&session);
        missing_generation.identity.generation_id = " ".to_string();
        cases.push(("generation", missing_generation));
        let mut missing_binding = test_session_execution_binding(&session);
        missing_binding.identity.binding_id.clear();
        cases.push(("binding", missing_binding));
        let mut missing_head = test_session_execution_binding(&session);
        missing_head.identity.ledger_head_hash.clear();
        cases.push(("ledger head", missing_head));
        let mut zero_capability = test_session_execution_binding(&session);
        zero_capability.capability_generation = 0;
        cases.push(("capability", zero_capability));

        for (expected, invalid) in cases {
            let error = persist_session_execution_binding(dir.path(), &session_id, Some(invalid))
                .expect_err("mismatched binding must fail closed");
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(
                error.to_string().contains(expected),
                "expected {expected:?} diagnostic, got {error}"
            );
            assert_eq!(
                fs::read_to_string(&path).expect("read unchanged Session"),
                original,
                "rejected binding must preserve Session bytes"
            );
        }
    }

    #[test]
    fn docker_runtime_binding_uses_host_project_state_scope_and_persists() {
        let temp = tempfile::tempdir().expect("tempdir");
        let project_root = temp.path().join("workspace-home");
        let worktree = project_root.join("work/repo");
        std::fs::create_dir_all(&worktree).expect("create worktree");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "-q", "-b", "work/docker-binding"])
            .current_dir(&worktree)
            .status()
            .expect("git init");
        assert!(init.success());
        let remote = gwt_core::process::hidden_command("git")
            .args([
                "remote",
                "add",
                "origin",
                "https://example.invalid/acme/docker-binding.git",
            ])
            .current_dir(&worktree)
            .status()
            .expect("git remote add");
        assert!(remote.success());

        let mut session = Session::new(&worktree, "work/docker-binding", AgentId::Codex);
        session.runtime_target = LaunchRuntimeTarget::Docker;
        session
            .bind_docker_runtime("/workspace/repo", &project_root)
            .expect("bind absolute POSIX Docker worktree");
        let binding = session
            .docker_runtime_binding
            .as_ref()
            .expect("Docker runtime binding");
        assert_eq!(
            binding.runtime_worktree_path,
            PathBuf::from("/workspace/repo")
        );
        assert_eq!(
            binding.project_state_scope_hash,
            gwt_core::paths::project_scope_hash(&project_root)
                .as_str()
                .to_string()
        );
        assert_ne!(
            Some(binding.project_state_scope_hash.as_str()),
            session.repo_hash.as_deref(),
            "workspace-home Project State scope must remain distinct from the repository hash"
        );

        let sessions_dir = temp.path().join("sessions");
        session.save(&sessions_dir).expect("save Session");
        let loaded = Session::load(&sessions_dir.join(format!("{}.toml", session.id)))
            .expect("reload Session");
        assert_eq!(
            loaded.docker_runtime_binding,
            session.docker_runtime_binding
        );
    }

    #[test]
    fn docker_runtime_binding_rejects_non_absolute_or_non_posix_worktree_paths() {
        let project_root = Path::new("/host/workspace-home");
        let mut session = Session::new("/host/worktree", "work/demo", AgentId::Codex);

        for path in [
            "workspace/repo",
            r"C:\workspace\repo",
            r"\workspace\repo",
            "/workspace/../repo",
            "/workspace//repo",
            "/workspace/repo/",
            "/",
            "/workspace\\repo",
        ] {
            let error = session
                .bind_docker_runtime(path, project_root)
                .expect_err("invalid Docker runtime worktree must fail closed");
            assert!(
                error.contains("absolute POSIX"),
                "unexpected error for {path:?}: {error}"
            );
            assert!(session.docker_runtime_binding.is_none());
        }
    }

    #[test]
    fn session_id_path_component_validation_is_platform_neutral() {
        for session_id in [
            "591d5d2a-9226-4584-a475-15952c49b37d",
            "legacy.session_opaque-id@v1",
            "opaque id retained for compatibility",
        ] {
            validate_session_id_path_component(session_id)
                .unwrap_or_else(|error| panic!("safe legacy id {session_id:?}: {error}"));
        }

        for session_id in [
            "",
            ".",
            "..",
            "nested/session",
            r"nested\session",
            "nul\0session",
            "/absolute/session",
            r"C:\absolute\session",
            "C:drive-relative-session",
        ] {
            assert!(
                validate_session_id_path_component(session_id).is_err(),
                "unsafe Session id must be rejected: {session_id:?}"
            );
        }
    }

    #[test]
    fn legacy_session_toml_without_restore_window_flag_defaults_to_false() {
        let legacy = r#"
id = "1d3d2d2d-3333-4444-5555-777777777777"
worktree_path = "/tmp/wt"
branch = "main"
agent_id = { type = "Codex" }
agent_session_id = "abc"
status = "WaitingInput"
launch_command = "codex"
launch_args = []
created_at = "2026-05-18T00:00:00Z"
updated_at = "2026-05-18T00:00:00Z"
last_activity_at = "2026-05-18T00:00:00Z"
display_name = "Codex"
"#;
        let session: Session = toml::from_str(legacy).expect("deserialize legacy");

        assert!(!session.restore_window_on_startup);
    }

    #[test]
    fn restore_window_on_startup_round_trips() {
        let mut session = Session::new("/tmp/wt", "main", AgentId::Codex);
        session.restore_window_on_startup = true;

        let serialized = toml::to_string(&session).expect("serialize");
        assert!(serialized.contains("restore_window_on_startup = true"));
        let parsed: Session = toml::from_str(&serialized).expect("deserialize");
        assert!(parsed.restore_window_on_startup);
    }

    #[test]
    fn project_state_root_round_trips() {
        let mut session = Session::new("/tmp/wt", "main", AgentId::Codex);
        session.project_state_root = Some(PathBuf::from("/tmp/workspace-home"));

        let serialized = toml::to_string(&session).expect("serialize");
        assert!(serialized.contains("project_state_root = \"/tmp/workspace-home\""));
        let parsed: Session = toml::from_str(&serialized).expect("deserialize");
        assert_eq!(
            parsed.project_state_root.as_deref(),
            Some(Path::new("/tmp/workspace-home"))
        );
    }

    #[test]
    fn legacy_session_toml_without_project_state_root_defaults_to_none() {
        let legacy = r#"
id = "1d3d2d2d-3333-4444-5555-999999999999"
worktree_path = "/tmp/wt"
branch = "main"
agent_id = { type = "Codex" }
agent_session_id = "abc"
status = "WaitingInput"
launch_command = "codex"
launch_args = []
created_at = "2026-06-01T00:00:00Z"
updated_at = "2026-06-01T00:00:00Z"
last_activity_at = "2026-06-01T00:00:00Z"
display_name = "Codex"
"#;
        let session: Session = toml::from_str(legacy).expect("deserialize legacy");

        assert!(session.project_state_root.is_none());
        assert!(session.execution_account.is_none());
        assert!(session.account_switches.is_empty());
    }

    #[test]
    fn session_account_and_switch_history_round_trip() {
        let mut session = Session::new("/tmp/wt", "main", AgentId::Codex);
        let account = ExecutionAccount {
            account_id: "codex-2".into(),
            env_key: "CODEX_HOME".into(),
            credential_home: Some("/tmp/accounts/codex/codex-2".into()),
            owner_identity: None,
        };
        let switch = AccountSwitch {
            from: "codex-1".into(),
            to: account.account_id.clone(),
            reason: AccountSwitchReason::RateLimit,
            at: session.created_at,
        };
        session.execution_account = Some(account.clone());
        session.account_switches.push(switch.clone());

        let persisted = toml::to_string(&session).expect("serialize account metadata");
        assert!(persisted.contains("reason = \"rate_limit\""));
        let restored: Session = toml::from_str(&persisted).expect("deserialize account metadata");
        assert_eq!(restored.execution_account, Some(account));
        assert_eq!(restored.account_switches, [switch]);
    }

    #[test]
    fn legacy_session_toml_without_backend_id_deserializes_with_none() {
        // FR-102 backwards compatibility: sessions saved before the
        // 2026-05-18 amendment carry no `backend_id` field.
        let legacy = r#"
id = "1d3d2d2d-3333-4444-5555-666666666666"
worktree_path = "/tmp/wt"
branch = "main"
agent_id = { type = "ClaudeCode" }
agent_session_id = "abc"
status = "Unknown"
launch_command = ""
launch_args = []
created_at = "2026-05-18T00:00:00Z"
updated_at = "2026-05-18T00:00:00Z"
last_activity_at = "2026-05-18T00:00:00Z"
display_name = "Claude Code"
"#;
        let session: Session = toml::from_str(legacy).expect("deserialize legacy");
        assert!(session.backend_id.is_none());
    }

    #[test]
    fn session_with_backend_id_round_trips() {
        let mut session = Session::new("/tmp/wt", "main", AgentId::ClaudeCode);
        session.backend_id = Some("lmstudio".to_string());
        let serialized = toml::to_string(&session).expect("serialize");
        // FR-102: when present, persists under the canonical `backend_id` key.
        assert!(serialized.contains("backend_id = \"lmstudio\""));
        let parsed: Session = toml::from_str(&serialized).expect("deserialize");
        assert_eq!(parsed.backend_id.as_deref(), Some("lmstudio"));
    }

    #[test]
    fn session_with_no_backend_id_omits_field_on_serialize() {
        let session = Session::new("/tmp/wt", "main", AgentId::ClaudeCode);
        let serialized = toml::to_string(&session).expect("serialize");
        // skip_serializing_if keeps the field out of clean session files.
        assert!(!serialized.contains("backend_id"));
    }

    #[test]
    fn update_status_touches_timestamps() {
        let mut session = Session::new("/tmp/wt", "main", AgentId::ClaudeCode);
        let before = session.updated_at;
        // Small sleep not needed; just verify the method works
        session.update_status(AgentStatus::Running);
        assert_eq!(session.status, AgentStatus::Running);
        assert!(session.updated_at >= before);
    }

    #[test]
    fn should_mark_stopped_returns_false_when_already_stopped() {
        let mut session = Session::new("/tmp/wt", "main", AgentId::ClaudeCode);
        session.status = AgentStatus::Stopped;
        assert!(!session.should_mark_stopped());
    }

    #[test]
    fn should_mark_stopped_recent_activity() {
        let session = Session::new("/tmp/wt", "main", AgentId::ClaudeCode);
        // Just created, so last_activity_at is now
        assert!(!session.should_mark_stopped());
    }

    #[test]
    fn should_mark_stopped_old_activity() {
        let mut session = Session::new("/tmp/wt", "main", AgentId::ClaudeCode);
        session.last_activity_at = (std::time::SystemTime::now() - Duration::from_secs(120)).into();
        session.status = AgentStatus::Running;
        assert!(session.should_mark_stopped());
    }

    #[test]
    fn removed_gemini_session_is_rejected_without_conversion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy-gemini.toml");
        let session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        let encoded = toml::to_string(&session)
            .unwrap()
            .replace("type = \"Codex\"", "type = \"Gemini\"");
        std::fs::write(&path, encoded).unwrap();
        let log_file = tempfile::tempfile().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(log_file.try_clone().unwrap())
            .finish();
        let error =
            tracing::subscriber::with_default(subscriber, || Session::load(&path)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("unknown variant `Gemini`"));
        use std::io::{Read, Seek};
        let mut log_file = log_file;
        log_file.rewind().unwrap();
        let mut warning = String::new();
        log_file.read_to_string(&mut warning).unwrap();
        assert!(warning.contains("WARN"), "{warning}");
        assert!(warning.contains("unknown variant `Gemini`"), "{warning}");
        assert!(warning.contains("legacy-gemini.toml"), "{warning}");
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::OpenCode);
        session.model = Some("test-model".into());
        session.tool_version = Some("0.1.0".into());
        session.agent_session_id = Some("agent-abc".into());
        session.reasoning_level = Some("high".into());
        session.skip_permissions = true;
        session.codex_fast_mode = true;
        session.runtime_target = LaunchRuntimeTarget::Docker;
        session.docker_service = Some("web".into());
        session.docker_lifecycle_intent = DockerLifecycleIntent::Restart;
        session.launch_command = "codex".into();
        session.launch_args = vec![
            "--no-alt-screen".into(),
            "--model=gpt-5.4".into(),
            "resume".into(),
            "--last".into(),
        ];

        session.save(dir.path()).unwrap();

        let path = dir.path().join(format!("{}.toml", session.id));
        assert!(path.exists());

        let loaded = Session::load(&path).unwrap();
        assert_eq!(loaded.id, session.id);
        assert_eq!(loaded.branch, "feature/x");
        assert_eq!(loaded.agent_id, AgentId::OpenCode);
        assert_eq!(loaded.model, Some("test-model".into()));
        assert_eq!(loaded.tool_version, Some("0.1.0".into()));
        assert_eq!(loaded.agent_session_id, Some("agent-abc".into()));
        assert_eq!(loaded.reasoning_level, Some("high".into()));
        assert!(loaded.skip_permissions);
        assert!(loaded.codex_fast_mode);
        assert_eq!(loaded.runtime_target, LaunchRuntimeTarget::Docker);
        assert_eq!(loaded.docker_service, Some("web".into()));
        assert_eq!(
            loaded.docker_lifecycle_intent,
            DockerLifecycleIntent::Connect,
            "a one-time Restart in an older record is not repeated"
        );
        assert_eq!(loaded.launch_command, "codex");
        assert_eq!(
            loaded.launch_args,
            vec![
                "--no-alt-screen".to_string(),
                "--model=gpt-5.4".to_string(),
                "resume".to_string(),
                "--last".to_string()
            ]
        );
        assert_eq!(loaded.display_name, "OpenCode");
    }

    #[test]
    fn tool_runtime_provenance_roundtrips_without_absolute_runner_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = Session::new("/tmp/wt", "feature/npx-plan", AgentId::Codex);
        session.tool_version = Some("latest".to_string());
        session.tool_version_selector = Some("latest".to_string());
        session.tool_runtime_provenance = Some(ToolRuntimeProvenance {
            schema_version: ToolRuntimeProvenance::CURRENT_SCHEMA_VERSION,
            official_package: "@openai/codex".to_string(),
            requested_selector: "latest".to_string(),
            resolved_exact_version: "0.116.0".to_string(),
            runner_kind: ToolRuntimeRunnerKind::Npx,
            resolution_reason: ToolRuntimeResolutionReason::RequestedSelector,
        });

        session.save(dir.path()).expect("save Session");
        let path = dir.path().join(format!("{}.toml", session.id));
        let persisted = std::fs::read_to_string(&path).expect("read Session");
        let loaded = Session::load(&path).expect("load Session");

        assert_eq!(loaded.tool_version, session.tool_version);
        assert_eq!(loaded.tool_version_selector, session.tool_version_selector);
        assert_eq!(
            loaded.tool_runtime_provenance,
            session.tool_runtime_provenance
        );
        assert!(persisted.contains("resolved_exact_version = \"0.116.0\""));
        assert!(!persisted.contains("C:\\\\Program Files\\\\nodejs\\\\npx.cmd"));
    }

    #[test]
    fn load_legacy_codex_fast_mode_populates_fast_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy-fast-mode.toml");
        let session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        let mut legacy = toml::map::Map::new();
        legacy.insert("id".into(), toml::Value::String(session.id.clone()));
        legacy.insert(
            "worktree_path".into(),
            toml::Value::String(session.worktree_path.display().to_string()),
        );
        legacy.insert("branch".into(), toml::Value::String(session.branch.clone()));
        legacy.insert(
            "agent_id".into(),
            toml::Value::try_from(&session.agent_id).unwrap(),
        );
        legacy.insert(
            "status".into(),
            toml::Value::try_from(session.status).unwrap(),
        );
        legacy.insert("codex_fast_mode".into(), toml::Value::Boolean(true));
        legacy.insert(
            "created_at".into(),
            toml::Value::String(session.created_at.to_rfc3339()),
        );
        legacy.insert(
            "updated_at".into(),
            toml::Value::String(session.updated_at.to_rfc3339()),
        );
        legacy.insert(
            "last_activity_at".into(),
            toml::Value::String(session.last_activity_at.to_rfc3339()),
        );
        legacy.insert(
            "display_name".into(),
            toml::Value::String(session.display_name.clone()),
        );
        std::fs::write(&path, toml::to_string(&legacy).unwrap()).unwrap();

        let loaded = Session::load(&path).unwrap();

        assert!(loaded.fast_mode);
        assert!(loaded.codex_fast_mode);
        assert!(loaded.fast_mode_enabled());
    }

    #[test]
    fn load_legacy_toml_without_runtime_fields_uses_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.toml");
        let session = Session::new("/tmp/wt", "feature/x", AgentId::OpenCode);
        let mut legacy = toml::map::Map::new();
        legacy.insert("id".into(), toml::Value::String(session.id.clone()));
        legacy.insert(
            "worktree_path".into(),
            toml::Value::String(session.worktree_path.display().to_string()),
        );
        legacy.insert("branch".into(), toml::Value::String(session.branch.clone()));
        legacy.insert(
            "agent_id".into(),
            toml::Value::try_from(session.agent_id.clone()).unwrap(),
        );
        legacy.insert(
            "agent_session_id".into(),
            toml::Value::String("agent-legacy".into()),
        );
        legacy.insert(
            "status".into(),
            toml::Value::try_from(session.status).unwrap(),
        );
        legacy.insert("tool_version".into(), toml::Value::String("1.2.3".into()));
        legacy.insert("model".into(), toml::Value::String("test-model".into()));
        legacy.insert("reasoning_level".into(), toml::Value::String("high".into()));
        legacy.insert("skip_permissions".into(), toml::Value::Boolean(true));
        legacy.insert("codex_fast_mode".into(), toml::Value::Boolean(false));
        // Written by versions that had a release exception.
        legacy.insert(
            "workflow_bypass".into(),
            toml::Value::String("Release".into()),
        );
        legacy.insert(
            "created_at".into(),
            toml::Value::try_from(session.created_at).unwrap(),
        );
        legacy.insert(
            "updated_at".into(),
            toml::Value::try_from(session.updated_at).unwrap(),
        );
        legacy.insert(
            "last_activity_at".into(),
            toml::Value::try_from(session.last_activity_at).unwrap(),
        );
        legacy.insert(
            "display_name".into(),
            toml::Value::String(session.display_name),
        );

        std::fs::write(&path, toml::to_string(&legacy).unwrap()).unwrap();

        let loaded = Session::load(&path).unwrap();
        assert_eq!(loaded.runtime_target, LaunchRuntimeTarget::Host);
        assert!(loaded.docker_service.is_none());
        assert_eq!(
            loaded.docker_lifecycle_intent,
            DockerLifecycleIntent::Connect
        );
        assert!(loaded.launch_command.is_empty());
        assert!(loaded.launch_args.is_empty());
    }

    #[test]
    fn persist_agent_session_id_updates_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        let session_id = session.id.clone();
        session.save(dir.path()).unwrap();

        persist_agent_session_id(dir.path(), &session_id, "agent-123").unwrap();

        let loaded = Session::load(&dir.path().join(format!("{session_id}.toml"))).unwrap();
        assert_eq!(loaded.agent_session_id.as_deref(), Some("agent-123"));
    }

    // SPEC-2359 Workspace → Work → Session: Claude Code / Codex can split one
    // launch (Work) into multiple conversation UUIDs. `persist_agent_session_id`
    // must keep every distinct UUID as forward-only Session history instead of
    // overwriting, so the projection can render the full Session list.
    #[test]
    fn persist_agent_session_id_appends_session_history_forward_only() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        let session_id = session.id.clone();
        session.save(dir.path()).unwrap();

        // First conversation UUID.
        persist_agent_session_id(dir.path(), &session_id, "agent-1").unwrap();
        // Duplicate of the current latest — must not add a second history entry.
        persist_agent_session_id(dir.path(), &session_id, "agent-1").unwrap();
        // Split: a new conversation UUID arrives (/clear, context limit, fork).
        persist_agent_session_id(dir.path(), &session_id, "agent-2").unwrap();

        let loaded = Session::load(&dir.path().join(format!("{session_id}.toml"))).unwrap();
        // Latest stays the most recent conversation (resume target).
        assert_eq!(loaded.agent_session_id.as_deref(), Some("agent-2"));
        // History keeps each distinct conversation in arrival order.
        let history: Vec<&str> = loaded
            .session_history
            .iter()
            .map(|entry| entry.agent_session_id.as_str())
            .collect();
        assert_eq!(history, vec!["agent-1", "agent-2"]);
        assert!(loaded.session_history[0].started_at <= loaded.session_history[1].started_at);
    }

    // SPEC-2359 Workspace → Work → Session: a Session row (one conversation
    // UUID) can be resumed directly. `resume_session_id_for` resumes the
    // requested conversation when given one, and otherwise falls back to the
    // latest captured handle (the plain Work resume).
    #[test]
    fn resume_session_id_for_prefers_requested_conversation() {
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        session.agent_session_id = Some("conv-latest".to_string());

        // A specific (historical) Session is requested → resume that exact
        // conversation, not the latest one.
        assert_eq!(
            session.resume_session_id_for(Some("conv-older")),
            Some("conv-older".to_string()),
        );
        // No request → fall back to the latest captured conversation handle.
        assert_eq!(
            session.resume_session_id_for(None),
            Some("conv-latest".to_string()),
        );
        // Blank / placeholder requests are ignored and fall back to latest.
        assert_eq!(
            session.resume_session_id_for(Some("   ")),
            Some("conv-latest".to_string()),
        );
        assert_eq!(
            session.resume_session_id_for(Some(CODEX_PLACEHOLDER_SESSION_ID)),
            Some("conv-latest".to_string()),
        );
    }

    // SPEC-2359: per-Session Resume must hide the Resume control for a
    // conversation that cannot be resumed (empty handle / Codex placeholder)
    // rather than showing a button that silently fails.
    #[test]
    fn is_resumable_conversation_rejects_blank_and_codex_placeholder() {
        let codex = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        assert!(codex.is_resumable_conversation("95862acd-a761-4fd0"));
        assert!(!codex.is_resumable_conversation(""));
        assert!(!codex.is_resumable_conversation("   "));
        assert!(!codex.is_resumable_conversation(CODEX_PLACEHOLDER_SESSION_ID));

        // The placeholder is Codex-specific; for Claude Code it is a normal id.
        let claude = Session::new("/tmp/wt", "feature/x", AgentId::ClaudeCode);
        assert!(claude.is_resumable_conversation(CODEX_PLACEHOLDER_SESSION_ID));
        assert!(!claude.is_resumable_conversation(" "));
    }

    #[test]
    fn persist_session_restore_window_on_startup_updates_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        let session_id = session.id.clone();
        session.save(dir.path()).unwrap();

        persist_session_restore_window_on_startup(dir.path(), &session_id, true).unwrap();

        let loaded = Session::load(&dir.path().join(format!("{session_id}.toml"))).unwrap();
        assert!(loaded.restore_window_on_startup);

        persist_session_restore_window_on_startup(dir.path(), &session_id, false).unwrap();

        let loaded = Session::load(&dir.path().join(format!("{session_id}.toml"))).unwrap();
        assert!(!loaded.restore_window_on_startup);
    }

    #[test]
    fn concurrent_session_metadata_updates_preserve_history_and_parseable_toml() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        let session_id = session.id.clone();
        session.save(dir.path()).unwrap();

        let thread_count = 16;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(thread_count));
        let sessions_dir = std::sync::Arc::new(dir.path().to_path_buf());
        let mut handles = Vec::new();

        for index in 0..thread_count {
            let barrier = std::sync::Arc::clone(&barrier);
            let sessions_dir = std::sync::Arc::clone(&sessions_dir);
            let session_id = session_id.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let agent_session_id = format!("agent-{index:02}");
                persist_agent_session_id(&sessions_dir, &session_id, &agent_session_id).unwrap();
                let event = if index % 2 == 0 {
                    "UserPromptSubmit"
                } else {
                    "PreToolUse"
                };
                persist_session_hook_event(&sessions_dir, &session_id, event).unwrap();
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        let path = dir.path().join(format!("{session_id}.toml"));
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            toml::from_str::<toml::Value>(&raw).is_ok(),
            "session TOML must remain parseable after concurrent metadata updates:\n{raw}"
        );

        let loaded = Session::load(&path).unwrap();
        let mut history: Vec<_> = loaded
            .session_history
            .iter()
            .map(|entry| entry.agent_session_id.as_str())
            .collect();
        history.sort_unstable();
        let expected: Vec<_> = (0..thread_count)
            .map(|index| format!("agent-{index:02}"))
            .collect();
        assert_eq!(
            history,
            expected.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert!(
            matches!(
                loaded.last_hook_event.as_deref(),
                Some("UserPromptSubmit" | "PreToolUse")
            ),
            "last hook event should reflect one successful concurrent hook update"
        );

        let toml_files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("toml"))
            .collect();
        assert_eq!(
            toml_files.len(),
            1,
            "session persistence must not leave temp files with .toml extension"
        );
    }

    // SPEC-1921 Phase 53 / FR-066: Session::load must not silently rewrite
    // launch_args. Migration must live in a named helper invoked explicitly.

    #[test]
    fn session_new_initializes_schema_version_to_current() {
        let session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        assert_eq!(
            session.schema_version,
            Session::CURRENT_SCHEMA_VERSION,
            "fresh sessions must use the current schema version"
        );
    }

    #[test]
    fn load_legacy_codex_toml_preserves_launch_args_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy-codex-verbatim.toml");
        write_legacy_codex_session_file(
            &path,
            &[
                "--model=gpt-5.4".to_string(),
                "resume".to_string(),
                "sess-legacy".to_string(),
            ],
        );

        let loaded = Session::load(&path).unwrap();

        assert_eq!(
            loaded.schema_version, 0,
            "legacy TOML without schema_version must deserialize as version 0"
        );
        assert_eq!(
            loaded.launch_args,
            vec![
                "--model=gpt-5.4".to_string(),
                "resume".to_string(),
                "sess-legacy".to_string(),
            ],
            "Session::load must not rewrite launch_args (FR-066)"
        );
    }

    #[test]
    fn migrate_legacy_launch_args_injects_canonical_defaults_for_codex_exe() {
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        session.schema_version = 0;
        session.launch_command = "C:/Users/example/bin/codex.exe".into();
        session.launch_args = vec![
            "--model=gpt-5.4".to_string(),
            "resume".to_string(),
            "sess-legacy".to_string(),
        ];

        session.migrate_legacy_launch_args();

        assert_eq!(session.schema_version, Session::CURRENT_SCHEMA_VERSION);
        assert_eq!(
            session.launch_args,
            vec![
                "--no-alt-screen".to_string(),
                "--config=features.default_mode_request_user_input=true".to_string(),
                "--config=suppress_unstable_features_warning=true".to_string(),
                "--config=check_for_update_on_startup=false".to_string(),
                "--model=gpt-5.4".to_string(),
                "resume".to_string(),
                "sess-legacy".to_string(),
            ]
        );
    }

    #[test]
    fn migrate_legacy_launch_args_is_idempotent() {
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        session.schema_version = 0;
        session.launch_command = "codex".into();
        session.launch_args = Vec::new();

        session.migrate_legacy_launch_args();
        let first_pass_args = session.launch_args.clone();
        let first_pass_version = session.schema_version;

        session.migrate_legacy_launch_args();

        assert_eq!(session.launch_args, first_pass_args);
        assert_eq!(session.schema_version, first_pass_version);
    }

    #[test]
    fn migrate_legacy_launch_args_removes_codex_hooks_enable_flag() {
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        session.schema_version = 1;
        session.launch_command = "codex".into();
        session.launch_args = vec![
            "--no-alt-screen".to_string(),
            "resume".to_string(),
            "sess-legacy".to_string(),
            "--enable".to_string(),
            "codex_hooks".to_string(),
            "--enable".to_string(),
            "web_search".to_string(),
        ];

        session.migrate_legacy_launch_args();

        assert_eq!(session.schema_version, Session::CURRENT_SCHEMA_VERSION);
        assert_eq!(
            session.launch_args,
            vec![
                "--no-alt-screen".to_string(),
                "resume".to_string(),
                "sess-legacy".to_string(),
                "--enable".to_string(),
                "web_search".to_string(),
            ]
        );
    }

    #[test]
    fn migrate_legacy_launch_args_removes_codex_hooks_config_override() {
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        session.schema_version = 1;
        session.launch_command = "codex".into();
        session.launch_args = vec![
            "--no-alt-screen".to_string(),
            "-c".to_string(),
            "features.codex_hooks = true".to_string(),
            "--sandbox".to_string(),
            "workspace-write".to_string(),
        ];

        session.migrate_legacy_launch_args();

        assert_eq!(session.schema_version, Session::CURRENT_SCHEMA_VERSION);
        assert_eq!(
            session.launch_args,
            vec![
                "--no-alt-screen".to_string(),
                "--sandbox".to_string(),
                "workspace-write".to_string(),
            ]
        );
    }

    /// Sessions persisted before Issue #4127 still carry `--enable goals` in
    /// `launch_args`, and Resume/Continue replays them verbatim — so removing
    /// the emit site alone leaves those sessions dying on
    /// `Unknown feature flag: goals` under codex-cli 0.116.0.
    #[test]
    fn migrate_legacy_launch_args_removes_goals_enable_flag() {
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        session.schema_version = 3;
        session.launch_command = "codex".into();
        session.launch_args = vec![
            "--no-alt-screen".to_string(),
            "resume".to_string(),
            "sess-legacy".to_string(),
            "--enable".to_string(),
            "goals".to_string(),
            "--enable".to_string(),
            "web_search".to_string(),
        ];

        session.migrate_legacy_launch_args();

        assert_eq!(session.schema_version, Session::CURRENT_SCHEMA_VERSION);
        assert_eq!(
            session.launch_args,
            vec![
                "--no-alt-screen".to_string(),
                "resume".to_string(),
                "sess-legacy".to_string(),
                "--enable".to_string(),
                "web_search".to_string(),
            ]
        );
    }

    #[test]
    fn migrate_legacy_launch_args_removes_goals_config_override() {
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        session.schema_version = 3;
        session.launch_command = "codex".into();
        session.launch_args = vec![
            "--no-alt-screen".to_string(),
            "-c".to_string(),
            "features.goals = true".to_string(),
            "--sandbox".to_string(),
            "workspace-write".to_string(),
        ];

        session.migrate_legacy_launch_args();

        assert_eq!(session.schema_version, Session::CURRENT_SCHEMA_VERSION);
        assert_eq!(
            session.launch_args,
            vec![
                "--no-alt-screen".to_string(),
                "--sandbox".to_string(),
                "workspace-write".to_string(),
            ]
        );
    }

    #[test]
    fn migrate_legacy_launch_args_leaves_goals_in_non_codex_sessions() {
        let original = vec![
            "--dangerously-skip-permissions".to_string(),
            "--enable".to_string(),
            "goals".to_string(),
        ];
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::ClaudeCode);
        session.schema_version = 3;
        session.launch_command = "claude".into();
        session.launch_args = original.clone();

        session.migrate_legacy_launch_args();

        assert_eq!(session.schema_version, Session::CURRENT_SCHEMA_VERSION);
        assert_eq!(session.launch_args, original);
    }

    #[test]
    fn load_and_migrate_schema_three_codex_toml_removes_goals_enable_flag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy-codex-schema-three.toml");
        write_session_file_with_schema_version(
            &path,
            AgentId::Codex,
            "codex",
            &[
                "--no-alt-screen".to_string(),
                "--enable".to_string(),
                "goals".to_string(),
                "--enable".to_string(),
                "web_search".to_string(),
            ],
            3,
        );

        let loaded = Session::load_and_migrate(&path).unwrap();

        assert_eq!(loaded.schema_version, Session::CURRENT_SCHEMA_VERSION);
        assert_eq!(
            loaded.launch_args,
            vec![
                "--no-alt-screen".to_string(),
                "--enable".to_string(),
                "web_search".to_string(),
            ]
        );
    }

    #[test]
    fn migrate_legacy_launch_args_leaves_non_codex_sessions_unchanged() {
        let original = vec![
            "--dangerously-skip-permissions".to_string(),
            "--enable".to_string(),
            "codex_hooks".to_string(),
        ];
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::ClaudeCode);
        session.schema_version = 1;
        session.launch_command = "claude".into();
        session.launch_args = original.clone();

        session.migrate_legacy_launch_args();

        assert_eq!(session.schema_version, Session::CURRENT_SCHEMA_VERSION);
        assert_eq!(session.launch_args, original);
    }

    #[test]
    fn migrate_legacy_launch_args_skips_already_current_schema() {
        let mut session = Session::new("/tmp/wt", "feature/x", AgentId::Codex);
        session.schema_version = Session::CURRENT_SCHEMA_VERSION;
        session.launch_command = "codex".into();
        session.launch_args = vec!["resume".to_string(), "sess-id".to_string()];
        let original = session.launch_args.clone();

        session.migrate_legacy_launch_args();

        assert_eq!(
            session.launch_args, original,
            "sessions already at current schema must not be touched"
        );
    }

    #[test]
    fn load_and_migrate_legacy_codex_toml_injects_canonical_defaults_into_launch_args() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy-codex.toml");
        write_legacy_codex_session_file(
            &path,
            &[
                "--model=gpt-5.4".to_string(),
                "resume".to_string(),
                "sess-legacy".to_string(),
            ],
        );

        let loaded = Session::load_and_migrate(&path).unwrap();

        assert!(
            loaded
                .launch_args
                .iter()
                .any(|arg| arg == "--no-alt-screen"),
            "legacy Codex sessions loaded through load_and_migrate should preserve inline scrollback"
        );
        assert!(
            loaded
                .launch_args
                .iter()
                .any(|arg| arg == "--config=features.default_mode_request_user_input=true"),
            "legacy Codex sessions should enable selection UI in Default mode"
        );
        assert_eq!(
            loaded.launch_args,
            vec![
                "--no-alt-screen".to_string(),
                "--config=features.default_mode_request_user_input=true".to_string(),
                "--config=suppress_unstable_features_warning=true".to_string(),
                "--config=check_for_update_on_startup=false".to_string(),
                "--model=gpt-5.4".to_string(),
                "resume".to_string(),
                "sess-legacy".to_string(),
            ]
        );
        assert_eq!(loaded.schema_version, Session::CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn load_and_migrate_schema_one_codex_toml_removes_codex_hooks_enable_flag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy-codex-schema-one.toml");
        write_session_file_with_schema_version(
            &path,
            AgentId::Codex,
            "codex",
            &[
                "--no-alt-screen".to_string(),
                "resume".to_string(),
                "sess-legacy".to_string(),
                "--enable".to_string(),
                "codex_hooks".to_string(),
                "--enable".to_string(),
                "web_search".to_string(),
            ],
            1,
        );

        let loaded = Session::load_and_migrate(&path).unwrap();

        assert_eq!(loaded.schema_version, Session::CURRENT_SCHEMA_VERSION);
        assert_eq!(
            loaded.launch_args,
            vec![
                "--no-alt-screen".to_string(),
                "resume".to_string(),
                "sess-legacy".to_string(),
                "--enable".to_string(),
                "web_search".to_string(),
            ]
        );
    }

    fn write_legacy_codex_session_file(path: &Path, launch_args: &[String]) {
        write_session_file_with_schema_version(path, AgentId::Codex, "codex", launch_args, 0);
    }

    fn write_session_file_with_schema_version(
        path: &Path,
        agent_id: AgentId,
        launch_command: &str,
        launch_args: &[String],
        schema_version: u32,
    ) {
        let session = Session::new("/tmp/wt", "feature/x", agent_id.clone());
        let mut legacy = toml::map::Map::new();
        legacy.insert("id".into(), toml::Value::String(session.id.clone()));
        legacy.insert(
            "worktree_path".into(),
            toml::Value::String(session.worktree_path.display().to_string()),
        );
        legacy.insert("branch".into(), toml::Value::String(session.branch.clone()));
        legacy.insert("agent_id".into(), toml::Value::try_from(agent_id).unwrap());
        legacy.insert(
            "status".into(),
            toml::Value::try_from(session.status).unwrap(),
        );
        legacy.insert(
            "launch_command".into(),
            toml::Value::String(launch_command.to_string()),
        );
        legacy.insert(
            "launch_args".into(),
            toml::Value::Array(
                launch_args
                    .iter()
                    .map(|arg| toml::Value::String(arg.clone()))
                    .collect(),
            ),
        );
        if schema_version > 0 {
            legacy.insert(
                "schema_version".into(),
                toml::Value::Integer(i64::from(schema_version)),
            );
        }
        legacy.insert(
            "created_at".into(),
            toml::Value::try_from(session.created_at).unwrap(),
        );
        legacy.insert(
            "updated_at".into(),
            toml::Value::try_from(session.updated_at).unwrap(),
        );
        legacy.insert(
            "last_activity_at".into(),
            toml::Value::try_from(session.last_activity_at).unwrap(),
        );
        legacy.insert(
            "display_name".into(),
            toml::Value::String(session.display_name),
        );

        std::fs::write(path, toml::to_string(&legacy).unwrap()).unwrap();
    }

    #[test]
    fn load_nonexistent_returns_error() {
        let result = Session::load(Path::new("/nonexistent/session.toml"));
        assert!(result.is_err());
    }

    #[test]
    fn load_invalid_toml_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.toml");
        std::fs::write(&path, "not valid toml {{{{").unwrap();
        let result = Session::load(&path);
        assert!(result.is_err());
    }

    #[test]
    fn hook_runtime_state_maps_idle_and_running_events() {
        for event in ["UserPromptSubmit", "PreToolUse", "PostToolUse"] {
            let runtime = SessionRuntimeState::from_hook_event(event).expect("running event");
            assert_eq!(runtime.status, AgentStatus::Running, "{event}");
            assert_eq!(runtime.source_event.as_deref(), Some(event));
        }

        let session_start =
            SessionRuntimeState::from_hook_event("SessionStart").expect("session start event");
        assert_eq!(
            serde_json::to_string(&session_start.status).unwrap(),
            "\"Idle\""
        );
        assert_eq!(session_start.source_event.as_deref(), Some("SessionStart"));

        let idle = SessionRuntimeState::from_hook_event("Stop").expect("idle event");
        assert_eq!(serde_json::to_string(&idle.status).unwrap(), "\"Idle\"");
        assert_eq!(idle.source_event.as_deref(), Some("Stop"));

        assert!(SessionRuntimeState::from_hook_event("Notification").is_none());
    }

    #[test]
    fn runtime_state_completion_outcome_is_optional_and_roundtrips_without_guessing() {
        let fresh = SessionRuntimeState::new(AgentStatus::Running);
        let mut wire = serde_json::to_value(&fresh).unwrap();
        assert!(wire.get("last_completed_hook_outcome").is_none());
        for outcome in ["normal", "blocked"] {
            wire["last_completed_hook_outcome"] = serde_json::json!(outcome);
            let state: SessionRuntimeState = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(
                serde_json::to_value(state).unwrap()["last_completed_hook_outcome"],
                outcome
            );
        }
        wire["last_completed_hook_outcome"] = serde_json::json!("future_unknown");
        assert!(serde_json::from_value::<SessionRuntimeState>(wire).is_err());
    }

    #[test]
    fn runtime_state_owned_observation_rejects_unknown_outcome() {
        let mut wire = serde_json::to_value(SessionRuntimeState::new(AgentStatus::Idle)).unwrap();
        wire["current_hook_event"] = serde_json::json!({
            "correlation_id": "bed28968-51d4-4789-ad42-94cead261861",
            "event": "Stop",
            "outcome": "future_unknown"
        });
        assert!(serde_json::from_value::<SessionRuntimeState>(wire).is_err());
    }

    #[test]
    fn runtime_current_normal_stop_requires_valid_owned_completed_observation() {
        let mut state = SessionRuntimeState::new(AgentStatus::Idle);
        state.last_completed_hook_event_at = Some(state.updated_at);
        state.last_completed_hook_outcome = Some(HookCompletionOutcome::Normal);
        assert!(
            !state.is_current_normal_stop(),
            "history cannot certify current"
        );

        let mut current = CurrentHookEventObservation::pending("Stop").unwrap();
        assert!(current.is_valid());
        state.current_hook_event = Some(current.clone());
        assert!(!state.is_current_normal_stop(), "pending is uncertified");
        current.outcome = Some(HookCompletionOutcome::Blocked);
        state.current_hook_event = Some(current.clone());
        assert!(!state.is_current_normal_stop(), "blocked is not Normal");
        current.outcome = Some(HookCompletionOutcome::Normal);
        state.current_hook_event = Some(current.clone());
        assert!(state.is_current_normal_stop());

        current.event = "PostToolUse".into();
        state.current_hook_event = Some(current.clone());
        assert!(
            !state.is_current_normal_stop(),
            "a different event is not Stop"
        );
        current.event = "Stop".into();
        current.correlation_id = Uuid::nil().to_string();
        state.current_hook_event = Some(current.clone());
        assert!(
            !state.is_current_normal_stop(),
            "correlation must be UUIDv4"
        );
        current.correlation_id = "BED28968-51D4-4789-AD42-94CEAD261861".into();
        state.current_hook_event = Some(current);
        assert!(
            !state.is_current_normal_stop(),
            "correlation must be canonical"
        );
        assert!(CurrentHookEventObservation::pending(" stop ").is_none());
    }

    #[test]
    fn runtime_state_neutral_save_preserves_observation_and_material_change_invalidates() {
        let dir = tempfile::tempdir().unwrap();
        let path = runtime_state_path(dir.path(), "owned-hook");
        let mut state = SessionRuntimeState::new(AgentStatus::Idle);
        state.source_event = Some("Stop".into());
        state.last_completed_hook_event_at = Some(state.updated_at);
        state.last_completed_hook_outcome = Some(HookCompletionOutcome::Normal);
        let mut wire = serde_json::to_value(&state).unwrap();
        wire["current_hook_event"] = serde_json::json!({
            "correlation_id": "bed28968-51d4-4789-ad42-94cead261861",
            "event": "Stop",
            "outcome": "normal"
        });
        let before = serde_json::to_vec(&wire).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &before).unwrap();

        let mut observed = SessionRuntimeState::load(&path).unwrap();
        observed.save(&path).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "neutral save keeps raw bytes"
        );

        observed.source_event = Some("UserPromptSubmit".into());
        observed.save(&path).unwrap();
        let changed: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(changed.get("current_hook_event").is_none());
        assert_eq!(changed["last_completed_hook_outcome"], "normal");
        assert_eq!(
            changed["last_completed_hook_event_at"],
            wire["last_completed_hook_event_at"]
        );
    }

    #[test]
    fn runtime_state_legacy_json_defaults_execution_proof_to_none() {
        let legacy = r#"{
  "status": "Running",
  "updated_at": "2026-08-13T00:00:00.010Z",
  "last_activity_at": "2026-08-13T00:00:00.000120Z",
  "source_event": "SessionStart"
}"#;

        let runtime: SessionRuntimeState =
            serde_json::from_str(legacy).expect("deserialize legacy runtime sidecar");
        let serialized = serde_json::to_string(&runtime).unwrap();
        assert!(serialized.contains(r#""updated_at":"2026-08-13T00:00:00.010Z""#));
        assert!(serialized.contains(r#""last_activity_at":"2026-08-13T00:00:00.000120Z""#));

        assert!(runtime.execution_identity.is_none());
        assert!(runtime.runtime_incarnation.is_none());
        assert!(runtime.host_started_at.is_none());
        assert!(runtime.active_tool_calls.is_none());
        assert!(runtime.last_completed_hook_outcome.is_none());
    }

    #[test]
    fn runtime_state_for_execution_carries_exact_identity_and_incarnation() {
        let mut session = session_with_execution_owner();
        session
            .set_execution_binding(Some(test_session_execution_binding(&session)))
            .expect("bind Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("derive identity")
            .expect("bound identity");

        let runtime = SessionRuntimeState::for_execution(AgentStatus::Running, &identity, 17);

        assert_eq!(runtime.execution_identity.as_ref(), Some(&identity));
        assert_eq!(runtime.runtime_incarnation, Some(17));
        assert!(runtime.last_completed_hook_event_at.is_none());
        assert!(runtime.last_completed_hook_outcome.is_none());
    }

    #[test]
    fn bridge_diagnostic_is_exact_launch_scoped_and_cleared_only_by_same_bridge() {
        let dir = tempfile::tempdir().unwrap();
        let (session, identity) = save_bound_session_for_fence_test(dir.path());
        let path = runtime_state_path(dir.path(), &session.id);
        let runtime = SessionRuntimeState::for_execution_process(
            AgentStatus::Running,
            &identity,
            17,
            100,
            123,
            101,
        );
        runtime.save(&path).unwrap();
        let request = crate::SessionBridgeObservation::capture(&path, &session.id)
            .unwrap()
            .unwrap();
        request
            .record(crate::HostBridgeKind::WorkspaceUpdate, true)
            .unwrap();
        assert!(crate::has_unresolved_host_bridge_fault(&path, &runtime).unwrap());
        // Runtime inventory treats every *.json filename as a Session id.
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
                .count(),
            1
        );

        let request = crate::SessionBridgeObservation::capture(&path, &session.id)
            .unwrap()
            .unwrap();
        request
            .record(crate::HostBridgeKind::WorkTerminalization, false)
            .unwrap();
        assert!(crate::has_unresolved_host_bridge_fault(&path, &runtime).unwrap());
        // Hook updates replace the runtime sidecar, not the adjacent receipt.
        let mut hooked = runtime.clone();
        hooked.source_event = Some("PostToolUse".into());
        hooked.save(&path).unwrap();
        assert!(crate::has_unresolved_host_bridge_fault(&path, &hooked).unwrap());
        let success = crate::SessionBridgeObservation::capture(&path, &session.id)
            .unwrap()
            .unwrap();
        success
            .record(crate::HostBridgeKind::WorkspaceUpdate, false)
            .unwrap();
        assert!(!crate::has_unresolved_host_bridge_fault(&path, &runtime).unwrap());
        let late = crate::SessionBridgeObservation::capture(&path, &session.id)
            .unwrap()
            .unwrap();
        let mut successor = runtime.clone();
        successor.runtime_incarnation = Some(18);
        successor.save(&path).unwrap();
        assert!(!late
            .record(crate::HostBridgeKind::WorkspaceUpdate, true)
            .unwrap());
        assert!(!crate::has_unresolved_host_bridge_fault(&path, &successor).unwrap());
    }

    fn save_bound_session_for_fence_test(
        sessions_dir: &Path,
    ) -> (Session, SessionExecutionIdentity) {
        let mut session = session_with_execution_owner();
        session
            .set_execution_binding(Some(test_session_execution_binding(&session)))
            .expect("bind Session");
        session.save(sessions_dir).expect("save bound Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("derive identity")
            .expect("bound identity");
        (session, identity)
    }

    #[test]
    fn manual_and_active_session_fences_are_mutually_exclusive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (session, identity) = save_bound_session_for_fence_test(dir.path());

        with_session_lease(dir.path(), &session.id, |_| {
            assert!(begin_session_active_launch_handshake_under_lease(
                dir.path(),
                &identity,
                "active-zero-start",
                0,
            )?
            .is_none());
            assert!(!active_launch_handshake_path(dir.path(), &session.id).exists());

            let manual =
                begin_session_manual_handoff_under_lease(dir.path(), &identity, "manual-one", 101)?
                    .expect("begin manual handoff");
            assert_eq!(manual.execution_identity, identity);
            assert_eq!(manual.host_pid, std::process::id());
            assert_eq!(manual.host_started_at, 101);
            assert!(begin_session_active_launch_handshake_under_lease(
                dir.path(),
                &identity,
                "active-blocked",
                102,
            )?
            .is_none());

            assert!(clear_session_manual_handoff_under_lease(
                dir.path(),
                &manual,
            )?);
            let active = begin_session_active_launch_handshake_under_lease(
                dir.path(),
                &identity,
                "active-one",
                103,
            )?
            .expect("begin Active launch handshake");
            assert_eq!(active.host_started_at, 103);
            assert!(begin_session_manual_handoff_under_lease(
                dir.path(),
                &identity,
                "manual-blocked",
                104,
            )?
            .is_none());
            Ok(())
        })
        .expect("exercise mutually exclusive fences");
    }

    #[test]
    fn active_launch_handshake_exact_read_fails_closed_for_replacement_and_malformed_evidence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (session, identity) = save_bound_session_for_fence_test(dir.path());
        let handshake = with_session_lease(dir.path(), &session.id, |_| {
            begin_session_active_launch_handshake_under_lease(
                dir.path(),
                &identity,
                "active-read",
                151,
            )?
            .ok_or_else(|| io::Error::other("Active handshake was not created"))
        })
        .expect("begin Active handshake");
        with_session_lease(dir.path(), &session.id, |_| {
            assert_eq!(
                read_session_active_launch_handshake_under_lease(dir.path(), &identity)?.as_ref(),
                Some(&handshake),
            );
            Ok(())
        })
        .expect("read exact Active handshake");

        let mut replacement = session.clone();
        replacement.agent_id = AgentId::Custom("replacement".to_string());
        replacement
            .save(dir.path())
            .expect("replace durable Session");
        let replacement_identity = SessionExecutionIdentity::from_session(&replacement)
            .expect("derive replacement identity")
            .expect("bound replacement identity");
        let path = active_launch_handshake_path(dir.path(), &session.id);
        let handshake_bytes = fs::read(&path).expect("read Active handshake");
        with_session_lease(dir.path(), &session.id, |_| {
            assert!(
                read_session_active_launch_handshake_under_lease(dir.path(), &identity)?.is_none()
            );
            let mismatch =
                read_session_active_launch_handshake_under_lease(dir.path(), &replacement_identity)
                    .expect_err("foreign Active handshake must fail closed");
            assert_eq!(mismatch.kind(), io::ErrorKind::InvalidData);
            Ok(())
        })
        .expect("reject replaced Active handshake");
        assert_eq!(
            fs::read(&path).expect("retain Active handshake"),
            handshake_bytes
        );

        fs::write(&path, b"{malformed").expect("install malformed Active handshake");
        let malformed_bytes = fs::read(&path).expect("read malformed Active handshake");
        with_session_lease(dir.path(), &session.id, |_| {
            let error =
                read_session_active_launch_handshake_under_lease(dir.path(), &replacement_identity)
                    .expect_err("malformed Active handshake must fail closed");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            Ok(())
        })
        .expect("inspect malformed Active handshake");
        assert_eq!(
            fs::read(&path).expect("retain malformed Active handshake"),
            malformed_bytes,
        );
    }

    #[test]
    fn active_launch_handshake_phase_cas_publishes_exact_child_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (session, identity) = save_bound_session_for_fence_test(dir.path());

        with_session_lease(dir.path(), &session.id, |_| {
            let pre_spawn = begin_session_active_launch_handshake_under_lease(
                dir.path(),
                &identity,
                "active-phase",
                161,
            )?
            .expect("begin Active handshake");
            assert_eq!(pre_spawn.phase, SessionActiveLaunchPhase::PreSpawn);

            let child_spawned = mark_session_active_launch_handshake_child_spawned_under_lease(
                dir.path(),
                &pre_spawn,
                401,
                402,
            )?
            .expect("publish exact spawned child");
            assert_eq!(
                child_spawned.phase,
                SessionActiveLaunchPhase::ChildSpawned {
                    child_pid: 401,
                    child_started_at: 402,
                }
            );
            assert_eq!(
                read_session_active_launch_handshake_under_lease(dir.path(), &identity)?.as_ref(),
                Some(&child_spawned)
            );

            let phase_bytes = fs::read(active_launch_handshake_path(dir.path(), &session.id))?;
            assert!(
                mark_session_active_launch_handshake_child_spawned_under_lease(
                    dir.path(),
                    &pre_spawn,
                    501,
                    502,
                )?
                .is_none(),
                "a stale pre-spawn CAS must not replace child identity"
            );
            assert_eq!(
                fs::read(active_launch_handshake_path(dir.path(), &session.id))?,
                phase_bytes,
            );
            Ok(())
        })
        .expect("advance Active handshake phase exactly once");
    }

    #[test]
    fn active_launch_handshake_phase_cas_rejects_invalid_child_without_rewrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (session, identity) = save_bound_session_for_fence_test(dir.path());

        with_session_lease(dir.path(), &session.id, |_| {
            let pre_spawn = begin_session_active_launch_handshake_under_lease(
                dir.path(),
                &identity,
                "active-invalid-child",
                162,
            )?
            .expect("begin Active handshake");
            let path = active_launch_handshake_path(dir.path(), &session.id);
            let bytes = fs::read(&path)?;

            assert!(
                mark_session_active_launch_handshake_child_spawned_under_lease(
                    dir.path(),
                    &pre_spawn,
                    0,
                    402,
                )?
                .is_none()
            );
            assert!(
                mark_session_active_launch_handshake_child_spawned_under_lease(
                    dir.path(),
                    &pre_spawn,
                    401,
                    0,
                )?
                .is_none()
            );
            assert_eq!(fs::read(path)?, bytes);
            Ok(())
        })
        .expect("reject invalid child identities");
    }

    #[test]
    fn active_launch_handshake_phase_cas_rejects_replacement_malformed_and_legacy_markers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (session, identity) = save_bound_session_for_fence_test(dir.path());
        let path = active_launch_handshake_path(dir.path(), &session.id);

        let stale = with_session_lease(dir.path(), &session.id, |_| {
            begin_session_active_launch_handshake_under_lease(
                dir.path(),
                &identity,
                "active-stale",
                171,
            )?
            .ok_or_else(|| io::Error::other("begin stale Active handshake"))
        })
        .expect("begin stale Active handshake");
        with_session_lease(dir.path(), &session.id, |_| {
            assert!(clear_session_active_launch_handshake_under_lease(
                dir.path(),
                &stale,
            )?);
            begin_session_active_launch_handshake_under_lease(
                dir.path(),
                &identity,
                "active-replacement",
                172,
            )?
            .ok_or_else(|| io::Error::other("begin replacement Active handshake"))
        })
        .expect("replace Active handshake");
        let replacement_bytes = fs::read(&path).expect("read replacement marker");
        with_session_lease(dir.path(), &session.id, |_| {
            assert!(
                mark_session_active_launch_handshake_child_spawned_under_lease(
                    dir.path(),
                    &stale,
                    601,
                    602,
                )?
                .is_none()
            );
            Ok(())
        })
        .expect("reject stale marker CAS");
        assert_eq!(
            fs::read(&path).expect("retain replacement"),
            replacement_bytes
        );

        fs::write(&path, b"{malformed").expect("install malformed marker");
        let malformed_bytes = fs::read(&path).expect("read malformed marker");
        with_session_lease(dir.path(), &session.id, |_| {
            let error = mark_session_active_launch_handshake_child_spawned_under_lease(
                dir.path(),
                &stale,
                701,
                702,
            )
            .expect_err("malformed marker must fail closed");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            Ok(())
        })
        .expect("inspect malformed marker");
        assert_eq!(
            fs::read(&path).expect("retain malformed marker"),
            malformed_bytes
        );

        let mut legacy = serde_json::to_value(&stale).expect("serialize legacy fixture");
        legacy["schema_version"] = serde_json::json!(1);
        legacy
            .as_object_mut()
            .expect("handshake object")
            .remove("phase");
        fs::write(
            &path,
            serde_json::to_vec_pretty(&legacy).expect("serialize legacy marker"),
        )
        .expect("install legacy marker");
        let legacy_bytes = fs::read(&path).expect("read legacy marker");
        with_session_lease(dir.path(), &session.id, |_| {
            let error = read_session_active_launch_handshake_under_lease(dir.path(), &identity)
                .expect_err("legacy phase-less marker must fail closed");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            Ok(())
        })
        .expect("inspect legacy marker");
        assert_eq!(fs::read(&path).expect("retain legacy marker"), legacy_bytes);
    }

    #[test]
    fn manual_handoff_exact_read_match_and_stale_clear_preserve_replacement() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (session, identity) = save_bound_session_for_fence_test(dir.path());

        with_session_lease(dir.path(), &session.id, |_| {
            let stale = begin_session_manual_handoff_under_lease(
                dir.path(),
                &identity,
                "manual-stale",
                201,
            )?
            .expect("begin stale handoff");
            assert_eq!(
                read_session_manual_handoff_under_lease(dir.path(), &identity)?.as_ref(),
                Some(&stale),
            );
            assert!(session_manual_handoff_matches_under_lease(
                dir.path(),
                &stale,
            )?);
            assert!(clear_session_manual_handoff_under_lease(
                dir.path(),
                &stale,
            )?);

            let replacement = begin_session_manual_handoff_under_lease(
                dir.path(),
                &identity,
                "manual-replacement",
                202,
            )?
            .expect("begin replacement handoff");
            let path = manual_handoff_path(dir.path(), &session.id);
            let replacement_bytes = fs::read(&path)?;

            assert!(!session_manual_handoff_matches_under_lease(
                dir.path(),
                &stale,
            )?);
            assert!(!clear_session_manual_handoff_under_lease(
                dir.path(),
                &stale,
            )?);
            assert_eq!(fs::read(&path)?, replacement_bytes);
            assert_eq!(
                read_session_manual_handoff_under_lease(dir.path(), &identity)?.as_ref(),
                Some(&replacement),
            );
            Ok(())
        })
        .expect("exercise exact manual handoff APIs");
    }

    #[test]
    fn manual_handoff_replacement_and_malformed_evidence_are_zero_mutation_refusals() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (session, identity) = save_bound_session_for_fence_test(dir.path());
        let fence = with_session_lease(dir.path(), &session.id, |_| {
            begin_session_manual_handoff_under_lease(dir.path(), &identity, "manual-original", 301)?
                .ok_or_else(|| io::Error::other("manual fence was not created"))
        })
        .expect("begin manual handoff");
        let fence_path = manual_handoff_path(dir.path(), &session.id);

        let mut replacement = session.clone();
        replacement.agent_id = AgentId::Custom("replacement".to_string());
        replacement
            .save(dir.path())
            .expect("replace durable Session");
        let session_path = dir.path().join(format!("{}.toml", session.id));
        let session_bytes = fs::read(&session_path).expect("read replacement Session");
        let fence_bytes = fs::read(&fence_path).expect("read manual fence");
        let replacement_identity = SessionExecutionIdentity::from_session(&replacement)
            .expect("derive replacement identity")
            .expect("bound replacement identity");
        with_session_lease(dir.path(), &session.id, |_| {
            assert!(read_session_manual_handoff_under_lease(dir.path(), &identity)?.is_none());
            let mismatch =
                read_session_manual_handoff_under_lease(dir.path(), &replacement_identity)
                    .expect_err("foreign manual fence must fail closed");
            assert_eq!(mismatch.kind(), io::ErrorKind::InvalidData);
            assert!(!session_manual_handoff_matches_under_lease(
                dir.path(),
                &fence,
            )?);
            assert!(!clear_session_manual_handoff_under_lease(
                dir.path(),
                &fence,
            )?);
            assert!(begin_session_manual_handoff_under_lease(
                dir.path(),
                &identity,
                "manual-stale-session",
                302,
            )?
            .is_none());
            Ok(())
        })
        .expect("reject replaced Session");
        assert_eq!(
            fs::read(&session_path).expect("retain replacement"),
            session_bytes
        );
        assert_eq!(
            fs::read(&fence_path).expect("retain manual fence"),
            fence_bytes
        );

        fs::write(&fence_path, b"{malformed").expect("install malformed manual fence");
        let malformed_bytes = fs::read(&fence_path).expect("read malformed fence");
        with_session_lease(dir.path(), &session.id, |_| {
            let read_error =
                read_session_manual_handoff_under_lease(dir.path(), &replacement_identity)
                    .expect_err("malformed manual evidence must reject exact reads");
            assert_eq!(read_error.kind(), io::ErrorKind::InvalidData);
            let error = begin_session_active_launch_handshake_under_lease(
                dir.path(),
                &replacement_identity,
                "active-blocked-by-malformed-manual",
                303,
            )
            .expect_err("malformed manual evidence must fail closed");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            Ok(())
        })
        .expect("inspect malformed manual evidence");
        assert_eq!(
            fs::read(&fence_path).expect("retain malformed evidence"),
            malformed_bytes,
        );
        assert!(!active_launch_handshake_path(dir.path(), &session.id).exists());
    }

    #[test]
    fn exact_running_runtime_preserves_active_tools_only_for_the_same_process() {
        let dir = tempfile::tempdir().unwrap();
        let (session, identity) = save_bound_session_for_fence_test(dir.path());
        let path = runtime_state_path(dir.path(), &session.id);
        let mut runtime = SessionRuntimeState::for_execution_process(
            AgentStatus::Running,
            &identity,
            17,
            101,
            std::process::id(),
            1,
        );
        let calls = Some(["tool-call".to_string()].into());
        runtime.active_tool_calls = calls.clone();

        for (incarnation, child_started_at, expected) in
            [(17, 1, calls), (18, 1, None), (17, 2, None)]
        {
            runtime.save(&path).unwrap();
            assert!(persist_session_running_state_if_execution_identity_matches(
                dir.path(),
                &identity,
                incarnation,
                101,
                std::process::id(),
                child_started_at,
            )
            .unwrap());
            assert_eq!(
                SessionRuntimeState::load(&path).unwrap().active_tool_calls,
                expected
            );
        }
    }

    #[test]
    fn exact_running_runtime_rebind_preserves_complete_observation_until_context_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (session, identity) = save_bound_session_for_fence_test(dir.path());
        let path = runtime_state_path(dir.path(), &session.id);
        let mut runtime = SessionRuntimeState::for_execution_process(
            AgentStatus::Idle,
            &identity,
            17,
            101,
            std::process::id(),
            1,
        );
        runtime.source_event = Some("Stop".into());
        runtime.active_tool_calls = Some(Default::default());
        runtime.last_completed_hook_event_at = Some(runtime.updated_at);
        runtime.last_completed_hook_outcome = Some(HookCompletionOutcome::Normal);
        let mut wire = serde_json::to_value(&runtime).unwrap();
        wire["current_hook_event"] = serde_json::json!({
            "correlation_id": "bed28968-51d4-4789-ad42-94cead261861",
            "event": "Stop",
            "outcome": "normal"
        });
        let before = serde_json::to_vec(&wire).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &before).unwrap();
        assert!(persist_session_running_state_if_execution_identity_matches(
            dir.path(),
            &identity,
            17,
            101,
            std::process::id(),
            1,
        )
        .unwrap());
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "same physical rebind is neutral"
        );

        assert!(persist_session_running_state_if_execution_identity_matches(
            dir.path(),
            &identity,
            18,
            101,
            std::process::id(),
            1,
        )
        .unwrap());
        let changed: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(changed.get("current_hook_event").is_none());
        assert_eq!(changed["last_completed_hook_outcome"], "normal");
        assert_eq!(
            changed["last_completed_hook_event_at"],
            wire["last_completed_hook_event_at"]
        );
        assert_eq!(changed["runtime_incarnation"], 18);
    }

    #[test]
    fn exact_running_runtime_publish_survives_natural_status_persistence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        session
            .set_execution_binding(Some(test_session_execution_binding(&session)))
            .expect("bind Session");
        session.save(dir.path()).expect("save Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("derive identity")
            .expect("bound identity");

        assert!(persist_session_running_state_if_execution_identity_matches(
            dir.path(),
            &identity,
            23,
            101,
            std::process::id(),
            1,
        )
        .expect("publish exact Running runtime"));
        persist_session_status(dir.path(), &session.id, AgentStatus::Stopped)
            .expect("persist natural process exit");

        let runtime = SessionRuntimeState::load(&runtime_state_path(dir.path(), &session.id))
            .expect("load naturally stopped runtime sidecar");
        assert_eq!(runtime.status, AgentStatus::Stopped);
        assert_eq!(runtime.execution_identity.as_ref(), Some(&identity));
        assert_eq!(runtime.runtime_incarnation, Some(23));
        assert_eq!(runtime.host_started_at, Some(101));
        assert_eq!(runtime.child_pid, Some(std::process::id()));
        assert_eq!(runtime.child_started_at, Some(1));
    }

    #[test]
    fn exact_running_runtime_publish_rejects_replacement_without_sidecar_rewrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        session
            .set_execution_binding(Some(test_session_execution_binding(&session)))
            .expect("bind Session");
        session.save(dir.path()).expect("save Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("derive identity")
            .expect("bound identity");
        let runtime_path = runtime_state_path(dir.path(), &session.id);
        SessionRuntimeState::new(AgentStatus::Idle)
            .save(&runtime_path)
            .expect("save sentinel sidecar");
        let sentinel_bytes = fs::read(&runtime_path).expect("read sentinel sidecar");

        let mut replacement = session.clone();
        replacement.agent_id = AgentId::Custom("replacement".to_string());
        replacement.save(dir.path()).expect("save replacement");
        let replacement_path = dir.path().join(format!("{}.toml", session.id));
        let replacement_bytes = fs::read(&replacement_path).expect("read replacement Session");

        assert!(
            !persist_session_running_state_if_execution_identity_matches(
                dir.path(),
                &identity,
                24,
                102,
                std::process::id(),
                1,
            )
            .expect("reject replaced Session")
        );
        assert_eq!(
            fs::read(&runtime_path).expect("read retained sentinel sidecar"),
            sentinel_bytes,
        );
        assert_eq!(
            fs::read(&replacement_path).expect("read retained replacement Session"),
            replacement_bytes,
        );
    }

    #[test]
    fn exact_running_runtime_publish_rejects_missing_host_identity_without_sidecar_rewrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (session, identity) = save_bound_session_for_fence_test(dir.path());
        let runtime_path = runtime_state_path(dir.path(), &session.id);
        SessionRuntimeState::new(AgentStatus::Idle)
            .save(&runtime_path)
            .expect("save sentinel sidecar");
        let sentinel_bytes = fs::read(&runtime_path).expect("read sentinel sidecar");

        assert!(
            !persist_session_running_state_if_execution_identity_matches(
                dir.path(),
                &identity,
                25,
                0,
                std::process::id(),
                1,
            )
            .expect("reject missing Host start identity")
        );
        assert_eq!(
            fs::read(runtime_path).expect("retain sentinel sidecar"),
            sentinel_bytes
        );
    }

    #[test]
    fn exact_terminal_status_persistence_updates_session_and_sidecar() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        session
            .set_execution_binding(Some(test_session_execution_binding(&session)))
            .expect("bind Session");
        session.save(dir.path()).expect("save Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("derive identity")
            .expect("bound identity");

        assert!(persist_session_running_state_if_execution_identity_matches(
            dir.path(),
            &identity,
            29,
            103,
            std::process::id(),
            2,
        )
        .expect("publish exact Running proof"));
        assert!(
            persist_session_terminal_status_if_execution_identity_matches(
                dir.path(),
                &identity,
                29,
                AgentStatus::Stopped,
            )
            .expect("persist exact terminal proof")
        );

        let durable = Session::load(&dir.path().join(format!("{}.toml", session.id)))
            .expect("load updated Session");
        assert_eq!(durable.status, AgentStatus::Stopped);
        let runtime = SessionRuntimeState::load(&runtime_state_path(dir.path(), &session.id))
            .expect("load exact runtime sidecar");
        assert_eq!(runtime.status, AgentStatus::Stopped);
        assert_eq!(runtime.execution_identity.as_ref(), Some(&identity));
        assert_eq!(runtime.runtime_incarnation, Some(29));
        assert_eq!(runtime.host_started_at, Some(103));
        assert_eq!(runtime.child_pid, Some(std::process::id()));
        assert_eq!(runtime.child_started_at, Some(2));
    }

    #[test]
    fn exact_terminal_status_under_lease_requires_and_reuses_existing_session_lease() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        session
            .set_execution_binding(Some(test_session_execution_binding(&session)))
            .expect("bind Session");
        session.save(dir.path()).expect("save Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("derive identity")
            .expect("bound identity");

        let error = persist_session_terminal_status_if_execution_identity_matches_under_lease(
            dir.path(),
            &identity,
            31,
            AgentStatus::Stopped,
        )
        .expect_err("under-lease primitive must reject an unlocked caller");
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);

        assert!(with_session_lease(dir.path(), &session.id, |_| {
            persist_session_terminal_status_if_execution_identity_matches_under_lease(
                dir.path(),
                &identity,
                31,
                AgentStatus::Stopped,
            )
        })
        .expect("reuse existing Session lease"));
        let runtime = SessionRuntimeState::load(&runtime_state_path(dir.path(), &session.id))
            .expect("load leased terminal proof");
        assert_eq!(runtime.status, AgentStatus::Stopped);
        assert_eq!(runtime.execution_identity.as_ref(), Some(&identity));
        assert_eq!(runtime.runtime_incarnation, Some(31));
    }

    #[test]
    fn exact_terminal_status_under_lease_updates_the_proven_remote_runtime_namespace() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        session
            .set_execution_binding(Some(test_session_execution_binding(&session)))
            .expect("bind Session");
        session.save(dir.path()).expect("save Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("derive identity")
            .expect("bound identity");
        let proof = crate::ManualLaunchRuntimeProof {
            host_pid: u32::MAX - 7,
            runtime_incarnation: 37,
        };
        let remote_path = runtime_state_path_for_pid(dir.path(), proof.host_pid, &session.id);
        SessionRuntimeState::for_execution_process(
            AgentStatus::Running,
            &identity,
            proof.runtime_incarnation,
            101,
            u32::MAX - 8,
            103,
        )
        .save(&remote_path)
        .expect("save remote exact runtime");

        assert!(with_session_lease(dir.path(), &session.id, |_| {
            persist_session_terminal_status_for_exact_runtime_under_lease(
                dir.path(),
                &identity,
                proof,
                AgentStatus::Interrupted,
            )
        })
        .expect("reuse existing Session lease"));

        let runtime = SessionRuntimeState::load(&remote_path).expect("load remote terminal proof");
        assert_eq!(runtime.status, AgentStatus::Interrupted);
        assert_eq!(runtime.execution_identity.as_ref(), Some(&identity));
        assert_eq!(runtime.runtime_incarnation, Some(proof.runtime_incarnation));
        assert_eq!(runtime.host_started_at, Some(101));
        assert_eq!(runtime.child_pid, Some(u32::MAX - 8));
        assert_eq!(runtime.child_started_at, Some(103));
        assert!(!runtime_state_path(dir.path(), &session.id).exists());
    }

    #[test]
    fn exact_terminal_status_persistence_rejects_changed_or_missing_session_without_rewrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        session
            .set_execution_binding(Some(test_session_execution_binding(&session)))
            .expect("bind Session");
        session.save(dir.path()).expect("save Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("derive identity")
            .expect("bound identity");
        let runtime_path = runtime_state_path(dir.path(), &session.id);
        SessionRuntimeState::new(AgentStatus::Running)
            .save(&runtime_path)
            .expect("save sentinel sidecar");

        let mut replacement = session.clone();
        replacement.agent_id = AgentId::Custom("replacement".to_string());
        replacement.save(dir.path()).expect("save replacement");
        let session_path = dir.path().join(format!("{}.toml", session.id));
        let replacement_bytes = fs::read(&session_path).expect("read replacement bytes");
        let sentinel_bytes = fs::read(&runtime_path).expect("read sentinel bytes");

        assert!(
            !persist_session_terminal_status_if_execution_identity_matches(
                dir.path(),
                &identity,
                30,
                AgentStatus::Stopped,
            )
            .expect("reject replacement")
        );
        assert_eq!(
            fs::read(&session_path).expect("read retained replacement"),
            replacement_bytes
        );
        assert_eq!(
            fs::read(&runtime_path).expect("read retained sidecar"),
            sentinel_bytes
        );

        fs::remove_file(&session_path).expect("remove Session");
        assert!(
            !persist_session_terminal_status_if_execution_identity_matches(
                dir.path(),
                &identity,
                31,
                AgentStatus::Interrupted,
            )
            .expect("reject missing Session")
        );
        assert!(!session_path.exists());
        assert_eq!(
            fs::read(runtime_path).expect("read sidecar after missing CAS"),
            sentinel_bytes
        );
    }

    #[test]
    fn exact_restore_persistence_updates_only_the_matching_execution_identity() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut session = session_with_execution_owner();
        session
            .set_execution_binding(Some(test_session_execution_binding(&session)))
            .expect("bind Session");
        session.restore_window_on_startup = true;
        session.save(dir.path()).expect("save Session");
        let identity = SessionExecutionIdentity::from_session(&session)
            .expect("derive identity")
            .expect("bound identity");

        assert!(
            persist_session_restore_window_on_startup_if_execution_identity_matches(
                dir.path(),
                &identity,
                false,
            )
            .expect("clear exact restore state")
        );
        let durable = Session::load(&dir.path().join(format!("{}.toml", session.id)))
            .expect("load updated Session");
        assert!(!durable.restore_window_on_startup);

        let mut replacement = session.clone();
        replacement.agent_id = AgentId::Custom("replacement".to_string());
        replacement.restore_window_on_startup = true;
        replacement.save(dir.path()).expect("save replacement");
        let replacement_path = dir.path().join(format!("{}.toml", session.id));
        let replacement_bytes = fs::read(&replacement_path).expect("read replacement bytes");

        assert!(
            !persist_session_restore_window_on_startup_if_execution_identity_matches(
                dir.path(),
                &identity,
                false,
            )
            .expect("reject replacement")
        );
        assert_eq!(
            fs::read(replacement_path).expect("retain replacement bytes"),
            replacement_bytes
        );
    }

    #[test]
    fn runtime_state_save_overwrites_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime").join("session-123.json");
        let first = SessionRuntimeState::new(AgentStatus::Running);
        first.save(&path).unwrap();

        let second = SessionRuntimeState::new(AgentStatus::Idle);
        second.save(&path).unwrap();

        let loaded = SessionRuntimeState::load(&path).unwrap();
        assert_eq!(serde_json::to_string(&loaded.status).unwrap(), "\"Idle\"");
    }

    #[test]
    fn runtime_state_path_scopes_sidecars_to_current_process_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = runtime_state_path(dir.path(), "session-123");

        assert_eq!(
            path,
            dir.path()
                .join("runtime")
                .join(std::process::id().to_string())
                .join("session-123.json")
        );
    }

    #[test]
    fn sessions_dir_from_runtime_path_recovers_sessions_root() {
        let sessions_dir = PathBuf::from("/tmp/.gwt/sessions");
        let runtime_path = sessions_dir
            .join("runtime")
            .join("4242")
            .join("session-123.json");

        assert_eq!(
            sessions_dir_from_runtime_path(&runtime_path).as_deref(),
            Some(sessions_dir.as_path())
        );
    }

    #[test]
    fn session_from_launch_config_captures_launch_metadata() {
        let mut config = crate::AgentLaunchBuilder::new(AgentId::Codex)
            .working_dir("/tmp/worktree")
            .branch("feature/demo")
            .build();
        config.tool_version = Some("0.122.0".to_string());
        config.args = vec!["--no-alt-screen".to_string()];
        config.model = Some("gpt-5.5".to_string());
        config.reasoning_level = Some("high".to_string());
        config.skip_permissions = true;
        config.fast_mode = true;
        config.codex_fast_mode = true;
        config.runtime_target = LaunchRuntimeTarget::Docker;
        config.docker_service = Some("app".to_string());
        config.docker_lifecycle_intent = DockerLifecycleIntent::Restart;
        config.linked_issue_number = Some(1921);
        config.session_mode = crate::SessionMode::Continue;
        config
            .env_vars
            .insert("GWT_REVIEW_DISPATCH".to_string(), "1".to_string());

        let session = Session::from_launch_config("/tmp/worktree", "feature/demo", &config);

        assert_eq!(session.branch, "feature/demo");
        assert_eq!(session.agent_id, AgentId::Codex);
        assert_eq!(session.launch_command, "codex");
        assert_eq!(session.launch_args, vec!["--no-alt-screen".to_string()]);
        assert_eq!(session.tool_version.as_deref(), Some("0.122.0"));
        assert!(session.tool_version_selector.is_none());
        assert!(session.tool_runtime_provenance.is_none());
        assert_eq!(session.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(session.reasoning_level.as_deref(), Some("high"));
        assert!(session.skip_permissions);
        assert!(session.fast_mode);
        assert!(session.codex_fast_mode);
        assert_eq!(session.runtime_target, LaunchRuntimeTarget::Docker);
        assert_eq!(session.docker_service.as_deref(), Some("app"));
        assert_eq!(
            session.docker_lifecycle_intent,
            DockerLifecycleIntent::Connect
        );
        assert_eq!(session.linked_issue_number, Some(1921));
        assert_eq!(session.session_mode, crate::SessionMode::Continue);
        assert_eq!(session.status, AgentStatus::Running);
        assert_eq!(
            serde_json::to_value(&session).unwrap()["review_dispatch"],
            true
        );
    }

    /// Issue #4217 AC-2: the launch route reaches the durable Session, which
    /// is the record every downstream gate reads. An unstamped launch is
    /// `Manual`, so the human-gated behavior is what a caller gets by default.
    #[test]
    fn session_carries_the_launch_route_the_launcher_stamped() {
        let autonomous = crate::AgentLaunchBuilder::new(AgentId::ClaudeCode)
            .launch_route(LaunchRoute::Autonomous)
            .build();
        assert_eq!(autonomous.launch_route, LaunchRoute::Autonomous);
        let session = Session::from_launch_config("/tmp/wt", "work/issue-4217", &autonomous);
        assert_eq!(session.launch_route, LaunchRoute::Autonomous);
        assert!(!session.launch_route.is_attended());

        let default = crate::AgentLaunchBuilder::new(AgentId::ClaudeCode).build();
        assert_eq!(default.launch_route, LaunchRoute::Manual);
        let manual = Session::from_launch_config("/tmp/wt", "work/issue-4217", &default);
        assert_eq!(manual.launch_route, LaunchRoute::Manual);
        assert!(manual.launch_route.is_attended());
    }

    /// AC-2: the route survives persistence, and a legacy record written
    /// before the field existed reads back as the attended route.
    #[test]
    fn launch_route_roundtrips_and_defaults_to_manual_for_legacy_records() {
        let config = crate::AgentLaunchBuilder::new(AgentId::ClaudeCode)
            .launch_route(LaunchRoute::Autonomous)
            .build();
        let session = Session::from_launch_config("/tmp/wt", "work/issue-4217", &config);
        let encoded = toml::to_string(&session).expect("serialize autonomous session");
        assert!(
            encoded.contains("launch_route = \"autonomous\""),
            "the route must be legible in the durable record: {encoded}"
        );
        let decoded: Session = toml::from_str(&encoded).expect("deserialize autonomous session");
        assert_eq!(decoded.launch_route, LaunchRoute::Autonomous);

        let legacy = encoded
            .lines()
            .filter(|line| !line.starts_with("launch_route"))
            .collect::<Vec<_>>()
            .join("\n");
        let restored: Session = toml::from_str(&legacy).expect("deserialize legacy session");
        assert_eq!(
            restored.launch_route,
            LaunchRoute::Manual,
            "a record with no route recorded must not be treated as unattended"
        );
    }

    #[test]
    fn grok_build_session_roundtrips_launch_identity_and_resume_args() {
        let config = crate::AgentLaunchBuilder::new(AgentId::GrokBuild)
            .working_dir("/tmp/worktree")
            .branch("feature/grok")
            .session_mode(crate::SessionMode::Resume)
            .resume_session_id("grok-session-42")
            .build();
        let session = Session::from_launch_config("/tmp/worktree", "feature/grok", &config);

        assert_eq!(session.agent_id, AgentId::GrokBuild);
        assert_eq!(session.launch_command, "grok");
        assert_eq!(
            session.launch_args,
            ["--no-alt-screen", "--resume", "grok-session-42"]
        );
        assert_eq!(session.session_mode, crate::SessionMode::Resume);

        let encoded = toml::to_string(&session).expect("serialize Grok Build session");
        let decoded: Session = toml::from_str(&encoded).expect("deserialize Grok Build session");
        assert_eq!(decoded.agent_id, AgentId::GrokBuild);
        assert_eq!(decoded.launch_args, session.launch_args);
    }

    #[test]
    fn session_from_launch_config_persists_windows_shell_choice() {
        let mut config = crate::AgentLaunchBuilder::new(AgentId::Codex)
            .working_dir("/tmp/worktree")
            .branch("feature/shell")
            .build();
        config.command = "pwsh".to_string();
        config.args = vec![
            "-NoLogo".to_string(),
            "-NoProfile".to_string(),
            "-Command".to_string(),
            "& 'codex'".to_string(),
        ];
        config.windows_shell = Some(WindowsShellKind::PowerShell7);

        let session = Session::from_launch_config("/tmp/worktree", "feature/shell", &config);

        assert_eq!(session.windows_shell, Some(WindowsShellKind::PowerShell7));
        assert_eq!(session.launch_command, "pwsh");
        assert_eq!(session.launch_args, config.args);
    }

    #[test]
    fn load_and_migrate_marks_legacy_existing_worktree_interrupted() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("repo-worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let path = dir.path().join("legacy.toml");
        let mut session = Session::new(&worktree, "feature/recover", AgentId::Codex);
        session.status = AgentStatus::Running;
        session.agent_session_id = Some("legacy-native-session".to_string());
        session.schema_version = 2;
        let mut value = toml::Value::try_from(&session)
            .unwrap()
            .as_table()
            .unwrap()
            .clone();
        value.remove("last_hook_event");
        value.remove("last_hook_event_at");
        value.remove("last_completed_stop_at");
        std::fs::write(&path, toml::to_string(&value).unwrap()).unwrap();

        let loaded = Session::load_and_migrate(&path).unwrap();

        assert_eq!(loaded.schema_version, Session::CURRENT_SCHEMA_VERSION);
        assert_eq!(loaded.status, AgentStatus::Interrupted);
        assert!(loaded.interrupted_recovery_candidate());
        assert!(
            !loaded.exact_auto_resume_candidate(),
            "legacy sessions without lifecycle evidence remain manually recoverable but must not be eagerly auto-resumed"
        );
    }

    /// launch-resolver FR-031: the choice is read back, and an earlier gwt can
    /// still read the Session.
    #[test]
    fn a_turn_is_saved_where_an_earlier_gwt_ignores_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new("/tmp/repo", "feature/turn", AgentId::Codex);
        session.set_account_choice(Some(AccountChoice::Turn));
        session.save(dir.path()).unwrap();
        let path = dir.path().join(format!("{}.toml", session.id));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("execution_account_choice"), "{saved}");
        let mut read = Session::load(&path).unwrap();
        assert_eq!(read.account_choice(), Some(AccountChoice::Turn));
        read.set_account_choice(Some(AccountChoice::Only));
        assert_eq!(read.account_choice(), Some(AccountChoice::Only));
    }

    /// launch-resolver FR-034: only the time between two hooks of a tool at
    /// work counts, and a silent hour is the most of one step.
    #[test]
    fn the_time_a_tool_works_is_counted_without_the_time_it_waits() {
        let mut session = Session::new("/tmp/repo", "feature/time", AgentId::ClaudeCode);
        let ago = |session: &mut Session, minutes: u64| {
            session.last_hook_event_at =
                Some((std::time::SystemTime::now() - Duration::from_secs(minutes * 60)).into());
        };
        let minutes = |session: &Session| (session.worked_ms + 1000) / 60_000;
        session.record_hook_event("UserPromptSubmit");
        assert_eq!(minutes(&session), 0);
        ago(&mut session, 5);
        session.record_hook_event("PreToolUse");
        ago(&mut session, 20);
        session.record_hook_event("PostToolUse");
        assert_eq!(minutes(&session), 25);
        ago(&mut session, 2);
        session.record_hook_event("Stop");
        session.record_completed_stop();
        assert_eq!(minutes(&session), 27);
        ago(&mut session, 40);
        session.record_hook_event("UserPromptSubmit");
        assert_eq!(minutes(&session), 27, "it waited for the next words");
        ago(&mut session, 600);
        session.record_hook_event("PostToolUse");
        assert_eq!(minutes(&session), 87);
    }

    #[test]
    fn lifecycle_events_drive_interrupted_recovery_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("repo-worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let mut session = Session::new(&worktree, "feature/recover", AgentId::Codex);

        session.record_hook_event("UserPromptSubmit");
        assert!(session.should_mark_interrupted_from_lifecycle());

        session.record_hook_event("Stop");
        assert!(session.should_mark_interrupted_from_lifecycle());

        session.record_completed_stop();
        assert!(!session.should_mark_interrupted_from_lifecycle());
    }

    #[test]
    fn completed_stop_session_remains_exact_auto_resume_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("repo-worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let mut session = Session::new(&worktree, "feature/recover", AgentId::Codex);
        session.agent_session_id = Some("codex-native-session".to_string());

        session.record_hook_event("Stop");
        session.record_completed_stop();

        assert!(!session.should_mark_interrupted_from_lifecycle());
        assert!(session.exact_auto_resume_candidate());

        std::fs::remove_dir_all(&worktree).unwrap();
        assert!(!session.exact_auto_resume_candidate());
        std::fs::create_dir_all(&worktree).unwrap();
        session.update_status(AgentStatus::Stopped);
        assert!(!session.exact_auto_resume_candidate());
    }

    #[test]
    fn placeholder_agent_session_id_is_not_exact_auto_resume_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("repo-worktree");
        std::fs::create_dir_all(&worktree).unwrap();
        let mut session = Session::new(&worktree, "feature/recover", AgentId::Codex);
        session.agent_session_id = Some(CODEX_PLACEHOLDER_SESSION_ID.to_string());

        session.record_hook_event("Stop");
        session.record_completed_stop();

        assert!(
            !session.exact_auto_resume_candidate(),
            "Codex hook placeholder ids are not valid `codex resume <id>` targets"
        );
    }

    #[test]
    fn interruption_count_defaults_when_loading_schema_four() {
        let mut session = Session::new("/tmp/wt", "work/recovery", AgentId::Codex);
        session.schema_version = 4;
        session.status = AgentStatus::Stopped;
        session.agent_session_id = Some("exact-conversation".into());
        let mut value = toml::Value::try_from(&session).unwrap();
        value
            .as_table_mut()
            .unwrap()
            .remove("consecutive_interruptions");
        let mut loaded: Session = value.try_into().unwrap();
        assert_eq!(loaded.consecutive_interruptions, 0);
        loaded.migrate_legacy_launch_args();
        assert_eq!(loaded.schema_version, 5);
        assert_eq!(loaded.status, AgentStatus::Stopped);
        assert_eq!(loaded.agent_session_id, session.agent_session_id);
        assert_eq!(
            loaded.restore_window_on_startup,
            session.restore_window_on_startup
        );
        loaded.record_interruption();
        loaded.migrate_legacy_launch_args();
        assert_eq!(loaded.consecutive_interruptions, 1);
    }

    #[test]
    fn interruption_count_saturates_and_survives_successor_roundtrip() {
        let mut source = Session::new("/tmp/wt", "work/recovery", AgentId::Codex);
        source.restore_window_on_startup = true;
        source.record_interruption();
        assert_eq!(source.consecutive_interruptions, 1);
        assert_eq!(source.status, AgentStatus::Interrupted);
        assert!(source.restore_window_on_startup);
        let mut successor = Session::new("/tmp/wt", "work/recovery", AgentId::Codex);
        successor.inherit_interruption_count(&source);
        let mut successor: Session = toml::from_str(&toml::to_string(&successor).unwrap()).unwrap();
        assert_eq!(successor.consecutive_interruptions, 1);
        successor.restore_window_on_startup = true;
        successor.record_interruption();
        successor.record_interruption();
        assert_eq!(successor.consecutive_interruptions, 2);
        assert!(!successor.restore_window_on_startup);
    }

    #[test]
    fn interruption_count_resets_only_on_completed_stop_or_manual_resume() {
        let mut session = Session::new("/tmp/wt", "work/recovery", AgentId::Codex);
        session.record_interruption();
        session.record_hook_event("Stop");
        assert_eq!(session.consecutive_interruptions, 1);
        session.record_completed_stop();
        assert_eq!(session.consecutive_interruptions, 0);
        assert_eq!(session.status, AgentStatus::Idle);
        session.record_interruption();
        session.restore_window_on_startup = true;
        session.record_terminal_stop();
        assert_eq!(session.consecutive_interruptions, 1);
        assert_eq!(session.status, AgentStatus::Stopped);
        assert!(!session.restore_window_on_startup);
        session.record_manual_resume();
        assert_eq!(session.consecutive_interruptions, 0);
        assert_eq!(session.status, AgentStatus::Running);
        assert!(session.restore_window_on_startup);
    }

    #[test]
    fn migrate_legacy_launch_args_preserves_terminal_and_unknown_status() {
        let dir = tempfile::tempdir().unwrap();
        for status in [AgentStatus::Stopped, AgentStatus::Unknown] {
            let mut session = Session::new(dir.path(), "work/recovery", AgentId::Codex);
            session.schema_version = 2;
            session.status = status;
            session.migrate_legacy_launch_args();
            assert_eq!(session.status, status);
        }
    }

    #[test]
    fn reset_runtime_state_dir_for_pid_clears_only_target_pid_namespace() {
        let dir = tempfile::tempdir().unwrap();
        let current_pid = 4242_u32;
        let other_pid = 4343_u32;
        let current_dir = dir.path().join("runtime").join(current_pid.to_string());
        let other_dir = dir.path().join("runtime").join(other_pid.to_string());

        std::fs::create_dir_all(&current_dir).unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();
        std::fs::write(current_dir.join("session-a.json"), "{}").unwrap();
        std::fs::write(other_dir.join("session-b.json"), "{}").unwrap();

        reset_runtime_state_dir_for_pid(dir.path(), current_pid).unwrap();

        assert!(current_dir.is_dir());
        assert_eq!(std::fs::read_dir(&current_dir).unwrap().count(), 0);
        assert!(other_dir.join("session-b.json").exists());
    }
}
