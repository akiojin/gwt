//! PM agent singleton registration and settings (SPEC-3431).
//!
//! `<gwt_project_dir>/project-state/pm.json` is the source of truth for
//! FR-001 (per-project PM singleton), FR-002 (auto-start opt-out), and the
//! FR-003 restart-backoff bookkeeping. The writer mirrors the Issue Monitor
//! prefs transaction: a stable sibling `.lock` inode serializes cross-process
//! read-modify-write (GUI and gwtd both write this file), and the
//! unique-scratch durable atomic write keeps concurrent writers from tearing
//! the JSON.
//!
//! Liveness is deliberately an injected predicate: whether a registered PM
//! session is still alive is decided by the caller (GUI pane registry or
//! gwt-agent session store), not by this module, so the singleton invariant
//! stays testable without a running pane.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Durable record of the one resident PM session for a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmRegistration {
    pub session_id: String,
    pub agent_id: String,
    pub worktree_path: String,
    #[serde(default)]
    pub created_at: Option<String>,
    /// FR-003 crash-loop damper: consecutive crash count observed by the
    /// auto-restart path. Reset on a healthy start.
    #[serde(default)]
    pub consecutive_crashes: u32,
    /// RFC3339 floor before which the auto-restart path must not respawn.
    #[serde(default)]
    pub next_not_before: Option<String>,
}

fn default_auto_start() -> bool {
    true
}

/// SPEC-3431 FR-026: the agent the PM runs as, chosen per project.
///
/// Deliberately narrower than the Issue Monitor's launch profile. The PM is a
/// conversational role on the host: it never needs a Docker runtime, a resume
/// mode, or `--dangerously-skip-permissions`, and offering those knobs would
/// only let a user misconfigure the one agent that must always come up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PmLaunchProfile {
    /// Agent command name, e.g. `claude` or `codex`.
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// The agent a project falls back to when nothing is configured.
///
/// A fresh project has no profile, and the PM must still start — this is the
/// bootstrap trap the Issue Monitor hits when it refuses to launch without
/// one. The PM never inherits a profile from unrelated launches for the same
/// reason: a stale Docker target or exotic model from some other work would
/// silently become the PM's.
pub const PM_DEFAULT_AGENT: &str = "claude";

/// Agents that can resolve the `$gwt-pm` bootstrap prompt.
///
/// Managed assets only reach agents with a skills mirror, and `pm_guidance`
/// writes the `.claude` and `.codex` mirrors. Launching the PM as any other
/// agent would hand it a prompt that resolves to nothing — the exact failure
/// the T-052 materialization fix removed, reintroduced through configuration.
pub const PM_SUPPORTED_AGENTS: &[&str] = &["claude", "codex"];

pub fn pm_agent_is_supported(agent_id: &str) -> bool {
    PM_SUPPORTED_AGENTS.contains(&agent_id)
}

/// Project-scoped PM settings that survive deregistration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmSettings {
    /// FR-002: opt-out flag. Missing field must read as `true` so prefs
    /// written before this field existed keep auto-starting.
    #[serde(default = "default_auto_start")]
    pub auto_start: bool,
    /// FR-026: absent until the user chooses; see [`PmSettings::launch_profile_or_default`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_profile: Option<PmLaunchProfile>,
    /// FR-035 (user ruling 2026-08-08): resident-loop cycle interval in
    /// seconds. Both the Stop-gate floor and the subscribe timeout the PM is
    /// told to use. Clamped to at least 10s so a typo cannot spin the loop.
    #[serde(default = "default_loop_interval_secs")]
    pub loop_interval_secs: u64,
}

fn default_loop_interval_secs() -> u64 {
    60
}

impl PmSettings {
    /// The effective loop interval, with the runaway floor applied.
    pub fn loop_interval_secs_clamped(&self) -> u64 {
        self.loop_interval_secs.max(10)
    }
}

impl PmSettings {
    /// The profile to launch with: the configured one when it names an agent
    /// that can resolve `$gwt-pm`, the built-in default otherwise. Falling back
    /// rather than refusing keeps FR-002's "opening a project starts the PM"
    /// true even for prefs written by a newer or misconfigured build.
    pub fn launch_profile_or_default(&self) -> PmLaunchProfile {
        match self.launch_profile.as_ref() {
            Some(profile) if pm_agent_is_supported(&profile.agent_id) => profile.clone(),
            Some(profile) => {
                tracing::warn!(
                    agent_id = %profile.agent_id,
                    "configured PM agent cannot resolve the gwt-pm skill; using the default"
                );
                PmLaunchProfile::default_profile()
            }
            None => PmLaunchProfile::default_profile(),
        }
    }
}

impl PmLaunchProfile {
    pub fn default_profile() -> Self {
        Self {
            agent_id: PM_DEFAULT_AGENT.to_string(),
            ..Self::default()
        }
    }
}

impl Default for PmSettings {
    fn default() -> Self {
        Self {
            auto_start: true,
            launch_profile: None,
            loop_interval_secs: default_loop_interval_secs(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PmPrefs {
    #[serde(default)]
    pub registration: Option<PmRegistration>,
    #[serde(default)]
    pub settings: PmSettings,
}

/// Outcome of a singleton registration attempt (FR-001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PmRegisterOutcome {
    /// No prior registration; the candidate is now registered.
    Registered,
    /// The exact candidate was already registered. No durable write occurred.
    AlreadyRegistered,
    /// A stale (dead) registration was replaced by the candidate.
    ReplacedStale { previous: PmRegistration },
    /// A live PM already exists; the candidate was rejected and the stored
    /// bytes are unchanged. Callers route the user to resume `existing`.
    RejectedLive { existing: PmRegistration },
}

pub fn pm_prefs_path_for_repo_path(repo_path: &Path) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(repo_path).join("project-state/pm.json")
}

/// Append-only audit log for protected PM-to-pane delivery (FR-111).
pub fn pm_delivery_receipts_path_for_repo_path(repo_path: &Path) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(repo_path)
        .join("project-state/pm-delivery-receipts.jsonl")
}

pub const PM_DELIVERY_RECEIPT_SCHEMA_VERSION: u32 = 1;

/// Durable lifecycle state for one protected pane delivery.
///
/// `Prepared` is a write-ahead fence: the caller may mutate the PTY only
/// after that row has been synced. Every post-attempt outcome is terminal and
/// correlated by the same operation id and audit context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PmDeliveryReceiptState {
    Prepared,
    Verified,
    RetryableFailed,
    Refused,
}

/// Secret-free authority and target identity carried by every receipt row.
///
/// The exact registration is represented by a stable SHA-256 fingerprint in
/// addition to its operator-readable session fields. No prompt/body field is
/// accepted by this type, so untrusted delivered text cannot enter the audit
/// store accidentally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmDeliveryAuditContext {
    pub operation_id: String,
    pub principal_session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration_agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration_created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration_fingerprint: Option<String>,
    pub target_window_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_runtime: Option<String>,
}

impl PmDeliveryAuditContext {
    pub fn from_registration(
        operation_id: impl Into<String>,
        registration: &PmRegistration,
        target_window_id: impl Into<String>,
        target_session_id: impl Into<String>,
        target_agent_id: impl Into<String>,
        target_runtime: impl Into<String>,
    ) -> Self {
        Self::from_principal_and_registration(
            operation_id,
            registration.session_id.clone(),
            registration,
            target_window_id,
            target_session_id,
            target_agent_id,
            target_runtime,
        )
    }

    /// Full audit context when the authenticated principal must be compared
    /// with (and may differ from) the durable PM registration.
    pub fn from_principal_and_registration(
        operation_id: impl Into<String>,
        principal_session_id: impl Into<String>,
        registration: &PmRegistration,
        target_window_id: impl Into<String>,
        target_session_id: impl Into<String>,
        target_agent_id: impl Into<String>,
        target_runtime: impl Into<String>,
    ) -> Self {
        Self {
            operation_id: operation_id.into(),
            principal_session_id: principal_session_id.into(),
            registration_session_id: Some(registration.session_id.clone()),
            registration_agent_id: Some(registration.agent_id.clone()),
            registration_created_at: registration.created_at.clone(),
            registration_fingerprint: Some(pm_registration_fingerprint(registration)),
            target_window_id: target_window_id.into(),
            target_session_id: Some(target_session_id.into()),
            target_agent_id: Some(target_agent_id.into()),
            target_runtime: Some(target_runtime.into()),
        }
    }

    /// Minimal truthful context for a preflight refusal where no durable PM
    /// registration or resolved target Session/runtime exists.
    pub fn for_refusal(
        operation_id: impl Into<String>,
        principal_session_id: impl Into<String>,
        target_window_id: impl Into<String>,
    ) -> Self {
        Self {
            operation_id: operation_id.into(),
            principal_session_id: principal_session_id.into(),
            registration_session_id: None,
            registration_agent_id: None,
            registration_created_at: None,
            registration_fingerprint: None,
            target_window_id: target_window_id.into(),
            target_session_id: None,
            target_agent_id: None,
            target_runtime: None,
        }
    }

    fn validate(&self) -> io::Result<()> {
        for (name, value) in [
            ("operation_id", self.operation_id.as_str()),
            ("principal_session_id", self.principal_session_id.as_str()),
            ("target_window_id", self.target_window_id.as_str()),
        ] {
            if value.is_empty() || value.contains(['\r', '\n']) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("PM delivery receipt {name} must be a non-empty single line"),
                ));
            }
        }
        for (name, value) in [
            (
                "registration_session_id",
                self.registration_session_id.as_deref(),
            ),
            (
                "registration_agent_id",
                self.registration_agent_id.as_deref(),
            ),
            (
                "registration_created_at",
                self.registration_created_at.as_deref(),
            ),
            (
                "registration_fingerprint",
                self.registration_fingerprint.as_deref(),
            ),
            ("target_session_id", self.target_session_id.as_deref()),
            ("target_agent_id", self.target_agent_id.as_deref()),
            ("target_runtime", self.target_runtime.as_deref()),
        ] {
            if value.is_some_and(|value| value.is_empty() || value.contains(['\r', '\n'])) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("PM delivery receipt {name} must be a non-empty single line"),
                ));
            }
        }
        Ok(())
    }

    fn validate_resolved_delivery(&self) -> io::Result<()> {
        let fully_resolved = self.registration_session_id.is_some()
            && self.registration_agent_id.is_some()
            && self.registration_fingerprint.is_some()
            && self.target_session_id.is_some()
            && self.target_agent_id.is_some()
            && self.target_runtime.is_some()
            && self.registration_session_id.as_deref() == Some(self.principal_session_id.as_str());
        if !fully_resolved {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Prepared or attempted PM delivery requires exact registration and target metadata",
            ));
        }
        Ok(())
    }
}

/// One append-only PM delivery audit row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PmDeliveryReceipt {
    pub schema_version: u32,
    #[serde(flatten)]
    pub context: PmDeliveryAuditContext,
    pub state: PmDeliveryReceiptState,
    pub recorded_at: String,
    pub submit_attempts: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

impl PmDeliveryReceipt {
    pub fn prepared(context: PmDeliveryAuditContext, recorded_at: impl Into<String>) -> Self {
        Self {
            schema_version: PM_DELIVERY_RECEIPT_SCHEMA_VERSION,
            context,
            state: PmDeliveryReceiptState::Prepared,
            recorded_at: recorded_at.into(),
            submit_attempts: 0,
            error_code: None,
        }
    }

    pub fn terminal(
        context: PmDeliveryAuditContext,
        state: PmDeliveryReceiptState,
        recorded_at: impl Into<String>,
        submit_attempts: u32,
        error_code: Option<&str>,
    ) -> io::Result<Self> {
        let receipt = Self {
            schema_version: PM_DELIVERY_RECEIPT_SCHEMA_VERSION,
            context,
            state,
            recorded_at: recorded_at.into(),
            submit_attempts,
            error_code: error_code.map(ToOwned::to_owned),
        };
        receipt.validate_terminal()?;
        Ok(receipt)
    }

    fn validate_common(&self) -> io::Result<()> {
        if self.schema_version != PM_DELIVERY_RECEIPT_SCHEMA_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported PM delivery receipt schema version",
            ));
        }
        self.context.validate()?;
        if self.recorded_at.is_empty()
            || chrono::DateTime::parse_from_rfc3339(&self.recorded_at).is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "PM delivery receipt recorded_at must be RFC3339",
            ));
        }
        if let Some(error_code) = self.error_code.as_deref() {
            let is_code = !error_code.is_empty()
                && error_code.len() <= 128
                && error_code.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':')
                });
            if !is_code {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "PM delivery receipt error_code must be a bounded machine code",
                ));
            }
        }
        Ok(())
    }

    fn validate_prepared(&self) -> io::Result<()> {
        self.validate_common()?;
        self.context.validate_resolved_delivery()?;
        if self.state != PmDeliveryReceiptState::Prepared
            || self.submit_attempts != 0
            || self.error_code.is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Prepared PM delivery receipt cannot contain attempt outcome fields",
            ));
        }
        Ok(())
    }

    fn validate_terminal(&self) -> io::Result<()> {
        self.validate_common()?;
        let valid = match self.state {
            PmDeliveryReceiptState::Prepared => false,
            PmDeliveryReceiptState::Verified => {
                self.context.validate_resolved_delivery()?;
                self.submit_attempts > 0 && self.error_code.is_none()
            }
            PmDeliveryReceiptState::RetryableFailed => {
                self.context.validate_resolved_delivery()?;
                self.submit_attempts > 0 && self.error_code.is_some()
            }
            PmDeliveryReceiptState::Refused => {
                self.submit_attempts == 0 && self.error_code.is_some()
            }
        };
        if !valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid terminal PM delivery receipt outcome fields",
            ));
        }
        Ok(())
    }

    fn validate_record(&self) -> io::Result<()> {
        match self.state {
            PmDeliveryReceiptState::Prepared => self.validate_prepared(),
            PmDeliveryReceiptState::Verified
            | PmDeliveryReceiptState::RetryableFailed
            | PmDeliveryReceiptState::Refused => self.validate_terminal(),
        }
    }
}

fn pm_registration_fingerprint(registration: &PmRegistration) -> String {
    fn hash_field(hasher: &mut Sha256, value: &[u8]) {
        hasher.update((value.len() as u64).to_be_bytes());
        hasher.update(value);
    }

    let mut hasher = Sha256::new();
    hasher.update(b"gwt-pm-registration-v1");
    hash_field(&mut hasher, registration.session_id.as_bytes());
    hash_field(&mut hasher, registration.agent_id.as_bytes());
    hash_field(&mut hasher, registration.worktree_path.as_bytes());
    hash_field(
        &mut hasher,
        registration
            .created_at
            .as_deref()
            .unwrap_or_default()
            .as_bytes(),
    );
    hasher.update(registration.consecutive_crashes.to_be_bytes());
    hash_field(
        &mut hasher,
        registration
            .next_not_before
            .as_deref()
            .unwrap_or_default()
            .as_bytes(),
    );
    format!("{:x}", hasher.finalize())
}

/// Canonical worktree for the project's resident PM session.
pub fn pm_worktree_path_for_repo_path(repo_path: &Path) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(repo_path).join("pm/worktree")
}

/// SPEC-3431 FR-012: durable state for the resident-loop driver. Lives beside
/// `pm.json` so it survives context compaction, crash resume, and session
/// succession — the PM's own notes do not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PmLoopState {
    /// Loop continuations since the last user prompt; the cap parks the PM.
    #[serde(default)]
    pub consecutive_continuations: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_continued_at: Option<String>,
    /// The last real user prompt. The T-093 wake path treats a recently
    /// prompted PM as busy with a human conversation and defers injection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_prompt_at: Option<String>,
    /// Whether the most recent forced continuation in the current Stop chain
    /// was the resident loop's own block. Guards the loop against riding a
    /// `stop_hook_active` chain that a different Stop gate started.
    #[serde(default)]
    pub pending_own_block: bool,
    /// The last prompt injection by a wake path (delta or periodic). Both
    /// wake flavours stamp it so they cannot double-fire within one quiet
    /// window, without touching the Stop-gate floor clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_wake_at: Option<String>,
}

/// `pm-loop.json` path derived from the PM worktree itself. The hook's cwd is
/// the worktree, whose grandparent is the gwt project dir — no ambient value
/// is consulted, mirroring `is_pm_worktree`'s design.
pub fn pm_loop_state_path_for_pm_worktree(worktree: &Path) -> Option<PathBuf> {
    if !is_pm_worktree(worktree) {
        return None;
    }
    Some(
        worktree
            .parent()?
            .parent()?
            .join("project-state/pm-loop.json"),
    )
}

/// The same `pm-loop.json`, resolved from the project's repo path — the GUI
/// side (T-093 wake path) knows the project, not the hook's cwd.
pub fn pm_loop_state_path_for_repo_path(repo_path: &Path) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(repo_path).join("project-state/pm-loop.json")
}

pub fn load_pm_loop_state(path: &Path) -> io::Result<PmLoopState> {
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(PmLoopState::default()),
        Err(error) => Err(error),
    }
}

pub fn save_pm_loop_state(path: &Path, state: &PmLoopState) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let scratch = unique_pm_scratch_path(path);
    fs::write(&scratch, serde_json::to_string_pretty(state)?)?;
    fs::rename(&scratch, path)
}

/// Whether `path` is some project's canonical PM worktree.
///
/// Gates PM-only managed assets, so it anchors on the full shape
/// `<gwt projects dir>/<repo hash>/pm/worktree` rather than the trailing two
/// segments alone — a production branch literally named `pm/worktree` would
/// otherwise be handed the PM operating contract.
pub fn is_pm_worktree(path: &Path) -> bool {
    let Some(pm_dir) = path.parent() else {
        return false;
    };
    if path.file_name() != Some(std::ffi::OsStr::new("worktree"))
        || pm_dir.file_name() != Some(std::ffi::OsStr::new("pm"))
    {
        return false;
    }
    pm_dir
        .parent()
        .and_then(Path::parent)
        .is_some_and(|projects_dir| projects_dir == gwt_core::paths::gwt_projects_dir())
}

/// Per-writer-unique scratch path in the same directory as `path` so the
/// final `rename` stays on one filesystem and is atomic. A fixed scratch name
/// would let concurrent GUI/gwtd writers truncate the same file and tear the
/// JSON (see the Issue Monitor prefs writer).
fn unique_pm_scratch_path(path: &Path) -> PathBuf {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("pm.json");
    parent.join(format!(
        ".{}.tmp-{}-{}",
        file_name,
        std::process::id(),
        uuid::Uuid::new_v4()
    ))
}

#[cfg(unix)]
fn sync_parent_directory(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::File::open(parent)?.sync_all()
}

#[cfg(not(unix))]
fn sync_parent_directory(_path: &Path) -> io::Result<()> {
    // Windows cannot open a directory as a std::fs::File; the scratch file is
    // still sync_all'd before the atomic rename, matching the repository's
    // other durable writers.
    Ok(())
}

fn durable_atomic_write(path: &Path, content: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let scratch_path = unique_pm_scratch_path(path);
    let result = (|| {
        let mut scratch = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&scratch_path)?;
        scratch.write_all(content)?;
        scratch.sync_all()?;
        // Deadline-aware transactions must not become visible after their
        // acceptance boundary; recheck immediately before the canonical
        // rename (same convention as the Issue Monitor prefs writer).
        gwt_core::operation_deadline::ensure_remaining("PM prefs durable rename")?;
        fs::rename(&scratch_path, path)?;
        sync_parent_directory(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&scratch_path);
    }
    result
}

fn with_pm_prefs_lock<T>(path: &Path, operation: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    // Lock a stable sibling inode: locking `path` itself would stop
    // protecting future writers as soon as the atomic rename replaces that
    // inode.
    let lock = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    gwt_core::operation_deadline::lock_exclusive(&lock)?;
    let result = operation();
    let unlock_result = FileExt::unlock(&lock);
    match (result, unlock_result) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
    }
}

/// Hold the stable PM-registration lock only when `expected` is still the
/// exact durable singleton generation, then run one bounded mutation against
/// that authority. A zero wait is intentionally supported for tao-thread
/// command-plane gates: contention fails closed instead of freezing the UI.
pub fn with_exact_pm_registration_lease_wait<T>(
    path: &Path,
    expected: &PmRegistration,
    wait: Duration,
    operation: impl FnOnce(&PmRegistration) -> io::Result<T>,
) -> io::Result<Option<T>> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    try_lock_exclusive_wait(&lock, wait)?;

    let result = (|| {
        let registration = load_pm_prefs_unlocked(path)?.registration;
        let Some(registration) = registration.filter(|current| current == expected) else {
            return Ok(None);
        };
        operation(&registration).map(Some)
    })();
    let unlock_result = FileExt::unlock(&lock);
    match (result, unlock_result) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
    }
}

/// Persist and sync a `Prepared` write-ahead row before invoking `mutation`.
///
/// A receipt write or lock failure is returned unchanged and the mutation is
/// not invoked. The lock wait may be zero for tao-thread callers or a short,
/// bounded duration for background workers.
pub fn with_pm_delivery_prepared_receipt_wait<T>(
    path: &Path,
    prepared: &PmDeliveryReceipt,
    wait: Duration,
    mutation: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    prepared.validate_prepared()?;
    append_pm_delivery_receipt_wait(path, prepared, wait)?;
    mutation()
}

/// Append and sync one terminal delivery outcome. Failures remain observable
/// to the caller; they are never downgraded to log-only success.
pub fn append_pm_delivery_terminal_receipt_wait(
    path: &Path,
    terminal: &PmDeliveryReceipt,
    wait: Duration,
) -> io::Result<()> {
    terminal.validate_terminal()?;
    append_pm_delivery_receipt_wait(path, terminal, wait)
}

/// Load the append-only receipt log for diagnostics and verification.
pub fn load_pm_delivery_receipts(path: &Path) -> io::Result<Vec<PmDeliveryReceipt>> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    raw.lines()
        .enumerate()
        .map(|(index, line)| {
            if line.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("empty PM delivery receipt row at line {}", index + 1),
                ));
            }
            let receipt: PmDeliveryReceipt = serde_json::from_str(line).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "invalid PM delivery receipt row at line {}: {error}",
                        index + 1
                    ),
                )
            })?;
            receipt.validate_record().map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "invalid PM delivery receipt contract at line {}: {error}",
                        index + 1
                    ),
                )
            })?;
            Ok(receipt)
        })
        .collect()
}

fn append_pm_delivery_receipt_wait(
    path: &Path,
    receipt: &PmDeliveryReceipt,
    wait: Duration,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    try_lock_exclusive_wait(&lock, wait)?;
    let result = append_pm_delivery_receipt_unlocked(path, receipt);
    let unlock_result = FileExt::unlock(&lock);
    match (result, unlock_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), _) => Err(error),
        (Ok(()), Err(error)) => Err(error),
    }
}

fn append_pm_delivery_receipt_unlocked(path: &Path, receipt: &PmDeliveryReceipt) -> io::Result<()> {
    let created = !path.exists();
    if !created {
        let existing = fs::read(path)?;
        if !existing.is_empty() && existing.last() != Some(&b'\n') {
            // A failed/crashed append can leave only its final row partial.
            // Under the stable writer lock, discard that uncommitted suffix
            // before appending the next complete row. Earlier synced rows are
            // never rewritten or reinterpreted.
            let committed_len = existing
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |index| index + 1);
            let file = fs::OpenOptions::new().write(true).open(path)?;
            file.set_len(u64::try_from(committed_len).map_err(io::Error::other)?)?;
            file.sync_all()?;
        }
    }
    let mut row = serde_json::to_vec(receipt)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    row.push(b'\n');
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(&row)?;
    file.sync_all()?;
    if created {
        sync_parent_directory(path)?;
    }
    Ok(())
}

fn try_lock_exclusive_wait(file: &fs::File, wait: Duration) -> io::Result<()> {
    let started = Instant::now();
    loop {
        match file.try_lock_exclusive() {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let elapsed = started.elapsed();
                if elapsed >= wait {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(2).min(wait - elapsed));
            }
            Err(error) => return Err(error),
        }
    }
}

fn load_pm_prefs_unlocked(path: &Path) -> io::Result<PmPrefs> {
    if !path.exists() {
        return Ok(PmPrefs::default());
    }
    let content = fs::read_to_string(path)?;
    serde_json::from_str(&content).map_err(|error| {
        let kind = match error.classify() {
            serde_json::error::Category::Syntax | serde_json::error::Category::Eof => {
                io::ErrorKind::InvalidData
            }
            serde_json::error::Category::Data => io::ErrorKind::InvalidInput,
            serde_json::error::Category::Io => io::ErrorKind::Other,
        };
        io::Error::new(kind, error)
    })
}

fn save_pm_prefs_unlocked(path: &Path, prefs: &PmPrefs) -> io::Result<()> {
    let content = serde_json::to_string_pretty(prefs).map_err(io::Error::other)?;
    durable_atomic_write(path, content.as_bytes())
}

pub fn load_pm_prefs(path: &Path) -> io::Result<PmPrefs> {
    load_pm_prefs_unlocked(path)
}

/// Read the durable registration while holding the same stable sibling lock
/// used by singleton writers. Callers use this for authoritative response-loss
/// reconciliation without racing an in-flight registration update.
pub fn load_pm_registration_locked(path: &Path) -> io::Result<Option<PmRegistration>> {
    with_pm_prefs_lock(path, || Ok(load_pm_prefs_unlocked(path)?.registration))
}

pub fn save_pm_prefs(path: &Path, prefs: &PmPrefs) -> io::Result<()> {
    with_pm_prefs_lock(path, || save_pm_prefs_unlocked(path, prefs))
}

/// One cross-process read-modify-write transaction under the stable sibling
/// lock, committing through the durable atomic writer.
pub fn mutate_pm_prefs<T>(
    path: &Path,
    mutation: impl FnOnce(&mut PmPrefs) -> T,
) -> io::Result<(PmPrefs, T)> {
    with_pm_prefs_lock(path, || {
        let mut prefs = load_pm_prefs_unlocked(path)?;
        let result = mutation(&mut prefs);
        save_pm_prefs_unlocked(path, &prefs)?;
        Ok((prefs, result))
    })
}

/// FR-001 singleton gate: register `candidate` unless a live PM already
/// exists. `is_live` judges the stored registration; a dead one is replaced
/// (stale regeneration), a live one rejects the candidate without touching
/// the stored bytes.
pub fn try_register_pm(
    path: &Path,
    candidate: PmRegistration,
    is_live: impl Fn(&PmRegistration) -> bool,
) -> io::Result<(PmPrefs, PmRegisterOutcome)> {
    with_pm_prefs_lock(path, || {
        let mut prefs = load_pm_prefs_unlocked(path)?;
        if prefs.registration.as_ref() == Some(&candidate) {
            return Ok((prefs, PmRegisterOutcome::AlreadyRegistered));
        }
        let outcome = match prefs.registration.take() {
            Some(existing) if is_live(&existing) => {
                // Rejected attempts must leave the canonical bytes untouched:
                // restore and return without saving.
                prefs.registration = Some(existing.clone());
                return Ok((prefs, PmRegisterOutcome::RejectedLive { existing }));
            }
            Some(stale) => PmRegisterOutcome::ReplacedStale { previous: stale },
            None => PmRegisterOutcome::Registered,
        };
        prefs.registration = Some(candidate);
        save_pm_prefs_unlocked(path, &prefs)?;
        Ok((prefs, outcome))
    })
}

/// Replace one exact registration snapshot with `candidate` under the PM
/// lock. The exact candidate is an idempotent success for response-loss
/// retries; missing or changed authority is a conflict and leaves bytes
/// untouched.
pub fn compare_and_swap_pm_registration(
    path: &Path,
    expected: &PmRegistration,
    candidate: PmRegistration,
) -> io::Result<(PmPrefs, bool)> {
    with_pm_prefs_lock(path, || {
        let mut prefs = load_pm_prefs_unlocked(path)?;
        if prefs.registration.as_ref() == Some(&candidate) {
            return Ok((prefs, true));
        }
        if prefs.registration.as_ref() != Some(expected) {
            return Ok((prefs, false));
        }
        prefs.registration = Some(candidate);
        save_pm_prefs_unlocked(path, &prefs)?;
        Ok((prefs, true))
    })
}

/// FR-013 intentional stop: clear the registration when it belongs to
/// `session_id`. Returns whether a matching registration was removed.
/// Settings (auto_start) survive deregistration.
pub fn deregister_pm(path: &Path, session_id: &str) -> io::Result<(PmPrefs, bool)> {
    with_pm_prefs_lock(path, || {
        let mut prefs = load_pm_prefs_unlocked(path)?;
        let matches = prefs
            .registration
            .as_ref()
            .is_some_and(|registration| registration.session_id == session_id);
        if !matches {
            return Ok((prefs, false));
        }
        prefs.registration = None;
        save_pm_prefs_unlocked(path, &prefs)?;
        Ok((prefs, true))
    })
}

/// SPEC-3431 FR-009: is `session_id` the project's registered PM?
///
/// This is the whole privileged-subject rule. It is deliberately an exact
/// match against the durable registration — no trimming, no normalization —
/// so a near-miss id can never inherit PM authority. Liveness needs no
/// separate probe here: the caller *is* the session, so if the registration
/// names it, that PM is running. A missing or unreadable registration is not
/// privileged (fail-closed).
pub fn session_is_registered_pm(prefs_path: &Path, session_id: &str) -> bool {
    if session_id.is_empty() {
        return false;
    }
    load_pm_prefs(prefs_path).is_ok_and(|prefs| {
        prefs
            .registration
            .is_some_and(|registration| registration.session_id == session_id)
    })
}

/// FR-003 crash-loop damper: uptime beyond this resets the consecutive-crash
/// count (the PM ran healthily, so the next crash starts a fresh series).
pub const PM_HEALTHY_UPTIME_SECS: i64 = 600;

/// FR-003 backoff ladder indexed by `consecutive_crashes - 1` (last entry
/// repeats). `0` means respawn immediately.
pub const PM_CRASH_BACKOFF_SECS: &[i64] = &[0, 30, 120, 300];

/// FR-003: record one crash on the registration and derive the respawn
/// verdict. Returns `true` when an immediate respawn is allowed; `false`
/// leaves `next_not_before` as the floor before which the auto-restart path
/// (and the ensure gate) must not respawn. `now` is RFC3339 so callers and
/// tests inject time explicitly.
pub fn apply_pm_crash_backoff(registration: &mut PmRegistration, now: &str) -> bool {
    let healthy_series_reset = registration
        .created_at
        .as_deref()
        .and_then(|created| rfc3339_delta_secs(created, now))
        .is_some_and(|uptime| uptime >= PM_HEALTHY_UPTIME_SECS);
    let count = if healthy_series_reset {
        1
    } else {
        registration.consecutive_crashes.saturating_add(1)
    };
    registration.consecutive_crashes = count;
    let ladder_index = usize::min(
        count.saturating_sub(1) as usize,
        PM_CRASH_BACKOFF_SECS.len() - 1,
    );
    let backoff = PM_CRASH_BACKOFF_SECS[ladder_index];
    if backoff <= 0 {
        registration.next_not_before = None;
        return true;
    }
    registration.next_not_before = rfc3339_plus_secs(now, backoff);
    false
}

/// FR-003: whether the backoff floor allows a respawn at `now`. A missing or
/// unparsable floor allows the respawn (fail-open: the damper protects
/// against loops, not against recovery).
pub fn pm_respawn_allowed(registration: &PmRegistration, now: &str) -> bool {
    match registration.next_not_before.as_deref() {
        None => true,
        Some(floor) => rfc3339_delta_secs(floor, now).is_none_or(|delta| delta >= 0),
    }
}

fn rfc3339_delta_secs(earlier: &str, later: &str) -> Option<i64> {
    let earlier = chrono::DateTime::parse_from_rfc3339(earlier).ok()?;
    let later = chrono::DateTime::parse_from_rfc3339(later).ok()?;
    Some((later - earlier).num_seconds())
}

fn rfc3339_plus_secs(now: &str, secs: i64) -> Option<String> {
    let parsed = chrono::DateTime::parse_from_rfc3339(now).ok()?;
    Some(
        (parsed + chrono::Duration::seconds(secs))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    )
}

/// Diagnostic snapshot for the `pm.status` JSON operation (FR-001 diagnostic
/// visibility). `session_record_present` / `stale_hint` are populated only
/// when a registration exists; a missing durable session record is a stale
/// hint, not an authoritative liveness verdict — authoritative liveness stays
/// with the GUI spawn gate, which can see live panes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PmStatusReport {
    pub schema_version: u32,
    pub registered: bool,
    pub auto_start: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration: Option<PmRegistration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_record_present: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_hint: Option<bool>,
    /// FR-014: the PM never occupies an Issue Monitor implementation slot.
    /// Always 0; kept explicit so operators can see the accounting rule.
    /// The global resource cap engine itself remains SPEC #3200's
    /// unimplemented FR — this report only exposes the PM bucket.
    pub implementation_slots_consumed: u32,
    /// FR-014 visibility: resident PM bucket (1 while a PM is registered).
    pub pm_bucket: u32,
    /// FR-009 diagnostic visibility: whether the session asking for this
    /// report is the registered PM, i.e. whether the asymmetric Issue Monitor
    /// boundary is lifted for it. `None` when the caller has no ambient
    /// session identity to judge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caller_is_registered_pm: Option<bool>,
}

/// Build the `pm.status` report from loaded prefs. The durable-session probe
/// is injected so the report logic stays testable without a real session
/// store.
pub fn pm_status_report(
    prefs: &PmPrefs,
    session_record_present: impl Fn(&str) -> bool,
) -> PmStatusReport {
    pm_status_report_for_caller(prefs, session_record_present, None)
}

/// [`pm_status_report`] plus the FR-009 privilege verdict for `caller_session`.
pub fn pm_status_report_for_caller(
    prefs: &PmPrefs,
    session_record_present: impl Fn(&str) -> bool,
    caller_session: Option<&str>,
) -> PmStatusReport {
    let registration = prefs.registration.clone();
    let record_present = registration
        .as_ref()
        .map(|registration| session_record_present(&registration.session_id));
    PmStatusReport {
        schema_version: 1,
        registered: registration.is_some(),
        auto_start: prefs.settings.auto_start,
        pm_bucket: u32::from(registration.is_some()),
        implementation_slots_consumed: 0,
        caller_is_registered_pm: caller_session.map(|caller| {
            registration
                .as_ref()
                .is_some_and(|current| current.session_id == caller)
        }),
        registration,
        session_record_present: record_present,
        stale_hint: record_present.map(|present| !present),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_prefs_path() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("project-state").join("pm.json");
        (dir, path)
    }

    fn registration(session: &str) -> PmRegistration {
        PmRegistration {
            session_id: session.to_string(),
            agent_id: "claude-code".to_string(),
            worktree_path: "/tmp/pm-worktree".to_string(),
            created_at: Some("2026-08-03T00:00:00Z".to_string()),
            consecutive_crashes: 0,
            next_not_before: None,
        }
    }

    fn delivery_context(
        operation_id: &str,
        registration: &PmRegistration,
    ) -> PmDeliveryAuditContext {
        PmDeliveryAuditContext::from_registration(
            operation_id,
            registration,
            "window-target",
            "session-target",
            "codex",
            "codex",
        )
    }

    #[test]
    fn delivery_receipt_prepared_is_durable_before_mutation_and_omits_body() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir
            .path()
            .join("project-state")
            .join("pm-delivery-receipts.jsonl");
        let pm_registration = registration("pm-session-a");
        let context = delivery_context("operation-a", &pm_registration);
        let prepared = PmDeliveryReceipt::prepared(context.clone(), "2026-08-11T00:00:00Z");
        let untrusted_body = "secret prompt body\nthat must never enter audit";
        let mut mutation_ran = false;

        with_pm_delivery_prepared_receipt_wait(&path, &prepared, Duration::ZERO, || {
            let raw = fs::read_to_string(&path)
                .expect("Prepared must be readable before mutation is authorized");
            assert!(raw.ends_with('\n'), "JSONL entry must be complete");
            assert!(raw.contains("\"state\":\"prepared\""));
            assert!(raw.contains("\"operation_id\":\"operation-a\""));
            assert!(
                !raw.contains(untrusted_body),
                "the receipt API must not persist prompt/body content"
            );
            mutation_ran = true;
            Ok(())
        })
        .expect("persist Prepared then mutate");
        assert!(mutation_ran);

        let terminal = PmDeliveryReceipt::terminal(
            context,
            PmDeliveryReceiptState::Verified,
            "2026-08-11T00:00:01Z",
            1,
            None,
        )
        .expect("verified receipt");
        append_pm_delivery_terminal_receipt_wait(&path, &terminal, Duration::ZERO)
            .expect("append terminal receipt");

        let receipts = load_pm_delivery_receipts(&path).expect("read receipt log");
        assert_eq!(receipts, vec![prepared, terminal]);
        assert_ne!(
            receipts[0].context.registration_fingerprint,
            delivery_context("operation-a", &registration("pm-session-b")).registration_fingerprint,
            "registration rotation must produce a distinct audit generation"
        );
    }

    #[test]
    fn delivery_receipt_records_each_terminal_state_with_correlated_metadata() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        let registration = registration("pm-session-a");

        let retry_context = delivery_context("operation-retry", &registration);
        let retry = PmDeliveryReceipt::terminal(
            retry_context.clone(),
            PmDeliveryReceiptState::RetryableFailed,
            "2026-08-11T00:00:02Z",
            2,
            Some("turn_start_not_observed"),
        )
        .expect("retry receipt");
        append_pm_delivery_terminal_receipt_wait(&path, &retry, Duration::ZERO)
            .expect("append retryable failure");

        let refused_context = delivery_context("operation-refused", &registration);
        let refused = PmDeliveryReceipt::terminal(
            refused_context,
            PmDeliveryReceiptState::Refused,
            "2026-08-11T00:00:03Z",
            0,
            Some("pm_registration_rotated"),
        )
        .expect("refused receipt");
        append_pm_delivery_terminal_receipt_wait(&path, &refused, Duration::ZERO)
            .expect("append refusal");

        let receipts = load_pm_delivery_receipts(&path).expect("read receipt log");
        assert_eq!(receipts, vec![retry.clone(), refused.clone()]);
        assert_eq!(retry.context.operation_id, "operation-retry");
        assert_eq!(retry.context.principal_session_id, "pm-session-a");
        assert_eq!(
            retry.context.registration_session_id.as_deref(),
            Some("pm-session-a")
        );
        assert_eq!(retry.context.target_window_id, "window-target");
        assert_eq!(
            retry.context.target_session_id.as_deref(),
            Some("session-target")
        );
        assert_eq!(retry.context.target_agent_id.as_deref(), Some("codex"));
        assert_eq!(retry.context.target_runtime.as_deref(), Some("codex"));
        assert_eq!(retry.submit_attempts, 2);
        assert_eq!(retry.error_code.as_deref(), Some("turn_start_not_observed"));
        assert_eq!(refused.submit_attempts, 0);
        assert_eq!(
            refused.error_code.as_deref(),
            Some("pm_registration_rotated")
        );

        let raw = fs::read_to_string(&path).expect("raw receipt log");
        assert!(raw.contains("\"state\":\"retryable_failed\""));
        assert!(raw.contains("\"state\":\"refused\""));
        assert_eq!(
            raw.lines().count(),
            2,
            "each append is exactly one JSONL row"
        );
    }

    #[test]
    fn delivery_receipt_recovers_an_incomplete_crash_tail_before_next_append() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        fs::write(&path, b"{\"schema_version\":1").expect("seed partial tail");
        let registration = registration("pm-session-a");
        let terminal = PmDeliveryReceipt::terminal(
            delivery_context("operation-after-crash", &registration),
            PmDeliveryReceiptState::Refused,
            "2026-08-11T00:00:04Z",
            0,
            Some("previous_append_incomplete"),
        )
        .expect("terminal receipt");

        append_pm_delivery_terminal_receipt_wait(&path, &terminal, Duration::ZERO)
            .expect("append after partial tail");

        assert_eq!(
            load_pm_delivery_receipts(&path).expect("load repaired receipt log"),
            vec![terminal]
        );
    }

    #[test]
    fn delivery_refusal_truthfully_records_missing_registration_and_target_runtime() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        let context = PmDeliveryAuditContext::for_refusal(
            "operation-no-registration",
            "authenticated-session",
            "requested-window",
        );
        let refused = PmDeliveryReceipt::terminal(
            context,
            PmDeliveryReceiptState::Refused,
            "2026-08-11T00:00:03Z",
            0,
            Some("pm_registration_missing"),
        )
        .expect("truthful refusal receipt");

        append_pm_delivery_terminal_receipt_wait(&path, &refused, Duration::ZERO)
            .expect("append preflight refusal");
        let stored = load_pm_delivery_receipts(&path).expect("load refusal");
        assert_eq!(stored, vec![refused.clone()]);
        assert_eq!(
            refused.context.principal_session_id,
            "authenticated-session"
        );
        assert_eq!(refused.context.registration_session_id, None);
        assert_eq!(refused.context.registration_fingerprint, None);
        assert_eq!(refused.context.target_window_id, "requested-window");
        assert_eq!(refused.context.target_session_id, None);
        assert_eq!(refused.context.target_runtime, None);
    }

    #[test]
    fn delivery_audit_distinguishes_authenticated_principal_from_durable_registration() {
        let registration = registration("registered-pm");
        let context = PmDeliveryAuditContext::from_principal_and_registration(
            "operation-foreign-principal",
            "foreign-session",
            &registration,
            "requested-window",
            "target-session",
            "codex",
            "codex",
        );
        let refused = PmDeliveryReceipt::terminal(
            context.clone(),
            PmDeliveryReceiptState::Refused,
            "2026-08-11T00:00:03Z",
            0,
            Some("principal_not_registered_pm"),
        )
        .expect("foreign principal refusal remains auditable");
        assert_eq!(refused.context.principal_session_id, "foreign-session");
        assert_eq!(
            refused.context.registration_session_id.as_deref(),
            Some("registered-pm")
        );

        let prepared = PmDeliveryReceipt::prepared(context, "2026-08-11T00:00:03Z");
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        let error =
            with_pm_delivery_prepared_receipt_wait(&path, &prepared, Duration::ZERO, || Ok(()))
                .expect_err("a foreign principal must never cross the write-ahead mutation fence");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!path.exists());
    }

    #[test]
    fn delivery_receipt_lock_supports_zero_and_bounded_waits() {
        use std::sync::{Arc, Barrier};

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        let lock_path = path.with_extension("lock");
        let held = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .expect("open receipt lock");
        held.lock_exclusive().expect("hold receipt lock");
        let prepared = PmDeliveryReceipt::prepared(
            delivery_context("operation-contended", &registration("pm-session-a")),
            "2026-08-11T00:00:00Z",
        );

        let contended =
            with_pm_delivery_prepared_receipt_wait(&path, &prepared, Duration::ZERO, || Ok(()))
                .expect_err("zero wait must fail closed under contention");
        assert_eq!(contended.kind(), io::ErrorKind::WouldBlock);
        assert!(!path.exists(), "contention must be zero-mutation");
        FileExt::unlock(&held).expect("release lock");

        let barrier = Arc::new(Barrier::new(2));
        let worker_barrier = Arc::clone(&barrier);
        let worker_lock_path = lock_path.clone();
        let worker = std::thread::spawn(move || {
            let lock = fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(worker_lock_path)
                .expect("worker lock");
            lock.lock_exclusive().expect("worker holds lock");
            worker_barrier.wait();
            std::thread::sleep(Duration::from_millis(20));
            FileExt::unlock(&lock).expect("worker unlock");
        });
        barrier.wait();
        with_pm_delivery_prepared_receipt_wait(
            &path,
            &prepared,
            Duration::from_millis(250),
            || Ok(()),
        )
        .expect("bounded wait must acquire a promptly released lock");
        worker.join().expect("join worker");
    }

    #[test]
    fn delivery_receipt_prepare_failure_is_returned_and_prevents_mutation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pm-delivery-receipts.jsonl");
        fs::create_dir_all(&path).expect("make canonical path unwritable as a file");
        let prepared = PmDeliveryReceipt::prepared(
            delivery_context("operation-fail", &registration("pm-session-a")),
            "2026-08-11T00:00:00Z",
        );
        let mut mutation_ran = false;

        let error =
            with_pm_delivery_prepared_receipt_wait(&path, &prepared, Duration::ZERO, || {
                mutation_ran = true;
                Ok(())
            })
            .expect_err("receipt write failures must remain observable");
        assert_ne!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(!mutation_ran, "mutation requires a synced Prepared receipt");
    }

    #[test]
    fn exact_registration_lease_rejects_rotation_and_zero_wait_contention() {
        let (_dir, path) = temp_prefs_path();
        let original = registration("pm-session-a");
        try_register_pm(&path, original.clone(), |_| false).expect("seed registration");

        let mut invoked = false;
        let stale = registration("pm-session-b");
        let stale_result =
            with_exact_pm_registration_lease_wait(&path, &stale, Duration::ZERO, |_| {
                invoked = true;
                Ok(())
            })
            .expect("read exact generation");
        assert!(stale_result.is_none());
        assert!(!invoked, "a rotated PM generation must be zero-mutation");

        let exact_result =
            with_exact_pm_registration_lease_wait(&path, &original, Duration::ZERO, |_| {
                invoked = true;
                Ok("leased")
            })
            .expect("lease exact generation");
        assert_eq!(exact_result, Some("leased"));
        assert!(invoked);

        let held = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path.with_extension("lock"))
            .expect("open lock");
        held.lock_exclusive().expect("hold PM registration lock");
        let contended =
            with_exact_pm_registration_lease_wait(&path, &original, Duration::ZERO, |_| Ok(()))
                .expect_err("tao-thread lease must fail closed instead of blocking");
        assert_eq!(contended.kind(), io::ErrorKind::WouldBlock);
        FileExt::unlock(&held).expect("unlock");
    }

    #[test]
    fn missing_file_loads_default_with_auto_start_true() {
        let (_dir, path) = temp_prefs_path();
        let prefs = load_pm_prefs(&path).expect("load default");
        assert_eq!(prefs.registration, None);
        assert!(prefs.settings.auto_start, "FR-002: auto_start defaults ON");
    }

    #[test]
    fn empty_json_object_defaults_auto_start_true() {
        // Prefs written before the settings field existed must keep
        // auto-starting; a silent false default would disable FR-002 for
        // every existing project.
        let prefs: PmPrefs = serde_json::from_str("{}").expect("parse empty object");
        assert!(prefs.settings.auto_start);
        let prefs: PmPrefs =
            serde_json::from_str("{\"settings\":{}}").expect("parse empty settings");
        assert!(prefs.settings.auto_start);
    }

    #[test]
    fn save_then_load_roundtrips_and_leaves_no_scratch() {
        let (_dir, path) = temp_prefs_path();
        let prefs = PmPrefs {
            registration: Some(registration("session-a")),
            settings: PmSettings {
                auto_start: false,
                ..PmSettings::default()
            },
        };
        save_pm_prefs(&path, &prefs).expect("save");
        let loaded = load_pm_prefs(&path).expect("load");
        assert_eq!(loaded, prefs);
        let names: Vec<String> = fs::read_dir(path.parent().expect("parent"))
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(
            names
                .iter()
                .all(|name| name == "pm.json" || name == "pm.lock"),
            "unexpected files after atomic save: {names:?}"
        );
    }

    #[test]
    fn mutate_persists_the_mutation() {
        let (_dir, path) = temp_prefs_path();
        let (committed, _) = mutate_pm_prefs(&path, |prefs| {
            prefs.settings.auto_start = false;
        })
        .expect("mutate");
        assert!(!committed.settings.auto_start);
        let loaded = load_pm_prefs(&path).expect("load");
        assert!(!loaded.settings.auto_start);
    }

    #[test]
    fn register_into_empty_prefs_registers() {
        let (_dir, path) = temp_prefs_path();
        let (prefs, outcome) =
            try_register_pm(&path, registration("session-a"), |_| true).expect("register");
        assert_eq!(outcome, PmRegisterOutcome::Registered);
        assert_eq!(
            prefs.registration.as_ref().map(|r| r.session_id.as_str()),
            Some("session-a")
        );
        let loaded = load_pm_prefs(&path).expect("load");
        assert_eq!(
            loaded.registration.map(|r| r.session_id),
            Some("session-a".to_string())
        );
    }

    #[test]
    fn register_rejects_when_existing_is_live() {
        let (_dir, path) = temp_prefs_path();
        try_register_pm(&path, registration("session-a"), |_| true).expect("seed");
        let (prefs, outcome) =
            try_register_pm(&path, registration("session-b"), |_| true).expect("attempt");
        match outcome {
            PmRegisterOutcome::RejectedLive { existing } => {
                assert_eq!(existing.session_id, "session-a");
            }
            other => panic!("expected RejectedLive, got {other:?}"),
        }
        // The stored registration must be untouched by the rejected attempt.
        assert_eq!(
            prefs.registration.map(|r| r.session_id),
            Some("session-a".to_string())
        );
        let loaded = load_pm_prefs(&path).expect("load");
        assert_eq!(
            loaded.registration.map(|r| r.session_id),
            Some("session-a".to_string())
        );
    }

    #[test]
    fn register_replaces_stale_registration() {
        let (_dir, path) = temp_prefs_path();
        try_register_pm(&path, registration("session-a"), |_| true).expect("seed");
        let (prefs, outcome) =
            try_register_pm(&path, registration("session-b"), |_| false).expect("takeover");
        match outcome {
            PmRegisterOutcome::ReplacedStale { previous } => {
                assert_eq!(previous.session_id, "session-a");
            }
            other => panic!("expected ReplacedStale, got {other:?}"),
        }
        assert_eq!(
            prefs.registration.map(|r| r.session_id),
            Some("session-b".to_string())
        );
    }

    #[test]
    fn registering_the_exact_candidate_is_idempotent_without_rewriting_prefs() {
        let (_dir, path) = temp_prefs_path();
        let candidate = registration("session-a");
        try_register_pm(&path, candidate.clone(), |_| false).expect("seed");
        let before = fs::read(&path).expect("read seeded prefs");

        let (prefs, outcome) =
            try_register_pm(&path, candidate.clone(), |_| true).expect("retry registration");

        assert_eq!(outcome, PmRegisterOutcome::AlreadyRegistered);
        assert_eq!(prefs.registration, Some(candidate));
        assert_eq!(fs::read(&path).expect("read retried prefs"), before);
    }

    #[test]
    fn compare_and_swap_requires_the_exact_predecessor_and_retries_idempotently() {
        let (_dir, path) = temp_prefs_path();
        let source = registration("session-source");
        let successor = registration("session-successor");
        try_register_pm(&path, source.clone(), |_| false).expect("seed source");

        let (prefs, replaced) = compare_and_swap_pm_registration(
            &path,
            &registration("foreign-source"),
            successor.clone(),
        )
        .expect("conflicting CAS");
        assert!(!replaced);
        assert_eq!(prefs.registration, Some(source.clone()));

        let (prefs, replaced) =
            compare_and_swap_pm_registration(&path, &source, successor.clone()).expect("exact CAS");
        assert!(replaced);
        assert_eq!(prefs.registration, Some(successor.clone()));
        let before_retry = fs::read(&path).expect("read committed CAS");

        let (prefs, replaced) = compare_and_swap_pm_registration(&path, &source, successor.clone())
            .expect("response-loss retry");
        assert!(replaced);
        assert_eq!(prefs.registration, Some(successor));
        assert_eq!(fs::read(&path).expect("read retried CAS"), before_retry);
    }

    #[test]
    fn deregister_clears_only_matching_session_and_keeps_settings() {
        let (_dir, path) = temp_prefs_path();
        mutate_pm_prefs(&path, |prefs| {
            prefs.settings.auto_start = false;
        })
        .expect("seed settings");
        try_register_pm(&path, registration("session-a"), |_| true).expect("seed");

        let (prefs, removed) = deregister_pm(&path, "other-session").expect("mismatch");
        assert!(!removed, "non-matching session must not deregister");
        assert!(prefs.registration.is_some());

        let (prefs, removed) = deregister_pm(&path, "session-a").expect("match");
        assert!(removed);
        assert_eq!(prefs.registration, None);
        assert!(
            !prefs.settings.auto_start,
            "FR-002 settings must survive deregistration"
        );
    }

    /// SPEC-3431 FR-026: the profile is optional and additive, so prefs
    /// written before it existed keep working, and a project that never
    /// configures one still launches.
    #[test]
    fn launch_profile_defaults_to_none_and_round_trips() {
        let (_dir, path) = temp_prefs_path();
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, r#"{"settings":{"auto_start":true}}"#).expect("legacy prefs");

        let prefs = load_pm_prefs(&path).expect("load legacy prefs");
        assert_eq!(prefs.settings.launch_profile, None);
        assert_eq!(
            prefs.settings.launch_profile_or_default(),
            PmLaunchProfile {
                agent_id: PM_DEFAULT_AGENT.to_string(),
                model: None,
                reasoning: None,
                version: None,
            }
        );

        let configured = PmLaunchProfile {
            agent_id: "codex".to_string(),
            model: Some("gpt-5.1-codex-max".to_string()),
            reasoning: Some("high".to_string()),
            version: None,
        };
        let mut prefs = prefs;
        prefs.settings.launch_profile = Some(configured.clone());
        save_pm_prefs(&path, &prefs).expect("save");
        let reloaded = load_pm_prefs(&path).expect("reload");
        assert_eq!(reloaded.settings.launch_profile, Some(configured.clone()));
        assert_eq!(reloaded.settings.launch_profile_or_default(), configured);
    }

    /// A profile naming an agent with no skills mirror would hand the PM a
    /// `$gwt-pm` prompt that resolves to nothing — the T-052 failure,
    /// reachable through configuration. Fall back instead of refusing: the PM
    /// must always come up (FR-002).
    #[test]
    fn launch_profile_falls_back_when_the_agent_cannot_resolve_the_pm_skill() {
        for agent_id in ["gemini", "opencode", "hermes", "copilot", ""] {
            let settings = PmSettings {
                auto_start: true,
                launch_profile: Some(PmLaunchProfile {
                    agent_id: agent_id.to_string(),
                    model: Some("some-model".to_string()),
                    ..PmLaunchProfile::default()
                }),
                ..PmSettings::default()
            };
            let resolved = settings.launch_profile_or_default();
            assert_eq!(
                resolved.agent_id, PM_DEFAULT_AGENT,
                "{agent_id} has no gwt-pm mirror and must not be launched as the PM"
            );
            assert_eq!(
                resolved.model, None,
                "falling back must not keep the rejected profile's model"
            );
        }
        assert!(PM_SUPPORTED_AGENTS
            .iter()
            .all(|id| pm_agent_is_supported(id)));
    }

    /// SPEC-3431 T-052: `is_pm_worktree` gates who receives the PM operating
    /// contract, so it must match the canonical location and nothing else.
    #[test]
    fn pm_worktree_path_is_canonical_and_predicate_matches_only_it() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());

        let repo = Path::new("/tmp/some-repo");
        let worktree = pm_worktree_path_for_repo_path(repo);
        assert_eq!(
            worktree,
            gwt_core::paths::gwt_project_dir_for_repo_path(repo).join("pm/worktree")
        );
        assert!(is_pm_worktree(&worktree));

        let pm_dir = worktree.parent().expect("pm dir");
        assert!(
            !is_pm_worktree(pm_dir),
            "the `pm` directory itself is not the worktree"
        );
        assert!(
            !is_pm_worktree(&pm_dir.join("worktree-2")),
            "a sibling directory must not match"
        );
        assert!(
            !is_pm_worktree(Path::new("/tmp/elsewhere/pm/worktree")),
            "a branch named pm/worktree outside ~/.gwt/projects must not match"
        );
    }

    #[test]
    fn prefs_path_lives_under_project_state() {
        let path = pm_prefs_path_for_repo_path(Path::new("/tmp/some-repo"));
        assert!(
            path.ends_with("project-state/pm.json"),
            "unexpected prefs path: {}",
            path.display()
        );
    }

    #[test]
    fn status_report_without_registration_omits_liveness_fields() {
        let prefs = PmPrefs {
            registration: None,
            settings: PmSettings {
                auto_start: false,
                ..PmSettings::default()
            },
        };
        let report = pm_status_report(&prefs, |_| panic!("probe must not run unregistered"));
        assert_eq!(report.schema_version, 1);
        assert!(!report.registered);
        assert!(!report.auto_start);
        assert_eq!(report.registration, None);
        assert_eq!(report.session_record_present, None);
        assert_eq!(report.stale_hint, None);
    }

    #[test]
    fn status_report_with_live_session_record_has_no_stale_hint() {
        let prefs = PmPrefs {
            registration: Some(registration("session-a")),
            ..Default::default()
        };
        let report = pm_status_report(&prefs, |session_id| {
            assert_eq!(session_id, "session-a");
            true
        });
        assert!(report.registered);
        assert!(report.auto_start);
        assert_eq!(
            report.registration.as_ref().map(|r| r.session_id.as_str()),
            Some("session-a")
        );
        assert_eq!(report.session_record_present, Some(true));
        assert_eq!(report.stale_hint, Some(false));
    }

    #[test]
    fn status_report_with_missing_session_record_hints_stale() {
        let prefs = PmPrefs {
            registration: Some(registration("session-a")),
            ..Default::default()
        };
        let report = pm_status_report(&prefs, |_| false);
        assert!(report.registered);
        assert_eq!(report.session_record_present, Some(false));
        assert_eq!(report.stale_hint, Some(true));
    }

    #[test]
    fn status_report_accounts_pm_outside_implementation_slots() {
        // SPEC-3431 T-060 (FR-014): the PM is visible as its own resident
        // bucket and never consumes an implementation slot. The global cap
        // engine itself remains SPEC #3200's unimplemented FR.
        let unregistered = pm_status_report(&PmPrefs::default(), |_| true);
        assert_eq!(unregistered.pm_bucket, 0);
        assert_eq!(unregistered.implementation_slots_consumed, 0);

        let prefs = PmPrefs {
            registration: Some(registration("session-a")),
            ..Default::default()
        };
        let registered = pm_status_report(&prefs, |_| true);
        assert_eq!(registered.pm_bucket, 1);
        assert_eq!(registered.implementation_slots_consumed, 0);
    }

    #[test]
    fn crash_backoff_first_crash_respawns_immediately() {
        // FR-003: one crash is recoverable without delay.
        let mut reg = registration("session-a");
        reg.created_at = Some("2026-08-03T00:00:00Z".to_string());
        let respawn = apply_pm_crash_backoff(&mut reg, "2026-08-03T00:01:00Z");
        assert!(respawn);
        assert_eq!(reg.consecutive_crashes, 1);
        assert_eq!(reg.next_not_before, None);
        assert!(pm_respawn_allowed(&reg, "2026-08-03T00:01:00Z"));
    }

    #[test]
    fn crash_backoff_series_extends_floor_and_blocks_respawn() {
        // FR-003: rapid consecutive crashes extend the floor.
        let mut reg = registration("session-a");
        reg.created_at = Some("2026-08-03T00:00:00Z".to_string());
        reg.consecutive_crashes = 1;
        let respawn = apply_pm_crash_backoff(&mut reg, "2026-08-03T00:01:00Z");
        assert!(!respawn, "second crash in a series must back off");
        assert_eq!(reg.consecutive_crashes, 2);
        assert_eq!(
            reg.next_not_before.as_deref(),
            Some("2026-08-03T00:01:30Z"),
            "floor = now + 30s at series position 2"
        );
        assert!(!pm_respawn_allowed(&reg, "2026-08-03T00:01:00Z"));
        assert!(pm_respawn_allowed(&reg, "2026-08-03T00:01:30Z"));
    }

    #[test]
    fn crash_backoff_resets_series_after_healthy_uptime() {
        // FR-003: a long healthy run means the next crash starts fresh.
        let mut reg = registration("session-a");
        reg.created_at = Some("2026-08-03T00:00:00Z".to_string());
        reg.consecutive_crashes = 3;
        reg.next_not_before = Some("2026-08-03T00:05:00Z".to_string());
        let respawn = apply_pm_crash_backoff(&mut reg, "2026-08-03T00:20:00Z");
        assert!(respawn);
        assert_eq!(reg.consecutive_crashes, 1);
        assert_eq!(reg.next_not_before, None);
    }

    #[test]
    fn registered_pm_session_is_recognized_and_others_are_not() {
        // SPEC-3431 FR-009: the privileged subject is exactly the session the
        // durable registration names. Anything else — a different agent
        // session, an empty ambient id, or no PM at all — is not privileged.
        let (_dir, path) = temp_prefs_path();
        assert!(
            !session_is_registered_pm(&path, "session-a"),
            "no registration means no privilege"
        );

        try_register_pm(&path, registration("session-a"), |_| false).expect("register");
        assert!(session_is_registered_pm(&path, "session-a"));
        assert!(!session_is_registered_pm(&path, "session-b"));
        assert!(!session_is_registered_pm(&path, ""));
        assert!(
            !session_is_registered_pm(&path, " session-a "),
            "untrimmed ids must not match"
        );

        deregister_pm(&path, "session-a").expect("deregister");
        assert!(
            !session_is_registered_pm(&path, "session-a"),
            "a closed PM loses its privilege immediately"
        );
    }

    #[test]
    fn pm_registration_never_touches_issue_monitor_slot_accounting() {
        // SPEC-3431 T-060 (FR-014): registering a PM must leave the Issue
        // Monitor's implementation-slot ledger untouched. The stores are
        // structurally separate files; this test pins that separation so a
        // future coupling has to break it consciously.
        let (_dir, path) = temp_prefs_path();
        let monitor = crate::IssueMonitorState::new(crate::IssueMonitorConfig::default());
        let before = monitor.active_count();

        try_register_pm(&path, registration("session-a"), |_| true).expect("register");

        assert_eq!(monitor.active_count(), before);
        assert_eq!(monitor.active_count(), 0);
    }
}
