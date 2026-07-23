//! Verification Run Records (SPEC-3248 P8b, T-110/T-111, FR-035/FR-036).
//!
//! Completion gates must consume **tool-generated** verification evidence,
//! not agent prose. The `verify.run` JSON operation makes gwtd itself the
//! trusted executor: it runs the given verification commands in the worktree,
//! captures each exit code, and writes a [`VerificationRunRecord`] bound to
//! the session, the linked owner (from the Execution Control Record when
//! present), and a content-level worktree fingerprint (HEAD + `git diff
//! HEAD` + untracked file contents, `.gwt/` bookkeeping excluded; a run
//! during which the worktree changed is self-invalidated). `execution.complete` and the PR handoff
//! operations then accept only a fresh, all-passing record for the same
//! session/owner/fingerprint — handwritten claims, stale runs, cross-session
//! records, and failing runs are rejected (FR-036).
//!
//! Scope notes (dependent follow-ups, phase contract T-263):
//! - The authoritative copies live in the repo-scoped trusted store (P9b);
//!   the worktree files are mirrors, direct edits are hook-blocked (P9a
//!   T-120), and integrity hashes validate whichever copy loads (P9a).
//!   Deriving the required matrix from changed surfaces (full T-130
//!   Coverage Map) is still open; `verify.plan` records the declared one.
//! - Non-git worktrees get a degenerate fingerprint (no freshness signal);
//!   gwt executions always run in git worktrees.

use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use chrono::{DateTime, Utc};
use gwt_github::{client::ApiError, SpecOpsError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::CliEnv;
use crate::cli::execution_state;

/// Worktree-relative path of the latest verification run record's mirror
/// (the authoritative copy lives in the repo-scoped trusted store, P9b).
pub const VERIFICATION_RUN_STATE_RELATIVE: &str = ".gwt/skill-state/verification-run.json";

/// Cap on the per-command output tail echoed back through the envelope.
const OUTPUT_TAIL_LIMIT: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCommandResult {
    pub command: String,
    pub exit_code: i32,
}

/// One tool-generated verification run (T-110).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRunRecord {
    pub record_id: String,
    pub session_id: String,
    /// Linked owner number copied from the Execution Control Record at run
    /// time (`None` for unlinked worktrees).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_number: Option<u64>,
    /// Worktree fingerprint at run time: HEAD + tracked changes (see
    /// [`worktree_fingerprint`]). Completion recomputes and compares.
    pub worktree_fingerprint: String,
    pub commands: Vec<VerificationCommandResult>,
    pub all_passed: bool,
    /// Timestamp captured before the verification commands start. Recovery
    /// requires this to be later than the terminal block, so a run that was
    /// merely committed after the block cannot be replayed as post-block
    /// evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    /// T-130-lite: whether this run covered every command of the registered
    /// verification plan (`verify.plan`) for the same session/owner.
    #[serde(default)]
    pub plan_covered: bool,
    /// Planned commands the run did not execute (diagnostic for the gates).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planned_missing: Vec<String>,
    /// Integrity hash of the exact verification-plan snapshot consumed by
    /// this run. Replacing the plan invalidates the run even when both plans
    /// happen to contain commands covered by the run.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub verification_plan_hash: String,
    /// Whether the exact plan snapshot was derived from changed surfaces.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan_derived: bool,
    /// Integrity hash over the record content (SPEC-3248 P9a, T-119/T-122
    /// core): sha256 of the canonical serialization with this field emptied.
    /// Gates reject records whose stored hash does not match. Empty = legacy
    /// pre-P9a record, accepted for one release cycle (see execution_state).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_hash: String,
}

/// Compute the integrity hash for a record (content with the hash emptied).
#[must_use]
pub fn compute_content_hash(record: &VerificationRunRecord) -> String {
    let mut canonical = record.clone();
    canonical.content_hash = String::new();
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    format!("{:x}", Sha256::digest(&bytes))
}

/// True when the stored integrity hash matches the content (or the record is
/// a legacy pre-P9a record without one).
#[must_use]
pub fn integrity_ok(record: &VerificationRunRecord) -> bool {
    record.content_hash.is_empty() || record.content_hash == compute_content_hash(record)
}

/// Worktree-relative path of the registered verification plan (SPEC-3248
/// T-130-lite).
pub const VERIFICATION_PLAN_STATE_RELATIVE: &str = ".gwt/skill-state/verification-plan.json";

/// The declared verification matrix (T-130-lite): registered through
/// `verify.plan` BEFORE running, so the planned-vs-ran divergence is
/// machine-visible. Automatic derivation from changed surfaces / acceptance
/// scenarios is the full T-130; here the plan is a first-class recorded
/// contract that `verify.run` must cover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationPlanRecord {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_number: Option<u64>,
    pub commands: Vec<String>,
    /// Full T-130: the matrix was derived from changed surfaces instead of
    /// hand-picked (`verify.plan` with `params.derive:true`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub derived: bool,
    /// Content-level worktree fingerprint at plan registration. Derived
    /// matrices are valid only for this exact change set; a later surface
    /// change requires deriving and registering a new plan.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worktree_fingerprint: String,
    pub created_at: DateTime<Utc>,
    /// Integrity hash (P9a convention).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_hash: String,
}

/// Compute the integrity hash for a plan (content with the hash emptied).
#[must_use]
pub fn compute_plan_hash(plan: &VerificationPlanRecord) -> String {
    let mut canonical = plan.clone();
    canonical.content_hash = String::new();
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    format!("{:x}", Sha256::digest(&bytes))
}

/// True when the plan's stored integrity hash matches (or is legacy-empty).
#[must_use]
pub fn plan_integrity_ok(plan: &VerificationPlanRecord) -> bool {
    plan.content_hash.is_empty() || plan.content_hash == compute_plan_hash(plan)
}

/// Resolve the plan path for a worktree.
#[must_use]
pub fn plan_state_path(worktree: &Path) -> PathBuf {
    worktree.join(VERIFICATION_PLAN_STATE_RELATIVE)
}

/// Load the registered plan. `Ok(None)` when missing.
pub fn load_plan(worktree: &Path) -> io::Result<Option<VerificationPlanRecord>> {
    // P9b: trusted copy authoritative; mirror-only plans are refused in
    // managed worktrees (see `load` — same forgery window otherwise).
    let contents = match crate::cli::trusted_store::read(worktree, "verification-plan.json")? {
        Some(contents) => contents,
        None if crate::cli::trusted_store::under_trusted_management(worktree) => return Ok(None),
        None => match fs::read_to_string(plan_state_path(worktree)) {
            Ok(contents) => contents,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        },
    };
    let plan = serde_json::from_str::<VerificationPlanRecord>(&contents)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    Ok(Some(plan))
}

/// Persist the plan atomically with a fresh integrity hash.
pub fn save_plan(worktree: &Path, plan: &VerificationPlanRecord) -> io::Result<()> {
    crate::cli::trusted_store::with_write_lease(worktree, || {
        let mut plan = plan.clone();
        if plan.worktree_fingerprint.is_empty() {
            plan.worktree_fingerprint = worktree_fingerprint(worktree);
        }
        save_plan_unleased(worktree, &plan)
    })
}

fn save_plan_unleased(worktree: &Path, plan: &VerificationPlanRecord) -> io::Result<()> {
    let mut plan = plan.clone();
    plan.content_hash = compute_plan_hash(&plan);
    let serialized = serde_json::to_vec_pretty(&plan)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    crate::cli::trusted_store::write_with_mirror(
        worktree,
        "verification-plan.json",
        &plan_state_path(worktree),
        &serialized,
    )
}

/// Register a canonical plan with its current execution owner and integrity
/// hash captured under the same owner write lease.
fn register_plan(
    worktree: &Path,
    session_id: &str,
    commands: Vec<String>,
    derived: bool,
) -> io::Result<VerificationPlanRecord> {
    crate::cli::trusted_store::with_write_lease(worktree, || {
        let fingerprint = worktree_fingerprint(worktree);
        register_plan_unleased(worktree, session_id, commands, derived, fingerprint)
    })
}

fn register_plan_unleased(
    worktree: &Path,
    session_id: &str,
    commands: Vec<String>,
    derived: bool,
    worktree_fingerprint: String,
) -> io::Result<VerificationPlanRecord> {
    let owner_number = execution_state::load(worktree)?.map(|record| record.owner_number);
    let mut plan = VerificationPlanRecord {
        session_id: session_id.to_string(),
        owner_number,
        commands,
        derived,
        worktree_fingerprint,
        created_at: Utc::now(),
        content_hash: String::new(),
    };
    plan.content_hash = compute_plan_hash(&plan);
    save_plan_unleased(worktree, &plan)?;
    Ok(plan)
}

fn derive_and_register_plan(
    worktree: &Path,
    session_id: &str,
) -> Result<
    (
        crate::cli::verify_derivation::DerivedPlan,
        VerificationPlanRecord,
    ),
    String,
> {
    crate::cli::trusted_store::with_write_lease(worktree, || {
        let fingerprint_before = worktree_fingerprint(worktree);
        let derived = crate::cli::verify_derivation::derive(worktree)
            .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
        let fingerprint_after = worktree_fingerprint(worktree);
        if fingerprint_before != fingerprint_after {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "the worktree changed while deriving the verification plan — retry verify.plan on a stable change set",
            ));
        }
        let plan = register_plan_unleased(
            worktree,
            session_id,
            derived.commands.clone(),
            true,
            fingerprint_after,
        )?;
        Ok((derived, plan))
    })
    .map_err(|err| err.to_string())
}

/// Resolve the record path for a worktree.
#[must_use]
pub fn state_path(worktree: &Path) -> PathBuf {
    worktree.join(VERIFICATION_RUN_STATE_RELATIVE)
}

/// Load the latest record. `Ok(None)` when missing; malformed JSON and I/O
/// failures propagate.
pub fn load(worktree: &Path) -> io::Result<Option<VerificationRunRecord>> {
    // P9b: trusted copy authoritative. The mirror is a legacy fallback for
    // unmanaged worktrees only — under trusted management every canonical
    // `verify.run` wrote a trusted copy, so a mirror-only record is not
    // evidence (T-174).
    let contents = match crate::cli::trusted_store::read(worktree, "verification-run.json")? {
        Some(contents) => contents,
        None if crate::cli::trusted_store::under_trusted_management(worktree) => return Ok(None),
        None => match fs::read_to_string(state_path(worktree)) {
            Ok(contents) => contents,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        },
    };
    let record = serde_json::from_str::<VerificationRunRecord>(&contents)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    Ok(Some(record))
}

/// Persist the record atomically. The integrity hash is recomputed on every
/// save (P9a).
pub fn save(worktree: &Path, record: &VerificationRunRecord) -> io::Result<()> {
    let mut record = record.clone();
    record.content_hash = compute_content_hash(&record);
    let serialized = serde_json::to_vec_pretty(&record)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    crate::cli::trusted_store::write_with_mirror(
        worktree,
        "verification-run.json",
        &state_path(worktree),
        &serialized,
    )
}

/// Compute the worktree fingerprint at **content level**: sha256 over
/// `git rev-parse HEAD`, the full `git diff HEAD` content (staged and
/// unstaged tracked changes), and every untracked file's path and bytes —
/// all with `.gwt/` excluded (the coordination bookkeeping under `.gwt/`
/// changes continuously and must not invalidate evidence). Status lines
/// alone are not enough: an edit to an already-modified file leaves
/// `git status --porcelain` byte-identical, which would let stale evidence
/// pass as fresh (FR-036). Non-git worktrees return a degenerate constant.
#[must_use]
pub fn worktree_fingerprint(worktree: &Path) -> String {
    let head = gwt_core::process::hidden_command("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(worktree)
        .output();
    let Ok(head) = head else {
        return "no-git".to_string();
    };
    if !head.status.success() {
        return "no-git".to_string();
    }
    let mut hasher = Sha256::new();
    hasher.update(&head.stdout);
    hasher.update(b"\n--diff--\n");
    let diff = gwt_core::process::hidden_command("git")
        .args(["diff", "HEAD", "--", ".", ":(exclude).gwt"])
        .current_dir(worktree)
        .output();
    if let Ok(diff) = diff {
        if diff.status.success() {
            hasher.update(&diff.stdout);
        }
    }
    hasher.update(b"\n--untracked--\n");
    // `-uall` expands untracked directories to individual files so new files
    // inside an already-untracked directory change the fingerprint too.
    let untracked = gwt_core::process::hidden_command("git")
        .args([
            "status",
            "--porcelain",
            "-uall",
            "--",
            ".",
            ":(exclude).gwt",
        ])
        .current_dir(worktree)
        .output();
    if let Ok(untracked) = untracked {
        if untracked.status.success() {
            let listing = String::from_utf8_lossy(&untracked.stdout);
            for line in listing.lines() {
                let Some(path) = line.strip_prefix("?? ") else {
                    continue;
                };
                let path = path.trim().trim_matches('"');
                hasher.update(path.as_bytes());
                hasher.update(b"\n");
                if let Ok(bytes) = fs::read(worktree.join(path)) {
                    hasher.update(&bytes);
                }
                hasher.update(b"\n");
            }
        }
    }
    format!("{:x}", hasher.finalize())
}

/// Exact working-tree state of the tracked Work event log.
///
/// This classification intentionally does not reuse [`worktree_fingerprint`]:
/// verification freshness excludes `.gwt/`, while settlement is concerned
/// only with `.gwt/work/events.jsonl` (SPEC-2359 FR-553).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkEventPathState {
    Staged,
    Unstaged,
    Untracked,
    Deleted,
}

/// Fail-closed reason returned by the live Work event Git probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkEventSettlementFailure {
    Dirty(WorkEventPathState),
    GitStatus,
    MissingEventInHead,
    MissingUpstream,
    MissingRemoteRef,
    RemoteReadback,
    UnpushedHead,
    RemoteDiverged,
    ProbeDrift,
}

/// Result of proving that the exact Work event log is committed and present
/// at the configured upstream's live remote SHA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkEventSettlementDecision {
    Settled {
        head_oid: String,
        event_blob_oid: String,
        remote: String,
        remote_ref: String,
        remote_oid: String,
    },
    Refused {
        failure: WorkEventSettlementFailure,
        detail: String,
    },
}

const WORK_EVENT_SETTLEMENT_STATE_FILE: &str = "work-event-settlement.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkEventSettlementStatus {
    Unsettled,
    Settled,
}

/// Machine-local delivery evidence and the optional Stop obligation created
/// by an explicit terminal Work update (FR-553/FR-555).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkEventSettlementRecord {
    pub schema_version: u32,
    pub session_id: String,
    pub worktree: String,
    pub event_path: String,
    pub event_content_hash: String,
    pub status: WorkEventSettlementStatus,
    pub obligation_open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<WorkEventSettlementFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_remote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<DateTime<Utc>>,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkEventSettlementGateFailure {
    MissingSession,
    StateUnavailable,
    InvalidState,
    SessionMismatch,
    WorktreeMismatch,
    EventPathMismatch,
    EventStateChanged,
    Delivery(WorkEventSettlementFailure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkEventSettlementGateError {
    pub operation: String,
    pub failure: WorkEventSettlementGateFailure,
    pub detail: String,
}

impl std::fmt::Display for WorkEventSettlementGateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} refused by Work Event Settlement ({:?}): {}",
            self.operation, self.failure, self.detail
        )
    }
}

impl std::error::Error for WorkEventSettlementGateError {}

impl WorkEventSettlementDecision {
    fn refused(failure: WorkEventSettlementFailure, detail: impl Into<String>) -> Self {
        Self::Refused {
            failure,
            detail: detail.into(),
        }
    }
}

impl WorkEventSettlementGateError {
    fn new(
        operation: impl Into<String>,
        failure: WorkEventSettlementGateFailure,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            operation: operation.into(),
            failure,
            detail: detail.into(),
        }
    }
}

fn canonical_worktree_identity(worktree: &Path) -> String {
    let canonical = dunce::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    let normalized = canonical
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    #[cfg(windows)]
    let normalized = normalized.to_lowercase();
    normalized
}

fn work_event_relative_path(worktree: &Path) -> io::Result<String> {
    gwt_core::paths::gwt_repo_local_work_events_path(worktree)
        .strip_prefix(worktree)
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .map_err(|error| io::Error::new(ErrorKind::InvalidInput, error))
}

fn work_event_content_hash(worktree: &Path) -> io::Result<String> {
    let bytes = fs::read(gwt_core::paths::gwt_repo_local_work_events_path(worktree))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn compute_work_event_settlement_hash(record: &WorkEventSettlementRecord) -> String {
    let mut canonical = record.clone();
    canonical.content_hash.clear();
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    format!("{:x}", Sha256::digest(bytes))
}

fn work_event_settlement_integrity_ok(record: &WorkEventSettlementRecord) -> bool {
    !record.content_hash.is_empty()
        && record.content_hash == compute_work_event_settlement_hash(record)
}

/// Load the machine-local Work Event Settlement state. There is deliberately
/// no worktree-mirror fallback: a tracked mirror would itself reopen the
/// delivery obligation this record is meant to settle.
pub fn load_work_event_settlement(
    worktree: &Path,
) -> io::Result<Option<WorkEventSettlementRecord>> {
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    let Some(contents) =
        crate::cli::trusted_store::read(&worktree, WORK_EVENT_SETTLEMENT_STATE_FILE)?
    else {
        return Ok(None);
    };
    let record = serde_json::from_str::<WorkEventSettlementRecord>(&contents)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    if record.schema_version != 1 || !work_event_settlement_integrity_ok(&record) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Work Event Settlement state has an invalid schema or integrity hash",
        ));
    }
    Ok(Some(record))
}

/// Return whether a Work update for this Session is terminal and therefore
/// must open (or reopen) an exact Work Event Settlement obligation.
///
/// This is deliberately a narrow lifecycle signal rather than a general
/// "skill is active" check: active producing phases keep normal Work
/// reminders, while verify/PR phases, completed build/execution lifecycles,
/// and an already-open obligation stay in settlement mode (FR-555/FR-556).
pub(crate) fn terminal_work_event_settlement_required(worktree: &Path, session_id: &str) -> bool {
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);

    if let Ok(Some(build)) = gwt_core::skill_state::load(&worktree, crate::cli::build::SKILL_NAME) {
        let terminal_phase = build
            .phase
            .as_deref()
            .map(str::trim)
            .is_some_and(|phase| matches!(phase, "verify" | "pr"));
        if build.session_id == session_id && (!build.active || terminal_phase) {
            return true;
        }
    }

    if let Ok(Some(execution)) = execution_state::load(&worktree) {
        if execution.primary_session_id == session_id
            && execution.status != execution_state::ExecutionControlStatus::Active
            && execution_state::integrity_ok(&execution)
        {
            return true;
        }
    }

    matches!(
        load_work_event_settlement(&worktree),
        Ok(Some(record)) if record.session_id == session_id && record.obligation_open
    )
}

fn save_work_event_settlement_unleased(
    worktree: &Path,
    record: &WorkEventSettlementRecord,
) -> io::Result<WorkEventSettlementRecord> {
    if crate::cli::trusted_store::trusted_dir_for_worktree(worktree).is_none() {
        return Err(io::Error::new(
            ErrorKind::NotFound,
            "repo-scoped trusted store cannot be resolved for this worktree",
        ));
    }
    let mut record = record.clone();
    record.content_hash = compute_work_event_settlement_hash(&record);
    let bytes = serde_json::to_vec_pretty(&record)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    crate::cli::trusted_store::write(worktree, WORK_EVENT_SETTLEMENT_STATE_FILE, &bytes)?;
    let readback = crate::cli::trusted_store::read(worktree, WORK_EVENT_SETTLEMENT_STATE_FILE)?
        .ok_or_else(|| {
            io::Error::new(
                ErrorKind::NotFound,
                "trusted Work Event Settlement write did not survive readback",
            )
        })?;
    let readback_record = serde_json::from_str::<WorkEventSettlementRecord>(&readback)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    if readback_record != record || !work_event_settlement_integrity_ok(&readback_record) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "trusted Work Event Settlement readback differs from the written record",
        ));
    }
    Ok(record)
}

fn settlement_state_error(
    operation: &str,
    failure: WorkEventSettlementGateFailure,
    error: impl std::fmt::Display,
) -> WorkEventSettlementGateError {
    WorkEventSettlementGateError::new(operation, failure, error.to_string())
}

fn new_work_event_settlement_record(
    worktree: &Path,
    session_id: &str,
    event_content_hash: String,
    obligation_open: bool,
) -> io::Result<WorkEventSettlementRecord> {
    let now = Utc::now();
    Ok(WorkEventSettlementRecord {
        schema_version: 1,
        session_id: session_id.to_string(),
        worktree: canonical_worktree_identity(worktree),
        event_path: work_event_relative_path(worktree)?,
        event_content_hash,
        status: WorkEventSettlementStatus::Unsettled,
        obligation_open,
        last_failure: None,
        head_oid: None,
        upstream_remote: None,
        upstream_ref: None,
        upstream_oid: None,
        opened_at: obligation_open.then_some(now),
        updated_at: now,
        settled_at: None,
        content_hash: String::new(),
    })
}

/// Persist the exact event state created by an explicit terminal Work update.
/// The state is machine-local and remains open until a live push readback
/// proves that exact content settled.
pub fn open_work_event_settlement_obligation(
    worktree: &Path,
    session_id: &str,
) -> Result<WorkEventSettlementRecord, WorkEventSettlementGateError> {
    const OPERATION: &str = "workspace.update";
    if session_id.trim().is_empty() {
        return Err(WorkEventSettlementGateError::new(
            OPERATION,
            WorkEventSettlementGateFailure::MissingSession,
            "GWT_SESSION_ID is required to bind the settlement obligation",
        ));
    }
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    if crate::cli::trusted_store::trusted_dir_for_worktree(&worktree).is_none() {
        return Err(WorkEventSettlementGateError::new(
            OPERATION,
            WorkEventSettlementGateFailure::StateUnavailable,
            "repo-scoped trusted store cannot be resolved; the obligation was not recorded",
        ));
    }
    crate::cli::trusted_store::with_write_lease(&worktree, || {
        let event_content_hash = work_event_content_hash(&worktree)?;
        let record =
            new_work_event_settlement_record(&worktree, session_id, event_content_hash, true)?;
        save_work_event_settlement_unleased(&worktree, &record)
    })
    .map_err(|error| {
        settlement_state_error(
            OPERATION,
            WorkEventSettlementGateFailure::StateUnavailable,
            error,
        )
    })
}

fn validate_work_event_settlement_binding(
    worktree: &Path,
    session_id: &str,
    operation: &str,
    record: &WorkEventSettlementRecord,
    event_content_hash: &str,
) -> Result<(), WorkEventSettlementGateError> {
    if record.session_id != session_id {
        return Err(WorkEventSettlementGateError::new(
            operation,
            WorkEventSettlementGateFailure::SessionMismatch,
            format!(
                "settlement belongs to Session {}; current Session is {session_id}; perform the final Work update for this Session",
                record.session_id
            ),
        ));
    }
    let worktree_identity = canonical_worktree_identity(worktree);
    if record.worktree != worktree_identity {
        return Err(WorkEventSettlementGateError::new(
            operation,
            WorkEventSettlementGateFailure::WorktreeMismatch,
            format!(
                "settlement belongs to worktree {}; current worktree is {worktree_identity}",
                record.worktree
            ),
        ));
    }
    let event_path = work_event_relative_path(worktree).map_err(|error| {
        settlement_state_error(
            operation,
            WorkEventSettlementGateFailure::EventPathMismatch,
            error,
        )
    })?;
    if record.event_path != event_path {
        return Err(WorkEventSettlementGateError::new(
            operation,
            WorkEventSettlementGateFailure::EventPathMismatch,
            format!(
                "settlement is bound to {}; current exact path is {event_path}",
                record.event_path
            ),
        ));
    }
    if record.event_content_hash != event_content_hash {
        return Err(WorkEventSettlementGateError::new(
            operation,
            WorkEventSettlementGateFailure::EventStateChanged,
            format!(
                "{event_path} changed after the recorded terminal state; repeat the final Work update before commit/push"
            ),
        ));
    }
    Ok(())
}

/// Lease-internal Work Event Settlement gate. Callers must hold this
/// worktree's trusted-store write lease for the full check-and-mutate cycle.
pub(crate) fn require_work_event_settlement_unleased(
    worktree: &Path,
    session_id: &str,
    operation: &str,
) -> Result<WorkEventSettlementRecord, WorkEventSettlementGateError> {
    if session_id.trim().is_empty() {
        return Err(WorkEventSettlementGateError::new(
            operation,
            WorkEventSettlementGateFailure::MissingSession,
            "GWT_SESSION_ID is required for Work Event Settlement",
        ));
    }
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    if crate::cli::trusted_store::trusted_dir_for_worktree(&worktree).is_none() {
        return Err(WorkEventSettlementGateError::new(
            operation,
            WorkEventSettlementGateFailure::StateUnavailable,
            "repo-scoped trusted store cannot be resolved",
        ));
    }
    let event_content_hash = work_event_content_hash(&worktree).map_err(|error| {
        settlement_state_error(
            operation,
            WorkEventSettlementGateFailure::StateUnavailable,
            error,
        )
    })?;
    let mut record = match load_work_event_settlement(&worktree).map_err(|error| {
        settlement_state_error(
            operation,
            WorkEventSettlementGateFailure::InvalidState,
            error,
        )
    })? {
        Some(record) => record,
        None => new_work_event_settlement_record(
            &worktree,
            session_id,
            event_content_hash.clone(),
            false,
        )
        .map_err(|error| {
            settlement_state_error(
                operation,
                WorkEventSettlementGateFailure::StateUnavailable,
                error,
            )
        })?,
    };
    validate_work_event_settlement_binding(
        &worktree,
        session_id,
        operation,
        &record,
        &event_content_hash,
    )?;

    let decision = probe_work_event_settlement(&worktree);
    let content_hash_after = work_event_content_hash(&worktree).map_err(|error| {
        settlement_state_error(
            operation,
            WorkEventSettlementGateFailure::EventStateChanged,
            error,
        )
    })?;
    if content_hash_after != event_content_hash {
        return Err(WorkEventSettlementGateError::new(
            operation,
            WorkEventSettlementGateFailure::EventStateChanged,
            "Work event content changed during settlement probe",
        ));
    }
    let now = Utc::now();
    record.updated_at = now;
    match decision {
        WorkEventSettlementDecision::Settled {
            head_oid,
            remote,
            remote_ref,
            remote_oid,
            ..
        } => {
            record.status = WorkEventSettlementStatus::Settled;
            record.obligation_open = false;
            record.last_failure = None;
            record.head_oid = Some(head_oid);
            record.upstream_remote = Some(remote);
            record.upstream_ref = Some(remote_ref);
            record.upstream_oid = Some(remote_oid);
            record.settled_at = Some(now);
            save_work_event_settlement_unleased(&worktree, &record).map_err(|error| {
                settlement_state_error(
                    operation,
                    WorkEventSettlementGateFailure::StateUnavailable,
                    error,
                )
            })
        }
        WorkEventSettlementDecision::Refused { failure, detail } => {
            record.status = WorkEventSettlementStatus::Unsettled;
            record.last_failure = Some(failure);
            record.head_oid = None;
            record.upstream_remote = None;
            record.upstream_ref = None;
            record.upstream_oid = None;
            record.settled_at = None;
            save_work_event_settlement_unleased(&worktree, &record).map_err(|error| {
                settlement_state_error(
                    operation,
                    WorkEventSettlementGateFailure::StateUnavailable,
                    error,
                )
            })?;
            Err(WorkEventSettlementGateError::new(
                operation,
                WorkEventSettlementGateFailure::Delivery(failure),
                format!(
                    "{detail}. Commit .gwt/work/events.jsonl with the task changes (or `chore(work): ...` only when it is the sole bookkeeping change), push the configured upstream, then retry."
                ),
            ))
        }
    }
}

/// Require live Work event settlement before a terminal or external mutation.
/// Persisted `Settled` status is diagnostic only; this function always probes
/// the configured remote again and fails closed on every unknown state.
pub fn require_work_event_settlement(
    worktree: &Path,
    session_id: &str,
    operation: &str,
) -> Result<WorkEventSettlementRecord, WorkEventSettlementGateError> {
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    if crate::cli::trusted_store::trusted_dir_for_worktree(&worktree).is_none() {
        return Err(WorkEventSettlementGateError::new(
            operation,
            WorkEventSettlementGateFailure::StateUnavailable,
            "repo-scoped trusted store cannot be resolved",
        ));
    }
    crate::cli::trusted_store::with_write_lease(&worktree, || {
        require_work_event_settlement_unleased(&worktree, session_id, operation)
            .map_err(io::Error::other)
    })
    .map_err(|error| {
        if let Some(gate_error) = error
            .get_ref()
            .and_then(|source| source.downcast_ref::<WorkEventSettlementGateError>())
        {
            return gate_error.clone();
        }
        settlement_state_error(
            operation,
            WorkEventSettlementGateFailure::StateUnavailable,
            error,
        )
    })
}

struct GitProbeOutput {
    success: bool,
    exit_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn run_git_probe(worktree: &Path, args: &[&str]) -> io::Result<GitProbeOutput> {
    if let Some(deadline) = gwt_core::operation_deadline::ensure_remaining("git")? {
        let output = gwt_core::process_console::spawn_logged_blocking_with_deadline(
            &gwt_core::process_console::global(),
            gwt_core::process_console::ProcessKind::Git,
            "git",
            args,
            gwt_core::process_console::SpawnOptions::new(format!("git {}", args.join(" ")))
                .current_dir(worktree)
                .forward_output(false),
            deadline,
        )?;
        return Ok(GitProbeOutput {
            success: output.success(),
            exit_code: output.exit_code,
            stdout: output.stdout.into_bytes(),
            stderr: output.stderr.into_bytes(),
        });
    }
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(worktree)
        .output()?;
    Ok(GitProbeOutput {
        success: output.status.success(),
        exit_code: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

fn git_probe_text(worktree: &Path, args: &[&str]) -> Result<String, String> {
    let output = run_git_probe(worktree, args).map_err(|error| error.to_string())?;
    if !output.success {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("git {args:?} exited {:?}", output.exit_code)
        } else {
            stderr
        });
    }
    String::from_utf8(output.stdout)
        .map(|value| value.trim().to_string())
        .map_err(|error| format!("git {args:?} returned non-UTF-8 output: {error}"))
}

fn work_event_status(worktree: &Path, relative_path: &str) -> Result<Vec<u8>, String> {
    let output = run_git_probe(
        worktree,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            relative_path,
        ],
    )
    .map_err(|error| error.to_string())?;
    if !output.success {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(output.stdout)
}

fn classify_work_event_status(status: &[u8]) -> Option<WorkEventPathState> {
    let record = status
        .split(|byte| *byte == 0)
        .find(|record| !record.is_empty())?;
    if record.len() < 2 {
        return Some(WorkEventPathState::Unstaged);
    }
    let index = record[0];
    let worktree = record[1];
    if index == b'?' && worktree == b'?' {
        return Some(WorkEventPathState::Untracked);
    }
    if index == b'D' || worktree == b'D' {
        return Some(WorkEventPathState::Deleted);
    }
    if index != b' ' {
        return Some(WorkEventPathState::Staged);
    }
    Some(WorkEventPathState::Unstaged)
}

fn configured_upstream(worktree: &Path) -> Result<(String, String), String> {
    let branch = git_probe_text(worktree, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    if branch.is_empty() {
        return Err("HEAD is detached".to_string());
    }
    let remote = git_probe_text(
        worktree,
        &["config", "--get", &format!("branch.{branch}.remote")],
    )?;
    let remote_ref = git_probe_text(
        worktree,
        &["config", "--get", &format!("branch.{branch}.merge")],
    )?;
    if remote.is_empty() || remote_ref.is_empty() {
        return Err(format!("branch {branch} has no configured upstream"));
    }
    Ok((remote, remote_ref))
}

fn live_remote_oid(
    worktree: &Path,
    remote: &str,
    remote_ref: &str,
) -> Result<Option<String>, String> {
    let output = run_git_probe(worktree, &["ls-remote", "--exit-code", remote, remote_ref])
        .map_err(|error| error.to_string())?;
    if !output.success {
        if output.exit_code == Some(2) {
            return Ok(None);
        }
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|error| format!("git ls-remote returned non-UTF-8 output: {error}"))?;
    let mut lines = stdout.lines();
    let line = lines
        .next()
        .ok_or_else(|| "git ls-remote returned no matching ref".to_string())?;
    if lines.next().is_some() {
        return Err("git ls-remote returned more than one matching ref".to_string());
    }
    let mut fields = line.split_whitespace();
    let oid = fields
        .next()
        .ok_or_else(|| "git ls-remote omitted the object ID".to_string())?;
    let observed_ref = fields
        .next()
        .ok_or_else(|| "git ls-remote omitted the ref name".to_string())?;
    if fields.next().is_some()
        || observed_ref != remote_ref
        || !matches!(oid.len(), 40 | 64)
        || !oid.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("git ls-remote returned an ambiguous ref record".to_string());
    }
    Ok(Some(oid.to_string()))
}

fn is_ancestor(worktree: &Path, ancestor: &str, descendant: &str) -> Result<bool, String> {
    let output = run_git_probe(
        worktree,
        &["merge-base", "--is-ancestor", ancestor, descendant],
    )
    .map_err(|error| error.to_string())?;
    match output.exit_code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(String::from_utf8_lossy(&output.stderr).trim().to_string()),
    }
}

/// Probe the live Git delivery state for `.gwt/work/events.jsonl`.
///
/// Every Git or parsing error refuses settlement. The probe reads the exact
/// path and live configured remote; unrelated worktree changes are ignored.
#[must_use]
pub fn probe_work_event_settlement(worktree: &Path) -> WorkEventSettlementDecision {
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    let events_path = gwt_core::paths::gwt_repo_local_work_events_path(&worktree);
    let relative_path = match events_path.strip_prefix(&worktree) {
        Ok(path) => path.to_string_lossy().replace('\\', "/"),
        Err(error) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::GitStatus,
                format!("cannot resolve Work event path: {error}"),
            );
        }
    };

    let status_before = match work_event_status(&worktree, &relative_path) {
        Ok(status) => status,
        Err(detail) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::GitStatus,
                detail,
            );
        }
    };
    if let Some(state) = classify_work_event_status(&status_before) {
        return WorkEventSettlementDecision::refused(
            WorkEventSettlementFailure::Dirty(state),
            format!("{relative_path} has {state:?} changes"),
        );
    }

    let head_oid = match git_probe_text(&worktree, &["rev-parse", "--verify", "HEAD^{commit}"]) {
        Ok(oid) if !oid.is_empty() => oid,
        Ok(_) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::GitStatus,
                "HEAD resolved to an empty object ID",
            );
        }
        Err(detail) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::GitStatus,
                detail,
            );
        }
    };
    let event_blob_oid = match git_probe_text(
        &worktree,
        &["rev-parse", "--verify", &format!("HEAD:{relative_path}")],
    ) {
        Ok(oid) if !oid.is_empty() => oid,
        Ok(_) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::MissingEventInHead,
                format!("HEAD does not contain {relative_path}"),
            );
        }
        Err(detail) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::MissingEventInHead,
                detail,
            );
        }
    };
    let (remote, remote_ref) = match configured_upstream(&worktree) {
        Ok(upstream) => upstream,
        Err(detail) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::MissingUpstream,
                detail,
            );
        }
    };
    let remote_oid = match live_remote_oid(&worktree, &remote, &remote_ref) {
        Ok(Some(oid)) => oid,
        Ok(None) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::MissingRemoteRef,
                format!("{remote} has no {remote_ref}"),
            );
        }
        Err(detail) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::RemoteReadback,
                detail,
            );
        }
    };
    let local_upstream_oid = match git_probe_text(
        &worktree,
        &["rev-parse", "--verify", "@{upstream}^{commit}"],
    ) {
        Ok(oid) if !oid.is_empty() => oid,
        Ok(_) | Err(_) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::MissingUpstream,
                "the configured upstream has no local tracking commit",
            );
        }
    };

    if local_upstream_oid != remote_oid {
        return WorkEventSettlementDecision::refused(
            WorkEventSettlementFailure::RemoteDiverged,
            format!(
                "local upstream {local_upstream_oid} differs from live {remote}/{remote_ref} {remote_oid}"
            ),
        );
    }
    if head_oid != remote_oid {
        let failure = match is_ancestor(&worktree, &remote_oid, &head_oid) {
            Ok(true) => WorkEventSettlementFailure::UnpushedHead,
            Ok(false) | Err(_) => WorkEventSettlementFailure::RemoteDiverged,
        };
        return WorkEventSettlementDecision::refused(
            failure,
            format!("HEAD {head_oid} does not match live {remote}/{remote_ref} {remote_oid}"),
        );
    }

    let status_after = match work_event_status(&worktree, &relative_path) {
        Ok(status) => status,
        Err(detail) => {
            return WorkEventSettlementDecision::refused(
                WorkEventSettlementFailure::ProbeDrift,
                detail,
            );
        }
    };
    let head_after = git_probe_text(&worktree, &["rev-parse", "--verify", "HEAD^{commit}"]);
    let blob_after = git_probe_text(
        &worktree,
        &["rev-parse", "--verify", &format!("HEAD:{relative_path}")],
    );
    if status_after != status_before
        || head_after.as_deref() != Ok(head_oid.as_str())
        || blob_after.as_deref() != Ok(event_blob_oid.as_str())
    {
        return WorkEventSettlementDecision::refused(
            WorkEventSettlementFailure::ProbeDrift,
            "Work event Git state changed during settlement probe",
        );
    }

    WorkEventSettlementDecision::Settled {
        head_oid,
        event_blob_oid,
        remote,
        remote_ref,
        remote_oid,
    }
}

/// Minimal quote-aware command splitter: whitespace-separated arguments with
/// double- and single-quote grouping. Deliberately supports no shell
/// features (pipes, redirects, `&&`) — verification commands run as direct
/// process invocations so the recorded command is exactly what executed.
pub fn split_command_line(command: &str) -> Result<Vec<String>, String> {
    let mut args: Vec<(String, bool)> = Vec::new();
    let mut current = String::new();
    let mut current_quoted = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut had_token = false;
    for ch in command.chars() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
                had_token = true;
                current_quoted = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                had_token = true;
                current_quoted = true;
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if had_token {
                    args.push((std::mem::take(&mut current), current_quoted));
                    had_token = false;
                    current_quoted = false;
                }
            }
            c => {
                current.push(c);
                had_token = true;
            }
        }
    }
    if in_single || in_double {
        return Err(format!("unbalanced quote in command: {command}"));
    }
    if had_token {
        args.push((current, current_quoted));
    }
    if args.is_empty() {
        return Err("empty command".to_string());
    }
    // Reject bare shell operators (there is no shell, so they would become
    // literal arguments and silently change the command's meaning). Quoted
    // occurrences are deliberate literals — `rg "&&" crates/` is fine.
    for meta in ["&&", "||", "|", ";", ">", "<"] {
        if args.iter().any(|(arg, quoted)| !quoted && arg == meta) {
            return Err(format!(
                "shell operator '{meta}' is not supported — run one plain command per entry"
            ));
        }
    }
    Ok(args.into_iter().map(|(arg, _)| arg).collect())
}

/// Execute one verification command in the worktree and return its exit code
/// plus a bounded output tail (stdout + stderr interleaved by section). A
/// spawn failure (missing binary, Windows `.cmd` shims that
/// `std::process::Command` cannot launch, …) is recorded as a failed result
/// (exit `-1`) instead of aborting the run — the record must be written even
/// when commands fail, and the partial transcript must survive.
fn execute_command(worktree: &Path, command: &str) -> Result<(i32, String), String> {
    let args = split_command_line(command)?;
    let output = match gwt_core::process::hidden_command(&args[0])
        .args(&args[1..])
        .current_dir(worktree)
        .output()
    {
        Ok(output) => output,
        Err(err) => {
            return Ok((
                -1,
                format!("--- spawn error ---\nfailed to spawn '{command}': {err}\n"),
            ));
        }
    };
    let exit_code = output.status.code().unwrap_or(-1);
    let mut tail = String::new();
    for (label, bytes) in [("stdout", &output.stdout), ("stderr", &output.stderr)] {
        if bytes.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim_end();
        let clipped: String = if text.len() > OUTPUT_TAIL_LIMIT {
            // Snap the cut to a char boundary — runner output is frequently
            // multibyte (Japanese cargo messages) and a raw byte slice would
            // panic mid-character.
            let mut start = text.len() - OUTPUT_TAIL_LIMIT;
            while start < text.len() && !text.is_char_boundary(start) {
                start += 1;
            }
            format!("...[truncated]\n{}", &text[start..])
        } else {
            text.to_string()
        };
        if !clipped.is_empty() {
            tail.push_str(&format!("--- {label} ---\n{clipped}\n"));
        }
    }
    Ok((exit_code, tail))
}

/// Run the verification commands and persist the record (T-110). The record
/// is written even when commands fail — a failing run is evidence too, it
/// just never satisfies a completion gate.
pub fn run_verification(
    worktree: &Path,
    session_id: &str,
    commands: &[String],
) -> Result<(VerificationRunRecord, String), String> {
    if commands.is_empty() {
        return Err("verify.run requires at least one command".to_string());
    }
    // Snapshot owner, plan, and worktree together. Commands deliberately run
    // outside the lease; the final commit reacquires it and rejects any
    // interleaving writer by invalidating the evidence snapshot.
    let (owner_number, plan_snapshot, fingerprint_before) =
        crate::cli::trusted_store::with_write_lease(worktree, || {
            let owner_number = execution_state::load(worktree)?.map(|record| record.owner_number);
            let plan = load_plan(worktree)?;
            Ok((owner_number, plan, worktree_fingerprint(worktree)))
        })
        .map_err(|err| format!("failed to snapshot verification state: {err}"))?;
    let started_at = Utc::now();
    let mut results: Vec<VerificationCommandResult> = Vec::new();
    let mut transcript = String::new();
    for command in commands {
        transcript.push_str(&format!("$ {command}\n"));
        let (exit_code, tail) = execute_command(worktree, command)?;
        transcript.push_str(&tail);
        transcript.push_str(&format!("exit: {exit_code}\n"));
        results.push(VerificationCommandResult {
            command: command.clone(),
            exit_code,
        });
    }
    let all_passed = results.iter().all(|result| result.exit_code == 0);
    // T-130: bind coverage to the exact pre-run plan snapshot. A missing,
    // cross-session, tampered, or legacy-hashless plan remains unplanned.
    let (plan_covered, planned_missing, verification_plan_hash, plan_derived) =
        match plan_snapshot.as_ref() {
            Some(plan)
                if !plan.content_hash.is_empty()
                    && plan_integrity_ok(plan)
                    && plan.session_id == session_id
                    && plan.owner_number == owner_number =>
            {
                let ran: std::collections::HashSet<&str> =
                    commands.iter().map(String::as_str).collect();
                let missing: Vec<String> = plan
                    .commands
                    .iter()
                    .filter(|planned| !ran.contains(planned.as_str()))
                    .cloned()
                    .collect();
                (
                    missing.is_empty() && plan.worktree_fingerprint == fingerprint_before,
                    missing,
                    plan.content_hash.clone(),
                    plan.derived,
                )
            }
            _ => (false, Vec::new(), String::new(), false),
        };
    let mut record = VerificationRunRecord {
        record_id: format!("vrr-{}", uuid::Uuid::new_v4().simple()),
        session_id: session_id.to_string(),
        owner_number,
        worktree_fingerprint: fingerprint_before.clone(),
        commands: results,
        all_passed,
        started_at: Some(started_at),
        created_at: Utc::now(),
        plan_covered,
        planned_missing,
        verification_plan_hash,
        plan_derived,
        content_hash: String::new(),
    };

    crate::cli::trusted_store::with_write_lease(worktree, || {
        let current_owner = execution_state::load(worktree)?
            .map(|execution| execution.owner_number);
        let current_plan = load_plan(worktree)?;
        let fingerprint_after = worktree_fingerprint(worktree);
        if fingerprint_before != fingerprint_after {
            transcript.push_str(
                "warning: the worktree changed while verification ran — the record is invalidated; rerun `verify.run` on the final state\n",
            );
            record.worktree_fingerprint = "invalidated-by-concurrent-change".to_string();
        }
        if current_owner != owner_number {
            transcript.push_str(
                "warning: the execution owner changed while verification ran — the record is invalidated; rerun `verify.run` for the current owner\n",
            );
            record.plan_covered = false;
        }
        let same_plan = match (plan_snapshot.as_ref(), current_plan.as_ref()) {
            (Some(before), Some(after)) => {
                !before.content_hash.is_empty()
                    && before.content_hash == after.content_hash
                    && plan_integrity_ok(after)
            }
            (None, None) => true,
            _ => false,
        };
        if !same_plan {
            transcript.push_str(
                "warning: the verification plan changed while verification ran — the record is invalidated; rerun `verify.run` against the current plan\n",
            );
            record.plan_covered = false;
        }
        record.created_at = Utc::now();
        record.content_hash = compute_content_hash(&record);
        save(worktree, &record)
    })
    .map_err(|err| format!("failed to save verification record: {err}"))?;

    if !record.plan_covered {
        transcript.push_str(
            "note: this run does not cover a registered verification plan for this session — register the matrix with `verify.plan` first, then run it (T-130)\n",
        );
    }
    Ok((record, transcript))
}

/// Evidence status consumed by completion and PR handoff gates (T-111/T-112).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceStatus {
    /// A fresh, all-passing record for this session/owner/fingerprint.
    Fresh,
    MissingRecord,
    WrongSession,
    WrongOwner,
    StaleFingerprint,
    Failing,
    Unreadable,
    /// P9a (T-122): the stored integrity hash does not match the content —
    /// the record was edited outside `verify.run`.
    Tampered,
    /// T-130-lite: the run did not cover the registered verification plan
    /// (or no plan was registered before running).
    PlanNotCovered,
    /// The currently registered plan is not the exact immutable plan
    /// snapshot consumed by the run.
    PlanChanged,
}

impl EvidenceStatus {
    /// Human guidance for the gate message.
    #[must_use]
    pub fn describe(&self) -> &'static str {
        match self {
            Self::Fresh => "verification evidence is fresh",
            Self::MissingRecord => {
                "no verification run record exists — run the verification matrix through JSON operation `verify.run` with `params.commands:[...]`"
            }
            Self::WrongSession => {
                "the verification record belongs to another session — rerun `verify.run` from this session"
            }
            Self::WrongOwner => {
                "the verification record was taken for a different owner — rerun `verify.run` after the current launch"
            }
            Self::StaleFingerprint => {
                "the worktree changed after the last verification run (stale evidence) — rerun `verify.run`"
            }
            Self::Failing => {
                "the last verification run has failing commands — fix the failures and rerun `verify.run`"
            }
            Self::Unreadable => {
                "the verification record is unreadable — rerun `verify.run` to rewrite it"
            }
            Self::Tampered => {
                "the verification record failed integrity validation (edited outside `verify.run`) — rerun `verify.run` to produce a genuine record"
            }
            Self::PlanNotCovered => {
                "the last verification run does not cover a registered plan — declare the required matrix with `verify.plan` (params.commands), then run it in full through `verify.run`"
            }
            Self::PlanChanged => {
                "the verification plan changed after the last run — rerun `verify.run` against the current plan"
            }
        }
    }
}

/// Evaluate one already-loaded plan/run snapshot. Callers that need an
/// atomic decision (execution completion/recovery) load both records while
/// holding the owner write lease and use this helper without reopening a
/// TOCTOU window.
#[must_use]
pub fn evaluate_evidence_snapshot(
    worktree: &Path,
    session_id: &str,
    expected_owner_number: Option<u64>,
    plan: Option<&VerificationPlanRecord>,
    record: &VerificationRunRecord,
) -> EvidenceStatus {
    if !integrity_ok(record) {
        return EvidenceStatus::Tampered;
    }
    if record.session_id != session_id {
        return EvidenceStatus::WrongSession;
    }
    if let Some(expected) = expected_owner_number {
        if record.owner_number != Some(expected) {
            return EvidenceStatus::WrongOwner;
        }
    }
    if record.worktree_fingerprint != worktree_fingerprint(worktree) {
        return EvidenceStatus::StaleFingerprint;
    }
    if !record.all_passed {
        return EvidenceStatus::Failing;
    }
    if !record.verification_plan_hash.is_empty() {
        let Some(plan) = plan else {
            return EvidenceStatus::PlanChanged;
        };
        if plan.content_hash.is_empty()
            || !plan_integrity_ok(plan)
            || plan.session_id != session_id
            || plan.owner_number != record.owner_number
            || plan.worktree_fingerprint.is_empty()
            || plan.worktree_fingerprint != record.worktree_fingerprint
            || record.verification_plan_hash != plan.content_hash
            || record.plan_derived != plan.derived
        {
            return EvidenceStatus::PlanChanged;
        }
    }
    if !record.plan_covered {
        return EvidenceStatus::PlanNotCovered;
    }
    if record.verification_plan_hash.is_empty() {
        return EvidenceStatus::PlanChanged;
    }
    EvidenceStatus::Fresh
}

/// Evaluate the latest record against the current session, the Execution
/// Control Record's owner, and the current worktree fingerprint (FR-036).
#[must_use]
pub fn evaluate_evidence(
    worktree: &Path,
    session_id: &str,
    expected_owner_number: Option<u64>,
) -> EvidenceStatus {
    let record = match load(worktree) {
        Ok(Some(record)) => record,
        Ok(None) => return EvidenceStatus::MissingRecord,
        Err(_) => return EvidenceStatus::Unreadable,
    };
    let plan = match load_plan(worktree) {
        Ok(plan) => plan,
        Err(_) => return EvidenceStatus::Unreadable,
    };
    evaluate_evidence_snapshot(
        worktree,
        session_id,
        expected_owner_number,
        plan.as_ref(),
        &record,
    )
}

// ---------------------------------------------------------------------------
// CLI command surface (`verify.run`)
// ---------------------------------------------------------------------------

/// Commands of the `verify.*` JSON operation family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyCommand {
    Run {
        commands: Vec<String>,
    },
    /// T-130-lite: register the required verification matrix before running.
    /// Full T-130 core: `derive` classifies changed surfaces and derives the
    /// matrix when no explicit commands are given.
    Plan {
        commands: Vec<String>,
        derive: bool,
    },
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    command: VerifyCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    let session_id = std::env::var(gwt_agent::GWT_SESSION_ID_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            SpecOpsError::from(ApiError::Unexpected(
                "verify.* requires GWT_SESSION_ID to bind the record to the session".to_string(),
            ))
        })?;
    match command {
        VerifyCommand::Plan { commands, derive } => {
            let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
            let (commands, plan) = if derive {
                if !commands.is_empty() {
                    return Err(SpecOpsError::from(ApiError::Unexpected(
                        "verify.plan takes either params.derive:true or explicit params.commands, not both"
                            .to_string(),
                    )));
                }
                let (derived_plan, plan) = derive_and_register_plan(&worktree, &session_id)
                    .map_err(|err| SpecOpsError::from(ApiError::Unexpected(err)))?;
                out.push_str(&format!(
                    "verify: derived matrix from changed surfaces [{}]\n",
                    derived_plan.surfaces.join(", ")
                ));
                for command in &derived_plan.commands {
                    out.push_str(&format!("  - {command}\n"));
                }
                (derived_plan.commands, plan)
            } else {
                if commands.is_empty() {
                    return Err(SpecOpsError::from(ApiError::Unexpected(
                        "verify.plan requires at least one command (or params.derive:true)"
                            .to_string(),
                    )));
                }
                let plan = register_plan(&worktree, &session_id, commands.clone(), false)
                    .map_err(|err| SpecOpsError::from(ApiError::Network(err.to_string())))?;
                (commands, plan)
            };
            out.push_str(&format!(
                "verify: plan registered — {count} command(s) for session {session_id} (owner {owner}{derived_note})\n",
                count = commands.len(),
                owner = plan
                    .owner_number
                    .map(|n| format!("#{n}"))
                    .unwrap_or_else(|| "none".to_string()),
                derived_note = if plan.derived { ", derived" } else { "" },
            ));
            Ok(0)
        }
        VerifyCommand::Run { commands } => {
            let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
            let (record, transcript) = run_verification(&worktree, &session_id, &commands)
                .map_err(|err| SpecOpsError::from(ApiError::Unexpected(err)))?;
            out.push_str(&transcript);
            out.push_str(&format!(
                "verify: {status} — record {id} ({count} command(s), owner {owner})\n",
                status = if record.all_passed { "PASS" } else { "FAIL" },
                id = record.record_id,
                count = record.commands.len(),
                owner = record
                    .owner_number
                    .map(|n| format!("#{n}"))
                    .unwrap_or_else(|| "none".to_string()),
            ));
            Ok(if record.all_passed { 0 } else { 1 })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::test_support::{path_str, run_git, WorkEventSettlementGitFixture};
    use gwt_core::test_support::ScopedEnvVar;

    fn assert_work_event_refusal(
        decision: WorkEventSettlementDecision,
        expected: WorkEventSettlementFailure,
    ) {
        match decision {
            WorkEventSettlementDecision::Refused { failure, .. } => {
                assert_eq!(failure, expected);
            }
            settled => panic!("expected {expected:?}, got {settled:?}"),
        }
    }

    #[test]
    fn work_event_settlement_accepts_pushed_event_log_contained_by_live_upstream() {
        let fixture = WorkEventSettlementGitFixture::new();

        let decision = probe_work_event_settlement(&fixture.repo);

        assert!(
            matches!(decision, WorkEventSettlementDecision::Settled { .. }),
            "{decision:?}"
        );
    }

    #[test]
    fn work_event_settlement_rejects_staged_unstaged_untracked_and_deleted_event_log() {
        let staged = WorkEventSettlementGitFixture::new();
        staged.append_event("staged");
        run_git(&staged.repo, &["add", ".gwt/work/events.jsonl"]);
        assert_work_event_refusal(
            probe_work_event_settlement(&staged.repo),
            WorkEventSettlementFailure::Dirty(WorkEventPathState::Staged),
        );

        let unstaged = WorkEventSettlementGitFixture::new();
        unstaged.append_event("unstaged");
        assert_work_event_refusal(
            probe_work_event_settlement(&unstaged.repo),
            WorkEventSettlementFailure::Dirty(WorkEventPathState::Unstaged),
        );

        let untracked = WorkEventSettlementGitFixture::new();
        run_git(
            &untracked.repo,
            &["rm", "--quiet", "--cached", ".gwt/work/events.jsonl"],
        );
        run_git(
            &untracked.repo,
            &["commit", "--quiet", "-m", "test: untrack events"],
        );
        untracked.push();
        assert_work_event_refusal(
            probe_work_event_settlement(&untracked.repo),
            WorkEventSettlementFailure::Dirty(WorkEventPathState::Untracked),
        );

        let deleted = WorkEventSettlementGitFixture::new();
        fs::remove_file(deleted.repo.join(".gwt/work/events.jsonl")).unwrap();
        assert_work_event_refusal(
            probe_work_event_settlement(&deleted.repo),
            WorkEventSettlementFailure::Dirty(WorkEventPathState::Deleted),
        );
    }

    #[test]
    fn work_event_settlement_rejects_committed_but_unpushed_event_log() {
        let fixture = WorkEventSettlementGitFixture::new();
        fixture.append_event("committed");
        fixture.commit_events();

        assert_work_event_refusal(
            probe_work_event_settlement(&fixture.repo),
            WorkEventSettlementFailure::UnpushedHead,
        );

        fixture.push();
        assert!(matches!(
            probe_work_event_settlement(&fixture.repo),
            WorkEventSettlementDecision::Settled { .. }
        ));
    }

    #[test]
    fn work_event_settlement_rejects_event_log_missing_from_head() {
        let fixture = WorkEventSettlementGitFixture::new();
        run_git(&fixture.repo, &["rm", "--quiet", ".gwt/work/events.jsonl"]);
        run_git(
            &fixture.repo,
            &["commit", "--quiet", "-m", "test: remove settlement log"],
        );
        fixture.push();

        assert_work_event_refusal(
            probe_work_event_settlement(&fixture.repo),
            WorkEventSettlementFailure::MissingEventInHead,
        );
    }

    #[test]
    fn work_event_settlement_rejects_missing_upstream_and_remote_failures() {
        let missing_upstream = WorkEventSettlementGitFixture::new();
        run_git(&missing_upstream.repo, &["branch", "--unset-upstream"]);
        assert_work_event_refusal(
            probe_work_event_settlement(&missing_upstream.repo),
            WorkEventSettlementFailure::MissingUpstream,
        );

        let missing_ref = WorkEventSettlementGitFixture::new();
        run_git(
            &missing_ref.repo,
            &["push", "--quiet", "origin", "--delete", "work/settlement"],
        );
        assert_work_event_refusal(
            probe_work_event_settlement(&missing_ref.repo),
            WorkEventSettlementFailure::MissingRemoteRef,
        );

        let unreadable_remote = WorkEventSettlementGitFixture::new();
        fs::rename(
            &unreadable_remote.remote,
            unreadable_remote.remote.with_extension("gone"),
        )
        .unwrap();
        assert_work_event_refusal(
            probe_work_event_settlement(&unreadable_remote.repo),
            WorkEventSettlementFailure::RemoteReadback,
        );
    }

    #[test]
    fn work_event_settlement_rejects_diverged_upstream() {
        let fixture = WorkEventSettlementGitFixture::new();
        let peer = fixture.root().join("peer");
        run_git(
            fixture.root(),
            &[
                "clone",
                "--quiet",
                "--branch",
                "work/settlement",
                path_str(&fixture.remote),
                path_str(&peer),
            ],
        );
        run_git(&peer, &["config", "user.name", "Settlement Peer"]);
        run_git(&peer, &["config", "user.email", "peer@example.com"]);
        fs::write(peer.join("remote-only.txt"), "remote\n").unwrap();
        run_git(&peer, &["add", "remote-only.txt"]);
        run_git(&peer, &["commit", "--quiet", "-m", "test: remote advance"]);
        run_git(&peer, &["push", "--quiet"]);

        assert_work_event_refusal(
            probe_work_event_settlement(&fixture.repo),
            WorkEventSettlementFailure::RemoteDiverged,
        );
    }

    #[test]
    fn work_event_settlement_fails_closed_on_git_status_errors() {
        let nongit = tempfile::tempdir().unwrap();
        assert_work_event_refusal(
            probe_work_event_settlement(nongit.path()),
            WorkEventSettlementFailure::GitStatus,
        );

        let corrupt = WorkEventSettlementGitFixture::new();
        fs::write(corrupt.repo.join(".git/index"), "not a git index").unwrap();
        assert_work_event_refusal(
            probe_work_event_settlement(&corrupt.repo),
            WorkEventSettlementFailure::GitStatus,
        );
    }

    #[test]
    fn work_event_settlement_uses_configured_non_origin_upstream() {
        let fixture = WorkEventSettlementGitFixture::new();
        let upstream = fixture.root().join("upstream.git");
        run_git(
            fixture.root(),
            &["init", "--bare", "--quiet", path_str(&upstream)],
        );
        run_git(
            &fixture.repo,
            &["remote", "add", "upstream", path_str(&upstream)],
        );
        run_git(
            &fixture.repo,
            &[
                "push",
                "--quiet",
                "--set-upstream",
                "upstream",
                "HEAD:refs/heads/work/settlement",
            ],
        );
        fs::rename(&fixture.remote, fixture.remote.with_extension("gone")).unwrap();

        assert!(matches!(
            probe_work_event_settlement(&fixture.repo),
            WorkEventSettlementDecision::Settled { remote, .. } if remote == "upstream"
        ));
    }

    #[test]
    fn work_event_settlement_is_independent_from_verification_fingerprint() {
        let fixture = WorkEventSettlementGitFixture::new();
        let clean_fingerprint = worktree_fingerprint(&fixture.repo);

        fs::write(fixture.repo.join("src.txt"), "v2\n").unwrap();
        assert_ne!(clean_fingerprint, worktree_fingerprint(&fixture.repo));
        assert!(matches!(
            probe_work_event_settlement(&fixture.repo),
            WorkEventSettlementDecision::Settled { .. }
        ));

        let dirty_source_fingerprint = worktree_fingerprint(&fixture.repo);
        fixture.append_event("verification-independent");
        assert_eq!(
            dirty_source_fingerprint,
            worktree_fingerprint(&fixture.repo),
            ".gwt bookkeeping must remain excluded from verification freshness"
        );
        assert_work_event_refusal(
            probe_work_event_settlement(&fixture.repo),
            WorkEventSettlementFailure::Dirty(WorkEventPathState::Unstaged),
        );
    }

    #[test]
    fn work_event_settlement_obligation_roundtrips_in_trusted_store() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let fixture = WorkEventSettlementGitFixture::new();
        fixture.append_event("terminal-update");

        let opened = open_work_event_settlement_obligation(&fixture.repo, "session-a").unwrap();

        assert_eq!(opened.status, WorkEventSettlementStatus::Unsettled);
        assert!(opened.obligation_open);
        assert_eq!(opened.session_id, "session-a");
        assert_eq!(opened.event_path, ".gwt/work/events.jsonl");
        assert_eq!(
            load_work_event_settlement(&fixture.repo).unwrap(),
            Some(opened)
        );
        assert!(
            !fixture
                .repo
                .join(".gwt/skill-state/work-event-settlement.json")
                .exists(),
            "settlement obligation must stay machine-local"
        );
    }

    #[test]
    fn work_event_settlement_obligation_requires_exact_session_worktree_and_event_state() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let fixture = WorkEventSettlementGitFixture::new();
        fixture.append_event("terminal-update");
        let opened =
            open_work_event_settlement_obligation(&fixture.repo.join(".gwt/work"), "session-a")
                .unwrap();
        assert_eq!(
            Path::new(&opened.worktree),
            dunce::canonicalize(&fixture.repo).unwrap()
        );

        let wrong_session =
            require_work_event_settlement(&fixture.repo, "session-b", "execution.complete")
                .unwrap_err();
        assert_eq!(
            wrong_session.failure,
            WorkEventSettlementGateFailure::SessionMismatch
        );

        fixture.append_event("late-update");
        let changed =
            require_work_event_settlement(&fixture.repo, "session-a", "execution.complete")
                .unwrap_err();
        assert_eq!(
            changed.failure,
            WorkEventSettlementGateFailure::EventStateChanged
        );
        assert!(
            load_work_event_settlement(&fixture.repo)
                .unwrap()
                .unwrap()
                .obligation_open,
            "a mismatched exact event state must not settle the obligation"
        );
    }

    #[test]
    fn work_event_settlement_obligation_settles_only_after_live_push_readback() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let fixture = WorkEventSettlementGitFixture::new();
        fixture.append_event("terminal-update");
        open_work_event_settlement_obligation(&fixture.repo, "session-a").unwrap();

        let dirty = require_work_event_settlement(&fixture.repo, "session-a", "execution.complete")
            .unwrap_err();
        assert_eq!(
            dirty.failure,
            WorkEventSettlementGateFailure::Delivery(WorkEventSettlementFailure::Dirty(
                WorkEventPathState::Unstaged
            ))
        );
        fixture.commit_events();
        let commit_only =
            require_work_event_settlement(&fixture.repo, "session-a", "execution.complete")
                .unwrap_err();
        assert_eq!(
            commit_only.failure,
            WorkEventSettlementGateFailure::Delivery(WorkEventSettlementFailure::UnpushedHead)
        );

        fixture.push();
        let settled =
            require_work_event_settlement(&fixture.repo, "session-a", "execution.complete")
                .unwrap();
        assert_eq!(settled.status, WorkEventSettlementStatus::Settled);
        assert!(!settled.obligation_open);
        assert!(settled.settled_at.is_some());
        assert_eq!(
            load_work_event_settlement(&fixture.repo).unwrap(),
            Some(settled)
        );
    }

    #[test]
    fn work_event_settlement_gate_revalidates_live_remote_after_persisted_settlement() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let fixture = WorkEventSettlementGitFixture::new();
        let first = require_work_event_settlement(&fixture.repo, "session-a", "pr.create").unwrap();
        assert_eq!(first.status, WorkEventSettlementStatus::Settled);

        fs::rename(&fixture.remote, fixture.remote.with_extension("gone")).unwrap();
        let error =
            require_work_event_settlement(&fixture.repo, "session-a", "pr.create").unwrap_err();
        assert_eq!(
            error.failure,
            WorkEventSettlementGateFailure::Delivery(WorkEventSettlementFailure::RemoteReadback)
        );
        assert_eq!(
            load_work_event_settlement(&fixture.repo)
                .unwrap()
                .unwrap()
                .status,
            WorkEventSettlementStatus::Unsettled
        );
    }

    /// Register a plan for the commands, then run them (the standard
    /// T-130-lite flow used everywhere Fresh evidence is needed).
    fn plan_and_run(
        worktree: &Path,
        session: &str,
        commands: &[String],
    ) -> (VerificationRunRecord, String) {
        let owner_number = crate::cli::execution_state::load(worktree)
            .ok()
            .flatten()
            .map(|record| record.owner_number);
        save_plan(
            worktree,
            &VerificationPlanRecord {
                session_id: session.to_string(),
                owner_number,
                commands: commands.to_vec(),
                derived: false,
                worktree_fingerprint: String::new(),
                created_at: Utc::now(),
                content_hash: String::new(),
            },
        )
        .unwrap();
        run_verification(worktree, session, commands).unwrap()
    }

    fn passing_record(session: &str, fingerprint: &str) -> VerificationRunRecord {
        VerificationRunRecord {
            record_id: "vr-test".to_string(),
            session_id: session.to_string(),
            owner_number: Some(3248),
            worktree_fingerprint: fingerprint.to_string(),
            commands: vec![VerificationCommandResult {
                command: "git --version".to_string(),
                exit_code: 0,
            }],
            all_passed: true,
            started_at: Some(Utc::now()),
            created_at: Utc::now(),
            plan_covered: true,
            planned_missing: Vec::new(),
            verification_plan_hash: String::new(),
            plan_derived: false,
            content_hash: String::new(),
        }
    }

    // P9b (T-174 core): the repo-scoped trusted copy wins over a forged
    // worktree mirror — for both the run record and the registered plan.
    #[test]
    fn trusted_copies_override_worktree_mirror_edits() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());

        let mut failing = passing_record("sess-1", "fp-1");
        failing.all_passed = false;
        save(dir.path(), &failing).unwrap();
        // Forge an all-passing mirror with a valid integrity hash.
        let mut forged = passing_record("sess-1", "fp-1");
        forged.content_hash = compute_content_hash(&forged);
        let serialized = serde_json::to_vec_pretty(&forged).unwrap();
        gwt_github::cache::write_atomic(&state_path(dir.path()), &serialized).unwrap();
        assert!(!load(dir.path()).unwrap().unwrap().all_passed);

        let plan = VerificationPlanRecord {
            session_id: "sess-1".to_string(),
            owner_number: Some(3248),
            commands: vec!["cargo test -p gwt --lib".to_string()],
            derived: false,
            worktree_fingerprint: String::new(),
            created_at: Utc::now(),
            content_hash: String::new(),
        };
        save_plan(dir.path(), &plan).unwrap();
        // Forge a trivial (empty-matrix) plan in the mirror.
        let mut forged_plan = plan.clone();
        forged_plan.commands = vec!["git --version".to_string()];
        forged_plan.content_hash = compute_plan_hash(&forged_plan);
        let serialized = serde_json::to_vec_pretty(&forged_plan).unwrap();
        gwt_github::cache::write_atomic(&plan_state_path(dir.path()), &serialized).unwrap();
        assert_eq!(
            load_plan(dir.path()).unwrap().unwrap().commands,
            vec!["cargo test -p gwt --lib".to_string()]
        );
    }

    // P9b: mirror-only records/plans (pre-P9b) still load as legacy fallback.
    #[test]
    fn mirror_only_records_load_as_legacy_fallback() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());

        let mut legacy = passing_record("sess-legacy", "fp-legacy");
        legacy.content_hash = compute_content_hash(&legacy);
        let serialized = serde_json::to_vec_pretty(&legacy).unwrap();
        gwt_github::cache::write_atomic(&state_path(dir.path()), &serialized).unwrap();
        assert_eq!(load(dir.path()).unwrap().unwrap().session_id, "sess-legacy");
    }

    // P9b: in a managed worktree (trusted ECR exists from launch) a
    // mirror-only record or plan is NOT evidence — before the first real
    // `verify.run` the mirror must not become authoritative by default.
    #[test]
    fn managed_worktree_refuses_mirror_only_records() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvVar::set("HOME", home.path());
        let _userprofile = ScopedEnvVar::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());

        // Launch materialization writes the trusted ECR copy.
        crate::cli::execution_state::materialize_at_launch(
            dir.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Spec,
            3248,
            "sess-1",
            "$gwt-execute",
            false,
        )
        .unwrap();

        // Forge an all-passing mirror-only run record with a valid hash.
        let mut forged = passing_record("sess-1", "fp-1");
        forged.content_hash = compute_content_hash(&forged);
        let serialized = serde_json::to_vec_pretty(&forged).unwrap();
        gwt_github::cache::write_atomic(&state_path(dir.path()), &serialized).unwrap();
        assert_eq!(load(dir.path()).unwrap(), None);

        // Same for a forged trivial plan.
        let mut forged_plan = VerificationPlanRecord {
            session_id: "sess-1".to_string(),
            owner_number: Some(3248),
            commands: vec!["git --version".to_string()],
            derived: false,
            worktree_fingerprint: String::new(),
            created_at: Utc::now(),
            content_hash: String::new(),
        };
        forged_plan.content_hash = compute_plan_hash(&forged_plan);
        let serialized = serde_json::to_vec_pretty(&forged_plan).unwrap();
        gwt_github::cache::write_atomic(&plan_state_path(dir.path()), &serialized).unwrap();
        assert_eq!(load_plan(dir.path()).unwrap(), None);
    }

    #[test]
    fn split_command_line_handles_quotes_and_rejects_shell_operators() {
        assert_eq!(
            split_command_line("cargo test -p gwt --lib").unwrap(),
            vec!["cargo", "test", "-p", "gwt", "--lib"]
        );
        assert_eq!(
            split_command_line(r#"git commit -m "two words""#).unwrap(),
            vec!["git", "commit", "-m", "two words"]
        );
        assert_eq!(
            split_command_line("echo 'single quoted arg'").unwrap(),
            vec!["echo", "single quoted arg"]
        );
        assert!(split_command_line("cargo test && cargo fmt").is_err());
        assert!(split_command_line("cargo test | tail").is_err());
        assert!(split_command_line("").is_err());
        assert!(split_command_line("echo \"unbalanced").is_err());
        // Quoted operator literals are deliberate arguments, not shell syntax.
        assert_eq!(
            split_command_line(r#"rg "&&" crates/"#).unwrap(),
            vec!["rg", "&&", "crates/"]
        );
        assert_eq!(
            split_command_line("grep ';' config.toml").unwrap(),
            vec!["grep", ";", "config.toml"]
        );
    }

    // Spawn failures are recorded as failed results, never dropped runs.
    #[test]
    fn spawn_failure_is_recorded_as_failed_result() {
        let dir = tempfile::tempdir().unwrap();
        let (record, transcript) = run_verification(
            dir.path(),
            "sess-1",
            &[
                "git --version".to_string(),
                "definitely-not-a-real-binary-xyz --flag".to_string(),
            ],
        )
        .unwrap();
        assert!(!record.all_passed);
        assert_eq!(record.commands.len(), 2);
        assert_eq!(record.commands[1].exit_code, -1);
        assert!(transcript.contains("spawn error"), "{transcript}");
        assert!(load(dir.path()).unwrap().is_some(), "record must persist");
    }

    #[test]
    fn record_roundtrips_and_missing_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()).unwrap(), None);
        let record = VerificationRunRecord {
            record_id: "vrr-test".to_string(),
            session_id: "sess-1".to_string(),
            owner_number: Some(3248),
            worktree_fingerprint: "abc".to_string(),
            commands: vec![VerificationCommandResult {
                command: "git --version".to_string(),
                exit_code: 0,
            }],
            all_passed: true,
            started_at: Some(Utc::now()),
            created_at: Utc::now(),
            plan_covered: true,
            planned_missing: Vec::new(),
            verification_plan_hash: String::new(),
            plan_derived: false,
            content_hash: String::new(),
        };
        save(dir.path(), &record).unwrap();
        let loaded = load(dir.path()).unwrap().unwrap();
        assert!(integrity_ok(&loaded));
        assert!(!loaded.content_hash.is_empty());
        let mut normalized = loaded.clone();
        normalized.content_hash = String::new();
        assert_eq!(normalized, record);
    }

    // T-110: verify.run executes real commands, records exit codes, and the
    // record is written even when a command fails.
    #[test]
    fn run_verification_records_pass_and_fail() {
        let dir = tempfile::tempdir().unwrap();
        let (record, transcript) =
            run_verification(dir.path(), "sess-1", &["git --version".to_string()]).unwrap();
        assert!(record.all_passed, "{transcript}");
        assert_eq!(record.commands[0].exit_code, 0);
        assert_eq!(record.session_id, "sess-1");

        let (record, _) = run_verification(
            dir.path(),
            "sess-1",
            &[
                "git --version".to_string(),
                "git definitely-not-a-subcommand".to_string(),
            ],
        )
        .unwrap();
        assert!(!record.all_passed);
        assert_eq!(record.commands.len(), 2);
        assert_ne!(record.commands[1].exit_code, 0);
        // Latest record persisted.
        assert!(!load(dir.path()).unwrap().unwrap().all_passed);
    }

    // FR-198: canonical plan writes and the final verification-record commit
    // share the owner write lease with execution transitions. Contention is
    // an explicit retry, never last-writer-wins.
    #[test]
    fn verification_writers_refuse_with_retry_while_owner_lease_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().to_path_buf();
        let (acquired_tx, acquired_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            crate::cli::trusted_store::with_write_lease(&worktree, || {
                acquired_tx.send(()).unwrap();
                let _ = release_rx.recv_timeout(std::time::Duration::from_secs(10));
                Ok(())
            })
            .unwrap();
        });
        acquired_rx.recv().unwrap();

        let plan_result = save_plan(
            dir.path(),
            &VerificationPlanRecord {
                session_id: "sess-1".to_string(),
                owner_number: None,
                commands: vec!["git --version".to_string()],
                derived: true,
                worktree_fingerprint: String::new(),
                created_at: Utc::now(),
                content_hash: String::new(),
            },
        );
        let run_result = run_verification(dir.path(), "sess-1", &["git --version".to_string()]);
        release_tx.send(()).unwrap();
        holder.join().unwrap();

        let plan_error = plan_result.expect_err("plan writer must contend on owner lease");
        assert!(plan_error.to_string().contains("retry"), "{plan_error}");
        let run_error = run_result.expect_err("run commit must contend on owner lease");
        assert!(run_error.contains("retry"), "{run_error}");
    }

    // T-111/FR-036: evidence evaluation rejects missing, cross-session,
    // wrong-owner, and failing records; accepts a fresh matching one.
    #[test]
    fn evaluate_evidence_covers_rejection_matrix() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::MissingRecord
        );

        let (_, _) = plan_and_run(dir.path(), "sess-1", &["git --version".to_string()]);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );
        assert_eq!(
            evaluate_evidence(dir.path(), "other", None),
            EvidenceStatus::WrongSession
        );
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", Some(3248)),
            EvidenceStatus::WrongOwner,
            "record without owner must not satisfy an owned execution"
        );

        // Failing run never satisfies.
        run_verification(
            dir.path(),
            "sess-1",
            &["git definitely-not-a-subcommand".to_string()],
        )
        .unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Failing
        );
    }

    // Owner binding comes from the Execution Control Record at run time.
    #[test]
    fn run_verification_binds_owner_from_execution_record() {
        let dir = tempfile::tempdir().unwrap();
        crate::cli::execution_state::materialize_at_launch(
            dir.path(),
            crate::cli::execution_state::ExecutionOwnerKind::Issue,
            3248,
            "sess-1",
            "launch",
            false,
        )
        .unwrap();
        let (record, _) = plan_and_run(dir.path(), "sess-1", &["git --version".to_string()]);
        assert_eq!(record.owner_number, Some(3248));
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", Some(3248)),
            EvidenceStatus::Fresh
        );
    }

    // Freshness: a tracked-file change after the run invalidates evidence,
    // while .gwt/ bookkeeping churn does not.
    #[test]
    fn fingerprint_staleness_tracks_source_changes_not_gwt_bookkeeping() {
        let dir = tempfile::tempdir().unwrap();
        let init = |args: &[&str]| {
            let status = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        init(&["init", "-q"]);
        init(&["config", "user.email", "t@example.com"]);
        init(&["config", "user.name", "t"]);
        std::fs::write(dir.path().join("src.txt"), "v1").unwrap();
        init(&["add", "."]);
        init(&["commit", "-qm", "init"]);

        plan_and_run(dir.path(), "sess-1", &["git --version".to_string()]);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );

        // .gwt bookkeeping churn does not invalidate evidence.
        std::fs::create_dir_all(dir.path().join(".gwt")).unwrap();
        std::fs::write(dir.path().join(".gwt/events.jsonl"), "{}").unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );

        // A tracked source change does.
        std::fs::write(dir.path().join("src.txt"), "v2").unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::StaleFingerprint
        );

        // Content-level staleness (FR-036): re-verify on the dirty state,
        // then edit the SAME already-dirty file again — porcelain output is
        // unchanged but the content differs, so evidence must go stale.
        plan_and_run(dir.path(), "sess-1", &["git --version".to_string()]);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );
        std::fs::write(dir.path().join("src.txt"), "v3-same-status-new-content").unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::StaleFingerprint,
            "edits to already-dirty files must invalidate evidence"
        );

        // Same for a new file inside an already-untracked directory.
        std::fs::create_dir_all(dir.path().join("newdir")).unwrap();
        std::fs::write(dir.path().join("newdir/a.txt"), "a").unwrap();
        plan_and_run(dir.path(), "sess-1", &["git --version".to_string()]);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );
        std::fs::write(dir.path().join("newdir/b.txt"), "b").unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::StaleFingerprint,
            "new files inside untracked directories must invalidate evidence"
        );
    }

    // T-130-lite: evidence requires a registered plan and a covering run.
    #[test]
    fn plan_coverage_gates_freshness() {
        let dir = tempfile::tempdir().unwrap();

        // No plan registered — a passing run is still not Fresh.
        run_verification(dir.path(), "sess-1", &["git --version".to_string()]).unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::PlanNotCovered
        );

        // Plan with two commands; running only one is not covered.
        save_plan(
            dir.path(),
            &VerificationPlanRecord {
                session_id: "sess-1".to_string(),
                owner_number: None,
                commands: vec!["git --version".to_string(), "git --exec-path".to_string()],
                derived: false,
                worktree_fingerprint: String::new(),
                created_at: Utc::now(),
                content_hash: String::new(),
            },
        )
        .unwrap();
        let (record, transcript) =
            run_verification(dir.path(), "sess-1", &["git --version".to_string()]).unwrap();
        assert!(!record.plan_covered, "{transcript}");
        assert_eq!(record.planned_missing, vec!["git --exec-path"]);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::PlanNotCovered
        );

        // Running the full plan (superset allowed) is covered and Fresh.
        let (record, _) = run_verification(
            dir.path(),
            "sess-1",
            &[
                "git --version".to_string(),
                "git --exec-path".to_string(),
                "git --html-path".to_string(),
            ],
        )
        .unwrap();
        assert!(record.plan_covered);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );

        // Another session's plan does not count for this session's run.
        save_plan(
            dir.path(),
            &VerificationPlanRecord {
                session_id: "sess-other".to_string(),
                owner_number: None,
                commands: vec!["git --version".to_string()],
                derived: false,
                worktree_fingerprint: String::new(),
                created_at: Utc::now(),
                content_hash: String::new(),
            },
        )
        .unwrap();
        let (record, _) =
            run_verification(dir.path(), "sess-1", &["git --version".to_string()]).unwrap();
        assert!(!record.plan_covered);
    }

    // FR-195 / AS-177: Fresh evidence is bound to the exact plan snapshot
    // used by the run. Re-registering any plan invalidates the old run.
    #[test]
    fn evidence_rejects_plan_replacement_after_run() {
        let dir = tempfile::tempdir().unwrap();
        let commands = vec!["git --version".to_string()];
        save_plan(
            dir.path(),
            &VerificationPlanRecord {
                session_id: "sess-1".to_string(),
                owner_number: None,
                commands: commands.clone(),
                derived: true,
                worktree_fingerprint: String::new(),
                created_at: Utc::now(),
                content_hash: String::new(),
            },
        )
        .unwrap();
        let (run, _) = run_verification(dir.path(), "sess-1", &commands).unwrap();
        assert!(run.plan_covered);
        assert!(run.plan_derived);
        assert!(!run.verification_plan_hash.is_empty());
        assert!(run
            .started_at
            .is_some_and(|started| started <= run.created_at));
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );

        save_plan(
            dir.path(),
            &VerificationPlanRecord {
                session_id: "sess-1".to_string(),
                owner_number: None,
                commands: vec!["git --exec-path".to_string()],
                derived: true,
                worktree_fingerprint: String::new(),
                created_at: Utc::now(),
                content_hash: String::new(),
            },
        )
        .unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::PlanChanged
        );
    }

    // FR-195: a derived matrix belongs to the exact change set from which it
    // was derived. Adding a new surface after plan registration must not let
    // the old matrix bind itself to the newer run fingerprint.
    #[test]
    fn derived_plan_rejects_worktree_drift_before_run() {
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let commands = vec!["git --version".to_string()];
        save_plan(
            dir.path(),
            &VerificationPlanRecord {
                session_id: "sess-1".to_string(),
                owner_number: None,
                commands: commands.clone(),
                derived: true,
                worktree_fingerprint: String::new(),
                created_at: Utc::now(),
                content_hash: String::new(),
            },
        )
        .unwrap();
        fs::write(dir.path().join("new-rust-surface.rs"), "fn added() {}\n").unwrap();

        let (run, _) = run_verification(dir.path(), "sess-1", &commands).unwrap();
        assert!(
            !run.plan_covered,
            "a drifted derived plan must be invalidated"
        );
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::PlanChanged
        );
    }

    // verify.run command surface: session binding is required.
    #[test]
    fn verify_run_op_requires_session() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvVar::unset(gwt_agent::GWT_SESSION_ID_ENV);
        let dir = tempfile::tempdir().unwrap();
        let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
        let err = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(VerifyCommand::Run {
                commands: vec!["git --version".to_string()],
            }),
        )
        .expect_err("missing GWT_SESSION_ID must fail");
        assert!(err.to_string().contains("GWT_SESSION_ID"), "{err}");
    }
}
