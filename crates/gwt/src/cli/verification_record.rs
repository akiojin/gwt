//! Verification Run Records (SPEC-3248 P8b, T-110/T-111, FR-035/FR-036).
//!
//! Completion gates must consume **tool-generated** verification evidence,
//! not agent prose. The `verify.run` JSON operation makes gwtd itself the
//! trusted executor: it runs the given verification commands in the worktree,
//! captures each exit code, and writes a [`VerificationRunRecord`] bound to
//! the session, the linked owner (from the Execution Control Record when
//! present), and a content-level worktree fingerprint (normalized HEAD + `git diff
//! HEAD` + untracked file contents, `.gwt/` bookkeeping excluded; a run
//! during which the worktree changed is self-invalidated). `execution.complete` and the PR handoff
//! operations then accept only a fresh record for the same
//! session/owner/fingerprint: either every command passed, or every raw
//! failure carries the typed owner/base/PR quarantine proof. Handwritten
//! claims, stale runs, cross-session records, and untyped failures are
//! rejected (FR-036).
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
    collections::BTreeSet,
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use gwt_agent::session::ExecutionBindingIdentity;
use gwt_core::timestamp::UtcTimestamp;
use gwt_github::{
    client::{ApiError, FetchResult, IssueClient},
    IssueNumber, SpecOpsError,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::delivery_paths::{classify_path, DeliveryPath, BOOKKEEPING_GIT_EXCLUDE};
use super::verification_lease::admission::VerificationError;
use super::CliEnv;
use crate::cli::execution_state;

/// Worktree-relative path of the latest verification run record's mirror
/// (the authoritative copy lives in the repo-scoped trusted store, P9b).
pub const VERIFICATION_RUN_STATE_RELATIVE: &str = ".gwt/skill-state/verification-run.json";

/// Cap on the per-command output tail echoed back through the envelope.
const OUTPUT_TAIL_LIMIT: usize = 8 * 1024;

mod admission_resume;
pub mod cancellation;
pub mod continuation;
pub mod driver;
pub mod headed_e2e;
pub(crate) mod interactive_process;
pub mod interruption;
pub mod measurement;
pub mod nextest;
mod node_runtime;
pub mod wire;

/// Additive fields are preserved and hash-covered independently of the
/// reader's typed schema. Incompatible meanings require a version bump.
pub const VERIFICATION_FORMAT_VERSION: u32 = 1;

/// Per-command lease provenance; absent for Light commands and old records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandAdmission {
    pub lease_id: String,
    pub queue_wait_ms: u64,
}

/// Complete sanitized command output. Offsets and hashes describe the saved
/// UTF-8 bytes, before the bounded tail's truncation marker is added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationOutputStream {
    pub stream: String,
    pub path: String,
    pub sha256: String,
    pub bytes: usize,
    pub tail_start_byte: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCommandResult {
    pub command: String,
    pub exit_code: i32,
    /// Bounded stdout/stderr tail retained only when the command fails.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output_tail: String,
    /// Diagnostic artifacts for both PASS and FAIL; absent on legacy records.
    /// A nonzero tail_start_byte records exactly which prefix was truncated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_streams: Vec<VerificationOutputStream>,
    /// Measured by the command-local Playwright reporter, never by PR prose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headed_e2e: Option<headed_e2e::HeadedE2eEvidence>,
    /// Fresh command-local JUnit artifact and measured slowest tests (#4822).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nextest: Option<nextest::NextestEvidence>,
    /// The signal that killed the command from outside (Issue #4528). Such a
    /// command reports `exit_code: -1` like a spawn failure does, but it says
    /// nothing about the code under test, so it is counted apart from FAIL.
    /// It never turns the command into a pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminated_by_signal: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission: Option<CommandAdmission>,
    /// Native Job/CPU observations for performance commands (#5816).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement: Option<measurement::Evidence>,
}

/// The signal that ended a process, when one did (Issue #4528).
pub(crate) fn terminating_signal(status: std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        std::os::unix::process::ExitStatusExt::signal(&status)
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

/// How a run's commands ended, with external interruption kept apart from
/// failure so a killed run is not mistaken for broken code (Issue #4528).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct RunOutcomeCounts {
    pub passed: usize,
    pub failed: usize,
    pub interrupted: usize,
    pub environment_incompatible: usize,
}

impl RunOutcomeCounts {
    pub(crate) fn of(commands: &[VerificationCommandResult]) -> Self {
        let mut counts = Self::default();
        for command in commands {
            if command
                .measurement
                .as_ref()
                .is_some_and(measurement::Evidence::incompatible)
            {
                counts.environment_incompatible += 1;
            } else if command.terminated_by_signal.is_some() {
                counts.interrupted += 1;
            } else if command.exit_code == 0 {
                counts.passed += 1;
            } else {
                counts.failed += 1;
            }
        }
        counts
    }

    pub(crate) fn summary(&self) -> String {
        let mut summary = format!(
            "verify: outcome — {} passed, {} failed, {} interrupted by external signal\n",
            self.passed, self.failed, self.interrupted
        );
        if self.environment_incompatible > 0 {
            summary.push_str(&format!(
                "verify: {} environment incompatible\n",
                self.environment_incompatible
            ));
        }
        summary
    }
}

/// The run's headline status. `INTERRUPTED` is reported only when every
/// command that did not pass was killed from outside; any real failure keeps
/// the run a `FAIL`. A passing subset of a registered plan is not `PASS`.
pub(crate) fn run_status_label(
    all_passed: bool,
    registered_plan_uncovered: bool,
    quarantined: bool,
    commands: &[VerificationCommandResult],
) -> &'static str {
    let counts = RunOutcomeCounts::of(commands);
    if counts.environment_incompatible > 0 && counts.failed == 0 {
        "ENVIRONMENT_INCOMPATIBLE"
    } else if all_passed && registered_plan_uncovered {
        "PLAN_NOT_COVERED"
    } else if all_passed {
        "PASS"
    } else if quarantined {
        "QUARANTINED"
    } else if counts.interrupted > 0 && counts.failed == 0 {
        "INTERRUPTED"
    } else {
        "FAIL"
    }
}

/// Plan-bound request to classify one exact Rust/libtest failure. The
/// trusted runner supplies every measured field; callers may only name the
/// test, its commands, and the durable owners that must be verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationQuarantineRequest {
    pub failed_command: String,
    pub test_identity: String,
    pub baseline_command: String,
    pub owner_issue: u64,
    /// PR that carries the typed marker. Omitted (zero) before the first PR
    /// exists (#7326): the marker is then bound to the `pr.create` body and
    /// every later gate re-reads it from the created PR.
    #[serde(default)]
    pub pr_number: u64,
}

impl VerificationQuarantineRequest {
    pub fn validate(&self) -> Result<(), String> {
        for (field, value) in [
            ("failed_command", self.failed_command.as_str()),
            ("test_identity", self.test_identity.as_str()),
            ("baseline_command", self.baseline_command.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(format!("verify quarantine {field} must not be empty"));
            }
        }
        if self.owner_issue == 0 {
            return Err("verify quarantine owner_issue must be greater than zero".to_string());
        }
        let failed_args = split_command_line(&self.failed_command)?;
        if failed_args.first().map(String::as_str) != Some("cargo")
            || failed_args.get(1).map(String::as_str) != Some("test")
        {
            return Err(
                "verify quarantine failed_command must be a direct `cargo test` command"
                    .to_string(),
            );
        }
        let failed_separator = failed_args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(failed_args.len());
        let selection = &failed_args[..failed_separator];
        let mut packages = Vec::new();
        let mut targets = Vec::new();
        let mut index = 2;
        while index < selection.len() {
            let arg = selection[index].as_str();
            match arg {
                "-p" | "--package" => {
                    let Some(value) = selection.get(index + 1) else {
                        return Err(
                            "verify quarantine package selector requires a value".to_string()
                        );
                    };
                    packages.push(value.as_str());
                    index += 2;
                    continue;
                }
                "--lib" => targets.push("lib".to_string()),
                "--bin" | "--test" | "--example" | "--bench" => {
                    let Some(value) = selection.get(index + 1) else {
                        return Err(
                            "verify quarantine target selector requires a value".to_string()
                        );
                    };
                    targets.push(format!("{arg}={value}"));
                    index += 2;
                    continue;
                }
                "--workspace" | "--all" | "--all-targets" | "--bins" | "--tests" | "--examples"
                | "--benches" | "--doc" => {
                    return Err(
                        "verify quarantine failed_command must select one package and one test executable"
                            .to_string(),
                    );
                }
                _ => {
                    if let Some(value) = arg.strip_prefix("--package=") {
                        packages.push(value);
                    } else if ["--bin=", "--test=", "--example=", "--bench="]
                        .iter()
                        .find_map(|prefix| arg.strip_prefix(prefix))
                        .is_some_and(|value| {
                            targets.push(arg.to_string());
                            value.is_empty()
                        })
                    {
                        return Err(
                            "verify quarantine target selector requires a value".to_string()
                        );
                    }
                }
            }
            index += 1;
        }
        if packages.len() != 1
            || packages[0].is_empty()
            || packages[0]
                .chars()
                .any(|ch| matches!(ch, '*' | '?' | '[' | ']'))
            || targets.len() != 1
        {
            return Err(
                "verify quarantine failed_command must select one exact package and one test executable (`--lib`, `--bin`, `--test`, `--example`, or `--bench`)"
                    .to_string(),
            );
        }
        if failed_args
            .iter()
            .any(|arg| arg == "--manifest-path" || arg.starts_with("--manifest-path="))
        {
            return Err(
                "verify quarantine does not allow --manifest-path because merge-base proof must run inside the isolated checkout"
                    .to_string(),
            );
        }
        let args = split_command_line(&self.baseline_command)?;
        let separator = args.iter().position(|arg| arg == "--").ok_or_else(|| {
            "verify quarantine baseline_command must include a libtest '--' separator".to_string()
        })?;
        if args.first().map(String::as_str) != Some("cargo")
            || args.get(1).map(String::as_str) != Some("test")
            || !args[..separator]
                .iter()
                .any(|arg| arg == self.test_identity.trim())
            || !args[separator + 1..].iter().any(|arg| arg == "--exact")
            || args.iter().any(|arg| arg == "--no-run")
        {
            return Err(
                "verify quarantine baseline_command must run the exact test_identity with `cargo test ... -- --exact`"
                    .to_string(),
            );
        }
        let mut expected = failed_args;
        let failed_separator = expected.iter().position(|arg| arg == "--");
        let already_exact = failed_separator.is_some_and(|separator| {
            expected[..separator]
                .iter()
                .any(|arg| arg == self.test_identity.trim())
                && expected[separator + 1..].iter().any(|arg| arg == "--exact")
        });
        if !already_exact {
            let insertion = failed_separator.unwrap_or(expected.len());
            expected.insert(insertion, self.test_identity.trim().to_string());
            if let Some(separator) = failed_separator {
                if !expected[separator + 2..].iter().any(|arg| arg == "--exact") {
                    expected.push("--exact".to_string());
                }
            } else {
                expected.push("--".to_string());
                expected.push("--exact".to_string());
            }
        }
        if args != expected {
            return Err(
                "verify quarantine baseline_command must preserve the failed_command package, target, feature, and runner selection exactly"
                    .to_string(),
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrQuarantineReferenceKind {
    Body,
    Comment,
    /// First-PR quarantine (#7326): the marker must appear in the body
    /// submitted to `pr.create`, then in the created PR for later gates.
    CreateBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrQuarantineReference {
    pub kind: PrQuarantineReferenceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<u64>,
    pub marker: String,
}

/// Fully measured quarantine evidence retained alongside the raw non-zero
/// command result. Its presence never rewrites `all_passed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedQuarantinedFailure {
    pub failed_command: String,
    pub test_identity: String,
    pub owner_issue: u64,
    pub head_sha: String,
    pub merge_base_sha: String,
    pub baseline_command: String,
    pub baseline_exit_code: i32,
    pub baseline_result_line: String,
    pub pr_number: u64,
    pub pr_reference: PrQuarantineReference,
}

/// Reference from one exact failing command to the immutable Board decision
/// that classified it for PR handoff. This never changes the command result
/// or `all_passed`; non-PR gates continue to consume raw evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationAdjudicationRef {
    pub board_entry_id: String,
    pub command: String,
    pub attached_at: UtcTimestamp,
}

/// One tool-generated verification run (T-110).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRunData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_version: Option<u32>,
    pub record_id: String,
    /// Exact continuation inputs and occurrence provenance (#5035). Omission
    /// preserves legacy hashes; legacy records are never resumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<continuation::Continuation>,
    /// Present only while a run is unfinished; omitted for legacy compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<interruption::RunLifecycle>,
    pub session_id: String,
    /// The reported human verification outcome, separate from automated test
    /// success. Omission remains unknown for existing records (Issue #4217).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_verification_result: Option<String>,
    /// Linked owner number copied from the Execution Control Record at run
    /// time (`None` for unlinked worktrees).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_number: Option<u64>,
    /// Exact generation/binding/head that produced this evidence. `None`
    /// remains readable only for pre-generation legacy executions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_binding: Option<ExecutionBindingIdentity>,
    /// First Heavy command's lease (legacy run-level provenance, Issue #4528).
    /// Each command also carries its own admission. `None` for Light-only
    /// runs and records written before this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_id: Option<String>,
    /// Worktree fingerprint at run time: normalized HEAD + tracked changes (see
    /// [`worktree_fingerprint`]). Completion recomputes and compares.
    pub worktree_fingerprint: String,
    /// Diagnostic provenance only; freshness still uses the full fingerprint.
    /// Omission preserves legacy record serialization and integrity hashes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_head: Option<String>,
    /// Windows driver image identity, including its embedded source commit.
    /// Omitted on other hosts so existing evidence hashes remain unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<driver::DriverProvenance>,
    pub commands: Vec<VerificationCommandResult>,
    pub all_passed: bool,
    /// Conditional dispositions for exact failures. Raw command exits and
    /// `all_passed` remain authoritative and are never rewritten.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_stored_failures"
    )]
    pub quarantined_failures: Vec<TypedQuarantinedFailure>,
    /// Integrity-covered Board references attached through
    /// `verify.adjudicate` and consumed only by `pr.ready`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adjudications: Vec<VerificationAdjudicationRef>,
    /// Timestamp captured before the verification commands start. Recovery
    /// requires this to be later than the terminal block, so a run that was
    /// merely committed after the block cannot be replayed as post-block
    /// evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<UtcTimestamp>,
    pub created_at: UtcTimestamp,
    /// T-130-lite: whether this run covered every command of the registered
    /// verification plan (`verify.plan`) for the same session/owner.
    #[serde(default)]
    pub plan_covered: bool,
    /// Planned commands the run did not execute (diagnostic for the gates).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planned_missing: Vec<String>,
    /// Requested commands never admitted or run because an earlier command
    /// already failed raw (Issue #5094). Such a run can never become Ready
    /// evidence; rerun the full registered matrix instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_after_failure: Vec<String>,
    /// Integrity hash of the exact verification-plan snapshot consumed by
    /// this run. Semantic identity is compared separately (#4707).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub verification_plan_hash: String,
    /// Immutable, integrity-covered input for semantic comparison and diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_plan_snapshot: Option<VerificationPlanRecord>,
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

pub type VerificationRunRecord = wire::WireRecord<VerificationRunData>;

impl VerificationRunRecord {
    pub fn headed_e2e_passed(&self) -> bool {
        headed_e2e_passed(&self.commands)
    }
}

fn headed_e2e_passed(commands: &[VerificationCommandResult]) -> bool {
    let mut dark = false;
    let mut light = false;
    for command in commands {
        if let Some(evidence) = &command.headed_e2e {
            if command.exit_code != 0 || !evidence.passed() {
                return false;
            }
            dark |= evidence.chromium_dark_passed > 0;
            light |= evidence.chromium_light_passed > 0;
        }
    }
    dark && light
}

/// Compute the integrity hash for a record (content with the hash emptied).
#[must_use]
pub fn compute_content_hash(record: &VerificationRunRecord) -> String {
    let mut canonical = record.clone();
    canonical.content_hash = String::new();
    if record.format_version.is_some() {
        return wire::canonical_hash(
            &serde_json::to_value(&canonical).expect("serializable record"),
        );
    }
    let bytes = {
        // Pre-versioned records used struct field order and omission rules.
        serde_json::to_vec(&canonical.data)
    }
    .expect("serializable record");
    format!("{:x}", Sha256::digest(&bytes))
}

/// True when the stored integrity hash matches the content (or the record is
/// a legacy pre-P9a record without one).
#[must_use]
pub fn integrity_ok(record: &VerificationRunRecord) -> bool {
    match record.format_version {
        None => {
            record.content_hash.is_empty() || record.content_hash == compute_content_hash(record)
        }
        Some(VERIFICATION_FORMAT_VERSION) => {
            !record.content_hash.is_empty() && record.content_hash == compute_content_hash(record)
        }
        Some(_) => false,
    }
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
pub struct VerificationPlanData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_version: Option<u32>,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_number: Option<u64>,
    /// Exact generation/binding/head for which this plan is authoritative.
    /// Legacy plans remain readable with `None`, but cannot authorize a
    /// generation-aware execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_binding: Option<ExecutionBindingIdentity>,
    pub commands: Vec<String>,
    /// Full T-130: the matrix was derived from changed surfaces instead of
    /// hand-picked (`verify.plan` with `params.derive:true`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub derived: bool,
    /// T-131 core Coverage Map: the surface classification the derived
    /// matrix covers (e.g. `rust(gwt,gwt-core)`, `skills`, `docs(2)`).
    /// Integrity-hash covered, so the coverage rationale is auditable and
    /// tamper-evident; empty for hand-picked plans. Acceptance-scenario
    /// (AS/FR) binding is T-131 full.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub surfaces: Vec<String>,
    /// Exact repo-relative files that verification commands are expected to
    /// generate. Only these paths are excluded from freshness fingerprints.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generated_outputs: Vec<String>,
    /// Exact typed quarantine requests registered before `verify.run`.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_stored_quarantines"
    )]
    pub quarantines: Vec<VerificationQuarantineRequest>,
    /// Content-level worktree fingerprint at plan registration. Derived
    /// matrices are valid only for this exact change set; a later surface
    /// change requires deriving and registering a new plan.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worktree_fingerprint: String,
    pub created_at: UtcTimestamp,
    /// Integrity hash (P9a convention).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_hash: String,
}

pub type VerificationPlanRecord = wire::WireRecord<VerificationPlanData>;

fn retain_stored_fields(value: &mut serde_json::Value, fields: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        object.retain(|key, _| fields.contains(&key.as_str()));
    }
}

// Quarantine inputs remain strict. Only the integrity-covered stored record
// projection ignores additive fields; WireRecord retains their original JSON.
fn deserialize_stored_quarantines<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<VerificationQuarantineRequest>, D::Error> {
    let mut values = Vec::<serde_json::Value>::deserialize(deserializer)?;
    for value in &mut values {
        retain_stored_fields(
            value,
            &[
                "failed_command",
                "test_identity",
                "baseline_command",
                "owner_issue",
                "pr_number",
            ],
        );
    }
    values
        .into_iter()
        .map(|value| serde_json::from_value(value).map_err(serde::de::Error::custom))
        .collect()
}

fn deserialize_stored_failures<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<TypedQuarantinedFailure>, D::Error> {
    let mut values = Vec::<serde_json::Value>::deserialize(deserializer)?;
    for value in &mut values {
        retain_stored_fields(
            value,
            &[
                "failed_command",
                "test_identity",
                "owner_issue",
                "head_sha",
                "merge_base_sha",
                "baseline_command",
                "baseline_exit_code",
                "baseline_result_line",
                "pr_number",
                "pr_reference",
            ],
        );
        if let Some(reference) = value.get_mut("pr_reference") {
            retain_stored_fields(reference, &["kind", "comment_id", "marker"]);
        }
    }
    values
        .into_iter()
        .map(|value| serde_json::from_value(value).map_err(serde::de::Error::custom))
        .collect()
}

/// Compute the integrity hash for a plan (content with the hash emptied).
#[must_use]
pub fn compute_plan_hash(plan: &VerificationPlanRecord) -> String {
    let mut canonical = plan.clone();
    canonical.content_hash = String::new();
    if plan.format_version.is_some() {
        return wire::canonical_hash(&serde_json::to_value(&canonical).expect("serializable plan"));
    }
    let bytes = serde_json::to_vec(&canonical.data).expect("serializable plan");
    format!("{:x}", Sha256::digest(&bytes))
}

/// Verification meaning excludes registration metadata, which remains protected
/// by `compute_plan_hash`. Keep this comparison shared by in-flight and delivery
/// checks; command order and all authority/coverage fields are significant.
fn changed_plan_fields(
    before: &VerificationPlanRecord,
    after: &VerificationPlanRecord,
) -> Vec<&'static str> {
    [
        ("commands", before.commands != after.commands),
        ("session_id", before.session_id != after.session_id),
        ("owner_number", before.owner_number != after.owner_number),
        (
            "execution_binding",
            before.execution_binding != after.execution_binding,
        ),
        ("derived", before.derived != after.derived),
        ("surfaces", before.surfaces != after.surfaces),
        (
            "generated_outputs",
            before.generated_outputs != after.generated_outputs,
        ),
        ("quarantines", before.quarantines != after.quarantines),
        (
            "format_version",
            before.format_version != after.format_version,
        ),
        (
            "unknown_fields",
            before.unknown_fields() != after.unknown_fields(),
        ),
    ]
    .into_iter()
    .filter_map(|(field, changed)| changed.then_some(field))
    .collect()
}

fn same_plan_meaning(before: &VerificationPlanRecord, after: &VerificationPlanRecord) -> bool {
    !before.content_hash.is_empty()
        && !after.content_hash.is_empty()
        && plan_integrity_ok(before)
        && plan_integrity_ok(after)
        && changed_plan_fields(before, after).is_empty()
}

/// True when the plan's stored integrity hash matches (or is legacy-empty).
#[must_use]
pub fn plan_integrity_ok(plan: &VerificationPlanRecord) -> bool {
    match plan.format_version {
        None => plan.content_hash.is_empty() || plan.content_hash == compute_plan_hash(plan),
        Some(VERIFICATION_FORMAT_VERSION) => {
            !plan.content_hash.is_empty() && plan.content_hash == compute_plan_hash(plan)
        }
        Some(_) => false,
    }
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
    let plan = decode_record(&contents, "plan")?;
    Ok(Some(plan))
}

/// Persist the plan atomically with a fresh integrity hash.
///
/// This low-level primitive remains available for internal evidence fixtures.
/// Caller-facing `verify.plan` dispatch goes through
/// `register_plan_for_caller`, which authenticates durable Session authority
/// before invoking the unleased writer.
pub fn save_plan(worktree: &Path, plan: &VerificationPlanRecord) -> io::Result<()> {
    crate::cli::trusted_store::with_write_lease(worktree, || {
        let mut plan = plan.clone();
        let (_, execution_binding) = current_execution_context(worktree)?;
        plan.execution_binding = execution_binding;
        plan.generated_outputs = validate_generated_outputs(worktree, &plan.generated_outputs)?;
        if plan.worktree_fingerprint.is_empty() {
            plan.worktree_fingerprint =
                worktree_fingerprint_excluding(worktree, &plan.generated_outputs)?;
        }
        save_plan_unleased(worktree, &plan).map(|_| ())
    })
}

fn save_plan_unleased(
    worktree: &Path,
    plan: &VerificationPlanRecord,
) -> io::Result<VerificationPlanRecord> {
    let mut plan = plan.clone();
    plan.content_hash = compute_plan_hash(&plan);
    // Old runs have no embedded snapshot to compare. Preserve their exact
    // plan on an idempotent registration, without modifying the run. Recovery
    // must still register a new post-block snapshot.
    if let (Ok(Some(previous)), Ok(Some(run))) = (load_plan(worktree), load(worktree)) {
        if run.verification_plan_snapshot.is_none()
            && same_plan_meaning(&previous, &plan)
            && previous.worktree_fingerprint == plan.worktree_fingerprint
            && crate::cli::execution_state::load(worktree)?.is_none_or(|execution| {
                execution.status != crate::cli::execution_state::ExecutionControlStatus::Blocked
            })
            && evaluate_evidence_snapshot(
                worktree,
                &plan.session_id,
                plan.owner_number,
                Some(&previous),
                &run,
            )
            .is_delivery_acceptable()
        {
            return Ok(previous);
        }
    }
    let serialized = serde_json::to_vec_pretty(&plan)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    crate::cli::trusted_store::write_with_mirror(
        worktree,
        "verification-plan.json",
        &plan_state_path(worktree),
        &serialized,
    )?;
    Ok(plan)
}

fn register_plan_for_caller(
    worktree: &Path,
    session_id: &str,
    commands: Vec<String>,
    generated_outputs: Vec<String>,
    quarantines: Vec<VerificationQuarantineRequest>,
    derived: bool,
    authority: &VerificationCallerAuthority,
) -> io::Result<VerificationPlanRecord> {
    crate::cli::trusted_store::with_write_lease(worktree, || {
        let generated_outputs = validate_generated_outputs(worktree, &generated_outputs)?;
        validate_quarantine_requests(&quarantines, &commands)?;
        let fingerprint = worktree_fingerprint_excluding(worktree, &generated_outputs)?;
        revalidate_verification_caller_authority(worktree, session_id, authority)?;
        register_plan_with_context_unleased(
            worktree,
            session_id,
            commands,
            PlanRegistrationContext {
                surfaces: Vec::new(),
                generated_outputs,
                quarantines,
                derived,
                worktree_fingerprint: fingerprint,
            },
            authority,
        )
    })
}

struct PlanRegistrationContext {
    surfaces: Vec<String>,
    generated_outputs: Vec<String>,
    quarantines: Vec<VerificationQuarantineRequest>,
    derived: bool,
    worktree_fingerprint: String,
}

fn register_plan_with_context_unleased(
    worktree: &Path,
    session_id: &str,
    commands: Vec<String>,
    context: PlanRegistrationContext,
    authority: &VerificationCallerAuthority,
) -> io::Result<VerificationPlanRecord> {
    let plan = VerificationPlanRecord::from(VerificationPlanData {
        format_version: Some(VERIFICATION_FORMAT_VERSION),
        session_id: session_id.to_string(),
        owner_number: authority.owner_number,
        execution_binding: authority.execution_binding.clone(),
        commands,
        derived: context.derived,
        surfaces: context.surfaces,
        generated_outputs: context.generated_outputs,
        quarantines: context.quarantines,
        worktree_fingerprint: context.worktree_fingerprint,
        created_at: UtcTimestamp::now(),
        content_hash: String::new(),
    });
    save_plan_unleased(worktree, &plan)
}

fn derive_and_register_plan_for_caller(
    worktree: &Path,
    session_id: &str,
    generated_outputs: Vec<String>,
    quarantines: Vec<VerificationQuarantineRequest>,
    authority: &VerificationCallerAuthority,
    pre_pr: Option<(&[String], &[String])>,
) -> Result<
    (
        crate::cli::verify_derivation::DerivedPlan,
        VerificationPlanRecord,
    ),
    String,
> {
    let required = if pre_pr.is_some() {
        crate::cli::verify_derivation::read_pre_pr_required_contexts(worktree)?
    } else {
        Vec::new()
    };
    crate::cli::trusted_store::with_write_lease(worktree, || {
        let generated_outputs = validate_generated_outputs(worktree, &generated_outputs)?;
        let fingerprint_before =
            worktree_fingerprint_excluding(worktree, &generated_outputs)?;
        let derived = match pre_pr {
            Some((acceptance, local)) => crate::cli::verify_derivation::derive_pre_pr(worktree, &required, acceptance, local, &generated_outputs),
            None => crate::cli::verify_derivation::derive_excluding(worktree, &generated_outputs),
        }
            .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
        validate_quarantine_requests(&quarantines, &derived.commands)?;
        let fingerprint_after =
            worktree_fingerprint_excluding(worktree, &generated_outputs)?;
        if fingerprint_before != fingerprint_after {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "the worktree changed while deriving the verification plan — retry verify.plan on a stable change set",
            ));
        }
        revalidate_verification_caller_authority(worktree, session_id, authority)?;
        let plan = register_plan_with_context_unleased(
            worktree,
            session_id,
            derived.commands.clone(),
            PlanRegistrationContext {
                surfaces: derived.surfaces.clone(),
                generated_outputs,
                quarantines,
                derived: true,
                worktree_fingerprint: fingerprint_after,
            },
            authority,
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
    let record = decode_record(&contents, "run")?;
    Ok(Some(record))
}

#[derive(Debug)]
struct UnsupportedFormat {
    kind: &'static str,
    version: u64,
}

impl std::fmt::Display for UnsupportedFormat {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "verification {} format version {} is unsupported by this gwtd (supported version: {}); upgrade gwtd to a compatible version", self.kind, self.version, VERIFICATION_FORMAT_VERSION)
    }
}

impl std::error::Error for UnsupportedFormat {}

/// Version admission precedes typed decoding: newer schemas can change even
/// recognized fields, which must not be mistaken for corrupt evidence.
fn decode_record<T: serde::de::DeserializeOwned>(
    contents: &str,
    kind: &'static str,
) -> io::Result<T> {
    let value: serde_json::Value = serde_json::from_str(contents)
        .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
    if let Some(version) = value
        .get("format_version")
        .and_then(serde_json::Value::as_u64)
    {
        if version != u64::from(VERIFICATION_FORMAT_VERSION) {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                UnsupportedFormat { kind, version },
            ));
        }
    }
    if let Some(version) = value
        .get("verification_plan_snapshot")
        .and_then(|plan| plan.get("format_version"))
        .and_then(serde_json::Value::as_u64)
    {
        if version != u64::from(VERIFICATION_FORMAT_VERSION) {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                UnsupportedFormat {
                    kind: "plan",
                    version,
                },
            ));
        }
    }
    serde_json::from_value(value).map_err(|err| io::Error::new(ErrorKind::InvalidData, err))
}

pub(crate) fn evidence_read_error(error: &io::Error) -> EvidenceStatus {
    match error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<UnsupportedFormat>())
    {
        Some(unsupported) => EvidenceStatus::UnsupportedFormat {
            kind: unsupported.kind,
            version: unsupported.version,
        },
        None => EvidenceStatus::Unreadable,
    }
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
    )?;
    // Diagnostic only: gates continue to read the trusted copy. Atomic rename
    // also keeps a killed shell redirection from leaving this path empty.
    let diagnostic_path = worktree.join(".gwt/tmp/verify-run.json");
    if let Err(error) = gwt_github::cache::write_atomic(&diagnostic_path, &serialized) {
        tracing::warn!(?error, path = %diagnostic_path.display(), "verification diagnostic mirror write failed");
    }
    Ok(())
}

/// Compute the worktree fingerprint at **content level**: sha256 over
/// HEAD (skipping canonical Work shard additions and source-identical merges), the full
/// `git diff HEAD` content (staged and
/// unstaged tracked changes), and every untracked file's path and bytes —
/// all with `.gwt/` excluded (the coordination bookkeeping under `.gwt/`
/// changes continuously and must not invalidate evidence). Status lines
/// alone are not enough: an edit to an already-modified file leaves
/// `git status --porcelain` byte-identical, which would let stale evidence
/// pass as fresh (FR-036). Non-git worktrees return a degenerate constant.
#[must_use]
pub fn worktree_fingerprint(worktree: &Path) -> String {
    worktree_fingerprint_excluding(worktree, &[]).unwrap_or_else(|_| "no-git".to_string())
}

fn validate_generated_outputs(worktree: &Path, outputs: &[String]) -> io::Result<Vec<String>> {
    let root = dunce::canonicalize(worktree)?;
    let mut normalized = Vec::with_capacity(outputs.len());
    let mut seen = std::collections::HashSet::new();
    for raw in outputs {
        let path = Path::new(raw);
        if raw.trim().is_empty()
            || raw.chars().any(char::is_control)
            || path.is_absolute()
            || path
                .components()
                .any(|component| !matches!(component, std::path::Component::Normal(_)))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("generated output must be a normalized repo-relative path: {raw}"),
            ));
        }
        let value = path
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if value == ".git"
            || value.starts_with(".git/")
            || value == ".gwt"
            || value.starts_with(".gwt/")
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("generated output targets protected state: {raw}"),
            ));
        }
        if !seen.insert(value.clone()) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("duplicate generated output: {value}"),
            ));
        }
        let candidate = root.join(&value);
        let mut anchor = candidate.as_path();
        while !anchor.exists() {
            anchor = anchor.parent().ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("generated output has no repository parent: {value}"),
                )
            })?;
        }
        let canonical_anchor = dunce::canonicalize(anchor)?;
        if !canonical_anchor.starts_with(&root) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("generated output escapes the repository through a symlink: {value}"),
            ));
        }
        if candidate.exists() {
            let canonical = dunce::canonicalize(&candidate)?;
            if !canonical.starts_with(&root) || canonical.is_dir() {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("generated output is not a repository file: {value}"),
                ));
            }
        }
        let tracked = gwt_core::process::hidden_command("git")
            .args(["ls-files", "--error-unmatch", "--", &value])
            .current_dir(&root)
            .output()?;
        if tracked.status.success() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("generated output must not exclude a tracked repository file: {value}"),
            ));
        }
        normalized.push(value);
    }
    normalized.sort();
    Ok(normalized)
}

fn validate_quarantine_requests(
    requests: &[VerificationQuarantineRequest],
    commands: &[String],
) -> io::Result<()> {
    let mut identities = std::collections::HashSet::new();
    for request in requests {
        request
            .validate()
            .map_err(|message| io::Error::new(ErrorKind::InvalidInput, message))?;
        if !commands
            .iter()
            .any(|command| command == &request.failed_command)
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "verification quarantine failed_command must be one of the registered plan commands",
            ));
        }
        if !identities.insert((
            request.failed_command.as_str(),
            request.test_identity.as_str(),
        )) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "verification plan contains duplicate quarantine command/test identity",
            ));
        }
    }
    Ok(())
}

/// PR metadata commits and base merges share one rule: the first-parent diff
/// must contain only canonical regular-file Work shard additions. A merge with
/// an identical tree also qualifies. All repository source is conservatively
/// treated as verification input, so ANY source change invalidates evidence,
/// even when the feature branch's own diff against its base is unchanged.
/// Shard rewrites/deletions and ordinary empty commits remain invalidating.
/// If Git cannot prove the exception, retain the commit as the freshness anchor.
fn verification_head(worktree: &Path, head: &str) -> String {
    let mut anchor = head.trim().to_string();
    while let Ok(line) = git_stdout(worktree, &["rev-list", "--parents", "-n", "1", &anchor]) {
        let parents: Vec<_> = line.split_whitespace().collect();
        if parents.len() < 2 {
            break;
        }
        let Ok(diff) = gwt_core::process::hidden_command("git")
            .args([
                "diff-tree",
                "--no-commit-id",
                "--raw",
                "-r",
                "-z",
                "--no-renames",
                parents[1],
                &anchor,
            ])
            .current_dir(worktree)
            .output()
        else {
            break;
        };
        if !diff.status.success() {
            break;
        }
        if diff.stdout.is_empty() {
            if parents.len() > 2 {
                anchor = parents[1].to_string();
                continue;
            }
            break;
        }
        let Some(bytes) = diff.stdout.strip_suffix(&[0]) else {
            break;
        };
        let fields: Vec<_> = bytes.split(|byte| *byte == 0).collect();
        let (entries, remainder) = fields.as_chunks::<2>();
        let additions_only = entries.iter().all(|entry| {
            let metadata: Vec<_> = entry[0].split(|byte| *byte == b' ').collect();
            metadata.len() == 5
                && metadata[0] == b":000000"
                && matches!(metadata[1], b"100644" | b"100755")
                && metadata[4] == b"A"
                && classify_path(entry[1]) == DeliveryPath::WorkEventShard
        });
        if !additions_only || !remainder.is_empty() {
            break;
        }
        anchor = parents[1].to_string();
    }
    format!("{anchor}\n")
}

/// Reuse the fingerprint's strict bookkeeping normalization for a later PR
/// snapshot. Equivalent ancestors or sibling histories cannot advance a run.
pub(crate) fn preserves_verified_head(worktree: &Path, verified: &str, head: &str) -> bool {
    if head == verified {
        return true;
    }
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    let ancestry = gwt_core::process::hidden_command("git")
        .args(["merge-base", "--is-ancestor", verified, head])
        .current_dir(&worktree)
        .output();
    ancestry.is_ok_and(|output| output.status.success())
        && verification_head(&worktree, verified) == verification_head(&worktree, head)
        // A source-identical merge can contain a product commit and its revert
        // on another parent. Reuse the PR history proof without granting a
        // base-sync exemption to completion or unavailable-remote diagnostics.
        && super::pr::head_check::product_changes_since(&worktree, verified, head, verified)
            .is_ok_and(|(commits, _)| commits.is_empty())
}

/// A merged owner PR's receipt is inherited by a later verified HEAD when the
/// PR head reaches that HEAD and every product commit between them is already
/// contained in the configured base (`origin/<base>`): other owners' delivered
/// work on a fresh startup HEAD is not undelivered source (#6893). Product
/// commits that only the work branch holds still refuse the inheritance.
pub(crate) fn inherits_delivered_receipt(
    worktree: &Path,
    merged_head: &str,
    verified: &str,
    base_ref_name: &str,
) -> bool {
    if base_ref_name.trim().is_empty() {
        return false;
    }
    let worktree = gwt_core::paths::resolve_current_worktree_root(worktree);
    let ancestry = gwt_core::process::hidden_command("git")
        .args(["merge-base", "--is-ancestor", merged_head, verified])
        .current_dir(&worktree)
        .output();
    ancestry.is_ok_and(|output| output.status.success())
        && super::pr::head_check::product_changes_since(
            &worktree,
            merged_head,
            verified,
            &format!("origin/{}", base_ref_name.trim()),
        )
        .is_ok_and(|(commits, _)| commits.is_empty())
}

#[cfg(unix)]
fn git_path(path: &[u8]) -> std::path::PathBuf {
    use std::os::unix::ffi::OsStrExt as _;
    std::ffi::OsStr::from_bytes(path).into()
}

/// Git reports UTF-8 paths on Windows.
#[cfg(not(unix))]
fn git_path(path: &[u8]) -> std::path::PathBuf {
    String::from_utf8_lossy(path).into_owned().into()
}

pub(crate) fn worktree_fingerprint_excluding(
    worktree: &Path,
    generated_outputs: &[String],
) -> io::Result<String> {
    let head = gwt_core::process::hidden_command("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(worktree)
        .output()?;
    if !head.status.success() {
        return Ok("no-git".to_string());
    }
    let mut hasher = Sha256::new();
    hasher.update(verification_head(
        worktree,
        &String::from_utf8_lossy(&head.stdout),
    ));
    hasher.update(b"\n--diff--\n");
    let mut diff_args = vec![
        "diff".to_string(),
        "HEAD".to_string(),
        "--".to_string(),
        ".".to_string(),
        BOOKKEEPING_GIT_EXCLUDE.to_string(),
    ];
    diff_args.extend(
        generated_outputs
            .iter()
            .map(|path| format!(":(literal,exclude){path}")),
    );
    let diff = gwt_core::process::hidden_command("git")
        .args(&diff_args)
        .current_dir(worktree)
        .output()?;
    if diff.status.success() {
        hasher.update(&diff.stdout);
    }
    hasher.update(b"\n--untracked--\n");
    // `-uall` expands untracked directories to individual files so new files
    // inside an already-untracked directory change the fingerprint too.
    let mut status_args = vec![
        "status".to_string(),
        "--porcelain".to_string(),
        "-z".to_string(),
        "-uall".to_string(),
        "--".to_string(),
        ".".to_string(),
        BOOKKEEPING_GIT_EXCLUDE.to_string(),
    ];
    status_args.extend(
        generated_outputs
            .iter()
            .map(|path| format!(":(literal,exclude){path}")),
    );
    let untracked = gwt_core::process::hidden_command("git")
        .args(&status_args)
        .current_dir(worktree)
        .output()?;
    if untracked.status.success() {
        // NUL-separated, so git writes each path as it is. Its line format
        // quotes and escapes names outside plain ASCII, and a name read back
        // from that form opens no file.
        let mut entries = untracked.stdout.split(|byte| *byte == 0);
        while let Some(entry) = entries.next() {
            if entry.iter().take(2).any(|code| matches!(code, b'R' | b'C')) {
                // A rename carries its source path as a second entry.
                entries.next();
            }
            let Some(path) = entry.strip_prefix(b"?? ") else {
                continue;
            };
            hasher.update(path);
            hasher.update(b"\n");
            let path = worktree.join(git_path(path));
            match fs::read(&path) {
                Ok(bytes) => hasher.update(&bytes),
                Err(_) => {
                    hasher.update(b"\0unreadable");
                    if let Ok(target) = fs::read_link(&path) {
                        hasher.update(target.as_os_str().as_encoded_bytes());
                    }
                }
            }
            hasher.update(b"\n");
        }
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Legacy tracked Work-event log kept as a read-only compatibility source.
pub const WORK_EVENT_LOG_RELATIVE: &str = ".gwt/work/events.jsonl";
/// Canonical immutable Work-event shard store whose delivery must settle
/// before terminal mutations.
pub const WORK_EVENT_STORE_RELATIVE: &str = ".gwt/work/events";

const WORK_EVENT_SETTLEMENT_RECORD_FILE: &str = "work-event-settlement.json";
const WORK_EVENT_SETTLEMENT_LEGACY_SCHEMA_VERSION: u64 = 1;
const WORK_EVENT_SETTLEMENT_PRE_GENERATION_SCHEMA_VERSION: u64 = 2;
const WORK_EVENT_SETTLEMENT_GENERATION_SCHEMA_VERSION: u64 = 3;
pub(crate) const WORK_EVENT_SETTLEMENT_SCHEMA_VERSION: u64 = 4;

/// Independent dirty states reported for the exact tracked Work event path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkEventPathState {
    Staged,
    Unstaged,
    Untracked,
    Deleted,
}

/// Environment facts that prevent proving whether a dirty Work event path is
/// currently agent-correctable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkEventSettlementEnvironment {
    MissingUpstream,
    GitStatusError,
    RemoteReadbackError,
}

/// Fail-closed reasons for Work event delivery settlement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkEventSettlementBlocker {
    PathDirty {
        states: Vec<WorkEventPathState>,
    },
    PathDirtyInUnreachableEnvironment {
        states: Vec<WorkEventPathState>,
        environment: WorkEventSettlementEnvironment,
    },
    CommitNotPushed,
    MissingUpstream,
    RemoteDiverged,
    GitStatusError,
    RemoteReadbackError,
    InvalidWorkOnlyCommit,
}

/// Current delivery status of the exact tracked Work event log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkEventSettlementStatus {
    /// Write-ahead reservation created before the corresponding terminal
    /// event can mutate any tracked or projected Work surface.
    PendingMutation {
        event_id: String,
        work_id: String,
        journal_entry_id: String,
        event_session_id: String,
    },
    Settled {
        event_commit: String,
        upstream_ref: String,
    },
    Blocked(WorkEventSettlementBlocker),
}

/// Whether a settlement fact should clear, warn, or stop the current agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkEventSettlementSeverity {
    Clear,
    Warning,
    Blocked,
}

impl WorkEventSettlementStatus {
    #[must_use]
    pub fn is_settled(&self) -> bool {
        matches!(self, Self::Settled { .. })
    }

    /// Classify facts by whether the current agent can fix them.
    #[must_use]
    pub fn severity(&self) -> WorkEventSettlementSeverity {
        match self {
            Self::Settled { .. } => WorkEventSettlementSeverity::Clear,
            Self::PendingMutation { .. } => WorkEventSettlementSeverity::Blocked,
            Self::Blocked(
                WorkEventSettlementBlocker::MissingUpstream
                | WorkEventSettlementBlocker::GitStatusError
                | WorkEventSettlementBlocker::RemoteReadbackError
                | WorkEventSettlementBlocker::PathDirtyInUnreachableEnvironment { .. },
            ) => WorkEventSettlementSeverity::Warning,
            Self::Blocked(_) => WorkEventSettlementSeverity::Blocked,
        }
    }
}

/// Machine-local record kept separately from verification evidence.
///
/// `obligation_open` is sticky while settlement is blocked. Calling
/// [`save_work_event_settlement_record`] with `open_obligation = false` only
/// refreshes the status; it cannot close an existing obligation until the
/// evaluator observes a clean event path and remotely contained event commit. The originating
/// `session_id` is retained through that settled record for auditability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkEventSettlementRecord {
    pub schema_version: u64,
    pub session_id: String,
    /// Exact generation that owns this delivery obligation/receipt. Old
    /// records deserialize as `None` and are audit-only once a ledger exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_binding: Option<ExecutionBindingIdentity>,
    /// Exact immutable shard whose delivery owns a schema-v4 obligation.
    /// Kept independently from `status` so dirty/push diagnostics cannot
    /// discard the identity before the exact shard reaches HEAD/upstream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pending_delivery: Option<PendingWorkEventDelivery>,
    pub obligation_open: bool,
    pub status: WorkEventSettlementStatus,
    pub updated_at: UtcTimestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingWorkEventDelivery {
    event_id: String,
    work_id: String,
    event_session_id: String,
    #[serde(default)]
    journal_entry_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    request_fingerprint: String,
}

/// Load the machine-local Work event settlement record. No worktree mirror
/// is consulted: this state is an execution obligation, not tracked source.
pub fn load_work_event_settlement_record(
    worktree: &Path,
) -> io::Result<Option<WorkEventSettlementRecord>> {
    let contents = crate::cli::trusted_store::read(worktree, WORK_EVENT_SETTLEMENT_RECORD_FILE)?;
    decode_work_event_settlement_record(contents)
}

fn load_work_event_settlement_record_from_resolved_dir(
    trusted_dir: &Path,
) -> io::Result<Option<WorkEventSettlementRecord>> {
    let contents = crate::cli::trusted_store::read_from_resolved_dir(
        trusted_dir,
        WORK_EVENT_SETTLEMENT_RECORD_FILE,
    )?;
    decode_work_event_settlement_record(contents)
}

fn decode_work_event_settlement_record(
    contents: Option<String>,
) -> io::Result<Option<WorkEventSettlementRecord>> {
    let Some(contents) = contents else {
        return Ok(None);
    };
    let record = serde_json::from_str::<WorkEventSettlementRecord>(&contents)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    if !matches!(
        record.schema_version,
        WORK_EVENT_SETTLEMENT_LEGACY_SCHEMA_VERSION
            | WORK_EVENT_SETTLEMENT_PRE_GENERATION_SCHEMA_VERSION
            | WORK_EVENT_SETTLEMENT_GENERATION_SCHEMA_VERSION
            | WORK_EVENT_SETTLEMENT_SCHEMA_VERSION
    ) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "unsupported Work event settlement schema version: {}",
                record.schema_version
            ),
        ));
    }
    if record.schema_version == WORK_EVENT_SETTLEMENT_LEGACY_SCHEMA_VERSION
        && matches!(
            record.status,
            WorkEventSettlementStatus::PendingMutation { .. }
        )
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "legacy Work event settlement record cannot contain a pending mutation",
        ));
    }
    Ok(Some(record))
}

fn required_work_event_settlement_trusted_dir(worktree: &Path) -> io::Result<PathBuf> {
    crate::cli::trusted_store::trusted_dir_for_worktree(worktree).ok_or_else(|| {
        io::Error::new(
            ErrorKind::NotFound,
            "repo-scoped trusted store is unavailable for Work event settlement",
        )
    })
}

fn require_unchanged_work_event_settlement_trusted_dir(
    worktree: &Path,
    expected: &Path,
) -> io::Result<()> {
    let current = crate::cli::trusted_store::trusted_dir_for_worktree(worktree);
    if current.as_deref() == Some(expected) {
        return Ok(());
    }
    Err(io::Error::new(
        ErrorKind::PermissionDenied,
        "trusted store identity changed during Work event settlement; retry after repository identity stabilizes",
    ))
}

/// Atomically reserve a terminal Work mutation before any tracked event or
/// projection is written. This intentionally does not inspect Git: a clean,
/// pushed worktree must still retain the obligation until the exact event
/// generated by the locked transaction becomes observable.
pub fn prepare_work_event_settlement_record(
    worktree: &Path,
    session_id: &str,
    event: &gwt_core::workspace_projection::WorkEvent,
    journal_entry: &gwt_core::workspace_projection::WorkspaceJournalEntry,
) -> io::Result<WorkEventSettlementRecord> {
    let trusted_dir = required_work_event_settlement_trusted_dir(worktree)?;
    let mut event = event.clone();
    let mut journal_entry = journal_entry.clone();
    crate::cli::trusted_store::with_write_lease_for_resolved_dir(&trusted_dir, || {
        prepare_work_event_settlement_record_with_held_lease(
            &trusted_dir,
            worktree,
            session_id,
            &mut event,
            &mut journal_entry,
        )
    })
}

/// Reserve a terminal Work mutation while the caller holds the worktree-global
/// trusted-store lease. Compatibility continuations use this beneath the
/// canonical global -> owner -> Session hierarchy so settlement preparation
/// cannot invert the activation lock order.
pub(crate) fn prepare_work_event_settlement_record_with_held_lease(
    trusted_dir: &Path,
    worktree: &Path,
    session_id: &str,
    event: &mut gwt_core::workspace_projection::WorkEvent,
    journal_entry: &mut gwt_core::workspace_projection::WorkspaceJournalEntry,
) -> io::Result<WorkEventSettlementRecord> {
    if event.kind != gwt_core::workspace_projection::WorkEventKind::Done
        || event.id.trim().is_empty()
        || event.work_item_id.trim().is_empty()
        || event.agent_session_id.as_deref() != Some(session_id)
        || journal_entry.id.trim().is_empty()
        || journal_entry.agent_session_id.as_deref() != Some(session_id)
        || journal_entry.status_category
            != Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done)
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Work event settlement preparation requires a matching Session-bound Done event and journal entry",
        ));
    }

    require_unchanged_work_event_settlement_trusted_dir(worktree, trusted_dir)?;
    let current_binding = current_execution_context(worktree)?.1;
    let request_fingerprint = pending_delivery_request_fingerprint(event, journal_entry)?;
    if let Some(record) = load_work_event_settlement_record_from_resolved_dir(trusted_dir)?
        .filter(|record| record.obligation_open)
        .filter(|record| !open_obligation_is_superseded(worktree, record))
    {
        if let Some(delivery) = pending_delivery_for_record(&record) {
            let same_event_identity = delivery.event_id == event.id
                && delivery.work_id == event.work_item_id
                && delivery.event_session_id == session_id;
            let semantic_retry = !delivery.request_fingerprint.is_empty()
                && delivery.request_fingerprint == request_fingerprint;
            let early_v4_identity_retry = delivery.request_fingerprint.is_empty()
                && delivery.journal_entry_id == journal_entry.id;
            if same_event_identity && (semantic_retry || early_v4_identity_retry) {
                journal_entry.id = delivery.journal_entry_id;
                return Ok(record);
            }
            let exact_shard =
                gwt_core::paths::gwt_repo_local_work_event_shard_path(worktree, &delivery.event_id);
            let shard_missing = match fs::symlink_metadata(exact_shard) {
                Err(error) if error.kind() == ErrorKind::NotFound => true,
                Ok(_) => false,
                Err(error) => return Err(error),
            };
            if shard_missing
                && !delivery.request_fingerprint.is_empty()
                && delivery.request_fingerprint == request_fingerprint
            {
                event.id = delivery.event_id;
                journal_entry.id = delivery.journal_entry_id;
                return Ok(record);
            }
        }
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "an earlier terminal Work event is still awaiting delivery",
        ));
    }
    let record = WorkEventSettlementRecord {
        schema_version: WORK_EVENT_SETTLEMENT_SCHEMA_VERSION,
        session_id: session_id.to_string(),
        execution_binding: current_binding,
        pending_delivery: Some(PendingWorkEventDelivery {
            event_id: event.id.clone(),
            work_id: event.work_item_id.clone(),
            event_session_id: session_id.to_string(),
            journal_entry_id: journal_entry.id.clone(),
            request_fingerprint,
        }),
        obligation_open: true,
        status: WorkEventSettlementStatus::PendingMutation {
            event_id: event.id.clone(),
            work_id: event.work_item_id.clone(),
            journal_entry_id: journal_entry.id.clone(),
            event_session_id: session_id.to_string(),
        },
        updated_at: UtcTimestamp::now(),
    };
    require_unchanged_work_event_settlement_trusted_dir(worktree, trusted_dir)?;
    persist_work_event_settlement_record_to_resolved_dir(trusted_dir, &record)?;
    Ok(record)
}

/// #4011: an open obligation left behind by a legacy or predecessor
/// generation can never be retried by the current generation — its request
/// fingerprint carries the predecessor Session — so it would pin the receipt
/// forever. The current generation's own terminal update supersedes it; an
/// undelivered predecessor shard still dirties the tracked store, so no
/// delivery pressure is lost. An unreadable authority keeps the obligation.
fn open_obligation_is_superseded(worktree: &Path, record: &WorkEventSettlementRecord) -> bool {
    // A takeover preserves provenance, but its new writer must still be able
    // to replace an inherited pending mutation with its own terminal update.
    match work_event_receipt_authorizes_current_writer(worktree, record) {
        Ok(authorized) => !authorized,
        Err(error) => {
            tracing::warn!(%error, "open Work event obligation authority is unreadable");
            false
        }
    }
}

/// #4011 (AC-6): the pending shard is not on disk, so whatever Git state the
/// record captured earlier is stale. The honest fact is the unpersisted
/// terminal mutation itself. A record that already reports that mutation is
/// left byte-identical, so legacy receipts keep their own journal identity.
fn refresh_unpersisted_pending_record(
    worktree: &Path,
    trusted_dir: &Path,
    record: &WorkEventSettlementRecord,
    delivery: &PendingWorkEventDelivery,
) -> io::Result<WorkEventSettlementRecord> {
    if matches!(
        &record.status,
        WorkEventSettlementStatus::PendingMutation { event_id, .. } if *event_id == delivery.event_id
    ) {
        return Ok(record.clone());
    }
    let refreshed = WorkEventSettlementRecord {
        status: WorkEventSettlementStatus::PendingMutation {
            event_id: delivery.event_id.clone(),
            work_id: delivery.work_id.clone(),
            journal_entry_id: delivery.journal_entry_id.clone(),
            event_session_id: delivery.event_session_id.clone(),
        },
        updated_at: UtcTimestamp::now(),
        ..record.clone()
    };
    require_unchanged_work_event_settlement_trusted_dir(worktree, trusted_dir)?;
    persist_work_event_settlement_record_to_resolved_dir(trusted_dir, &refreshed)?;
    Ok(refreshed)
}

/// Evaluate and atomically persist the machine-local settlement status.
/// Setting `open_obligation` records a new terminal-update obligation. A
/// previous open obligation remains open across refreshes until the exact
/// event path is clean and HEAD is confirmed on the configured upstream
/// remote. Refreshes and duplicate opens do not replace the originating
/// session provenance. A closed pending delivery remains audit evidence on
/// refresh; opening a new terminal obligation replaces that closed receipt.
pub fn save_work_event_settlement_record(
    worktree: &Path,
    session_id: &str,
    open_obligation: bool,
) -> io::Result<WorkEventSettlementRecord> {
    save_work_event_settlement_record_with_comparison(worktree, session_id, open_obligation)
        .map(|(record, _)| record)
}

/// Keep the comparison observed by this refresh for immediate diagnostics,
/// without changing the durable receipt or re-reading moving Git refs.
pub(crate) fn save_work_event_settlement_record_with_comparison(
    worktree: &Path,
    session_id: &str,
    open_obligation: bool,
) -> io::Result<(WorkEventSettlementRecord, Option<String>)> {
    let trusted_dir = required_work_event_settlement_trusted_dir(worktree)?;
    // The evaluation fetches from the remote. Every other writer of this
    // worktree's receipts waits a few seconds for the lease and then fails, so
    // it is held only to read the receipt and to replace it, and the receipt
    // must still be the one that was evaluated.
    for _ in 0..SETTLEMENT_REFRESH_ATTEMPTS {
        let read =
            crate::cli::trusted_store::with_write_lease_for_resolved_dir(&trusted_dir, || {
                read_settlement_to_refresh(worktree, &trusted_dir, open_obligation)
            })?;
        let previous = match read {
            SettlementToRefresh::Refreshed(record) => return Ok((record, None)),
            SettlementToRefresh::Evaluate(previous) => previous,
        };
        let (record, comparison) =
            refreshed_settlement_record(worktree, session_id, open_obligation, previous.as_ref())?;
        let saved =
            crate::cli::trusted_store::with_write_lease_for_resolved_dir(&trusted_dir, || {
                require_unchanged_work_event_settlement_trusted_dir(worktree, &trusted_dir)?;
                if load_work_event_settlement_record_from_resolved_dir(&trusted_dir)? != previous {
                    return Ok(false);
                }
                persist_work_event_settlement_record_to_resolved_dir(&trusted_dir, &record)?;
                Ok(true)
            })?;
        if saved {
            return Ok((record, comparison));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "the Work event settlement receipt kept changing while it was evaluated; retry",
    ))
}

const SETTLEMENT_REFRESH_ATTEMPTS: usize = 3;

enum SettlementToRefresh {
    /// The pending mutation is not on disk yet, which settles the answer.
    Refreshed(WorkEventSettlementRecord),
    Evaluate(Option<WorkEventSettlementRecord>),
}

fn read_settlement_to_refresh(
    worktree: &Path,
    trusted_dir: &Path,
    open_obligation: bool,
) -> io::Result<SettlementToRefresh> {
    require_unchanged_work_event_settlement_trusted_dir(worktree, trusted_dir)?;
    let previous = load_work_event_settlement_record_from_resolved_dir(trusted_dir)?;
    if let Some((record, delivery)) = previous
        .as_ref()
        .filter(|record| record.obligation_open || !open_obligation)
        .and_then(|record| Some((record, pending_delivery_for_record(record)?)))
    {
        if !pending_work_event_is_persisted(
            worktree,
            record.schema_version,
            &delivery.event_id,
            &delivery.work_id,
            &delivery.event_session_id,
        )? {
            return refresh_unpersisted_pending_record(worktree, trusted_dir, record, &delivery)
                .map(SettlementToRefresh::Refreshed);
        }
    }
    Ok(SettlementToRefresh::Evaluate(previous))
}

/// Evaluate the settlement anew and build the receipt that follows `previous`.
fn refreshed_settlement_record(
    worktree: &Path,
    session_id: &str,
    open_obligation: bool,
    previous: Option<&WorkEventSettlementRecord>,
) -> io::Result<(WorkEventSettlementRecord, Option<String>)> {
    let continued = previous.filter(|record| record.obligation_open || !open_obligation);
    let pending_delivery = continued
        .filter(|record| record.schema_version >= WORK_EVENT_SETTLEMENT_SCHEMA_VERSION)
        .and_then(pending_delivery_for_record);
    let exact_event_path = pending_delivery
        .as_ref()
        .map(|delivery| pending_work_event_shard_relative_path(worktree, &delivery.event_id))
        .transpose()?;
    let mut comparison = None;
    let mut status = evaluate_work_event_settlement_for_path(
        worktree,
        exact_event_path.as_deref(),
        &mut comparison,
    );
    if status.is_settled() {
        if let Some(delivery) = pending_delivery.as_ref() {
            if !pending_work_event_shard_matches_head(worktree, &delivery.event_id)? {
                status =
                    WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::CommitNotPushed);
            }
        }
    }
    let current_binding = current_execution_context(worktree)?.1;
    let (previous_open, record_session_id, execution_binding) = match continued {
        Some(record) => (
            record.obligation_open,
            record.session_id.clone(),
            record.execution_binding.clone(),
        ),
        None => (false, session_id.to_string(), current_binding),
    };
    let record = WorkEventSettlementRecord {
        schema_version: WORK_EVENT_SETTLEMENT_SCHEMA_VERSION,
        session_id: record_session_id,
        execution_binding,
        pending_delivery: (!status.is_settled()).then_some(pending_delivery).flatten(),
        obligation_open: !status.is_settled() && (open_obligation || previous_open),
        status,
        updated_at: UtcTimestamp::now(),
    };
    Ok((record, comparison))
}

fn pending_delivery_for_record(
    record: &WorkEventSettlementRecord,
) -> Option<PendingWorkEventDelivery> {
    if record.schema_version >= WORK_EVENT_SETTLEMENT_SCHEMA_VERSION {
        if let Some(delivery) = record.pending_delivery.as_ref() {
            let mut delivery = delivery.clone();
            if delivery.journal_entry_id.is_empty() {
                if let WorkEventSettlementStatus::PendingMutation {
                    journal_entry_id, ..
                } = &record.status
                {
                    delivery.journal_entry_id = journal_entry_id.clone();
                }
            }
            return Some(delivery);
        }
    }
    {
        let WorkEventSettlementStatus::PendingMutation {
            event_id,
            work_id,
            event_session_id,
            ..
        } = &record.status
        else {
            return None;
        };
        Some(PendingWorkEventDelivery {
            event_id: event_id.clone(),
            work_id: work_id.clone(),
            event_session_id: event_session_id.clone(),
            journal_entry_id: String::new(),
            request_fingerprint: String::new(),
        })
    }
}

fn pending_delivery_request_fingerprint(
    event: &gwt_core::workspace_projection::WorkEvent,
    journal_entry: &gwt_core::workspace_projection::WorkspaceJournalEntry,
) -> io::Result<String> {
    let mut event = serde_json::to_value(event)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    let mut journal = serde_json::to_value(journal_entry)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    for value in [&mut event, &mut journal] {
        let object = value.as_object_mut().ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidData,
                "terminal Work delivery fingerprint expected an object",
            )
        })?;
        object.remove("id");
        object.remove("updated_at");
    }
    let bytes = serde_json::to_vec(&(event, journal))
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

#[cfg(test)]
pub(crate) fn persist_work_event_settlement_record(
    worktree: &Path,
    record: &WorkEventSettlementRecord,
) -> io::Result<()> {
    let trusted_dir = required_work_event_settlement_trusted_dir(worktree)?;
    persist_work_event_settlement_record_to_resolved_dir(&trusted_dir, record)
}

fn persist_work_event_settlement_record_to_resolved_dir(
    trusted_dir: &Path,
    record: &WorkEventSettlementRecord,
) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(record)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    crate::cli::trusted_store::write_to_resolved_dir(
        trusted_dir,
        WORK_EVENT_SETTLEMENT_RECORD_FILE,
        &bytes,
    )
}

/// #5216 / FR-026: verified delivery ends only its own bookkeeping obligation.
/// Called under the owner write lease after the durable Completed transition.
/// Preserve dirty/pending facts and immutable events as audit evidence; another
/// generation or unaudited Session must still settle its receipt independently.
pub(crate) fn close_completed_work_event_obligation_locked(
    worktree: &Path,
    execution: &execution_state::ExecutionControlRecord,
) -> io::Result<()> {
    if execution.status != execution_state::ExecutionControlStatus::Completed
        || execution.completion_evidence.is_none()
        || !execution_state::integrity_ok(execution)
        || execution_state::load(worktree)?.as_ref() != Some(execution)
    {
        return Ok(());
    }
    let Some(mut receipt) = load_work_event_settlement_record(worktree)? else {
        return Ok(());
    };
    if !receipt.obligation_open
        || (receipt.execution_binding.is_none()
            && receipt.session_id != execution.primary_session_id)
        || !work_event_receipt_authorizes_current_generation(worktree, &receipt)?
    {
        return Ok(());
    }
    receipt.obligation_open = false;
    receipt.updated_at = UtcTimestamp::now();
    if !receipt.status.is_settled() {
        tracing::warn!(status = ?receipt.status, "verified delivery retains unsettled Work bookkeeping for audit");
    }
    let trusted_dir = required_work_event_settlement_trusted_dir(worktree)?;
    persist_work_event_settlement_record_to_resolved_dir(&trusted_dir, &receipt)
}

pub(crate) fn pending_shard_refresh_failure_must_block(record: &WorkEventSettlementRecord) -> bool {
    record.schema_version >= WORK_EVENT_SETTLEMENT_SCHEMA_VERSION
        && record.obligation_open
        && pending_delivery_for_record(record).is_some()
}

pub(crate) fn pending_shard_refresh_failure_description() -> String {
    "Work event settlement is not closed: the exact pending Work event shard could not be validated. Retry the terminal workspace.update to restore the canonical shard before retrying."
        .to_string()
}

fn pending_work_event_is_persisted(
    worktree: &Path,
    receipt_schema_version: u64,
    event_id: &str,
    work_id: &str,
    session_id: &str,
) -> io::Result<bool> {
    if receipt_schema_version >= WORK_EVENT_SETTLEMENT_SCHEMA_VERSION {
        return pending_work_event_shard_is_persisted(worktree, event_id, work_id, session_id);
    }
    pending_legacy_work_event_is_persisted(worktree, event_id, work_id, session_id)
}

fn pending_work_event_shard_is_persisted(
    worktree: &Path,
    event_id: &str,
    work_id: &str,
    session_id: &str,
) -> io::Result<bool> {
    if !pending_work_event_store_ancestors_are_directories(worktree, event_id)? {
        return Ok(false);
    }
    let path = gwt_core::paths::gwt_repo_local_work_event_shard_path(worktree, event_id);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "prepared Work event shard is not a regular file",
        ));
    }
    let contents = fs::read(&path)?;
    if contents.last() != Some(&b'\n')
        || contents.iter().filter(|byte| **byte == b'\n').count() != 1
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "prepared Work event shard must contain exactly one newline-terminated event",
        ));
    }
    let payload = &contents[..contents.len() - 1];
    let decoded = gwt_core::workspace_projection::decode_workspace_work_event_line(payload)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error.to_string()))?;
    let gwt_core::workspace_projection::DecodedWorkspaceWorkEvent::Known(event) = decoded else {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "prepared Work event shard uses an unsupported event kind",
        ));
    };
    if event.id != event_id
        || event.work_item_id != work_id
        || event.kind != gwt_core::workspace_projection::WorkEventKind::Done
        || event.agent_session_id.as_deref() != Some(session_id)
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "prepared Work event identity does not match the tracked shard",
        ));
    }
    Ok(true)
}

fn pending_work_event_store_ancestors_are_directories(
    worktree: &Path,
    event_id: &str,
) -> io::Result<bool> {
    let root = gwt_core::paths::resolve_current_worktree_root(worktree);
    let exact = gwt_core::paths::gwt_repo_local_work_event_shard_path(worktree, event_id);
    let bucket = exact.parent().ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidData,
            "prepared Work event shard has no canonical digest bucket",
        )
    })?;
    for path in [
        root.join(".gwt"),
        root.join(".gwt/work"),
        root.join(WORK_EVENT_STORE_RELATIVE),
        bucket.to_path_buf(),
    ] {
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!(
                        "prepared Work event store ancestor `{}` must be a real directory",
                        path.display()
                    ),
                ));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

fn pending_work_event_shard_matches_head(worktree: &Path, event_id: &str) -> io::Result<bool> {
    let path = gwt_core::paths::gwt_repo_local_work_event_shard_path(worktree, event_id);
    let local = fs::read(&path)?;
    let relative = pending_work_event_shard_relative_path(worktree, event_id)?;
    let output = gwt_core::process::hidden_command("git")
        .args(["show", &format!("HEAD:{relative}")])
        .current_dir(worktree)
        .output()?;
    Ok(output.status.success() && output.stdout == local)
}

fn pending_work_event_shard_relative_path(worktree: &Path, event_id: &str) -> io::Result<String> {
    let root = gwt_core::paths::resolve_current_worktree_root(worktree);
    let path = gwt_core::paths::gwt_repo_local_work_event_shard_path(worktree, event_id);
    let relative = path.strip_prefix(&root).map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidData,
            "prepared Work event shard escapes the current worktree",
        )
    })?;
    let components = relative
        .components()
        .map(|component| match component {
            std::path::Component::Normal(value) => value.to_str().ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidData,
                    "prepared Work event shard path is not valid UTF-8",
                )
            }),
            _ => Err(io::Error::new(
                ErrorKind::InvalidData,
                "prepared Work event shard path is not canonical",
            )),
        })
        .collect::<io::Result<Vec<_>>>()?;
    let [gwt, work, events, bucket, file_name] = components.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "prepared Work event shard path has an unexpected shape",
        ));
    };
    let Some(digest) = file_name.strip_suffix(".jsonl") else {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "prepared Work event shard filename is not canonical",
        ));
    };
    if (*gwt, *work, *events) != (".gwt", "work", "events")
        || digest.len() != 64
        || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        || bucket.len() != 2
        || !bucket.bytes().all(|byte| byte.is_ascii_hexdigit())
        || *bucket != &digest[..2]
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "prepared Work event shard path is not canonical",
        ));
    }
    Ok(components.join("/"))
}

fn pending_legacy_work_event_is_persisted(
    worktree: &Path,
    event_id: &str,
    work_id: &str,
    session_id: &str,
) -> io::Result<bool> {
    let contents = match fs::read_to_string(worktree.join(WORK_EVENT_LOG_RELATIVE)) {
        Ok(contents) => contents,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !contents.is_empty() && !contents.ends_with('\n') {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "tracked Work event log has an incomplete tail",
        ));
    }
    for (index, line) in contents.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value = serde_json::from_str::<serde_json::Value>(line).map_err(|error| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("invalid tracked Work event at line {}: {error}", index + 1),
            )
        })?;
        if value.get("id").and_then(serde_json::Value::as_str) != Some(event_id) {
            continue;
        }
        let event = serde_json::from_value::<gwt_core::workspace_projection::WorkEvent>(value)
            .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
        if event.work_item_id != work_id
            || event.kind != gwt_core::workspace_projection::WorkEventKind::Done
            || event.agent_session_id.as_deref() != Some(session_id)
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "prepared Work event identity does not match the tracked event",
            ));
        }
        return Ok(true);
    }
    Ok(false)
}

/// Evaluate Work event delivery independently from verification freshness.
/// Every Git error and unknown state is blocked; this function never treats
/// a failed probe as evidence of settlement.
#[must_use]
pub fn evaluate_work_event_settlement(worktree: &Path) -> WorkEventSettlementStatus {
    evaluate_work_event_settlement_for_path(worktree, None, &mut None)
}

fn evaluate_work_event_settlement_for_path(
    worktree: &Path,
    exact_event_path: Option<&str>,
    comparison: &mut Option<String>,
) -> WorkEventSettlementStatus {
    let states = match work_event_path_states(worktree) {
        Ok(states) => states,
        Err(()) => {
            return WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::GitStatusError);
        }
    };
    if !states.is_empty() {
        let environment = match configured_upstream(worktree) {
            Ok((remote, merge_ref, _)) => match read_upstream_tip(worktree, &remote, &merge_ref) {
                // The push that makes the branch is as possible as any other.
                Ok(_) | Err(UpstreamTipFailure::NeverPushed) => None,
                Err(UpstreamTipFailure::Unreadable) => {
                    Some(WorkEventSettlementEnvironment::RemoteReadbackError)
                }
            },
            Err(UpstreamFailure::Missing) => Some(WorkEventSettlementEnvironment::MissingUpstream),
            Err(UpstreamFailure::Git) => Some(WorkEventSettlementEnvironment::GitStatusError),
        };
        return WorkEventSettlementStatus::Blocked(match environment {
            Some(environment) => WorkEventSettlementBlocker::PathDirtyInUnreachableEnvironment {
                states,
                environment,
            },
            None => WorkEventSettlementBlocker::PathDirty { states },
        });
    }

    let head_commit = match git_stdout(worktree, &["rev-parse", "HEAD"]) {
        Ok(commit) if !commit.is_empty() => commit,
        _ => {
            return WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::GitStatusError);
        }
    };
    let mut event_commit_args = vec!["rev-list", "-1", head_commit.as_str(), "--"];
    if let Some(exact_event_path) = exact_event_path {
        event_commit_args.push(exact_event_path);
    } else {
        event_commit_args.push(WORK_EVENT_LOG_RELATIVE);
        event_commit_args.push(WORK_EVENT_STORE_RELATIVE);
    }
    let event_commit = match git_stdout(worktree, &event_commit_args) {
        Ok(commit) if !commit.is_empty() => commit,
        _ => {
            return WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::GitStatusError);
        }
    };
    match event_commit_has_non_bookkeeping_change(worktree, &event_commit) {
        Ok(true) => {}
        Ok(false) => {
            let subject = match git_stdout(worktree, &["show", "-s", "--format=%s", &event_commit])
            {
                Ok(subject) => subject,
                Err(()) => {
                    return WorkEventSettlementStatus::Blocked(
                        WorkEventSettlementBlocker::GitStatusError,
                    );
                }
            };
            if !subject.starts_with("chore(work):") {
                return WorkEventSettlementStatus::Blocked(
                    WorkEventSettlementBlocker::InvalidWorkOnlyCommit,
                );
            }
        }
        Err(()) => {
            return WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::GitStatusError);
        }
    }

    let (remote, merge_ref, upstream_ref) = match configured_upstream(worktree) {
        Ok(upstream) => upstream,
        Err(UpstreamFailure::Missing) => {
            return terminal_work_integration_delivery(
                worktree,
                "origin",
                &event_commit,
                comparison,
            )
            .unwrap_or(WorkEventSettlementStatus::Blocked(
                WorkEventSettlementBlocker::MissingUpstream,
            ));
        }
        Err(UpstreamFailure::Git) => {
            return WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::GitStatusError);
        }
    };
    let remote_tip = match read_upstream_tip(worktree, &remote, &merge_ref) {
        Ok(remote_tip) => remote_tip,
        Err(failure) => {
            if let Some(delivered) =
                terminal_work_integration_delivery(worktree, &remote, &event_commit, comparison)
            {
                return delivered;
            }
            if failure == UpstreamTipFailure::Unreadable {
                return WorkEventSettlementStatus::Blocked(
                    WorkEventSettlementBlocker::RemoteReadbackError,
                );
            }
            *comparison = Some(format!(
                "compared event commit `{event_commit}` with the branches of `{remote}`, \
                 which does not have `{upstream_ref}` yet"
            ));
            return match is_on_remote(worktree, &remote, &event_commit) {
                Ok(true) => WorkEventSettlementStatus::Settled {
                    event_commit,
                    upstream_ref,
                },
                Ok(false) => {
                    WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::CommitNotPushed)
                }
                Err(()) => WorkEventSettlementStatus::Blocked(
                    WorkEventSettlementBlocker::RemoteReadbackError,
                ),
            };
        }
    };
    *comparison = Some(work_event_settlement_comparison(
        &event_commit,
        &upstream_ref,
        &remote_tip,
    ));
    // SPEC #3590 FR-027: only the event commit has to be reachable. A later
    // unpushed source commit is delivery's business, not bookkeeping's.
    let event_on_remote = match git_is_ancestor(worktree, &event_commit, &remote_tip) {
        Ok(value) => value,
        Err(()) => {
            return WorkEventSettlementStatus::Blocked(
                WorkEventSettlementBlocker::RemoteReadbackError,
            );
        }
    };
    if event_on_remote {
        return WorkEventSettlementStatus::Settled {
            event_commit,
            upstream_ref,
        };
    }
    let remote_on_event = match git_is_ancestor(worktree, &remote_tip, &event_commit) {
        Ok(value) => value,
        Err(()) => {
            return WorkEventSettlementStatus::Blocked(
                WorkEventSettlementBlocker::RemoteReadbackError,
            );
        }
    };
    if remote_on_event {
        WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::CommitNotPushed)
    } else {
        WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::RemoteDiverged)
    }
}

/// A merged feature branch may already be deleted. For terminal Work only,
/// fresh remote integration containment proves delivery independently of the
/// predecessor's receipt or the deleted branch. Call after dirty/pending event
/// checks; neither a local tracking ref nor a PR's historical state is proof
/// that this exact event commit was delivered.
fn terminal_work_integration_delivery(
    worktree: &Path,
    remote: &str,
    event_commit: &str,
    comparison: &mut Option<String>,
) -> Option<WorkEventSettlementStatus> {
    if !canonical_work_for_worktree_is_terminal(worktree) {
        return None;
    }
    let mut comparisons = Vec::new();
    let base = gwt_git::integration_base_branch(worktree);
    let mut branches = vec!["develop", "main"];
    if !branches.contains(&base.as_str()) {
        branches.push(&base);
    }
    for branch in branches {
        let Ok(tip) = fetch_upstream_tip(worktree, remote, &format!("refs/heads/{branch}")) else {
            continue;
        };
        let upstream_ref = format!("{remote}/{branch}");
        comparisons.push(work_event_settlement_comparison(
            event_commit,
            &upstream_ref,
            &tip,
        ));
        *comparison = Some(comparisons.join("; "));
        if git_is_ancestor(worktree, event_commit, &tip) == Ok(true) {
            return Some(WorkEventSettlementStatus::Settled {
                event_commit: event_commit.to_string(),
                upstream_ref,
            });
        }
    }
    // A deleted upstream is no longer a mere network warning when the remote
    // bases were read successfully and prove this event commit has not landed there.
    (!comparisons.is_empty()).then_some(WorkEventSettlementStatus::Blocked(
        WorkEventSettlementBlocker::CommitNotPushed,
    ))
}

/// Whether this worktree's canonical Work has already reached a terminal
/// lifecycle, which makes a settlement receipt unmintable: the receipt is
/// written only by a terminal `workspace.update`, that update resolves its
/// target with `allow_terminal: false`, `workspace.ensure` hard-refuses a
/// terminal Work. An active successor must satisfy its own receipt requirement.
///
/// An unreadable branch, Work id, or WorkItems projection answers `false` so an
/// infrastructure failure keeps the ordinary receipt requirement rather than
/// silently waiving it.
fn canonical_work_for_worktree_is_terminal(worktree: &Path) -> bool {
    if let Ok(Some(execution)) = execution_state::load(worktree) {
        match crate::agent_project_state::session_work_is_terminal(
            worktree,
            &execution.primary_session_id,
        ) {
            Ok(Some(terminal)) => return terminal,
            Ok(None) => {} // Legacy executions have no durable Session assignment.
            Err(error) => {
                tracing::warn!(%error, "assigned Work lifecycle is unreadable");
                return false;
            }
        }
    }
    let branch = gwt_git::Repository::open(worktree)
        .ok()
        .and_then(|repository| repository.current_branch().ok().flatten());
    let Some(items) = gwt_core::workspace_projection::load_workspace_work_items(worktree)
        .ok()
        .flatten()
    else {
        return false;
    };
    let Some(work_id) = gwt_core::workspace_projection::current_work_id(
        &items,
        worktree,
        branch.as_deref(),
        Some(worktree),
    ) else {
        return false;
    };
    items
        .work_items
        .iter()
        .any(|item| item.id == work_id && item.is_terminal())
}

/// Return an actionable refusal when this worktree has entered the tracked
/// Work-event lifecycle and its exact event log is not durably contained by
/// the configured upstream. Repositories that have never materialized the
/// event log (and have no trusted settlement receipt) remain outside this
/// contract so legacy/unmanaged command surfaces continue to work.
#[must_use]
pub fn work_event_settlement_refusal(worktree: &Path) -> Option<String> {
    let receipt = match load_work_event_settlement_record(worktree) {
        Ok(record) => record,
        Err(error) => {
            tracing::warn!(%error, "work event settlement receipt is unreadable");
            return None;
        }
    };
    let current_binding = match current_execution_context(worktree) {
        Ok((_, binding)) => binding,
        Err(error) => {
            tracing::warn!(%error, "work event settlement authority is unreadable");
            return None;
        }
    };
    let path_exists = [WORK_EVENT_LOG_RELATIVE, WORK_EVENT_STORE_RELATIVE]
        .into_iter()
        .try_fold(false, |exists, relative| {
            match fs::symlink_metadata(worktree.join(relative)) {
                Ok(_) => Ok(true),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(exists),
                Err(error) => Err(error),
            }
        });
    let path_exists = match path_exists {
        Ok(exists) => exists,
        Err(error) => {
            tracing::warn!(%error, "work event settlement path could not be inspected");
            if receipt
                .as_ref()
                .is_some_and(pending_shard_refresh_failure_must_block)
            {
                return Some(pending_shard_refresh_failure_description());
            }
            return None;
        }
    };
    let path_tracked = [WORK_EVENT_LOG_RELATIVE, WORK_EVENT_STORE_RELATIVE]
        .into_iter()
        .any(|relative| {
            gwt_core::process::hidden_command("git")
                .args(["ls-files", "--error-unmatch", "--", relative])
                .current_dir(worktree)
                .output()
                .is_ok_and(|output| output.status.success())
        });
    if receipt.is_none() && !path_exists && !path_tracked {
        return None;
    }
    match receipt.as_ref() {
        Some(record) => match work_event_receipt_authorizes_current_generation(worktree, record) {
            Ok(true) => {}
            // #4011: the receipt is minted only by a terminal `workspace.update`,
            // and that update refuses a terminal canonical Work, so once the
            // Work is terminal no generation can ever re-mint a stale receipt.
            // Treat it like a missing one (#3459) and let the delivery
            // evaluation below decide; it still fails closed on an undelivered
            // event log.
            Ok(false) if canonical_work_for_worktree_is_terminal(worktree) => {}
            Ok(false) => {
                return Some(stale_work_event_receipt_description(
                    record,
                    current_binding.as_ref(),
                ));
            }
            Err(error) => {
                tracing::warn!(%error, "work event settlement receipt authority is unreadable");
                return None;
            }
        },
        // #3459: demanding the receipt is only honest while the terminal Work
        // update that mints it is still reachable. A terminal canonical Work
        // can never accept one — `workspace.update` resolves its target with
        // `allow_terminal: false` and `workspace.ensure` refuses outright — so
        // this branch would otherwise close completion for good. Fall through
        // to the delivery evaluation below, which still fails closed on an
        // undelivered event log.
        None if current_binding.is_some() && !canonical_work_for_worktree_is_terminal(worktree) => {
            return Some(
                "Work event settlement is not closed: the current execution generation has no generation-scoped Work event receipt. Complete its terminal Work update, commit it, and push it before retrying."
                    .to_string(),
            );
        }
        _ => {}
    }

    let mut comparison = None;
    let status = if let Some(receipt) = receipt {
        match save_work_event_settlement_record_with_comparison(
            worktree,
            &receipt.session_id,
            false,
        ) {
            Ok((refreshed, observed)) => {
                comparison = observed;
                refreshed.status
            }
            Err(error) => {
                tracing::warn!(%error, "work event settlement receipt could not be refreshed");
                if pending_shard_refresh_failure_must_block(&receipt) {
                    return Some(pending_shard_refresh_failure_description());
                }
                return None;
            }
        }
    } else {
        evaluate_work_event_settlement_for_path(worktree, None, &mut comparison)
    };
    match status {
        WorkEventSettlementStatus::PendingMutation {
            event_id,
            work_id,
            journal_entry_id,
            ..
        } => Some(work_event_settlement_pending_description(
            &event_id,
            &work_id,
            &journal_entry_id,
        )),
        WorkEventSettlementStatus::Settled { .. } => None,
        WorkEventSettlementStatus::Blocked(_)
            if status.severity() == WorkEventSettlementSeverity::Warning =>
        {
            None
        }
        WorkEventSettlementStatus::Blocked(blocker) => Some(
            work_event_settlement_blocker_description(&blocker, worktree, comparison.as_deref()),
        ),
    }
}

/// Keep pending-mutation replacement scoped to the current writer. Historical
/// takeover provenance alone must not pin that writer to an older request.
fn work_event_receipt_authorizes_current_writer(
    worktree: &Path,
    receipt: &WorkEventSettlementRecord,
) -> io::Result<bool> {
    let Some(execution) = execution_state::load(worktree)? else {
        return Ok(receipt.execution_binding.is_none());
    };
    let owner = execution_state::ExecutionOwnerKey {
        kind: execution.owner_kind,
        number: execution.owner_number,
    };
    match receipt.execution_binding.as_ref() {
        Some(binding) => execution_state::execution_binding_authorizes_current_generation(
            worktree,
            owner,
            &receipt.session_id,
            binding,
        ),
        None => Ok(execution_state::current_execution_binding(worktree, owner)?.is_none()),
    }
}

/// A receipt belongs to its generation even after an audited writer takeover.
/// Authenticate its exact historical writer/head without granting producing or
/// verification authority. Successor generations and forged prefixes still fail.
pub(crate) fn work_event_receipt_authorizes_current_generation(
    worktree: &Path,
    receipt: &WorkEventSettlementRecord,
) -> io::Result<bool> {
    let Some(binding) = receipt.execution_binding.as_ref() else {
        return work_event_receipt_authorizes_current_writer(worktree, receipt);
    };
    let Some(execution) = execution_state::load(worktree)? else {
        return Ok(false);
    };
    execution_state::execution_binding_has_current_generation_provenance(
        worktree,
        execution_state::ExecutionOwnerKey {
            kind: execution.owner_kind,
            number: execution.owner_number,
        },
        &receipt.session_id,
        binding,
    )
}

/// #4523: `execution.reopen` appends its Blocked -> Active lifecycle event to
/// the same generation, which advances `ledger_head_hash` and would otherwise
/// invalidate the very record the reopen consumed — forcing a second, identical
/// full verification matrix before the first PR mutation.
///
/// A run record may therefore name the exact current binding or an authentic
/// same-Session lifecycle prefix of the current generation. Unlike bookkeeping
/// provenance, verification remains writer-scoped. Predecessors, successors,
/// takeovers, and foreign Sessions stay refused, and worktree freshness remains
/// a separate gate.
fn record_binding_authorizes_current_generation(
    worktree: &Path,
    session_id: &str,
    record: &VerificationRunRecord,
) -> bool {
    let Some(recorded) = record.execution_binding.as_ref() else {
        return false;
    };
    let Ok(Some(execution)) = execution_state::load(worktree) else {
        return false;
    };
    let owner = execution_state::ExecutionOwnerKey {
        kind: execution.owner_kind,
        number: execution.owner_number,
    };
    execution_state::execution_binding_authorizes_current_generation(
        worktree, owner, session_id, recorded,
    )
    .unwrap_or(false)
}

/// #4011: a stale-generation receipt on a live canonical Work is repairable
/// only by this generation's own terminal update, never by committing or
/// pushing what the predecessor left behind. Name both generations so the
/// agent can tell which one the receipt came from.
fn stale_work_event_receipt_description(
    receipt: &WorkEventSettlementRecord,
    current_binding: Option<&ExecutionBindingIdentity>,
) -> String {
    let receipt_generation = receipt
        .execution_binding
        .as_ref()
        .map_or("legacy (unbound)", |binding| binding.generation_id.as_str());
    let current_generation =
        current_binding.map_or("unknown", |binding| binding.generation_id.as_str());
    if receipt.execution_binding.is_some() && receipt_generation == current_generation {
        return format!(
            "Work event settlement is not closed: the receipt names the current execution generation `{current_generation}`, but its Session or ledger binding does not authorize this execution. Record an authorized terminal workspace.update for the assigned Work, then commit and push its event before retrying."
        );
    }
    format!(
        "Work event settlement is not closed: this receipt belongs to a legacy or predecessor execution generation (receipt `{receipt_generation}`, current generation `{current_generation}`) and the current generation has not recorded its own terminal Work update. Committing or pushing the predecessor's Work event cannot repair this: record this generation's terminal workspace.update for the canonical Work, then commit and push the Work event store before retrying."
    )
}

pub(crate) fn work_event_settlement_pending_description(
    event_id: &str,
    work_id: &str,
    journal_entry_id: &str,
) -> String {
    format!(
        "Work event settlement is not closed: terminal event `{event_id}` for Work `{work_id}` (journal `{journal_entry_id}`) has not been persisted to its exact shard in `{WORK_EVENT_STORE_RELATIVE}/` (legacy receipts use `{WORK_EVENT_LOG_RELATIVE}`). Retry the terminal workspace.update so Host recovery can finish, then commit and push the event store before retrying."
    )
}

pub(crate) fn work_event_settlement_blocker_description(
    blocker: &WorkEventSettlementBlocker,
    worktree: &Path,
    comparison: Option<&str>,
) -> String {
    let comparison = comparison.filter(|_| {
        matches!(
            blocker,
            WorkEventSettlementBlocker::CommitNotPushed
                | WorkEventSettlementBlocker::RemoteDiverged
        )
    });
    work_event_settlement_blocker_description_with_gate(
        blocker,
        crate::cli::hook::workflow_policy::identity_gate_closed(worktree),
        comparison,
    )
}

/// SPEC #3590 FR-028: name the two refs and SHAs the delivery check compared.
/// Use the evaluator's values, including the exact shard and integration base.
fn work_event_settlement_comparison(
    event_commit: &str,
    upstream_ref: &str,
    upstream_tip: &str,
) -> String {
    format!("compared event commit `{event_commit}` with `{upstream_ref}` at `{upstream_tip}`")
}

/// Issue #4533 (AC-1): the refusal demands a commit, and while the Agent
/// Workspace identity gate is closed that commit is denied before it runs. The
/// two rules used to contradict each other in the agent's face. Name the gate
/// and the exact order that lifts it, so the instruction the agent is given is
/// one it can actually execute.
pub(crate) fn work_event_settlement_blocker_description_with_gate(
    blocker: &WorkEventSettlementBlocker,
    identity_gate_closed: bool,
    comparison: Option<&str>,
) -> String {
    let reason = match blocker {
        WorkEventSettlementBlocker::PathDirty { states } => {
            let states = states
                .iter()
                .map(|state| match state {
                    WorkEventPathState::Staged => "staged",
                    WorkEventPathState::Unstaged => "unstaged",
                    WorkEventPathState::Untracked => "untracked",
                    WorkEventPathState::Deleted => "deleted",
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "the Work event store (`{WORK_EVENT_STORE_RELATIVE}/`, legacy `{WORK_EVENT_LOG_RELATIVE}`) is dirty ({states})"
            )
        }
        WorkEventSettlementBlocker::PathDirtyInUnreachableEnvironment {
            states,
            environment,
        } => {
            let states = states
                .iter()
                .map(|state| match state {
                    WorkEventPathState::Staged => "staged",
                    WorkEventPathState::Unstaged => "unstaged",
                    WorkEventPathState::Untracked => "untracked",
                    WorkEventPathState::Deleted => "deleted",
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "the Work event store (`{WORK_EVENT_STORE_RELATIVE}/`, legacy `{WORK_EVENT_LOG_RELATIVE}`) is dirty ({states}), but remote reachability is unavailable ({environment:?})"
            )
        }
        WorkEventSettlementBlocker::CommitNotPushed => {
            "the latest Work event commit is not contained by its configured upstream".to_string()
        }
        WorkEventSettlementBlocker::MissingUpstream => {
            "the current branch has no usable configured upstream".to_string()
        }
        WorkEventSettlementBlocker::RemoteDiverged => {
            "the latest Work event commit and configured upstream have diverged".to_string()
        }
        WorkEventSettlementBlocker::GitStatusError => {
            format!(
                "Git could not prove the state of `{WORK_EVENT_STORE_RELATIVE}/` and legacy `{WORK_EVENT_LOG_RELATIVE}`"
            )
        }
        WorkEventSettlementBlocker::RemoteReadbackError => {
            "the configured upstream could not be fetched and read back".to_string()
        }
        WorkEventSettlementBlocker::InvalidWorkOnlyCommit =>
            "the commit containing only `.gwt/` bookkeeping does not use the exact `chore(work):` subject prefix"
                .to_string(),
    };
    let reason = match comparison {
        Some(comparison) => format!("{reason} ({comparison})"),
        None => reason,
    };
    let recovery = if matches!(blocker, WorkEventSettlementBlocker::CommitNotPushed) {
        "Push the existing event commit through the repository's normal delivery path, then retry once the compared upstream contains it. Later source-only commits do not need to be pushed.".to_string()
    } else if matches!(blocker, WorkEventSettlementBlocker::RemoteDiverged) {
        "Integrate the existing event commit with the compared upstream without rewriting it, using the repository's normal delivery path, then retry once that upstream contains the event commit. Later source-only commits do not need to be pushed.".to_string()
    } else if matches!(blocker, WorkEventSettlementBlocker::MissingUpstream) {
        "Restore the owning branch environment and its usable configured upstream through the repository's normal work-environment path, then retry. Keep the existing event commit and source unchanged.".to_string()
    } else if matches!(blocker, WorkEventSettlementBlocker::RemoteReadbackError) {
        "Restore the Git environment and access to the configured upstream so it can be fetched and read back, then retry. Keep the existing event commit and source unchanged.".to_string()
    } else if matches!(blocker, WorkEventSettlementBlocker::GitStatusError) {
        "Restore the Git environment so the Work event store and existing commit information can be inspected, then retry. Keep the existing event commit and source unchanged.".to_string()
    } else if matches!(
        blocker,
        WorkEventSettlementBlocker::PathDirtyInUnreachableEnvironment { .. }
    ) {
        "Restore the Git environment and access to the configured upstream, then retry to inspect the remaining Work event changes before committing or pushing them. Keep the existing event commit and source unchanged.".to_string()
    } else if matches!(blocker, WorkEventSettlementBlocker::InvalidWorkOnlyCommit) {
        "Correct the existing bookkeeping-only event commit's subject to start with the exact `chore(work):` prefix only through the repository's authorized history repair process. Keep the Work event store and source unchanged. Deliver the corrected commit through the repository's normal delivery path, then retry once its configured upstream contains it.".to_string()
    } else {
        format!("Commit `{WORK_EVENT_STORE_RELATIVE}/` (or legacy `{WORK_EVENT_LOG_RELATIVE}`) with the related source changes (or use the exact `chore(work):` prefix for a bookkeeping-only commit), push the commit that contains it to its configured upstream, and retry. If `.gwt/` is broadly ignored, force-add every exact canonical shard individually; never force-add the event directory.")
    };
    format!(
        "Work event settlement is not closed: {reason}. This is a bookkeeping delivery requirement, separate from product verification evidence. {recovery}{}",
        identity_gate_escape_suffix(identity_gate_closed)
    )
}

/// Issue #4533 (AC-1/AC-3): the ordered escape from the identity gate,
/// appended to any refusal that demands a commit or push while the gate is closed.
/// Empty when the gate is open, so the common refusal stays short.
fn identity_gate_escape_suffix(identity_gate_closed: bool) -> &'static str {
    if !identity_gate_closed {
        return "";
    }
    " The Agent Workspace identity gate is closed for this session, so the required Git operations are denied before they run. Lift the gate first, one single-segment gwtd command each: (1) `execution.adopt` with `params.reason` to take over this worktree's Execution Control Record, (2) `workspace.ensure` with `params.purpose` + `params.current_focus`, (3) `workspace.update` with the same two fields. Then retry the required Git operations and settlement. While the gate is closed you may also run `execution.repair`, `execution.reopen`, `execution.release_prepared`, and `memory.add`, so record what trapped you before escaping."
}

/// Only the successful PR mutation path calls this with the event returned by
/// its writer. A kind:pr payload alone is not producer provenance. Keep the
/// exact canonical bytes outside the checkout, scoped to this worktree.
pub(crate) fn certify_pr_delivery_event(
    worktree: &Path,
    event: &gwt_core::workspace_projection::WorkEvent,
) -> io::Result<()> {
    if event.kind != gwt_core::workspace_projection::WorkEventKind::Pr {
        return Err(io::Error::other("delivery certificate requires a PR event"));
    }
    let path = gwt_core::paths::gwt_repo_local_work_event_shard_path(worktree, &event.id);
    let bytes =
        gwt_core::workspace_projection::canonical_workspace_work_event_bytes(event, worktree)
            .map_err(io::Error::other)?;
    if fs::read(&path)? != bytes {
        return Err(io::Error::other(
            "PR delivery event changed before certification",
        ));
    }
    let name = format!(
        "pr-delivery-{}",
        path.file_name().unwrap().to_string_lossy()
    );
    let Some(trusted_dir) = super::trusted_store::trusted_dir_for_worktree(worktree) else {
        // Legacy/unmanaged repositories without a trusted scope retain their
        // existing PR behavior and receive no settlement exemption.
        return Ok(());
    };
    // This is a complete per-event write, not shared read-modify-write state.
    // Ready PR dispatch already holds the non-reentrant trusted-store lease.
    super::trusted_store::write_to_resolved_dir(&trusted_dir, &name, &bytes)?;
    let saved = super::trusted_store::read_from_resolved_dir(&trusted_dir, &name)?
        .ok_or_else(|| io::Error::other("PR delivery certificate disappeared"))?;
    if saved.as_bytes() != bytes {
        return Err(io::Error::other(
            "PR delivery certificate readback mismatch",
        ));
    }
    Ok(())
}

fn is_certified_pr_delivery_event(worktree: &Path, relative: &[u8]) -> bool {
    if classify_path(relative) != DeliveryPath::WorkEventShard {
        return false;
    }
    let Ok(relative) = std::str::from_utf8(relative) else {
        return false;
    };
    let path = worktree.join(relative);
    if !fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_file()) {
        return false;
    }
    let name = format!(
        "pr-delivery-{}",
        path.file_name().unwrap().to_string_lossy()
    );
    match (super::trusted_store::read(worktree, &name), fs::read(path)) {
        (Ok(Some(certified)), Ok(actual)) => certified.as_bytes() == actual,
        _ => false,
    }
}

/// Preserve uncommitted Work history before releasing a defunct execution.
pub(crate) fn archive_untracked_work_events_for_recovery(worktree: &Path) -> io::Result<usize> {
    use gwt_core::workspace_projection::{
        preserve_workspace_work_event_log_as_shards, workspace_work_event_shard_matches, WorkEvent,
    };

    let canonical_worktree = dunce::canonicalize(worktree)?;
    let worktree = canonical_worktree.as_path();
    let dirty = work_event_dirty_paths(worktree)
        .map_err(|()| io::Error::other("cannot inspect Work events before execution recovery"))?;
    let archive_dir = gwt_core::paths::gwt_recovered_work_events_dir_for_repo_path(worktree);
    let mut archived = 0;
    for dirty in dirty {
        if dirty.state != WorkEventPathState::Untracked
            || classify_path(dirty.path.as_bytes()) != DeliveryPath::WorkEventShard
        {
            continue;
        }
        let source = worktree.join(&dirty.path);
        let original = fs::read(&source)?;
        let Ok(event) = serde_json::from_slice::<WorkEvent>(&original) else {
            continue;
        };
        if source != gwt_core::paths::gwt_repo_local_work_event_shard_path(worktree, &event.id)
            || !workspace_work_event_shard_matches(worktree, &event).map_err(io::Error::other)?
        {
            continue;
        }
        let copies = preserve_workspace_work_event_log_as_shards(&source, &archive_dir)
            .map_err(io::Error::other)?;
        if copies.len() != 1 || fs::read(&copies[0])? != original || fs::read(&source)? != original
        {
            return Err(io::Error::other(
                "Work event changed during execution recovery",
            ));
        }
        // Issue #8121: the ingest folded this shard from the worktree store.
        // Tell it the removal is ours before the file goes, so the missing
        // source drops its fingerprint instead of forcing a full rebuild.
        if let Err(error) = gwt_core::work_events_intake::retire_worktree_source(
            &gwt_core::paths::gwt_workspace_work_events_intake_state_path_for_repo_path(worktree),
            &gwt_core::work_events_intake::RetiredWorktreeSource::new(worktree, &dirty.path),
        ) {
            tracing::warn!(%error, path = %source.display(), "retired Work event source was not recorded");
        }
        fs::remove_file(&source)?;
        archived += 1;
    }
    if archived > 0 {
        tracing::info!(archived, path = %archive_dir.display(), "preserved Work events before execution recovery");
    }
    Ok(archived)
}

fn work_event_path_states(worktree: &Path) -> Result<Vec<WorkEventPathState>, ()> {
    let mut states = work_event_dirty_paths(worktree)?
        .into_iter()
        .map(|dirty| dirty.state)
        .collect::<Vec<_>>();
    states.sort_unstable();
    states.dedup();
    Ok(states)
}

/// Why a Work event path was judged dirty (Issue #5072 AC-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkEventDirtyBasis {
    /// Reported by `git status --porcelain=v1`.
    GitStatusPorcelain,
    /// An ignored canonical shard that `git status` hides; gwt still requires
    /// it to be force-added and delivered.
    GwtIgnoredShard,
}

/// One concrete dirty Work event path and the evidence behind it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkEventDirtyPath {
    pub path: String,
    pub state: WorkEventPathState,
    pub basis: WorkEventDirtyBasis,
}

/// Live scan of the Work event store: every dirty path with its basis.
/// An empty list means `git status` is clean for the store and no ignored
/// canonical shard is pending.
pub(crate) fn work_event_dirty_paths(worktree: &Path) -> Result<Vec<WorkEventDirtyPath>, ()> {
    // `--no-optional-locks`: a read-only scan must not refresh the index. The
    // rewrite would contend for `index.lock` with a running agent and would
    // make every scan look like a store change to the diagnosis cache.
    let output = gwt_core::process::hidden_command("git")
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignored=traditional",
            "--",
            WORK_EVENT_LOG_RELATIVE,
            WORK_EVENT_STORE_RELATIVE,
        ])
        .current_dir(worktree)
        .output()
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    let stdout = String::from_utf8(output.stdout).map_err(|_| ())?;
    let mut dirty = Vec::new();
    for line in stdout.lines() {
        let bytes = line.as_bytes();
        if bytes.len() < 3 {
            return Err(());
        }
        let (index, worktree_state) = (bytes[0], bytes[1]);
        if index == b'!' && worktree_state == b'!' {
            let path = &bytes[3..];
            if classify_path(path) == DeliveryPath::WorkEventShard
                && !is_certified_pr_delivery_event(worktree, path)
            {
                dirty.push(WorkEventDirtyPath {
                    path: line[3..].to_string(),
                    state: WorkEventPathState::Untracked,
                    basis: WorkEventDirtyBasis::GwtIgnoredShard,
                });
            }
            continue;
        }
        let mut push = |state| {
            dirty.push(WorkEventDirtyPath {
                path: line[3..].to_string(),
                state,
                basis: WorkEventDirtyBasis::GitStatusPorcelain,
            });
        };
        if index == b'?' && worktree_state == b'?' {
            if is_certified_pr_delivery_event(worktree, &bytes[3..]) {
                continue;
            }
            push(WorkEventPathState::Untracked);
            continue;
        }
        if index == b'D' || worktree_state == b'D' {
            push(WorkEventPathState::Deleted);
        }
        if index != b' ' && index != b'D' {
            push(WorkEventPathState::Staged);
        }
        if worktree_state != b' ' && worktree_state != b'D' {
            push(WorkEventPathState::Unstaged);
        }
    }
    Ok(dirty)
}

/// Diagnosis-only view of [`work_event_dirty_paths`] (Issue #7616).
///
/// The GUI diagnoses every Work on a fixed cadence, and a live scan starts
/// `git status` over the whole Work event store. This view reuses the last
/// scan while the files that decide its answer are unchanged, so an idle
/// store starts no Git. Delivery gates keep calling the live scan.
pub(crate) fn work_event_dirty_paths_for_diagnosis(
    worktree: &Path,
) -> Result<Vec<WorkEventDirtyPath>, ()> {
    work_event_dirty_paths_for_diagnosis_at(worktree, std::time::SystemTime::now()).0
}

/// Worktree-local observations for one display projection. Delivery and
/// execution operations still perform their usual independent checks.
#[derive(Default)]
pub(super) struct ProjectionWorkEventScans(WorkEventScanCache);

impl ProjectionWorkEventScans {
    pub(super) fn read(&mut self, worktree: &Path) -> Result<Vec<WorkEventDirtyPath>, ()> {
        if let Some((_, paths)) = self.0.get(worktree) {
            return Ok(paths.clone());
        }
        let (result, fingerprint) =
            work_event_dirty_paths_for_diagnosis_at(worktree, std::time::SystemTime::now());
        if let (Ok(paths), Some(fingerprint)) = (&result, fingerprint) {
            self.0
                .insert(worktree.to_path_buf(), (fingerprint, paths.clone()));
        }
        result
    }

    pub(super) fn dependencies(&self) -> WorkEventDiagnosisDependencies {
        WorkEventDiagnosisDependencies(
            self.0
                .iter()
                .map(|(path, (stamp, _))| (path.clone(), *stamp))
                .collect(),
        )
    }
}

#[derive(Debug)]
pub(super) struct WorkEventDiagnosisDependencies(Vec<(PathBuf, [u8; 32])>);

impl WorkEventDiagnosisDependencies {
    pub(super) fn unchanged(&self) -> bool {
        self.0.iter().all(|(path, stamp)| {
            work_event_store_fingerprint(path).is_some_and(|(current, _)| current == *stamp)
        })
    }
}

/// Timestamps younger than this cannot prove that no later write shares
/// their tick, so such a scan is not reused.
const WORK_EVENT_SCAN_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);
const WORK_EVENT_SCAN_CACHE_LIMIT: usize = 4096;

type WorkEventScanCache = std::collections::HashMap<PathBuf, ([u8; 32], Vec<WorkEventDirtyPath>)>;

fn work_event_scan_cache() -> std::sync::MutexGuard<'static, WorkEventScanCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<WorkEventScanCache>> =
        std::sync::OnceLock::new();
    CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn work_event_dirty_paths_for_diagnosis_at(
    worktree: &Path,
    now: std::time::SystemTime,
) -> (Result<Vec<WorkEventDirtyPath>, ()>, Option<[u8; 32]>) {
    let before = work_event_store_fingerprint(worktree);
    if let Some((digest, _)) = &before {
        if let Some((cached, dirty)) = work_event_scan_cache().get(worktree) {
            if cached == digest {
                return (Ok(dirty.clone()), Some(*digest));
            }
        }
    }
    let scanned = work_event_dirty_paths(worktree);
    work_event_scan_cache().remove(worktree);
    // Reuse only a scan that nothing raced: the same facts before and after,
    // all older than the timestamp resolution.
    if let (Ok(dirty), Some((digest, newest))) = (&scanned, before) {
        let settled = newest.is_none_or(|newest| {
            now.duration_since(newest)
                .is_ok_and(|age| age >= WORK_EVENT_SCAN_SETTLE)
        });
        if settled && work_event_store_fingerprint(worktree).is_some_and(|after| digest == after.0)
        {
            // Never hold the process-wide cache lock across filesystem I/O.
            let mut cache = work_event_scan_cache();
            if cache.len() >= WORK_EVENT_SCAN_CACHE_LIMIT {
                cache.clear();
            }
            cache
                .entry(worktree.to_path_buf())
                .or_insert_with(|| (digest, dirty.clone()));
            return (scanned, Some(digest));
        }
    }
    (scanned, None)
}

#[cfg(test)]
thread_local! {
    static WORK_EVENT_FINGERPRINT_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Digest and newest timestamp of the files that decide the Work event
/// `git status` answer, read without starting Git: the index, HEAD and its
/// branch ref, the ignore rules, the event log, the store directory with its
/// direct children, and the trusted store that certifies delivery events.
/// A shard is written by create or rename, which touches its directory; an
/// in-place rewrite of an existing shard is seen at the next such change.
/// `None` means the facts are unreadable and the scan must not be reused.
fn work_event_store_fingerprint(
    worktree: &Path,
) -> Option<([u8; 32], Option<std::time::SystemTime>)> {
    #[cfg(test)]
    WORK_EVENT_FINGERPRINT_READS.set(WORK_EVENT_FINGERPRINT_READS.get() + 1);
    let git_dir = gwt_core::repo_hash::resolve_git_dir(worktree)?;
    let common_dir = gwt_core::repo_hash::repository_common_dir(worktree)?;
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let store = worktree.join(WORK_EVENT_STORE_RELATIVE);
    let mut paths = vec![
        git_dir.join("index"),
        git_dir.join("HEAD"),
        common_dir.join("packed-refs"),
        common_dir.join("info").join("exclude"),
        worktree.join(".gitignore"),
        worktree.join(WORK_EVENT_LOG_RELATIVE),
        store.clone(),
    ];
    if let Some(branch_ref) = head.trim().strip_prefix("ref: ") {
        paths.push(common_dir.join(branch_ref));
    }
    paths.extend(super::trusted_store::trusted_dir_for_worktree(worktree));
    // Unix DirEntry metadata may be relative to an open directory. Reject
    // the whole observation if the path was rebound during enumeration.
    #[cfg(unix)]
    let store_identity = || {
        use std::os::unix::fs::MetadataExt;
        match fs::metadata(&store) {
            Ok(m) => Some(Some((m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))),
            Err(e) if e.kind() == ErrorKind::NotFound => Some(None),
            Err(_) => None,
        }
    };
    #[cfg(unix)]
    let before = store_identity()?;
    let mut children = match fs::read_dir(&store) {
        Ok(entries) => entries.collect::<io::Result<Vec<_>>>().ok()?,
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(_) => return None,
    };
    // Every child has the same prefix. Only compare the final component.
    children.sort_by_cached_key(fs::DirEntry::file_name);

    let mut hasher = Sha256::new();
    hasher.update(head.as_bytes());
    let mut newest = None;
    let fixed = paths.into_iter().map(|path| {
        let metadata = fs::symlink_metadata(&path);
        (path, metadata)
    });
    let children = children.into_iter().map(|entry| {
        let path = entry.path();
        #[cfg(unix)]
        let metadata = entry.metadata();
        // Windows DirEntry can contain attributes cached at enumeration.
        #[cfg(not(unix))]
        let metadata = fs::symlink_metadata(&path);
        (path, metadata)
    });
    for (path, metadata) in fixed.chain(children) {
        hasher.update(path.to_string_lossy().as_bytes());
        match metadata {
            Ok(metadata) => {
                let modified = metadata.modified().ok()?;
                let since_epoch = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
                hasher.update([1, u8::from(metadata.is_dir())]);
                hasher.update(metadata.len().to_le_bytes());
                hasher.update(since_epoch.as_nanos().to_le_bytes());
                newest = newest.max(Some(modified));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => hasher.update([0]),
            Err(_) => return None,
        }
    }
    #[cfg(unix)]
    if before != store_identity()? {
        return None;
    }
    Some((hasher.finalize().into(), newest))
}

fn event_commit_has_non_bookkeeping_change(
    worktree: &Path,
    event_commit: &str,
) -> Result<bool, ()> {
    let output = gwt_core::process::hidden_command("git")
        .args([
            "show",
            "--root",
            "--first-parent",
            "--format=",
            "--name-only",
            "-r",
            "-z",
            event_commit,
        ])
        .current_dir(worktree)
        .output()
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    let mut saw_event_path = false;
    let mut saw_non_bookkeeping = false;
    for path in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        if path == WORK_EVENT_LOG_RELATIVE.as_bytes()
            || path
                .strip_prefix(WORK_EVENT_STORE_RELATIVE.as_bytes())
                .is_some_and(|suffix| suffix.first() == Some(&b'/'))
        {
            saw_event_path = true;
        } else if matches!(
            classify_path(path),
            DeliveryPath::Product | DeliveryPath::TaskNotes
        ) {
            saw_non_bookkeeping = true;
        }
    }
    if !saw_event_path {
        return Err(());
    }
    Ok(saw_non_bookkeeping)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpstreamFailure {
    Missing,
    Git,
}

fn configured_upstream(worktree: &Path) -> Result<(String, String, String), UpstreamFailure> {
    let output = gwt_core::process::hidden_command("git")
        .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
        .current_dir(worktree)
        .output()
        .map_err(|_| UpstreamFailure::Git)?;
    if !output.status.success() {
        return match output.status.code() {
            Some(1) => Err(UpstreamFailure::Missing),
            _ => Err(UpstreamFailure::Git),
        };
    }
    let branch = String::from_utf8(output.stdout)
        .map(|value| value.trim().to_string())
        .map_err(|_| UpstreamFailure::Git)?;
    if branch.is_empty() {
        return Err(UpstreamFailure::Missing);
    }
    let remote_key = format!("branch.{branch}.remote");
    let merge_key = format!("branch.{branch}.merge");
    let remote = git_config_value(worktree, &remote_key)?;
    let merge_ref = git_config_value(worktree, &merge_key)?;
    if remote.is_empty() || remote == "." || !merge_ref.starts_with("refs/heads/") {
        return Err(UpstreamFailure::Missing);
    }
    let branch_name = merge_ref
        .strip_prefix("refs/heads/")
        .ok_or(UpstreamFailure::Missing)?;
    let upstream_ref = format!("refs/remotes/{remote}/{branch_name}");
    Ok((remote, merge_ref, upstream_ref))
}

fn git_config_value(worktree: &Path, key: &str) -> Result<String, UpstreamFailure> {
    let output = gwt_core::process::hidden_command("git")
        .args(["config", "--get", key])
        .current_dir(worktree)
        .output()
        .map_err(|_| UpstreamFailure::Git)?;
    if !output.status.success() {
        return match output.status.code() {
            Some(1) => Err(UpstreamFailure::Missing),
            _ => Err(UpstreamFailure::Git),
        };
    }
    String::from_utf8(output.stdout)
        .map(|value| value.trim().to_string())
        .map_err(|_| UpstreamFailure::Git)
}

/// A remote that stops answering counts as unreachable after this long. The
/// Stop hook and the PR operations wait for the answer.
const UPSTREAM_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpstreamTipFailure {
    /// The remote answered that it does not have the branch gwt started here.
    NeverPushed,
    Unreadable,
}

/// [`fetch_upstream_tip`] of the branch itself. GitHub gets a branch started
/// by hand with its first push (launch-wizard FR-195), so its absence until
/// then says nothing about the connection.
fn read_upstream_tip(
    worktree: &Path,
    remote: &str,
    merge_ref: &str,
) -> Result<String, UpstreamTipFailure> {
    // One limit for both questions to the remote.
    let _limit = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        std::time::Instant::now() + UPSTREAM_FETCH_TIMEOUT,
    );
    // By its name now: one that was renamed still has the first in `merge_ref`.
    let branch = git_stdout(worktree, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .map_err(|()| UpstreamTipFailure::Unreadable)?;
    if let Ok(tip) = fetch_upstream_tip(worktree, remote, merge_ref) {
        gwt_git::seen_on_github(worktree, &branch);
        return Ok(tip);
    }
    if gwt_git::is_unpublished(worktree, &branch)
        && remote_lacks_ref(worktree, remote, merge_ref).unwrap_or(false)
    {
        return Err(UpstreamTipFailure::NeverPushed);
    }
    Err(UpstreamTipFailure::Unreadable)
}

/// Whether any branch the remote is known to have holds `commit`. Work can
/// start from any of them, so what it found there needs no push of its own.
fn is_on_remote(worktree: &Path, remote: &str, commit: &str) -> Result<bool, ()> {
    let remotes = format!("--remotes={remote}");
    git_stdout(worktree, &["rev-list", "-1", commit, "--not", &remotes])
        .map(|missing| missing.is_empty())
}

fn remote_lacks_ref(worktree: &Path, remote: &str, merge_ref: &str) -> Result<bool, ()> {
    let output = run_upstream_git(
        worktree,
        &["ls-remote", "--exit-code", "--refs", remote, merge_ref],
    )?;
    // `--exit-code` answers 2 only when the remote was read and has no match.
    Ok(output.exit_code == Some(2))
}

fn fetch_upstream_tip(worktree: &Path, remote: &str, merge_ref: &str) -> Result<String, ()> {
    let output = run_upstream_git(
        worktree,
        &["fetch", "--quiet", "--no-tags", remote, merge_ref],
    )?;
    if !output.success() {
        return Err(());
    }
    git_stdout(worktree, &["rev-parse", "FETCH_HEAD"])
}

/// Git against the upstream's remote, for as long as a Stop hook may wait.
fn run_upstream_git(
    worktree: &Path,
    args: &[&str],
) -> Result<gwt_core::process_console::SpawnOutput, ()> {
    let limit = std::time::Instant::now() + UPSTREAM_FETCH_TIMEOUT;
    gwt_core::process_console::spawn_logged_blocking_with_deadline(
        &gwt_core::process_console::global(),
        gwt_core::process_console::ProcessKind::Git,
        "git",
        args,
        gwt_core::process_console::SpawnOptions::new(format!(
            "git {} (Work event delivery)",
            args[0]
        ))
        .current_dir(worktree)
        .env("GIT_TERMINAL_PROMPT", "0"),
        gwt_core::operation_deadline::current().map_or(limit, |deadline| deadline.min(limit)),
    )
    .map_err(|_| ())
}

fn git_stdout(worktree: &Path, args: &[&str]) -> Result<String, ()> {
    let output = gwt_core::process::hidden_command("git")
        .args(args)
        .current_dir(worktree)
        .output()
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    String::from_utf8(output.stdout)
        .map(|value| value.trim().to_string())
        .map_err(|_| ())
}

pub(crate) fn git_is_ancestor(
    worktree: &Path,
    ancestor: &str,
    descendant: &str,
) -> Result<bool, ()> {
    let output = gwt_core::process::hidden_command("git")
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .current_dir(worktree)
        .output()
        .map_err(|_| ())?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(()),
    }
}

/// Shape of a `cargo test` invocation for plan coverage: the selected `-p` /
/// `--package` set plus every other argument in order.
struct CargoTestShape {
    packages: BTreeSet<String>,
    rest: Vec<String>,
}

fn cargo_test_shape(command: &str) -> Option<CargoTestShape> {
    let mut args = split_command_line(command).ok()?.into_iter();
    if args.next()? != "cargo" || args.next()? != "test" {
        return None;
    }
    let mut packages = BTreeSet::new();
    let mut rest = Vec::new();
    let mut passthrough = false;
    while let Some(arg) = args.next() {
        if passthrough {
            rest.push(arg);
            continue;
        }
        if arg == "--" {
            passthrough = true;
            rest.push(arg);
        } else if arg == "-p" || arg == "--package" {
            packages.insert(args.next()?);
        } else if let Some(package) = arg.strip_prefix("--package=") {
            packages.insert(package.to_string());
        } else {
            rest.push(arg);
        }
    }
    Some(CargoTestShape { packages, rest })
}

/// Whether a command the run executed covers a planned command (Issue
/// #4349). Commands match exactly, or — for `cargo test` — when the run
/// selects a superset of the planned `-p` packages with otherwise identical
/// arguments: `cargo test -p gwt-core -p gwt --all-features` covers the
/// derived `cargo test -p gwt --all-features`, so an AC that names the wider
/// matrix is not forced through a second heavy run.
pub(crate) fn command_covers_planned(ran: &str, planned: &str) -> bool {
    if ran == planned {
        return true;
    }
    let (Some(ran), Some(planned)) = (cargo_test_shape(ran), cargo_test_shape(planned)) else {
        return false;
    };
    !planned.packages.is_empty()
        && planned.packages.is_subset(&ran.packages)
        && ran.rest == planned.rest
}

/// Planned commands no executed command covers.
pub(crate) fn planned_commands_missing(planned: &[String], ran: &[String]) -> Vec<String> {
    planned
        .iter()
        .filter(|planned| !ran.iter().any(|ran| command_covers_planned(ran, planned)))
        .cloned()
        .collect()
}

/// Registration-time diff between an explicit plan and the derived matrix
/// (Issue #4349 AC-3): the derived commands the registered plan leaves
/// uncovered, or `None` when it covers them all (trivial matrices included).
pub(crate) fn derived_coverage_note(
    registered: &[String],
    derived: &crate::cli::verify_derivation::DerivedPlan,
) -> Option<String> {
    let uncovered = planned_commands_missing(&derived.commands, registered);
    if uncovered.is_empty() {
        return None;
    }
    let mut note = format!(
        "verify: note — the registered plan does not cover {} derived command(s) from changed surfaces [{}]:\n",
        uncovered.len(),
        derived.surfaces.join(", ")
    );
    for command in &uncovered {
        note.push_str(&format!("  - {command}\n"));
    }
    note.push_str(
        "verify: completion gates accept this registered plan once `verify.run` executes it in full (a `cargo test` run may select a superset of a planned command's `-p` packages); `execution.reopen` recovery still requires `params.derive:true`\n",
    );
    Some(note)
}

/// Minimal quote-aware command splitter: whitespace-separated arguments with
/// double- and single-quote grouping. Deliberately supports no shell
/// features (pipes, redirects, `&&`) — verification commands run as direct
/// process invocations so the recorded command is exactly what executed.
///
/// Leading `KEY=value` assignments stay in the token list here;
/// `take_env_assignments` separates them just before the spawn, so command
/// *validators* (quarantine requests, for one) keep seeing the command
/// exactly as written.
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

/// Environment overrides a verification command carries as leading
/// `KEY=value` tokens, in the order they were written.
type EnvAssignments = Vec<(String, String)>;

/// Whether `key` is a POSIX-shaped environment variable name, so that
/// `KEY=value` is an assignment rather than an ordinary argument that
/// happens to contain `=`.
fn is_env_assignment_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Split off the leading `KEY=value` assignments a command carries, the way
/// a shell would, and return them alongside the command that remains.
///
/// There is no shell here, so without this a command such as CI's rustdoc
/// gate (`RUSTDOCFLAGS="-D warnings" cargo doc …`) would try to spawn a
/// binary literally named `RUSTDOCFLAGS=-D warnings` (#3698). Quotes are
/// already gone by the time [`split_command_line`] hands the tokens over, so
/// `FOO="bar baz"` arrives as the single token `FOO=bar baz`.
pub(crate) fn take_env_assignments(
    tokens: Vec<String>,
) -> Result<(EnvAssignments, Vec<String>), String> {
    let mut env = Vec::new();
    let mut rest = tokens.into_iter().peekable();
    while let Some(token) = rest.peek() {
        let Some((key, value)) = token
            .split_once('=')
            .filter(|(key, _)| is_env_assignment_key(key))
        else {
            break;
        };
        env.push((key.to_string(), value.to_string()));
        rest.next();
    }
    let args: Vec<String> = rest.collect();
    if args.is_empty() {
        return Err("command is only environment assignments, with nothing to run".to_string());
    }
    Ok((env, args))
}

/// Execute one verification command in the worktree and return its exit code
/// plus a bounded output tail (stdout + stderr interleaved by section). A
/// spawn failure (missing binary, Windows `.cmd` shims that
/// `std::process::Command` cannot launch, …) is recorded as a failed result
/// (exit `-1`) instead of aborting the run — the record must be written even
/// when commands fail, and the partial transcript must survive.
/// Live GitHub opt-in must never cross the `verify.run` child boundary
/// (SPEC #4093 FR-008, Issue #3850): a `cargo test` child that inherits it
/// spends the real budget from every fixture-free test.
const LIVE_GITHUB_OPT_IN_ENV: &str = "GWT_ALLOW_REAL_GH";

/// Every environment override a `verify.run` child receives, as explicit
/// `(key, value)` pairs on top of the inherited environment — `None` removes
/// the variable (#4182 AC-7 / AC-11).
///
/// This list exists so the contract is written once instead of being patched
/// one symptom at a time. A `verify.run` child is a test runner, and a test
/// runner that differs from an ordinary shell produces verdicts nobody can
/// reproduce: a command that passes in the terminal but fails under
/// `verify.run` reads as a real RED and sends its owner after a bug that is
/// not there.
///
/// Inherit the caller's environment, including PATH (#4255). gwt's JavaScript
/// commands additionally select the CI Node major at the shared spawn boundary
/// (#7494); other projects/commands keep the inherited PATH. Leading `KEY=value`
/// assignments override this list. The spawn boundary gives each command private temporary
/// directories; isolated baselines additionally scrub Git selection and
/// CARGO_TARGET_DIR without changing PATH.
fn child_environment_contract() -> Vec<(String, Option<String>)> {
    let mut environment = vec![
        // Live GitHub opt-in must never cross the child boundary (SPEC #4093
        // FR-008, Issue #3850): a `cargo test` child that inherits it spends
        // the real budget from every fixture-free test.
        (LIVE_GITHUB_OPT_IN_ENV.to_string(), None),
        // Launch ownership belongs to the caller, not the command's fixtures.
        // Legacy markers otherwise misclassify manual sessions (Issue #4878).
        (
            crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV.to_string(),
            None,
        ),
        (
            crate::autonomous_handoff::GWT_AUTONOMOUS_ISSUE_ENV.to_string(),
            None,
        ),
    ];
    // Share the test defaults with both inherited and daemon-hosted children.
    // Terminal suppression alone does not disable credential helpers or GCM.
    environment.extend(
        gwt_core::process::noninteractive_git_environment()
            .into_iter()
            .map(|(key, value)| (key, Some(value))),
    );
    environment
}

fn apply_child_environment_contract(process: &mut std::process::Command) {
    for (key, value) in child_environment_contract() {
        match value {
            Some(value) => process.env(key, value),
            None => process.env_remove(key),
        };
    }
}

use crate::cli::daemon::verification_host::VerificationHost;
use crate::cli::verification_lease::CommandProgress;

/// The exact environment a `verify.run` child receives, as a complete list.
///
/// The daemon clears its own environment and applies this, so a delegated
/// child sees precisely what an in-process one would. Both paths read the
/// overrides from [`child_environment_contract`], which is why the contract
/// stays a single list.
fn resolved_child_environment(isolated_baseline: bool) -> Vec<(String, String)> {
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    for (key, value) in child_environment_contract() {
        match value {
            Some(value) => {
                env.insert(key, value);
            }
            None => {
                env.remove(&key);
            }
        }
    }
    if isolated_baseline {
        for key in gwt_core::process::GIT_ENV_SCRUB_KEYS {
            env.remove(key);
        }
        env.remove("CARGO_TARGET_DIR");
    }
    env.into_iter().collect()
}

/// Cargo's test-only self dependency can overwrite the operational gwtd with
/// an armed debug artifact, even without --all-features (Issue #4317).
/// This recovery belongs only to the gwt workspace, not projects using gwt.
fn gwtd_artifact_restoration(worktree: &Path, commands: &[String]) -> Result<Vec<String>, String> {
    // The verification driver is pinned outside Cargo's artifacts on Windows,
    // so restoring the operational executable is safe there too (Issue #5480).
    if !is_gwt_checkout(worktree) {
        return Ok(Vec::new());
    }
    let mut restorations = Vec::new();
    for command in commands {
        let tests = split_command_line(command)
            .and_then(take_env_assignments)
            .is_ok_and(|(_, args)| {
                args.first().map(String::as_str) == Some("cargo")
                    && (args.get(1).map(String::as_str) == Some("test")
                        || (args.get(1).map(String::as_str) == Some("nextest")
                            && args.get(2).map(String::as_str) == Some("run")))
            });
        if tests {
            if let Some(restoration) = gwtd_artifact_restore_command(worktree, command)? {
                if !restorations.contains(&restoration) {
                    restorations.push(restoration);
                }
            }
        }
    }
    Ok(restorations)
}

fn gwtd_artifact_restore_command(worktree: &Path, command: &str) -> Result<Option<String>, String> {
    if !is_gwt_checkout(worktree) {
        return Ok(None);
    }
    let Some(target) =
        crate::cli::verification_lease::effective_cargo_target(worktree, command, false)?
    else {
        return Ok(None);
    };
    let target = target
        .to_str()
        .ok_or("gwtd artifact restoration target is not UTF-8")?;
    // Pin the resolved target even when recovery scrubs CARGO_TARGET_DIR.
    // The runner's splitter supports quoted fragments, not backslash escapes.
    Ok(Some(format!(
        "cargo build -p gwt --bin gwtd --target-dir '{}'",
        target.replace('\'', "'\"'\"'")
    )))
}

/// Effective commands, the index where appended restorations start, and
/// (arming command, restoration command) pairs.
type RestorationMatrix = (Vec<String>, usize, Vec<(String, String)>);

/// Append operational gwtd restoration after the matrix, unless a registered
/// command already rebuilds that same unarmed artifact after its last arming
/// test. That registered command then serves as the restoration, so it still
/// runs after a failure and no unregistered duplicate waits for admission once
/// every registered command has passed (Issue #7318).
fn matrix_with_gwtd_restoration(
    worktree: &Path,
    commands: &[String],
) -> Result<RestorationMatrix, VerificationError> {
    let mut restoration_by_command: Vec<(String, String)> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for command in commands {
        let mut covered = Vec::new();
        for restoration in &pending {
            if is_explicit_gwtd_restoration(worktree, command, restoration)? {
                covered.push(restoration.clone());
            }
        }
        for restoration in covered {
            pending.retain(|pending| pending != &restoration);
            for (_, mapped) in restoration_by_command.iter_mut() {
                if *mapped == restoration {
                    *mapped = command.clone();
                }
            }
        }
        for restoration in gwtd_artifact_restoration(worktree, std::slice::from_ref(command))? {
            if !pending.contains(&restoration) {
                pending.push(restoration.clone());
            }
            restoration_by_command.push((command.clone(), restoration));
        }
    }
    let mut effective_commands = commands.to_vec();
    let restoration_start = effective_commands.len();
    effective_commands.extend(pending);
    Ok((
        effective_commands,
        restoration_start,
        restoration_by_command,
    ))
}

/// A plain `cargo build -p gwt --bin gwtd [--target-dir DIR]` resolving to the
/// restoration's target rebuilds the same unarmed artifact.
fn is_explicit_gwtd_restoration(
    worktree: &Path,
    command: &str,
    restoration: &str,
) -> Result<bool, String> {
    let Ok((assignments, args)) = split_command_line(command).and_then(take_env_assignments) else {
        return Ok(false);
    };
    let plain = ["cargo", "build", "-p", "gwt", "--bin", "gwtd"];
    let shape = args.len() >= plain.len()
        && args[..plain.len()].iter().map(String::as_str).eq(plain)
        && (args.len() == plain.len()
            || (args.len() == plain.len() + 2 && args[plain.len()] == "--target-dir"));
    if !assignments.is_empty() || !shape {
        return Ok(false);
    }
    Ok(gwtd_artifact_restore_command(worktree, command)?.as_deref() == Some(restoration))
}

/// Identify this repository without comparing another project's HEAD to gwt's.
pub(super) fn is_gwt_checkout(worktree: &Path) -> bool {
    let manifest =
        |path: &Path| toml::from_str::<toml::Value>(&fs::read_to_string(path).ok()?).ok();
    let Some(workspace) = manifest(&worktree.join("Cargo.toml")) else {
        return false;
    };
    if !workspace
        .get("workspace")
        .and_then(|workspace| workspace.get("members"))
        .and_then(toml::Value::as_array)
        .is_some_and(|members| {
            members
                .iter()
                .any(|member| member.as_str() == Some("crates/gwt"))
        })
    {
        return false;
    }
    let Some(package) = manifest(&worktree.join("crates/gwt/Cargo.toml")) else {
        return false;
    };
    package
        .get("package")
        .and_then(|package| package.get("name"))
        .and_then(toml::Value::as_str)
        == Some("gwt")
        && package
            .get("features")
            .and_then(|features| features.get("test-gh-guard"))
            .is_some()
        && package
            .get("bin")
            .and_then(toml::Value::as_array)
            .is_some_and(|binaries| {
                binaries.iter().any(|binary| {
                    binary.get("name").and_then(toml::Value::as_str) == Some("gwtd")
                        && binary.get("path").and_then(toml::Value::as_str)
                            == Some("src/bin/gwtd.rs")
                })
            })
}

/// Keep recovery (including failures) in the deferred admission diagnostic,
/// without presenting unexecuted commands as passing verification evidence.
#[cfg(all(test, not(windows)))]
fn restore_gwtd_after_deferral(
    worktree: &Path,
    command: &str,
    host: &VerificationHost,
    artifacts: Option<&crate::cli::verification_lease::BuildArtifactGuard>,
) -> String {
    restore_gwtd_after_deferral_cancellable(worktree, command, host, artifacts, None)
}

fn restore_gwtd_after_deferral_cancellable(
    worktree: &Path,
    command: &str,
    host: &VerificationHost,
    artifacts: Option<&crate::cli::verification_lease::BuildArtifactGuard>,
    check: Option<&CancellationCheck<'_>>,
) -> String {
    let command = match gwtd_artifact_restore_command(worktree, command) {
        Ok(Some(command)) => command,
        Ok(None) => {
            return "gwtd artifact restoration: skipped (no eligible gwt artifact target)"
                .to_string();
        }
        Err(error) => return format!("gwtd artifact restoration: failed: {error}"),
    };
    let run = |command: &str| {
        execute_command_with_artifact_guard_cancellable(
            worktree, command, true, None, host, None, artifacts, check,
        )
    };
    let report = |command: &str, result| match result {
        Ok((0, _, _, _)) => format!("gwtd artifact restoration: restored (`{command}`)"),
        Ok((code, _, output, _)) => format!(
            "gwtd artifact restoration: failed (`{command}`, exit {code}); \
             restore from the checkout root before GitHub operations: {output}"
        ),
        Err(error) => format!("gwtd artifact restoration: failed (`{command}`): {error}"),
    };
    match run(&command) {
        Ok((code, signal, output, streams)) if code != 0 => {
            // Issue #7319: Cargo cannot delete a running gwtd.exe (os error 5).
            // Rename frees the output path; the holder keeps the parked image.
            #[cfg(windows)]
            if let Some(locked) = driver::locked_gwtd_image_path(&output) {
                if driver::park_running_image(&locked).is_ok() {
                    return report(&command, run(&command));
                }
            }
            report(&command, Ok((code, signal, output, streams)))
        }
        other => report(&command, other),
    }
}

/// Assemble once for both local and daemon launches (Issue #4830).
fn verification_command_arguments(
    args: &[String],
    capture: Option<&headed_e2e::Capture>,
) -> Vec<String> {
    let mut args = args.to_vec();
    if let Some(capture) = capture {
        args.extend(capture.arguments());
    }
    #[cfg(windows)]
    {
        use base64::Engine;
        let executable = Path::new(&args[0])
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if executable.eq_ignore_ascii_case("pwsh") || executable.eq_ignore_ascii_case("powershell")
        {
            if let Some(file) = args
                .iter()
                .take_while(|arg| {
                    ![
                        "-Command",
                        "-c",
                        "-EncodedCommand",
                        "-e",
                        "-ec",
                        "-CommandWithArgs",
                        "-cwa",
                    ]
                    .iter()
                    .any(|mode| arg.eq_ignore_ascii_case(mode))
                        && !arg.to_ascii_lowercase().ends_with(".ps1")
                })
                .position(|arg| arg.eq_ignore_ascii_case("-File"))
            {
                if let Some(script) = args.get(file + 1).filter(|script| script.as_str() != "-") {
                    let quote = |value: &str| format!("'{}'", value.replace('\'', "''"));
                    // -File parses unknown switches at ':' before the script sees them.
                    // Invoke the script in PowerShell instead, quoting literal arguments.
                    // Named script parameters retain their binding, while --reporter=...
                    // remains a literal. No command text travels over an ASCII stdin pipe.
                    let mut source = format!(
                        "[Console]::InputEncoding = [Console]::OutputEncoding = $OutputEncoding = [Text.UTF8Encoding]::new($false); & {}",
                        quote(script)
                    );
                    for arg in &args[file + 2..] {
                        source.push(' ');
                        let (name, value) = arg
                            .split_once(':')
                            .map_or((arg.as_str(), None), |(name, value)| (name, Some(value)));
                        let named = name.strip_prefix('-').is_some_and(|name| {
                            !name.is_empty()
                                && name.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
                        });
                        if named {
                            source.push_str(name);
                            if let Some(value) = value {
                                source.push(':');
                                // -File recognizes only boolean literals here, not arbitrary
                                // PowerShell expressions such as $env:NAME.
                                source.push_str(&if value.eq_ignore_ascii_case("$true")
                                    || value.eq_ignore_ascii_case("$false")
                                {
                                    value.to_string()
                                } else {
                                    quote(value)
                                });
                            }
                        } else {
                            source.push_str(&quote(arg));
                        }
                    }
                    source.push_str("; if ($?) { exit 0 } elseif ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE } else { exit 1 }");
                    let bytes: Vec<u8> = source.encode_utf16().flat_map(u16::to_le_bytes).collect();
                    args.truncate(file);
                    args.extend([
                        "-EncodedCommand".to_string(),
                        base64::engine::general_purpose::STANDARD.encode(bytes),
                    ]);
                }
            }
        }
    }
    args
}

#[cfg(test)]
fn execute_command_with_isolation(
    worktree: &Path,
    command: &str,
    isolated_baseline: bool,
    capture: Option<&headed_e2e::Capture>,
    host: &VerificationHost,
    progress: Option<&CommandProgress>,
) -> Result<(i32, Option<i32>, String, Vec<VerificationOutputStream>), String> {
    execute_command_with_artifact_guard(
        worktree,
        command,
        isolated_baseline,
        capture,
        host,
        progress,
        None,
    )
}

type CancellationCheck<'a> = dyn Fn() -> Result<bool, String> + Sync + 'a;

fn check_cancellation(check: Option<&CancellationCheck<'_>>) -> Result<(), String> {
    if check.map(|check| check()).transpose()?.unwrap_or(false) {
        Err("verification attempt canceled".to_string())
    } else {
        Ok(())
    }
}

fn execute_command_cancellable(
    worktree: &Path,
    command: &str,
    isolated_baseline: bool,
    capture: Option<&headed_e2e::Capture>,
    host: &VerificationHost,
    progress: Option<&CommandProgress>,
    check: Option<&CancellationCheck<'_>>,
) -> Result<(i32, Option<i32>, String, Vec<VerificationOutputStream>), String> {
    execute_command_with_artifact_guard_cancellable(
        worktree,
        command,
        isolated_baseline,
        capture,
        host,
        progress,
        None,
        check,
    )
}

fn command_timeout(
    command: &str,
    progress: Option<&CommandProgress>,
) -> Option<std::time::Duration> {
    crate::cli::verification_lease::short_non_cargo_timeout(command)
        .or_else(|| progress.and_then(CommandProgress::timeout))
}

#[cfg(test)]
fn execute_command_with_artifact_guard(
    worktree: &Path,
    command: &str,
    isolated_baseline: bool,
    capture: Option<&headed_e2e::Capture>,
    host: &VerificationHost,
    progress: Option<&CommandProgress>,
    artifacts: Option<&crate::cli::verification_lease::BuildArtifactGuard>,
) -> Result<(i32, Option<i32>, String, Vec<VerificationOutputStream>), String> {
    execute_command_with_artifact_guard_cancellable(
        worktree,
        command,
        isolated_baseline,
        capture,
        host,
        progress,
        artifacts,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn execute_command_with_artifact_guard_cancellable(
    worktree: &Path,
    command: &str,
    isolated_baseline: bool,
    capture: Option<&headed_e2e::Capture>,
    host: &VerificationHost,
    progress: Option<&CommandProgress>,
    artifacts: Option<&crate::cli::verification_lease::BuildArtifactGuard>,
    check: Option<&CancellationCheck<'_>>,
) -> Result<(i32, Option<i32>, String, Vec<VerificationOutputStream>), String> {
    check_cancellation(check)?;
    let (mut assignments, mut args) = take_env_assignments(split_command_line(command)?)?;
    if let Err(error) =
        node_runtime::prepare(worktree, &mut args, &mut assignments, capture.is_some())
    {
        return spawn_failure_result((!isolated_baseline).then_some(worktree), command, &error);
    }
    // Auxiliary baseline proofs and artifact restoration do not produce
    // canonical command rows, so do not leave unreferenced output artifacts.
    let output_worktree = (!isolated_baseline).then_some(worktree);
    // Heavy admission already holds this guard. Light Cargo and operational
    // artifact restoration participate in the same GC boundary without a slot.
    let _artifacts = if progress.is_none() {
        match crate::cli::verification_lease::effective_cargo_target(
            worktree,
            command,
            isolated_baseline,
        )? {
            Some(target) => {
                let protected = artifacts
                    .map(|guard| guard.protects(&target))
                    .transpose()
                    .map_err(|error| format!("build artifact coordination failed: {error}"))?
                    .unwrap_or(false);
                if protected {
                    None
                } else {
                    Some(if check.is_some() {
                        loop {
                            check_cancellation(check)?;
                            if let Some(guard) =
                                crate::cli::verification_lease::try_lock_build_artifacts(&target)
                                    .map_err(|error| {
                                        format!("build artifact coordination failed: {error}")
                                    })?
                            {
                                break guard;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                    } else {
                        crate::cli::verification_lease::lock_build_artifacts(&target).map_err(
                            |error| format!("build artifact coordination failed: {error}"),
                        )?
                    })
                }
            }
            None if Path::new(&args[0])
                .file_stem()
                .and_then(|stem| stem.to_str())
                == Some("cargo")
                && !matches!(
                    crate::cli::verification_lease::cargo_subcommand(&args),
                    Some("fmt" | "metadata")
                ) =>
            {
                return Err(
                    "Cargo artifact target is unresolved; refusing slotless execution without \
                     the build artifact/GC lock. Run `cargo metadata --offline --no-deps \
                     --format-version 1` with this command's configuration, fix its failure, \
                     and retry verify.run."
                        .to_string(),
                );
            }
            None => None,
        }
    } else {
        None
    };
    let temporary_base = crate::cli::verification_lease::command_temporary_base(worktree, command)?;
    fs::create_dir_all(&temporary_base).map_err(|error| error.to_string())?;
    let temp = tempfile::Builder::new()
        .prefix(gwt_config::home::VERIFICATION_COMMAND_TEMP_PREFIX)
        .tempdir_in(temporary_base)
        .map_err(|error| error.to_string())?;
    let result = match host {
        VerificationHost::Daemon(endpoint) => {
            let mut request = delegated_spawn_request(
                worktree,
                &args,
                &assignments,
                isolated_baseline,
                capture,
                temp.path().join("stdout"),
                temp.path().join("stderr"),
            );
            for key in ["TMPDIR", "TEMP", "TMP"] {
                request
                    .env
                    .retain(|(existing, _)| !existing.eq_ignore_ascii_case(key));
                request
                    .env
                    .push((key.to_string(), temp.path().to_string_lossy().into_owned()));
            }
            execute_command_on_daemon(
                command,
                &request,
                endpoint,
                progress,
                output_worktree,
                check,
            )
        }
        VerificationHost::Inherit => {
            let args = verification_command_arguments(&args, capture);
            let mut process = gwt_core::process::hidden_command(&args[0]);
            process.args(&args[1..]).current_dir(worktree);
            apply_child_environment_contract(&mut process);
            if let Some(capture) = capture {
                let (key, value) = capture.environment();
                process.env(key, value);
            }
            // After the contract, so a command that names one of its
            // variables still gets the value it asked for.
            for (key, value) in &assignments {
                process.env(key, value);
            }
            for key in ["TMPDIR", "TEMP", "TMP"] {
                process.env(key, temp.path());
            }
            if isolated_baseline {
                gwt_core::process::scrub_git_env(&mut process);
                process.env_remove("CARGO_TARGET_DIR");
            }
            if cfg!(windows) && args[0].eq_ignore_ascii_case("pnpm") {
                // CreateProcess does not find npm's pnpm.cmd from the bare
                // name. Resolve it with the same PATH and PATHEXT as the child.
                let request = process.get_envs().fold(
                    gwt_core::process::ProcessPlanRequest::new(process.get_program())
                        .args(process.get_args())
                        .current_dir(worktree),
                    |request, (key, value)| match value {
                        Some(value) => request.env(key, value),
                        None => request.env_remove(key),
                    },
                );
                process = match gwt_core::process::resolved_command(request) {
                    Ok(process) => process,
                    Err(error) => {
                        return spawn_failure_result(output_worktree, command, &error.to_string());
                    }
                };
            }
            execute_inherited_command_cancellable(
                &mut process,
                temp.path(),
                command,
                command_timeout(command, progress),
                progress,
                output_worktree,
                std::time::Instant::now,
                check,
            )
        }
    };
    match result {
        Ok(result) => Ok(result),
        Err(error) => {
            let retained = temp.keep();
            Err(format!(
                "{error}; command capture retained at {}",
                retained.display()
            ))
        }
    }
}

#[cfg(test)]
fn execute_inherited_command(
    process: &mut std::process::Command,
    temporary_directory: &Path,
    command: &str,
    timeout: Option<std::time::Duration>,
    progress: Option<&CommandProgress>,
    output_worktree: Option<&Path>,
    now: impl FnMut() -> std::time::Instant,
) -> Result<(i32, Option<i32>, String, Vec<VerificationOutputStream>), String> {
    execute_inherited_command_cancellable(
        process,
        temporary_directory,
        command,
        timeout,
        progress,
        output_worktree,
        now,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn execute_inherited_command_cancellable(
    process: &mut std::process::Command,
    temporary_directory: &Path,
    command: &str,
    timeout: Option<std::time::Duration>,
    progress: Option<&CommandProgress>,
    output_worktree: Option<&Path>,
    mut now: impl FnMut() -> std::time::Instant,
    check: Option<&CancellationCheck<'_>>,
) -> Result<(i32, Option<i32>, String, Vec<VerificationOutputStream>), String> {
    check_cancellation(check)?;
    // Issue #4405: this process runs inside the agent tree, whose
    // launch policy lowers priority; the workload must not inherit
    // that. Issue #4409 removes the inheritance at its source by
    // launching from the daemon instead, but this branch is still
    // taken whenever the launcher is already at baseline priority or
    // has declared that it accepts its own.
    let output = (|| -> io::Result<_> {
        // Issue #4746 (earlier instance #4105): a grandchild can
        // inherit stdout/stderr beyond the direct child's lifetime.
        // Files let us wait for that child without waiting for EOF.
        let stdout = temporary_directory.join("stdout");
        let stderr = temporary_directory.join("stderr");
        process
            .stdin(std::process::Stdio::null())
            .stdout(fs::File::create(&stdout)?)
            .stderr(fs::File::create(&stderr)?);
        let stdout_reader = fs::File::open(stdout)?;
        let stderr_reader = fs::File::open(stderr)?;
        let mut spawned = InheritedVerificationChild::spawn(process)?;
        let _command_scope = progress.map(|progress| progress.start(spawned.spawned.child.id()));
        let _activity = VerificationCommandActivity::start(
            process.get_current_dir(),
            spawned.spawned.child.id(),
        );
        let (status, stopped) = spawned.wait_cancellable(timeout, &mut now, check)?;
        let output = std::process::Output {
            status,
            stdout: captured_output_snapshot(&stdout_reader),
            stderr: captured_output_snapshot(&stderr_reader),
        };
        Ok((output, spawned.spawned.priority.clone(), stopped))
    })();
    let output = match output {
        Ok(output) => output,
        Err(err) if err.kind() == io::ErrorKind::Interrupted => return Err(err.to_string()),
        Err(err) => return spawn_failure_result(output_worktree, command, &err.to_string()),
    };
    let (output, priority, stopped) = output;
    let (exit_code, signal, mut tail) = match stopped {
        Some(InheritedCommandStop::TimedOut) => command_timeout_result(
            command,
            timeout.expect("a timed-out command has a deadline"),
        ),
        Some(InheritedCommandStop::InteractiveAuthentication(diagnostic)) => {
            interactive_authentication_result(&diagnostic)
        }
        None => (
            output.status.code().unwrap_or(-1),
            terminating_signal(output.status),
            String::new(),
        ),
    };
    if !priority.restored {
        tail.push_str(&format!("--- priority ---\n{}\n", priority.detail));
    }
    let (streams_tail, output_streams) = render_streams(
        output_worktree,
        &[("stdout", &output.stdout), ("stderr", &output.stderr)],
    )?;
    tail.push_str(&streams_tail);
    Ok((exit_code, signal, tail, output_streams))
}

/// Every verification child owns its group/Job before descendants can run.
struct InheritedVerificationChild {
    spawned: gwt_core::process_tree::NormalPriorityChild,
    reaped: bool,
    #[cfg(windows)]
    job: Option<gwt_core::process_tree::WindowsJobObject>,
}

enum InheritedCommandStop {
    TimedOut,
    InteractiveAuthentication(String),
}

impl InheritedVerificationChild {
    fn spawn(process: &mut std::process::Command) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        #[cfg(windows)]
        let (spawned, job) = {
            use std::os::windows::process::CommandExt;
            let mut job =
                gwt_core::process_tree::WindowsJobObject::new().map_err(io::Error::other)?;
            process.creation_flags(
                gwt_core::process_tree::WINDOWS_HIDDEN_SUSPENDED_CREATION_FLAGS
                    | gwt_core::process_tree::WINDOWS_NORMAL_PRIORITY_CLASS,
            );
            let mut child = process.spawn()?;
            if let Err(error) = job.assign_and_resume(child.id()) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other(error));
            }
            let spawned = gwt_core::process_tree::NormalPriorityChild {
                child,
                priority: gwt_core::process_tree::ChildPriorityReport {
                    restored: true,
                    detail: "normal priority class".to_string(),
                },
            };
            (spawned, Some(job))
        };
        #[cfg(not(windows))]
        let spawned = gwt_core::process_tree::spawn_at_normal_priority(process)?;
        Ok(Self {
            spawned,
            reaped: false,
            #[cfg(windows)]
            job,
        })
    }

    fn wait_cancellable(
        &mut self,
        timeout: Option<std::time::Duration>,
        now: &mut impl FnMut() -> std::time::Instant,
        check: Option<&CancellationCheck<'_>>,
    ) -> io::Result<(std::process::ExitStatus, Option<InheritedCommandStop>)> {
        let mut detector = interactive_process::InteractiveProcessDetector::default();
        self.wait_cancellable_with_detector(timeout, now, check, &mut |pid| detector.detect(pid))
    }

    fn wait_cancellable_with_detector(
        &mut self,
        timeout: Option<std::time::Duration>,
        now: &mut impl FnMut() -> std::time::Instant,
        check: Option<&CancellationCheck<'_>>,
        detect: &mut impl FnMut(u32) -> Option<String>,
    ) -> io::Result<(std::process::ExitStatus, Option<InheritedCommandStop>)> {
        let deadline = timeout.map(|timeout| now() + timeout);
        loop {
            if let Err(error) = check_cancellation(check) {
                self.reclaim();
                let _ = self.spawned.child.wait();
                self.reaped = true;
                return Err(io::Error::new(io::ErrorKind::Interrupted, error));
            }
            if let Some(diagnostic) = detect(self.spawned.child.id()) {
                self.reclaim();
                let status = self.spawned.child.wait()?;
                self.reaped = true;
                return Ok((
                    status,
                    Some(InheritedCommandStop::InteractiveAuthentication(diagnostic)),
                ));
            }
            #[cfg(unix)]
            let completed = if self.exited_without_reaping()? {
                // Keep the exited leader waitable until its group is reclaimed:
                // reaping first would allow its PID/PGID to be recycled.
                self.reclaim();
                Some(self.spawned.child.wait()?)
            } else {
                None
            };
            #[cfg(not(unix))]
            let completed = self.spawned.child.try_wait()?;
            if let Some(status) = completed {
                self.reaped = true;
                return Ok((status, None));
            }
            if deadline.is_some_and(|deadline| now() >= deadline) {
                self.reclaim();
                let status = self.spawned.child.wait()?;
                self.reaped = true;
                return Ok((status, Some(InheritedCommandStop::TimedOut)));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    #[cfg(unix)]
    fn exited_without_reaping(&mut self) -> io::Result<bool> {
        // SAFETY: zero-initialized siginfo_t is valid; waitid writes into this
        // live buffer and WNOWAIT leaves the exact owned child unreaped.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(
                libc::P_PID,
                self.spawned.child.id() as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ) == -1
            {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    return Ok(false);
                }
                if error.raw_os_error() == Some(libc::ECHILD) {
                    // Lost wait ownership cannot authorize a group signal.
                    self.reaped = true;
                }
                return Err(error);
            }
            Ok(info.si_pid() != 0)
        }
    }

    fn reclaim(&mut self) {
        #[cfg(unix)]
        // SAFETY: the bounded child leads this group and has not been reaped,
        // so its id cannot have been recycled to an unrelated workload.
        unsafe {
            libc::killpg(self.spawned.child.id() as libc::pid_t, libc::SIGKILL);
        }
        #[cfg(windows)]
        if let Some(mut job) = self.job.take() {
            let _ = job.terminate();
        }
        let _ = self.spawned.child.kill();
    }
}

impl Drop for InheritedVerificationChild {
    fn drop(&mut self) {
        if !self.reaped {
            self.reclaim();
            let _ = self.spawned.child.wait();
        }
    }
}

fn command_timeout_result(
    command: &str,
    timeout: std::time::Duration,
) -> (i32, Option<i32>, String) {
    let diagnostic = bounded_output_tail(
        format!(
            "verification command '{command}' timed out after {}s; reclaiming its owned workload. \
         Check the command and retry verify.run.",
            timeout.as_secs(),
        )
        .as_bytes(),
    );
    (124, None, format!("--- timeout ---\n{diagnostic}\n"))
}

fn interactive_authentication_result(diagnostic: &str) -> (i32, Option<i32>, String) {
    (
        1,
        None,
        format!("--- interactive authentication ---\n{diagnostic}\n"),
    )
}

fn captured_output_snapshot(file: &fs::File) -> Vec<u8> {
    use std::io::Read;

    // A surviving writer may still append. Read only the length observed
    // after the direct child exited, never chase a growing file to EOF.
    let read = || -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        file.take(file.metadata()?.len()).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    // Capture failure must not replace the already observed child exit code.
    read().unwrap_or_else(|error| format!("failed to read captured output: {error}\n").into_bytes())
}

/// Build the request that describes one delegated command to the daemon.
///
/// A delegated child is assembled from an explicit program/args/env request
/// rather than from a `Command`, so anything the in-process path expresses by
/// configuring a `Command` has to be restated here. The headed E2E reporter is
/// the case that bites: it is *both* arguments and an environment variable,
/// and dropping either half leaves the run looking healthy while producing no
/// evidence — every headed command would report `status: "missing"` and no
/// Ready gate could ever pass through a daemon.
///
/// Split out from the spawn so that correspondence is testable without a live
/// daemon, which is the whole reason the omission was easy to make.
fn delegated_spawn_request(
    worktree: &Path,
    args: &[String],
    assignments: &[(String, String)],
    isolated_baseline: bool,
    capture: Option<&headed_e2e::Capture>,
    stdout_path: std::path::PathBuf,
    stderr_path: std::path::PathBuf,
) -> gwt_core::daemon::VerificationSpawnRequest {
    let command_args = verification_command_arguments(args, capture);
    let child_args = command_args[1..].to_vec();
    let mut env = resolved_child_environment(isolated_baseline);
    if let Some(capture) = capture {
        let (key, value) = capture.environment();
        env.retain(|(existing, _)| existing != &key);
        env.push((key, value));
    }
    // Leading `KEY=value` tokens the command declared for itself (#3698).
    // Last, so a gate like the rustdoc one still gets the value it asked
    // for after the contract and the reporter have had their say.
    for (key, value) in assignments {
        env.retain(|(existing, _)| existing != key);
        env.push((key.clone(), value.clone()));
    }
    gwt_core::daemon::VerificationSpawnRequest {
        program: args[0].clone(),
        args: child_args,
        cwd: worktree.to_path_buf(),
        env,
        stdout_path,
        stderr_path,
    }
}

/// Run one command through the daemon and read back what it produced.
fn execute_command_on_daemon(
    command: &str,
    request: &gwt_core::daemon::VerificationSpawnRequest,
    endpoint: &gwt_core::daemon::DaemonEndpoint,
    progress: Option<&CommandProgress>,
    output_worktree: Option<&Path>,
    check: Option<&CancellationCheck<'_>>,
) -> Result<(i32, Option<i32>, String, Vec<VerificationOutputStream>), String> {
    use crate::cli::daemon::verification_host::DelegatedRunError;

    #[cfg(unix)]
    let source = crate::process::verification_source::Source::new()
        .map_err(|error| format!("verification source broker unavailable: {error}"))?;
    #[cfg(unix)]
    let request = {
        let mut request = request.clone();
        request
            .env
            .retain(|(key, _)| key != crate::process::verification_source::SOURCE_ENV);
        request.env.push((
            crate::process::verification_source::SOURCE_ENV.into(),
            source.descriptor(),
        ));
        request
    };
    #[cfg(unix)]
    let request = &request;
    let delegated = crate::cli::daemon::verification_host::run_cancellable(
        endpoint,
        request,
        |pid| {
            #[cfg(unix)]
            source.register(pid);
            let command_scope = progress.map(|progress| progress.start(pid));
            (
                VerificationCommandActivity::start(Some(&request.cwd), pid),
                command_scope,
            )
        },
        command_timeout(command, progress),
        check,
    );
    #[cfg(unix)]
    source.revoke();
    let (exit_code, signal, mut tail, mut output_streams) = match delegated {
        Err(DelegatedRunError::Cancelled) => {
            return Err("verification attempt canceled".to_string())
        }
        Ok(delegated) => {
            let mut tail = String::new();
            if let Some(reason) = &delegated.accepted.nice_reason {
                tail.push_str(&format!("--- priority ---\n{reason}\n"));
            }
            if delegated.reclaimed_survivors {
                tail.push_str(
                    "--- reclaimed ---\nthe command left descendants running after it exited; the \
                     daemon killed its process group (Issue #3845)\n",
                );
            }
            (delegated.exit_code, delegated.signal, tail, Vec::new())
        }
        Err(DelegatedRunError::TimedOut(timeout)) => {
            let (exit_code, signal, tail) = command_timeout_result(command, timeout);
            (exit_code, signal, tail, Vec::new())
        }
        // Keep partial output on errors too; never retry in the caller's tree.
        Err(DelegatedRunError::InteractiveAuthentication(diagnostic)) => {
            let (exit_code, signal, tail) = interactive_authentication_result(&diagnostic);
            (exit_code, signal, tail, Vec::new())
        }
        Err(DelegatedRunError::Failed(error)) => {
            spawn_failure_result(output_worktree, command, &error)?
        }
    };
    let snapshot = |path| {
        fs::File::open(path)
            .map(|file| captured_output_snapshot(&file))
            .unwrap_or_default()
    };
    let stdout = snapshot(&request.stdout_path);
    let stderr = snapshot(&request.stderr_path);
    let (streams_tail, captured_streams) =
        render_streams(output_worktree, &[("stdout", &stdout), ("stderr", &stderr)])?;
    tail.push_str(&streams_tail);
    output_streams.extend(captured_streams);
    Ok((exit_code, signal, tail, output_streams))
}

fn spawn_failure_result(
    worktree: Option<&Path>,
    command: &str,
    error: &str,
) -> Result<(i32, Option<i32>, String, Vec<VerificationOutputStream>), String> {
    let diagnostic = format!("failed to spawn '{command}': {error}");
    let (tail, output_streams) =
        render_streams(worktree, &[("spawn error", diagnostic.as_bytes())])?;
    Ok((-1, None, tail, output_streams))
}

fn render_streams(
    worktree: Option<&Path>,
    streams: &[(&str, &[u8])],
) -> Result<(String, Vec<VerificationOutputStream>), String> {
    let mut tail = String::new();
    let mut output_streams = Vec::new();
    let directory = worktree.map(|worktree| {
        super::trusted_store::trusted_dir_for_worktree(worktree)
            .unwrap_or_else(|| state_path(worktree).parent().unwrap().to_path_buf())
    });
    let capture_id = uuid::Uuid::new_v4().simple().to_string();
    for (label, bytes) in streams {
        if bytes.is_empty() {
            continue;
        }
        let complete = sanitized_output(bytes);
        if let Some(directory) = &directory {
            let name = format!("verification-output-{capture_id}-{label}.log");
            super::trusted_store::write_to_resolved_dir(directory, &name, complete.as_bytes())
                .map_err(|error| format!("failed to persist verification {label}: {error}"))?;
            let path =
                dunce::canonicalize(directory.join(name)).map_err(|error| error.to_string())?;
            output_streams.push(VerificationOutputStream {
                stream: label.to_string(),
                path: path.to_string_lossy().into_owned(),
                sha256: format!("{:x}", Sha256::digest(complete.as_bytes())),
                bytes: complete.len(),
                tail_start_byte: output_tail_start(&complete),
            });
        }
        let clipped = bounded_output_tail(bytes);
        if !clipped.is_empty() {
            tail.push_str(&format!("--- {label} ---\n{clipped}\n"));
        }
    }
    Ok((tail, output_streams))
}

fn git_command(worktree: &Path, args: &[&std::ffi::OsStr]) -> Result<String, String> {
    let mut command = gwt_core::process::hidden_command("git");
    command.args(args).current_dir(worktree);
    gwt_core::process::scrub_git_env(&mut command);
    let output = command.output().map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn current_head_sha(worktree: &Path) -> Result<String, String> {
    git_command(
        worktree,
        &[
            std::ffi::OsStr::new("rev-parse"),
            std::ffi::OsStr::new("HEAD"),
        ],
    )
}

fn baseline_result_line(output: &str, test_identity: &str) -> Option<String> {
    let expected = format!("test {test_identity} ... ok");
    output
        .lines()
        .map(str::trim)
        .find(|line| *line == expected)
        .map(str::to_string)
}

fn measure_baseline(
    worktree: &Path,
    merge_base_sha: &str,
    request: &VerificationQuarantineRequest,
    host: &VerificationHost,
    progress: Option<&CommandProgress>,
    check: Option<&CancellationCheck<'_>>,
) -> Result<(i32, String), String> {
    request.validate()?;
    let temp = tempfile::tempdir().map_err(|error| error.to_string())?;
    let checkout = temp.path().join("baseline");
    let clone_args = [
        std::ffi::OsStr::new("clone"),
        std::ffi::OsStr::new("--shared"),
        std::ffi::OsStr::new("--no-checkout"),
        std::ffi::OsStr::new("--quiet"),
        worktree.as_os_str(),
        checkout.as_os_str(),
    ];
    git_command(temp.path(), &clone_args)?;
    git_command(
        &checkout,
        &[
            std::ffi::OsStr::new("checkout"),
            std::ffi::OsStr::new("--detach"),
            std::ffi::OsStr::new("--quiet"),
            std::ffi::OsStr::new(merge_base_sha),
        ],
    )?;
    let (exit_code, _, output, _) = execute_command_cancellable(
        &checkout,
        &request.baseline_command,
        true,
        None,
        host,
        progress,
        check,
    )?;
    if exit_code != 0 {
        return Err(format!("baseline command exited {exit_code}"));
    }
    let result_line = baseline_result_line(&output, &request.test_identity).ok_or_else(|| {
        format!(
            "baseline command did not report exact PASS for {}",
            request.test_identity
        )
    })?;
    Ok((exit_code, result_line))
}

fn sanitized_output(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let stripped = gwt_core::process_console::strip_ansi(&text);
    let control_safe: String = stripped
        .chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect();
    gwt_core::process_console::redact_line(control_safe.trim_end())
}

fn output_tail_start(output: &str) -> usize {
    // Snap the cut to a char boundary — runner output is frequently
    // multibyte (Japanese cargo messages) and a raw byte slice would panic.
    let mut start = output.len().saturating_sub(OUTPUT_TAIL_LIMIT);
    while !output.is_char_boundary(start) {
        start += 1;
    }
    start
}

fn bounded_output_tail(bytes: &[u8]) -> String {
    let redacted = sanitized_output(bytes);
    let start = output_tail_start(&redacted);
    if start == 0 {
        return redacted;
    }
    format!("...[truncated]\n{}", &redacted[start..])
}

fn persisted_failure_output(exit_code: i32, tail: &str) -> String {
    if exit_code == 0 || tail.is_empty() {
        return String::new();
    }
    tail.to_string()
}

#[derive(Debug, Clone)]
struct PreparedQuarantineRequest {
    request: VerificationQuarantineRequest,
    pr_reference: PrQuarantineReference,
}

fn prepare_quarantine_requests<E: CliEnv>(
    env: &mut E,
    plan: Option<&VerificationPlanRecord>,
) -> (Vec<PreparedQuarantineRequest>, String) {
    let mut prepared = Vec::new();
    let mut diagnostics = String::new();
    let Some(plan) = plan else {
        return (prepared, diagnostics);
    };
    for request in &plan.quarantines {
        let owner_exists = match env.client().fetch(IssueNumber(request.owner_issue), None) {
            Ok(FetchResult::Updated(snapshot)) => {
                snapshot.number == IssueNumber(request.owner_issue)
            }
            Ok(FetchResult::NotModified) | Err(_) => false,
        };
        if !owner_exists {
            diagnostics.push_str(&format!(
                "quarantine: owner Issue #{} could not be verified; {} remains blocking\n",
                request.owner_issue, request.test_identity
            ));
            continue;
        }
        if request.pr_number == 0 {
            prepared.push(PreparedQuarantineRequest {
                request: request.clone(),
                pr_reference: PrQuarantineReference {
                    kind: PrQuarantineReferenceKind::CreateBody,
                    comment_id: None,
                    marker: quarantine_marker(&request.test_identity, request.owner_issue),
                },
            });
            continue;
        }
        let context = match env.fetch_pr_quarantine_context(request.pr_number) {
            Ok(context) if context.number == request.pr_number => context,
            Ok(_) | Err(_) => {
                diagnostics.push_str(&format!(
                    "quarantine: PR #{} context could not be verified; {} remains blocking\n",
                    request.pr_number, request.test_identity
                ));
                continue;
            }
        };
        let Some(pr_reference) =
            find_pr_quarantine_reference(&context, &request.test_identity, request.owner_issue)
        else {
            diagnostics.push_str(&format!(
                "quarantine: PR #{} lacks the exact typed marker for {}; failure remains blocking\n",
                request.pr_number, request.test_identity
            ));
            continue;
        };
        prepared.push(PreparedQuarantineRequest {
            request: request.clone(),
            pr_reference,
        });
    }
    (prepared, diagnostics)
}

/// Run the verification commands and persist the record (T-110). The record
/// is written even when commands fail — a failing run is evidence too, it
/// just never satisfies a completion gate.
///
/// This low-level primitive remains available for internal gate fixtures.
/// Caller-facing `verify.run` dispatch goes through
/// `run_verification_for_caller`, which authenticates durable Session
/// authority before command dispatch and again before persistence.
pub fn run_verification(
    worktree: &Path,
    session_id: &str,
    commands: &[String],
) -> Result<(VerificationRunRecord, String), String> {
    // Fixtures launch in place. Where a verification workload is hosted is a
    // property of the caller-facing operation — it is decided from the
    // launcher's inherited priority and the daemon it can reach, neither of
    // which a fixture is exercising — and it is tested on its own in
    // `gwt_core::verification_priority` and `daemon::verification_host`. That
    // is what `VerificationHost::Inherit` being the default expresses.
    run_verification_inner(
        worktree,
        session_id,
        commands,
        None,
        &[],
        RunOptions::default(),
        || {},
    )
    .map_err(|error| error.to_string())
}

#[derive(Default)]
struct RunOptions<'a> {
    attempt: Option<&'a cancellation::Attempt>,
    driver: Option<driver::DriverProvenance>,
    user_verification_result: Option<&'a str>,
    headed_e2e_commands: &'a [String],
    /// Where this run launches its commands from (Issue #4409). It belongs
    /// with the run's other inputs rather than being threaded separately: it
    /// is resolved once for the whole run, and every caller that has an
    /// opinion about the other options has one about this too.
    host: VerificationHost,
    command_progress: Option<&'a CommandProgress>,
    on_progress: Option<&'a mut dyn FnMut(usize, usize, std::time::Duration)>,
    /// Lease the run was admitted under, recorded as its provenance.
    lease_id: Option<String>,
    watch_runner: bool,
    admit_command: Option<&'a mut AdmitCommand<'a>>,
}

type AdmitCommand<'a> = dyn FnMut(
        &str,
        &VerificationHost,
    )
        -> Result<Option<crate::cli::verification_lease::admission::Admission>, VerificationError>
    + 'a;

fn run_verification_for_caller(
    worktree: &Path,
    session_id: &str,
    commands: &[String],
    authority: &VerificationCallerAuthority,
    prepared_quarantines: &[PreparedQuarantineRequest],
    options: RunOptions<'_>,
) -> Result<(VerificationRunRecord, String), VerificationError> {
    // Issue #4544 AC-3: canonical verification is the evidence every later
    // gate settles on. A session that stopped at a provider permission prompt
    // did not run unattended, so a passing record from it would assert
    // something nobody observed. Refused before the commands run rather than
    // after, because the run itself costs the host lease.
    if let Some(reason) = crate::cli::permission_readiness::settlement_refusal(worktree) {
        return Err(format!("verification refused: {reason}").into());
    }
    run_verification_inner(
        worktree,
        session_id,
        commands,
        Some(authority),
        prepared_quarantines,
        options,
        || {},
    )
}

/// A registered plan must describe the caller's current source before host
/// admission and again before dispatch. Unplanned runs remain permitted.
fn validate_plan_run_context(
    plan: Option<&VerificationPlanRecord>,
    session_id: &str,
    owner_number: Option<u64>,
    execution_binding: Option<&ExecutionBindingIdentity>,
    fingerprint: &str,
) -> io::Result<()> {
    let Some(plan) = plan else {
        return Ok(());
    };
    let mismatch = if plan.session_id != session_id {
        "session"
    } else if plan.owner_number != owner_number
        || plan.execution_binding.as_ref() != execution_binding
    {
        "binding (owner or execution generation)"
    } else if plan.worktree_fingerprint != fingerprint {
        "fingerprint"
    } else {
        return Ok(());
    };
    Err(io::Error::new(
        ErrorKind::InvalidInput,
        format!(
            "verify.run refused: registered verification plan {mismatch} mismatch; \
             re-register the current matrix with `verify.plan`, then retry `verify.run`"
        ),
    ))
}

// The parameters are the run's inputs, each independently optional in a
// different caller, so bundling them into a struct would move the same list
// one indirection away without removing a single decision.
#[allow(clippy::too_many_arguments)]
fn run_verification_inner<F>(
    worktree: &Path,
    session_id: &str,
    commands: &[String],
    authority: Option<&VerificationCallerAuthority>,
    prepared_quarantines: &[PreparedQuarantineRequest],
    mut options: RunOptions<'_>,
    after_commands: F,
) -> Result<(VerificationRunRecord, String), VerificationError>
where
    F: FnOnce(),
{
    if options
        .headed_e2e_commands
        .iter()
        .any(|command| !commands.contains(command))
    {
        return Err("headed_e2e_commands must name exact entries in commands"
            .to_string()
            .into());
    }
    // Issue #9937: in the gwt repository browser evidence is headless only. A
    // nominated command that asks for a window is refused by name before
    // anything starts. Another project's tests are that project's to decide.
    let headless_only = is_gwt_checkout(worktree);
    for command in options
        .headed_e2e_commands
        .iter()
        .filter(|_| headless_only)
    {
        let (assignments, args) = take_env_assignments(split_command_line(command)?)?;
        let variable = |name: &str| {
            assignments
                .iter()
                .rev()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .or_else(|| gwt_core::env::var(name).ok())
        };
        if let Some(switch) = headed_e2e::window_request(&args, variable) {
            return Err(format!(
                "verify.run refused `{command}`: {switch} asks Playwright for a browser window, and browser evidence is headless only. Remove {switch} and rerun the full matrix."
            )
            .into());
        }
    }
    let (effective_commands, restoration_start, restoration_by_command) =
        matrix_with_gwtd_restoration(worktree, commands)?;
    let commands = effective_commands.as_slice();
    let request = authority.map(|authority| {
        continuation::Continuation::new(commands, options.headed_e2e_commands, authority)
    });
    // Preview only chooses which command needs admission. The trusted snapshot
    // below rechecks all inputs after waiting; no reused result is trusted yet.
    let preview = (|| -> io::Result<Option<VerificationRunRecord>> {
        let Some(request) = &request else {
            return Ok(None);
        };
        let plan = load_plan(worktree)?;
        let fingerprint = worktree_fingerprint_excluding(
            worktree,
            plan.as_ref()
                .map(|plan| plan.generated_outputs.as_slice())
                .unwrap_or_default(),
        )?;
        Ok(load(worktree)?.filter(|record| {
            continuation::eligible(
                worktree,
                record,
                session_id,
                authority.and_then(|a| a.owner_number),
                authority.and_then(|a| a.execution_binding.as_ref()),
                plan.as_ref(),
                &fingerprint,
                request,
            )
        }))
    })()
    .unwrap_or(None);
    let preview_first = preview
        .as_ref()
        .and_then(|record| record.continuation.as_ref())
        .and_then(|context| context.remaining(true).first().copied())
        .unwrap_or(0);
    let mut started_at = UtcTimestamp::now();
    // Admit before the strict snapshot check so a live same-worktree runner
    // follows the normal wait/deferred path. Never wait under the write lease.
    // A first-command timeout still writes no record.
    let mut first_admission = match (commands.get(preview_first), options.admit_command.as_mut()) {
        (Some(command), Some(admit)) => admit(command, &options.host)?,
        _ => None,
    };
    if let Some(admission) = &first_admission {
        options.lease_id = admission.lease_id().map(str::to_owned);
    }
    // Snapshot owner, plan, and worktree together. Commands deliberately run
    // outside the lease; the final commit reacquires it and rejects any
    // interleaving writer by invalidating the evidence snapshot.
    let (
        owner_number,
        execution_binding,
        plan_snapshot,
        fingerprint_before,
        verified_head,
        predecessor,
    ) = crate::cli::trusted_store::with_write_lease(worktree, || {
        let (owner_number, execution_binding) = if let Some(authority) = authority {
            (authority.owner_number, authority.execution_binding.clone())
        } else {
            current_execution_context(worktree)?
        };
        let plan = load_plan(worktree)?;
        let generated_outputs = plan
            .as_ref()
            .map(|plan| validate_generated_outputs(worktree, &plan.generated_outputs))
            .transpose()?
            .unwrap_or_default();
        let fingerprint = worktree_fingerprint_excluding(worktree, &generated_outputs)?;
        if let Some(authority) = authority {
            revalidate_verification_caller_authority(worktree, session_id, authority)?;
            validate_plan_run_context(
                plan.as_ref(),
                session_id,
                owner_number,
                execution_binding.as_ref(),
                &fingerprint,
            )?;
        }
        let verified_head = current_head_sha(worktree).ok();
        if let Some(driver) = &options.driver {
            driver::validate_for_head(worktree, verified_head.as_deref(), &driver.source_head)?;
        }
        interruption::previous_external_terminations(worktree, verified_head.as_deref())?;
        let predecessor = match (&preview, &request) {
            (Some(preview), Some(request)) => load(worktree)?.filter(|record| {
                record.record_id == preview.record_id
                    && record.content_hash == preview.content_hash
                    && continuation::eligible(
                        worktree,
                        record,
                        session_id,
                        owner_number,
                        execution_binding.as_ref(),
                        plan.as_ref(),
                        &fingerprint,
                        request,
                    )
            }),
            _ => None,
        };
        Ok((
            owner_number,
            execution_binding,
            plan,
            fingerprint,
            verified_head,
            predecessor,
        ))
    })
    .map_err(|err| {
        if err.kind() == ErrorKind::PermissionDenied {
            err.to_string()
        } else {
            format!("failed to snapshot verification state: {err}")
        }
    })?;
    if commands.is_empty()
        && !plan_snapshot
            .as_ref()
            .is_some_and(is_canonical_trivial_plan)
    {
        return Err(
            "verify.run with no commands requires a canonical trivial derived plan"
                .to_string()
                .into(),
        );
    }
    let mut continuation = request;
    let mut results: Vec<VerificationCommandResult> = Vec::new();
    let mut transcript = String::new();
    if let Some(previous) = &predecessor {
        let context = continuation.as_mut().expect("resumption has exact inputs");
        context.command_indices = previous
            .continuation
            .as_ref()
            .expect("resumable context")
            .command_indices
            .clone();
        context.previous = Some(continuation::PreviousRun {
            record_id: previous.record_id.clone(),
            content_hash: previous.content_hash.clone(),
            reused_commands: previous.commands.len(),
        });
        results = previous.commands.clone();
        started_at = previous.started_at.expect("resumable measurement start");
        transcript.push_str(&format!(
            "verify: continuation — {} passed command(s) retained from {} ({})\n",
            results.len(),
            previous.record_id,
            previous.content_hash
        ));
        options.lease_id = previous.lease_id.clone();
    }
    let execution_indices = continuation
        .as_ref()
        .map(|context| context.remaining(predecessor.is_some()))
        .unwrap_or_else(|| (0..commands.len()).collect());
    if execution_indices.first().copied().unwrap_or(0) != preview_first {
        // Inputs changed while admission waited: discard all carried evidence
        // and obtain the first fresh command's own admission.
        drop(first_admission.take());
        first_admission = match (execution_indices.first(), options.admit_command.as_mut()) {
            (Some(index), Some(admit)) => admit(&commands[*index], &options.host)?,
            _ => None,
        };
    }
    let record_id = format!("vrr-{}", uuid::Uuid::new_v4().simple());
    if let Some(attempt) = options.attempt {
        attempt
            .mark_running(&record_id)
            .map_err(|error| error.to_string())?;
    }
    let watchdog_token = uuid::Uuid::new_v4().simple().to_string();
    // The companion must be ready before commands start. It never inherits
    // the runner's host/target locks (Command uses close-on-exec descriptors).
    let _watchdog = options
        .watch_runner
        .then(|| {
            let watchdog_executable = options
                .driver
                .as_ref()
                .map(|driver| Ok(driver.fixed_path.clone()))
                .unwrap_or_else(std::env::current_exe)?;
            interruption::Watchdog::start(
                worktree,
                &record_id,
                &watchdog_token,
                &watchdog_executable,
            )
        })
        .transpose()
        .map_err(|error| format!("failed to start verification watchdog: {error}"))?;
    let mut running = VerificationRunRecord::from(VerificationRunData {
        format_version: Some(VERIFICATION_FORMAT_VERSION),
        continuation,
        record_id: record_id.clone(),
        lifecycle: Some(interruption::RunLifecycle::running(&watchdog_token)),
        session_id: session_id.to_string(),
        user_verification_result: options.user_verification_result.map(str::to_owned),
        owner_number,
        execution_binding: execution_binding.clone(),
        lease_id: options.lease_id.clone(),
        worktree_fingerprint: fingerprint_before.clone(),
        verified_head: verified_head.clone(),
        driver: options.driver.clone(),
        commands: results.clone(),
        all_passed: false,
        quarantined_failures: Vec::new(),
        adjudications: Vec::new(),
        started_at: Some(started_at),
        created_at: started_at,
        plan_covered: false,
        planned_missing: commands.to_vec(),
        skipped_after_failure: Vec::new(),
        verification_plan_snapshot: plan_snapshot.clone(),
        verification_plan_hash: plan_snapshot
            .as_ref()
            .map(|plan| plan.content_hash.clone())
            .unwrap_or_default(),
        plan_derived: plan_snapshot.as_ref().is_some_and(|plan| plan.derived),
        content_hash: String::new(),
    });
    if let Some(previous) = &predecessor {
        let mut document = serde_json::to_value(&running).map_err(|error| error.to_string())?;
        document["commands"] =
            serde_json::to_value(previous).map_err(|error| error.to_string())?["commands"].clone();
        running = serde_json::from_value(document).map_err(|error| error.to_string())?;
    }
    if let Some(context) = &running.continuation {
        running.planned_missing = context.missing();
    }
    if let Some(attempt) = options.attempt {
        let mut document = serde_json::to_value(&running).map_err(|error| error.to_string())?;
        document["verification_attempt_id"] = attempt.id().into();
        running = serde_json::from_value(document).map_err(|error| error.to_string())?;
    }
    crate::cli::trusted_store::with_write_lease(worktree, || {
        if let Some(authority) = authority {
            revalidate_verification_caller_authority(worktree, session_id, authority)?;
            let current_plan = load_plan(worktree)?;
            let fingerprint = worktree_fingerprint_excluding(
                worktree,
                plan_snapshot
                    .as_ref()
                    .map(|plan| plan.generated_outputs.as_slice())
                    .unwrap_or_default(),
            )?;
            validate_plan_run_context(
                current_plan.as_ref(),
                session_id,
                owner_number,
                execution_binding.as_ref(),
                &fingerprint,
            )?;
            if predecessor.is_some() && current_plan != plan_snapshot {
                return Err(io::Error::new(ErrorKind::InvalidInput,
                    "continuation plan changed during admission; retry verify.run for a fresh matrix"));
            }
            if fingerprint != fingerprint_before {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "verification inputs changed during admission; rerun verify.run",
                ));
            }
        }
        if let Some(previous) = &predecessor {
            let current = load(worktree)?
                .ok_or_else(|| io::Error::other("continuation predecessor disappeared"))?;
            if current.record_id != previous.record_id
                || current.content_hash != previous.content_hash
            {
                return Err(io::Error::other(
                    "continuation predecessor changed during admission; rerun verify.run",
                ));
            }
            continuation::archive(worktree, previous)?;
        }
        // Recheck while replacing the prior record: a concurrent watchdog may
        // have settled it since the initial snapshot.
        running
            .lifecycle
            .as_mut()
            .expect("unfinished run")
            .external_terminations =
            interruption::previous_external_terminations(worktree, verified_head.as_deref())?;
        if let Some(attempt) = options.attempt {
            attempt.retain_termination_budget_under_lease(
                running.lifecycle.as_ref().and_then(|life| life.external_terminations),
            )?;
        }
        save(worktree, &running)
    })
    .map_err(|error| format!("failed to save verification start: {error}"))?;
    if gwt_core::env::var_os(LIVE_GITHUB_OPT_IN_ENV).is_some() {
        transcript.push_str(
            "warning: GWT_ALLOW_REAL_GH is set; verify.run does not pass it to child commands so tests keep their gh guard\n",
        );
    }
    // Restore even after a failing test, and record recovery failures through
    // the same result path so an unusable artifact can never report PASS
    // (Issue #4317). Appending it to the run's own command list keeps it on
    // the progress count and in the persisted results.
    let commands_started = std::time::Instant::now();
    if let Some(on_progress) = options.on_progress.as_mut() {
        on_progress(results.len(), commands.len(), std::time::Duration::ZERO);
    }
    // Issue #5094: once a blocking raw FAIL settles the run as non-PASS,
    // later commands neither wait for admission nor occupy a host slot.
    let mut failed_raw: Option<String> = None;
    let mut skipped_after_failure = Vec::new();
    for (position, index) in execution_indices.iter().copied().enumerate() {
        if let Some(attempt) = options.attempt {
            attempt.ensure_active().map_err(|error| error.to_string())?;
        }
        let command = &commands[index];
        if failed_raw.is_some()
            && !restoration_by_command.iter().any(|(source, restoration)| {
                restoration == command && results.iter().any(|result| &result.command == source)
            })
        {
            skipped_after_failure.push(command.clone());
            continue;
        }
        let admission = if position == 0 {
            first_admission.take()
        } else if let Some(admit) = options.admit_command.as_mut() {
            match admit(command, &options.host) {
                Ok(admission) => admission,
                Err(mut error) => {
                    if let VerificationError::Deferred(deferral) = &mut error {
                        running.planned_missing = running
                            .continuation
                            .as_ref()
                            .map(continuation::Continuation::missing)
                            .unwrap_or_else(|| commands[index..].to_vec());
                        let lifecycle = running.lifecycle.as_mut().expect("unfinished run");
                        lifecycle.status = interruption::RunStatus::Deferred;
                        lifecycle.reason = Some(deferral.to_string());
                        lifecycle.current_command = Some(command.clone());
                        interruption::checkpoint(worktree, &running).map_err(|err| {
                            format!("failed to save deferred verification: {err}")
                        })?;
                        let canonical_path =
                            super::trusted_store::trusted_dir_for_worktree(worktree)
                                .map(|directory| directory.join("verification-run.json"))
                                .unwrap_or_else(|| state_path(worktree));
                        let mut references = format!(
                            "\nRetained canonical run {}: {} (mirror: {})\n",
                            running.record_id,
                            canonical_path.display(),
                            state_path(worktree).display()
                        );
                        for result in &running.commands {
                            for stream in &result.output_streams {
                                references
                                    .push_str(&format!("{}: {}\n", stream.stream, stream.path));
                            }
                        }
                        deferral.output_suffix.push_str(&references);
                        return Err(error);
                    }
                    return Err(error);
                }
            }
        } else {
            None
        };
        let command_admission = admission.as_ref().map(|granted| {
            transcript.push_str(&format!("{}\n", granted.summary()));
            granted.publish_progress(0, 1, std::time::Duration::ZERO);
            CommandAdmission {
                lease_id: granted.lease_id().unwrap_or_default().to_string(),
                queue_wait_ms: granted.queue_wait_ms(),
            }
        });
        if options.lease_id.is_none() {
            options.lease_id = command_admission
                .as_ref()
                .map(|value| value.lease_id.clone());
        }
        running.lease_id = options.lease_id.clone();
        running
            .lifecycle
            .as_mut()
            .expect("unfinished run")
            .current_command = Some(command.clone());
        interruption::checkpoint(worktree, &running)
            .map_err(|error| format!("failed to save verification progress: {error}"))?;
        transcript.push_str(&format!("$ {command}\n"));
        let capture = options
            .headed_e2e_commands
            .contains(command)
            .then(|| headed_e2e::Capture::new(headless_only))
            .transpose()
            .map_err(|error| format!("failed to prepare headed E2E reporter: {error}"))?;
        let (_, args) = take_env_assignments(split_command_line(command)?)?;
        let nextest_capture = (args.starts_with(&["cargo".into(), "nextest".into(), "run".into()])
            && args
                .windows(2)
                .any(|args| args == ["--profile", "gwt-verify"]))
        .then(|| nextest::Capture::new(worktree))
        .transpose()?;
        let execution_command = match &nextest_capture {
            Some(capture) => nextest::with_config_file(command, &capture.arguments()[1]),
            None => command.clone(),
        };
        let command_started = std::time::Instant::now();
        let check_cancelled = || {
            options
                .attempt
                .map(|attempt| attempt.cancelled().map_err(|error| error.to_string()))
                .unwrap_or(Ok(false))
        };
        // Only canonical headed commands imply performance verification;
        // low-level reporter fixtures have no authoritative caller. Explicit
        // performance assignments also work for non-browser commands.
        let measurement_capture = measurement::Capture::prepare(
            command,
            capture.is_some() && authority.is_some(),
            command_admission
                .as_ref()
                .map_or(0, |admission| admission.queue_wait_ms),
        );
        let measurement_ready = measurement_capture
            .as_ref()
            .is_none_or(|capture| capture.ready());
        let executed = if measurement_ready {
            execute_command_cancellable(
                worktree,
                &execution_command,
                false,
                capture.as_ref(),
                &options.host,
                admission
                    .as_ref()
                    .map(|granted| granted.command_progress())
                    .or(options.command_progress),
                options
                    .attempt
                    .map(|_| &check_cancelled as &CancellationCheck<'_>),
            )
        } else {
            Ok((
                125,
                None,
                measurement_capture
                    .as_ref()
                    .expect("incompatible environment")
                    .diagnostic(),
                Vec::new(),
            ))
        };
        if let Some(granted) = &admission {
            granted.publish_progress(1, 1, command_started.elapsed());
        }
        let (mut exit_code, terminated_by_signal, mut tail, mut output_streams) = executed?;
        let measurement = measurement_capture
            .map(|capture| capture.finish(measurement_ready.then_some(exit_code)));
        // The observer's last native readback precedes release/restoration.
        drop(admission);
        if let Some(evidence) = &measurement {
            let json = serde_json::to_vec_pretty(evidence).map_err(|error| error.to_string())?;
            let (diagnostic, streams) = render_streams(Some(worktree), &[("measurement", &json)])?;
            tail.push_str(&diagnostic);
            output_streams.extend(streams);
            if evidence.incompatible() {
                tail.push_str(&format!(
                    "\nENVIRONMENT_INCOMPATIBLE: {}\n",
                    evidence
                        .reason
                        .as_deref()
                        .unwrap_or("measurement environment is unreadable")
                ));
                exit_code = 125;
            }
        }
        let nextest = nextest_capture
            .as_ref()
            .and_then(|capture| match capture.evidence() {
                Ok(evidence) => {
                    tail.push_str("\n--- nextest: 20 slowest tests (seconds) ---\n");
                    for test in &evidence.slowest {
                        tail.push_str(&format!(
                            "{} {}::{}\n",
                            test.duration_seconds, test.classname, test.name
                        ));
                    }
                    Some(evidence)
                }
                Err(error) => {
                    tail.push_str(&format!(
                        "\nnextest JUnit evidence missing or invalid: {error}\n"
                    ));
                    if exit_code == 0 {
                        exit_code = -1;
                    }
                    None
                }
            });
        let headed_e2e = capture.as_ref().map(|capture| {
            capture.evidence().unwrap_or(headed_e2e::HeadedE2eEvidence {
                chromium_dark_passed: 0,
                chromium_light_passed: 0,
                failed: 0,
                status: if exit_code != 0 && capture.reporter_argument_was_split(&tail) {
                    "wrapper_defect"
                } else {
                    "missing"
                }
                .to_string(),
                headed_launches: 0,
                artifacts: Vec::new(),
            })
        });
        if headed_e2e
            .as_ref()
            .is_some_and(|evidence| evidence.status == "wrapper_defect")
        {
            tail.push_str("verification wrapper defect: the reporter drive path was split before Playwright started; repair argument forwarding and rerun canonical verification.\n");
        }
        let relink_hint = driver::relink_failure_hint(exit_code, &tail);
        tail.push_str(relink_hint);
        transcript.push_str(&tail);
        match terminated_by_signal {
            Some(signal) => transcript.push_str(&format!(
                "exit: {exit_code} (terminated by external signal {signal})\n"
            )),
            None => transcript.push_str(&format!("exit: {exit_code}\n")),
        }
        let environment_incompatible = measurement
            .as_ref()
            .is_some_and(measurement::Evidence::incompatible);
        results.push(VerificationCommandResult {
            admission: command_admission,
            measurement,
            command: command.to_string(),
            exit_code,
            output_tail: persisted_failure_output(exit_code, &tail),
            output_streams,
            headed_e2e,
            nextest,
            terminated_by_signal,
        });
        // A failure a plan-bound quarantine may still waive keeps the matrix
        // going; its verdict is decided after every command has run.
        let quarantine_candidate = !environment_incompatible
            && terminated_by_signal.is_none()
            && prepared_quarantines.iter().any(|prepared| {
                prepared.request.failed_command == *command
                    && plan_snapshot
                        .as_ref()
                        .is_some_and(|plan| plan.quarantines.contains(&prepared.request))
            });
        if exit_code != 0
            && failed_raw.is_none()
            && index < restoration_start
            && !quarantine_candidate
        {
            failed_raw = Some(command.clone());
        }
        if let Some(context) = running.continuation.as_mut() {
            context.command_indices.push(index);
            running.planned_missing = context.missing();
        }
        running.commands = results.clone();
        running
            .lifecycle
            .as_mut()
            .expect("unfinished run")
            .current_command = None;
        interruption::checkpoint(worktree, &running)
            .map_err(|error| format!("failed to save verification progress: {error}"))?;
        if let Some(on_progress) = options.on_progress.as_mut() {
            on_progress(results.len(), commands.len(), commands_started.elapsed());
        }
    }
    after_commands();
    if let Some(failed) = &failed_raw {
        if !skipped_after_failure.is_empty() {
            transcript.push_str(&format!(
                "verify: fail-fast — {} command(s) skipped after raw FAIL of `{failed}`: {}; fix the failure and rerun the full registered matrix with verify.run\n",
                skipped_after_failure.len(),
                skipped_after_failure.join(", ")
            ));
        }
    }
    let has_headed_e2e = results.iter().any(|result| result.headed_e2e.is_some());
    let visual_passed = headed_e2e_passed(&results);
    if has_headed_e2e {
        transcript.push_str(&format!(
            "Agent Visual Check: {}\n",
            if visual_passed {
                "pass"
            } else {
                "fail(measured Chromium dark/light execution evidence missing or failing)"
            }
        ));
    }
    let all_passed = results.len() == commands.len()
        && results.iter().all(|result| result.exit_code == 0)
        && (!has_headed_e2e || visual_passed);
    let mut quarantined_failures = Vec::new();
    if !all_passed {
        let head_sha = current_head_sha(worktree);
        let merge_base_sha = crate::cli::verify_derivation::integration_merge_base(worktree)
            .ok_or_else(|| "integration merge-base is unavailable".to_string());
        for result in results.iter().filter(|result| result.exit_code != 0) {
            if result
                .measurement
                .as_ref()
                .is_some_and(measurement::Evidence::incompatible)
            {
                transcript.push_str("quarantine: measurement environment is incompatible; repair the environment and rerun instead\n");
                continue;
            }
            // Issue #4528: a killed run's output is cut short, so it cannot
            // be read as a verdict about one test.
            if let Some(signal) = result.terminated_by_signal {
                transcript.push_str(&format!(
                    "quarantine: '{}' was terminated by external signal {signal}; rerun it instead\n",
                    result.command
                ));
                continue;
            }
            let Some(inventory) = parse_libtest_failure_inventory(&result.output_tail) else {
                transcript.push_str(&format!(
                    "quarantine: '{}' has no single complete libtest failure inventory; failure remains blocking\n",
                    result.command
                ));
                continue;
            };
            for test_identity in inventory {
                let Some(prepared) = prepared_quarantines.iter().find(|prepared| {
                    prepared.request.failed_command == result.command
                        && prepared.request.test_identity == test_identity
                        && plan_snapshot
                            .as_ref()
                            .is_some_and(|plan| plan.quarantines.contains(&prepared.request))
                }) else {
                    transcript.push_str(&format!(
                        "quarantine: {test_identity} has no verified plan-bound owner/PR proof; failure remains blocking\n"
                    ));
                    continue;
                };
                let (head_sha, merge_base_sha) = match (&head_sha, &merge_base_sha) {
                    (Ok(head), Ok(base)) => (head.clone(), base.clone()),
                    (Err(error), _) | (_, Err(error)) => {
                        transcript.push_str(&format!(
                            "quarantine: {test_identity} baseline identity failed ({error}); failure remains blocking\n"
                        ));
                        continue;
                    }
                };
                let check = || {
                    options
                        .attempt
                        .map(|attempt| attempt.cancelled().map_err(|error| error.to_string()))
                        .unwrap_or(Ok(false))
                };
                match measure_baseline(worktree, &merge_base_sha, &prepared.request, &options.host, options.command_progress, options.attempt.map(|_| &check as &CancellationCheck<'_>))
                {
                    Ok((baseline_exit_code, baseline_result_line)) => {
                        let pr = if prepared.request.pr_number == 0 {
                            "the PR create body".to_string()
                        } else {
                            format!("PR #{}", prepared.request.pr_number)
                        };
                        transcript.push_str(&format!(
                            "quarantine: {test_identity} is typed non-blocking via owner #{} and {pr}; merge-base {merge_base_sha} reported exact PASS\n",
                            prepared.request.owner_issue
                        ));
                        quarantined_failures.push(TypedQuarantinedFailure {
                            failed_command: prepared.request.failed_command.clone(),
                            test_identity: prepared.request.test_identity.clone(),
                            owner_issue: prepared.request.owner_issue,
                            head_sha,
                            merge_base_sha,
                            baseline_command: prepared.request.baseline_command.clone(),
                            baseline_exit_code,
                            baseline_result_line,
                            pr_number: prepared.request.pr_number,
                            pr_reference: prepared.pr_reference.clone(),
                        });
                    }
                    Err(error) => transcript.push_str(&format!(
                        "quarantine: {test_identity} merge-base proof failed ({error}); failure remains blocking\n"
                    )),
                }
            }
        }
    }
    // T-130: bind coverage to the exact pre-run plan snapshot. A missing,
    // cross-session, tampered, or legacy-hashless plan remains unplanned.
    let (plan_covered, planned_missing, verification_plan_hash, plan_derived) =
        match plan_snapshot.as_ref() {
            Some(plan)
                if !plan.content_hash.is_empty()
                    && plan_integrity_ok(plan)
                    && plan.session_id == session_id
                    && plan.owner_number == owner_number
                    && plan.execution_binding == execution_binding =>
            {
                let missing = planned_commands_missing(&plan.commands, commands);
                (
                    missing.is_empty() && plan.worktree_fingerprint == fingerprint_before,
                    missing,
                    plan.content_hash.clone(),
                    plan.derived,
                )
            }
            _ => (false, Vec::new(), String::new(), false),
        };
    let continuation = running.continuation.take();
    let mut record = running;
    record.data = VerificationRunData {
        format_version: Some(VERIFICATION_FORMAT_VERSION),
        continuation,
        record_id,
        lifecycle: None,
        session_id: session_id.to_string(),
        user_verification_result: options.user_verification_result.map(str::to_owned),
        owner_number,
        execution_binding: execution_binding.clone(),
        lease_id: options.lease_id.take(),
        worktree_fingerprint: fingerprint_before.clone(),
        verified_head,
        driver: options.driver.take(),
        commands: results,
        all_passed,
        quarantined_failures,
        adjudications: Vec::new(),
        started_at: Some(started_at),
        created_at: UtcTimestamp::now(),
        plan_covered,
        planned_missing,
        skipped_after_failure,
        verification_plan_snapshot: plan_snapshot
            .clone()
            .filter(|_| !verification_plan_hash.is_empty()),
        verification_plan_hash,
        plan_derived,
        content_hash: String::new(),
    };

    crate::cli::trusted_store::with_write_lease(worktree, || {
        interruption::ensure_current(worktree, &record.record_id)?;
        if let Some(attempt) = options.attempt { attempt.ensure_active()?; }
        if let Some(authority) = authority {
            revalidate_verification_caller_authority(worktree, session_id, authority)?;
        }
        let (current_owner, current_binding) = current_execution_context(worktree)?;
        let current_plan = load_plan(worktree)?;
        let fingerprint_after = worktree_fingerprint_excluding(
            worktree,
            plan_snapshot
                .as_ref()
                .map(|plan| plan.generated_outputs.as_slice())
                .unwrap_or_default(),
        )?;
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
        if current_binding != execution_binding {
            transcript.push_str(
                "warning: the execution generation changed while verification ran — the record is invalidated; rerun `verify.run` for the current generation\n",
            );
            record.plan_covered = false;
        }
        let same_plan = match (plan_snapshot.as_ref(), current_plan.as_ref()) {
            (Some(before), Some(after)) => {
                same_plan_meaning(before, after)
            }
            (None, None) => true,
            _ => false,
        };
        if !same_plan || (predecessor.is_some() && current_plan != plan_snapshot) {
            transcript.push_str(
                "warning: the verification plan changed while verification ran — the record is invalidated; rerun `verify.run` against the current plan\n",
            );
            record.plan_covered = false;
        }
        if let Some(authority) = authority {
            revalidate_verification_caller_authority(worktree, session_id, authority)?;
        }
        record.created_at = UtcTimestamp::now();
        record.content_hash = compute_content_hash(&record);
        save(worktree, &record)?;
        if let Some(attempt) = options.attempt {
            attempt.complete_under_lease(if fingerprint_before != fingerprint_after {
                cancellation::AttemptOutcome::Outdated
            } else if record.all_passed {
                cancellation::AttemptOutcome::Passed
            } else {
                cancellation::AttemptOutcome::Failed
            })?;
        }
        Ok(())
    })
    .map_err(|err| {
        if err.kind() == ErrorKind::PermissionDenied {
            err.to_string()
        } else {
            format!("failed to save verification record: {err}")
        }
    })?;

    if !record.plan_covered {
        transcript.push_str(
            "note: this run does not cover a registered verification plan for this session — register the matrix with `verify.plan` first, then run it (T-130)\n",
        );
    }
    Ok((record, transcript))
}

fn is_canonical_trivial_plan(plan: &VerificationPlanRecord) -> bool {
    plan.derived
        && plan.commands.is_empty()
        && matches!(
            plan.surfaces.as_slice(),
            [surface]
                if matches!(
                    surface.as_str(),
                    "trivial(ledger_only)"
                        | "trivial(deletion_only)"
                        | "trivial(integration_branch)"
                        | "trivial(merge_base_unavailable)"
                )
        )
}

/// Explain committed source drift without weakening the fingerprint decision.
/// Legacy records, dirty-only edits and unavailable Git history retain the
/// generic stale diagnosis. Never use this diagnostic diff to accept evidence.
fn stale_fingerprint_status(worktree: &Path, verified_head: Option<&str>) -> EvidenceStatus {
    let Some(head) = verified_head else {
        return EvidenceStatus::StaleFingerprint;
    };
    let output = gwt_core::process::hidden_command("git")
        .args([
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            head,
            "HEAD",
            "--",
            ".",
            ":(exclude).gwt",
        ])
        .current_dir(worktree)
        .output();
    let Ok(output) = output else {
        return EvidenceStatus::StaleFingerprint;
    };
    if !output.status.success() {
        return EvidenceStatus::StaleFingerprint;
    }
    let paths: Vec<_> = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();
    if paths.is_empty() {
        EvidenceStatus::StaleFingerprint
    } else {
        EvidenceStatus::StaleFingerprintFiles(paths)
    }
}

/// Evidence status consumed by completion and PR handoff gates (T-111/T-112).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceStatus {
    /// A fresh, all-passing record for this session/owner/fingerprint.
    Fresh,
    /// Raw commands failed, but every libtest failure has complete typed
    /// owner/base/PR quarantine evidence. Contextual gates must still
    /// revalidate the current PR reference before mutating or settling.
    FreshWithQuarantine,
    MissingRecord,
    Running,
    Interrupted,
    Deferred,
    WrongSession,
    WrongOwner,
    /// The record belongs to a legacy/predecessor execution generation.
    WrongGeneration,
    StaleFingerprint,
    /// Committed source changes since the recorded verification HEAD.
    StaleFingerprintFiles(Vec<String>),
    Failing,
    Unreadable,
    /// Authenticity cannot be interpreted by this reader's wire version.
    UnsupportedFormat {
        kind: &'static str,
        version: u64,
    },
    /// P9a (T-122): the stored integrity hash does not match the content —
    /// the record was edited outside `verify.run`.
    Tampered,
    /// T-130-lite: the run did not cover the registered verification plan
    /// (or no plan was registered before running).
    PlanNotCovered,
    /// The currently registered plan is not the exact immutable plan
    /// snapshot consumed by the run.
    PlanChanged,
    /// The current plan differs in these named semantic fields.
    PlanChangedFields(Vec<&'static str>),
}

impl EvidenceStatus {
    /// Human guidance for the gate message.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Fresh => "verification evidence is fresh",
            Self::FreshWithQuarantine => {
                "verification evidence is fresh with typed quarantined failures"
            }
            Self::MissingRecord => {
                "no verification run record exists — run the verification matrix through JSON operation `verify.run` with `params.commands:[...]`"
            }
            Self::Running => "verification is still running — wait for its terminal result",
            Self::Deferred => "verification admission timed out after partial execution; retained results are incomplete, not PASS — retry verify.run with the identical full matrix to continue strictly matching evidence; changed inputs run fresh",
            Self::Interrupted => "the last verification run was interrupted before completion; this is not a test failure. Inspect lifecycle.reason: two consecutive external terminations on the same HEAD require infrastructure diagnosis and a corrected HEAD before retrying; otherwise rerun verify.run",
            Self::WrongSession => {
                "the verification record belongs to another session — rerun `verify.run` from this session"
            }
            Self::WrongOwner => {
                "the verification record was taken for a different owner — rerun `verify.run` after the current launch"
            }
            Self::WrongGeneration => {
                "the verification record belongs to a legacy, predecessor, or superseded execution binding — register the plan and rerun `verify.run` from the current generation"
            }
            Self::StaleFingerprint => {
                "the worktree changed after the last verification run (stale evidence): source/verification inputs or non-exempt history changed — rerun `verify.run`; pr.create/pr.edit/pr.ready shard-addition-only commits and base merges with identical trees or only canonical shard additions preserve evidence"
            }
            Self::StaleFingerprintFiles(paths) => {
                return format!(
                    "the worktree changed after the last verification run (stale evidence): committed files intersect verification inputs (all repository source): {} — rerun `verify.run`",
                    paths.iter().map(|path| format!("{path:?}")).collect::<Vec<_>>().join(", ")
                );
            }
            Self::Failing => {
                "the last verification run has failing commands — fix the failures and rerun `verify.run`"
            }
            Self::Unreadable => {
                "the verification record is unreadable — rerun `verify.run` to rewrite it"
            }
            Self::UnsupportedFormat { kind, version } => return UnsupportedFormat {
                kind,
                version: *version,
            }.to_string(),
            Self::Tampered => {
                "the verification record failed integrity validation (edited outside `verify.run`) — rerun `verify.run` to produce a genuine record"
            }
            Self::PlanNotCovered => {
                "the last verification run does not cover a registered plan — declare the required matrix with `verify.plan` (params.commands), then run it in full through `verify.run`"
            }
            Self::PlanChanged => {
                "the verification plan changed after the last run (verification_plan_hash or plan snapshot unavailable) — rerun `verify.run` against the current plan"
            }
            Self::PlanChangedFields(fields) => return format!(
                "the verification plan changed after the last run: {} — register the intended plan and rerun `verify.run`",
                fields.join(", ")
            ),
        }.to_string()
    }

    #[must_use]
    pub fn is_delivery_acceptable(&self) -> bool {
        matches!(self, Self::Fresh | Self::FreshWithQuarantine)
    }
}

#[must_use]
pub fn quarantine_marker(test_identity: &str, owner_issue: u64) -> String {
    format!(
        "gwt-verification-quarantine:v1 test={} owner=#{owner_issue}",
        test_identity.trim()
    )
}

fn line_is_quarantine_marker(line: &str, marker: &str) -> bool {
    let line = line.trim();
    line == marker
        || line
            .strip_prefix("<!--")
            .and_then(|line| line.strip_suffix("-->"))
            .is_some_and(|line| line.trim() == marker)
}

#[must_use]
pub fn find_pr_quarantine_reference(
    context: &crate::cli::pr::PrQuarantineContext,
    test_identity: &str,
    owner_issue: u64,
) -> Option<PrQuarantineReference> {
    let marker = quarantine_marker(test_identity, owner_issue);
    if context
        .body
        .lines()
        .any(|line| line_is_quarantine_marker(line, &marker))
    {
        return Some(PrQuarantineReference {
            kind: PrQuarantineReferenceKind::Body,
            comment_id: None,
            marker,
        });
    }
    context.comments.iter().find_map(|comment| {
        comment
            .body
            .lines()
            .any(|line| line_is_quarantine_marker(line, &marker))
            .then(|| PrQuarantineReference {
                kind: PrQuarantineReferenceKind::Comment,
                comment_id: Some(comment.id),
                marker: marker.clone(),
            })
    })
}

pub(crate) fn validate_current_quarantine_references<E: CliEnv>(
    env: &mut E,
    record: &VerificationRunRecord,
    expected_pr_number: Option<u64>,
) -> Result<(), String> {
    if record.quarantined_failures.is_empty() {
        return Err("verification record has no typed quarantined failures".to_string());
    }
    let mut contexts = std::collections::HashMap::new();
    for quarantine in &record.quarantined_failures {
        if quarantine.pr_reference.kind == PrQuarantineReferenceKind::CreateBody {
            // First-PR quarantine binds to whichever PR this gate delivers.
            let Some(number) = expected_pr_number else {
                return Err(format!(
                    "typed quarantine for {} is bound to a PR create body; validate it against the created PR",
                    quarantine.test_identity
                ));
            };
            if let std::collections::hash_map::Entry::Vacant(entry) = contexts.entry(number) {
                let context = env.fetch_pr_quarantine_context(number).map_err(|error| {
                    format!("could not read current quarantine evidence from PR #{number}: {error}")
                })?;
                if context.number != number {
                    return Err(format!(
                        "PR quarantine response #{} does not match requested #{number}",
                        context.number
                    ));
                }
                entry.insert(context);
            }
            if find_pr_quarantine_reference(
                &contexts[&number],
                &quarantine.test_identity,
                quarantine.owner_issue,
            )
            .is_none()
            {
                return Err(format!(
                    "current PR #{number} does not contain the typed quarantine marker for {}",
                    quarantine.test_identity
                ));
            }
            continue;
        }
        if expected_pr_number.is_some_and(|number| number != quarantine.pr_number) {
            return Err(format!(
                "typed quarantine belongs to PR #{} instead of PR #{}",
                quarantine.pr_number,
                expected_pr_number.unwrap_or_default()
            ));
        }
        if let std::collections::hash_map::Entry::Vacant(entry) =
            contexts.entry(quarantine.pr_number)
        {
            let context = env
                .fetch_pr_quarantine_context(quarantine.pr_number)
                .map_err(|error| {
                    format!(
                        "could not read current quarantine evidence from PR #{}: {error}",
                        quarantine.pr_number
                    )
                })?;
            if context.number != quarantine.pr_number {
                return Err(format!(
                    "PR quarantine response #{} does not match requested #{}",
                    context.number, quarantine.pr_number
                ));
            }
            entry.insert(context);
        }
        let context = &contexts[&quarantine.pr_number];
        let marker_exists = match quarantine.pr_reference.kind {
            // Handled above; unreachable for a PR-bound reference.
            PrQuarantineReferenceKind::CreateBody => false,
            PrQuarantineReferenceKind::Body => context
                .body
                .lines()
                .any(|line| line_is_quarantine_marker(line, &quarantine.pr_reference.marker)),
            PrQuarantineReferenceKind::Comment => {
                let Some(comment_id) = quarantine.pr_reference.comment_id else {
                    return Err("typed PR comment reference has no durable comment id".to_string());
                };
                context.comments.iter().any(|comment| {
                    comment.id == comment_id
                        && comment.body.lines().any(|line| {
                            line_is_quarantine_marker(line, &quarantine.pr_reference.marker)
                        })
                })
            }
        };
        if !marker_exists {
            return Err(format!(
                "current PR #{} no longer contains the recorded quarantine marker for {}",
                quarantine.pr_number, quarantine.test_identity
            ));
        }
    }
    Ok(())
}

/// `pr.create` gate for typed quarantine (#7326). A Ready PR may be created
/// from fresh quarantined evidence only when every quarantine was declared
/// for the first PR and the submitted body carries each exact marker.
pub(crate) fn pr_create_quarantine_refusal(
    worktree: &Path,
    session_id: &str,
    record: &VerificationRunRecord,
    body: &str,
) -> Option<String> {
    let status = evaluate_evidence(worktree, session_id, record.owner_number);
    if status != EvidenceStatus::FreshWithQuarantine {
        return Some(format!("PR handoff refused: {}", status.describe()));
    }
    for quarantine in &record.quarantined_failures {
        if quarantine.pr_reference.kind != PrQuarantineReferenceKind::CreateBody {
            return Some(format!(
                "PR handoff refused: typed quarantine for {} is bound to PR #{}; creating a Ready PR requires a first-PR quarantine (omit pr_number in verify.plan) or normal passing verification",
                quarantine.test_identity, quarantine.pr_number
            ));
        }
        let marker = quarantine_marker(&quarantine.test_identity, quarantine.owner_issue);
        if !body
            .lines()
            .any(|line| line_is_quarantine_marker(line, &marker))
        {
            return Some(format!(
                "PR handoff refused: the PR body must contain the typed quarantine marker line `{marker}` (plain or as an HTML comment)"
            ));
        }
    }
    None
}

pub(crate) fn validate_completion_evidence<E: CliEnv>(
    env: &mut E,
    worktree: &Path,
    session_id: &str,
    expected_owner_number: u64,
    completion: &crate::cli::execution_state::ExecutionCompletionEvidence,
    expected_pr_number: Option<u64>,
) -> Result<(), String> {
    let record = validate_completion_evidence_snapshot(
        worktree,
        session_id,
        expected_owner_number,
        completion,
    )?;
    if completion.used_typed_quarantine {
        validate_current_quarantine_references(env, &record, expected_pr_number)?;
    }
    Ok(())
}

pub(crate) fn validate_completion_evidence_snapshot(
    worktree: &Path,
    session_id: &str,
    expected_owner_number: u64,
    completion: &crate::cli::execution_state::ExecutionCompletionEvidence,
) -> Result<VerificationRunRecord, String> {
    if completion.verification_record_id.trim().is_empty()
        || completion.verification_run_hash.trim().is_empty()
        || completion.verification_plan_hash.trim().is_empty()
    {
        return Err("completion verification receipt is incomplete".to_string());
    }
    let record = load(worktree)
        .map_err(|error| format!("completion verification record is unreadable: {error}"))?
        .ok_or_else(|| "completion verification record is missing".to_string())?;
    if record.record_id != completion.verification_record_id
        || record.content_hash != completion.verification_run_hash
        || record.verification_plan_hash != completion.verification_plan_hash
    {
        return Err(
            "current verification record does not match the completion evidence receipt"
                .to_string(),
        );
    }
    let plan = load_plan(worktree)
        .map_err(|error| format!("completion verification plan is unreadable: {error}"))?;
    let status = evaluate_completion_evidence_snapshot(
        worktree,
        session_id,
        expected_owner_number,
        plan.as_ref(),
        &record,
    );
    let expected = if completion.used_typed_quarantine {
        EvidenceStatus::FreshWithQuarantine
    } else {
        EvidenceStatus::Fresh
    };
    if status != expected {
        return Err(format!(
            "completion verification receipt is no longer current: {}",
            status.describe()
        ));
    }
    Ok(record)
}

fn parse_libtest_failure_inventory(output: &str) -> Option<Vec<String>> {
    if output.matches("test result: FAILED.").count() != 1 {
        return None;
    }
    let summary_start = output.rfind("test result: FAILED.")?;
    let summary = output[summary_start..].lines().next()?;
    let failed_count = summary.split(';').find_map(|part| {
        part.trim()
            .strip_suffix(" failed")
            .and_then(|value| value.trim().parse::<usize>().ok())
    })?;
    let failures_start = output[..summary_start]
        .rfind("\nfailures:\n")
        .map(|index| index + "\nfailures:\n".len())
        .or_else(|| {
            output[..summary_start]
                .strip_prefix("failures:\n")
                .map(|_| 10)
        })?;
    let failures = output[failures_start..summary_start]
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    (failed_count > 0 && failures.len() == failed_count).then_some(failures)
}

fn typed_quarantines_cover_all_failures(
    record: &VerificationRunRecord,
    plan: Option<&VerificationPlanRecord>,
) -> bool {
    if record.quarantined_failures.is_empty() {
        return false;
    }
    let Some(plan) = plan else {
        return false;
    };
    let mut seen = std::collections::HashSet::new();
    for quarantine in &record.quarantined_failures {
        if quarantine.failed_command.trim().is_empty()
            || quarantine.test_identity.trim().is_empty()
            || quarantine.owner_issue == 0
            || quarantine.head_sha.trim().is_empty()
            || quarantine.merge_base_sha.trim().is_empty()
            || quarantine.baseline_command.trim().is_empty()
            || quarantine.baseline_exit_code != 0
            || quarantine.baseline_result_line
                != format!("test {} ... ok", quarantine.test_identity)
            || (quarantine.pr_number == 0)
                != (quarantine.pr_reference.kind == PrQuarantineReferenceKind::CreateBody)
            || quarantine.pr_reference.marker
                != quarantine_marker(&quarantine.test_identity, quarantine.owner_issue)
            || matches!(
                quarantine.pr_reference.kind,
                PrQuarantineReferenceKind::Comment
            ) && quarantine.pr_reference.comment_id.is_none()
            || matches!(
                quarantine.pr_reference.kind,
                PrQuarantineReferenceKind::Body | PrQuarantineReferenceKind::CreateBody
            ) && quarantine.pr_reference.comment_id.is_some()
            || !seen.insert((
                quarantine.failed_command.as_str(),
                quarantine.test_identity.as_str(),
            ))
        {
            return false;
        }
        if !plan.quarantines.iter().any(|request| {
            request.validate().is_ok()
                && request.failed_command == quarantine.failed_command
                && request.test_identity == quarantine.test_identity
                && request.owner_issue == quarantine.owner_issue
                && request.baseline_command == quarantine.baseline_command
                && request.pr_number == quarantine.pr_number
        }) {
            return false;
        }
        if !record
            .commands
            .iter()
            .any(|result| result.exit_code != 0 && result.command == quarantine.failed_command)
        {
            return false;
        }
    }

    record.commands.iter().all(|result| {
        let typed = record
            .quarantined_failures
            .iter()
            .filter(|entry| entry.failed_command == result.command)
            .map(|entry| entry.test_identity.as_str())
            .collect::<std::collections::HashSet<_>>();
        if result.exit_code == 0 {
            return typed.is_empty();
        }
        let Some(inventory) = parse_libtest_failure_inventory(&result.output_tail) else {
            return false;
        };
        inventory.len() == typed.len()
            && inventory
                .iter()
                .all(|test_identity| typed.contains(test_identity.as_str()))
    })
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
    evaluate_evidence_snapshot_inner(
        worktree,
        session_id,
        expected_owner_number,
        plan,
        record,
        true,
        false,
    )
}

fn evaluate_completion_evidence_snapshot(
    worktree: &Path,
    session_id: &str,
    expected_owner_number: u64,
    plan: Option<&VerificationPlanRecord>,
    record: &VerificationRunRecord,
) -> EvidenceStatus {
    evaluate_evidence_snapshot_inner(
        worktree,
        session_id,
        Some(expected_owner_number),
        plan,
        record,
        false,
        false,
    )
}

fn evaluate_evidence_snapshot_inner(
    worktree: &Path,
    session_id: &str,
    expected_owner_number: Option<u64>,
    plan: Option<&VerificationPlanRecord>,
    record: &VerificationRunRecord,
    require_current_execution_binding: bool,
    allow_failing_commands: bool,
) -> EvidenceStatus {
    if let Some(version) = record
        .format_version
        .filter(|version| *version != VERIFICATION_FORMAT_VERSION)
    {
        return EvidenceStatus::UnsupportedFormat {
            kind: "run",
            version: u64::from(version),
        };
    }
    for plan in plan
        .into_iter()
        .chain(record.verification_plan_snapshot.as_ref())
    {
        if let Some(version) = plan
            .format_version
            .filter(|version| *version != VERIFICATION_FORMAT_VERSION)
        {
            return EvidenceStatus::UnsupportedFormat {
                kind: "plan",
                version: u64::from(version),
            };
        }
    }
    if !record.quarantined_failures.is_empty() && record.content_hash.is_empty() {
        return EvidenceStatus::Tampered;
    }
    if !integrity_ok(record) {
        return EvidenceStatus::Tampered;
    }
    if !continuation::chain_valid(worktree, record) {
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
    if require_current_execution_binding {
        let current_binding = match current_execution_context(worktree) {
            Ok((_, binding)) => binding,
            Err(_) => return EvidenceStatus::Unreadable,
        };
        if record.execution_binding != current_binding
            && !record_binding_authorizes_current_generation(worktree, session_id, record)
        {
            return EvidenceStatus::WrongGeneration;
        }
    }
    if let Some(lifecycle) = &record.lifecycle {
        return match lifecycle.status {
            interruption::RunStatus::Running => EvidenceStatus::Running,
            interruption::RunStatus::Interrupted => EvidenceStatus::Interrupted,
            interruption::RunStatus::Deferred => EvidenceStatus::Deferred,
        };
    }
    match cancellation::finalized_status(worktree, record) {
        Ok(None | Some(cancellation::AttemptStatus::Completed)) => {}
        Ok(Some(cancellation::AttemptStatus::Interrupted)) => return EvidenceStatus::Interrupted,
        Ok(Some(_)) => return EvidenceStatus::Running,
        Err(error) => return evidence_read_error(&error),
    }
    if let Some(snapshot) = record.verification_plan_snapshot.as_ref() {
        if record.content_hash.is_empty()
            || snapshot.content_hash.is_empty()
            || snapshot.content_hash != record.verification_plan_hash
            || !plan_integrity_ok(snapshot)
            || snapshot.session_id != record.session_id
            || snapshot.owner_number != record.owner_number
            || snapshot.execution_binding != record.execution_binding
            || snapshot.derived != record.plan_derived
        {
            return EvidenceStatus::Tampered;
        }
    }
    if !record.verification_plan_hash.is_empty() {
        let Some(plan) = plan else {
            return EvidenceStatus::PlanChangedFields(vec!["verification_plan (missing)"]);
        };
        if let Some(snapshot) = record.verification_plan_snapshot.as_ref() {
            if plan.content_hash.is_empty() || !plan_integrity_ok(plan) {
                return EvidenceStatus::PlanChangedFields(vec!["content_hash (integrity)"]);
            }
            let changed = changed_plan_fields(snapshot, plan);
            if !changed.is_empty() {
                return EvidenceStatus::PlanChangedFields(changed);
            }
        } else if plan.content_hash.is_empty()
            || !plan_integrity_ok(plan)
            || plan.session_id != session_id
            || plan.owner_number != record.owner_number
            || plan.execution_binding != record.execution_binding
            || plan.worktree_fingerprint.is_empty()
            || plan.worktree_fingerprint != record.worktree_fingerprint
            || record.verification_plan_hash != plan.content_hash
            || record.plan_derived != plan.derived
        {
            return EvidenceStatus::PlanChanged;
        }
    }
    let generated_outputs = plan
        .filter(|_| !record.verification_plan_hash.is_empty())
        .map(|plan| validate_generated_outputs(worktree, &plan.generated_outputs))
        .transpose();
    let Ok(generated_outputs) = generated_outputs else {
        return EvidenceStatus::Tampered;
    };
    let current_fingerprint =
        worktree_fingerprint_excluding(worktree, generated_outputs.as_deref().unwrap_or_default())
            .unwrap_or_else(|_| "no-git".to_string());
    if record.worktree_fingerprint != current_fingerprint {
        return stale_fingerprint_status(worktree, record.verified_head.as_deref());
    }
    // The consumed plan must cover the run's source, but source mutation
    // during/after execution remains the primary stale-evidence diagnosis.
    if record
        .verification_plan_snapshot
        .as_ref()
        .is_some_and(|snapshot| {
            snapshot.worktree_fingerprint.is_empty()
                || snapshot.worktree_fingerprint != record.worktree_fingerprint
        })
    {
        return EvidenceStatus::PlanChangedFields(vec!["worktree_fingerprint"]);
    }
    // Missing or failing nominated browser evidence cannot be waived by
    // command quarantine or Board adjudication, even with a zero raw exit.
    if record
        .commands
        .iter()
        .any(|command| command.headed_e2e.is_some())
        && !record.headed_e2e_passed()
    {
        return EvidenceStatus::Failing;
    }
    // Issue #5094: commands skipped after a raw FAIL never ran, so neither
    // quarantine nor Board adjudication can turn the run into evidence.
    if !record.skipped_after_failure.is_empty()
        || record.commands.iter().any(|command| {
            command
                .measurement
                .as_ref()
                .is_some_and(measurement::Evidence::incompatible)
        })
    {
        return EvidenceStatus::Failing;
    }
    let has_typed_quarantine = if record.all_passed {
        if !record.quarantined_failures.is_empty() {
            return EvidenceStatus::Failing;
        }
        false
    } else if typed_quarantines_cover_all_failures(record, plan) {
        true
    } else if allow_failing_commands {
        false
    } else {
        return EvidenceStatus::Failing;
    };
    if !record.plan_covered {
        return EvidenceStatus::PlanNotCovered;
    }
    if record.verification_plan_hash.is_empty() {
        return EvidenceStatus::PlanChanged;
    }
    if has_typed_quarantine {
        EvidenceStatus::FreshWithQuarantine
    } else {
        EvidenceStatus::Fresh
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct VerificationCallerAuthority {
    owner_number: Option<u64>,
    execution_binding: Option<ExecutionBindingIdentity>,
    session_binding: Option<gwt_agent::SessionExecutionBinding>,
}

/// Render the `verify.*` entry refusal.
///
/// A window without execution authority cannot register a plan or a record,
/// but development checks still run directly without a verification lease.
/// Never direct an unauthorized window to reserve an idle detached holder.
fn verification_entry_refusal(err: &io::Error) -> String {
    if err.kind() == ErrorKind::PermissionDenied {
        format!(
            "{err}. This window cannot register a verification plan or record, but it can still \
             run development builds, tests, and lint directly without a lease. \
             `verify.lease.status` remains available to inspect canonical verification. \
             Restore the owning Session authority before retrying `verify.run`."
        )
    } else {
        format!("failed to resolve verification authority: {err}")
    }
}

fn verification_caller_authority_error() -> io::Error {
    io::Error::new(
        ErrorKind::PermissionDenied,
        "verify.* requires current verification authority; relaunch or continue the owning Session before retrying",
    )
}

/// Name only the trusted current holder, never caller-supplied binding data.
pub(crate) fn current_holder_recovery_guidance(
    worktree: &Path,
    session_id: Option<&str>,
) -> String {
    let Ok(Some(record)) = execution_state::load(worktree) else {
        return String::new();
    };
    if !execution_state::integrity_ok(&record)
        || session_id == Some(record.primary_session_id.as_str())
        || record.status == execution_state::ExecutionControlStatus::Completed
    {
        return String::new();
    }
    format!(
        " Current holder: Session {} ({} #{}). Inspect execution.status; to transfer ownership, \
         use execution.adopt with a non-empty params.reason, then run verify.plan / verify.run. \
         For Blocked records, stop any live holder before adoption and use execution.reopen \
         after fresh verification. Exact-unbound Host Sessions must use execution.continue instead.",
        record.primary_session_id,
        record.owner_kind.as_str(),
        record.owner_number,
    )
}

/// Whether `verify.plan` / `verify.run` would accept `session_id` right now.
///
/// `execution.status` advertises the verification recoveries through this
/// exact gate so the listing never names an operation the caller cannot run
/// (Issue #4029). Read-only: it snapshots authority without mutating it.
pub(crate) fn caller_has_verification_authority(worktree: &Path, session_id: &str) -> bool {
    snapshot_verification_caller_authority(worktree, session_id).is_ok()
}

/// Doctor needs positive bound evidence; the native verification gate also
/// accepts legacy unbound callers. Reuse its validation without changing it.
pub(crate) fn caller_has_current_bound_verification_authority(
    worktree: &Path,
    expected: &gwt_agent::SessionExecutionBinding,
) -> bool {
    snapshot_verification_caller_authority(worktree, &expected.session_id).is_ok_and(|authority| {
        authority.execution_binding.is_some()
            && authority.session_binding.as_ref() == Some(expected)
    })
}

fn snapshot_verification_caller_authority(
    worktree: &Path,
    session_id: &str,
) -> io::Result<VerificationCallerAuthority> {
    snapshot_verification_caller_authority_with_session_loader(
        worktree,
        session_id,
        load_runtime_stop_requests,
        || {
            let session_path =
                gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml"));
            gwt_agent::Session::load(&session_path)
        },
    )
}

fn snapshot_verification_caller_authority_with_session_loader(
    worktree: &Path,
    session_id: &str,
    load_stop_requests: RuntimeStopRequestLoader,
    load_session: impl FnOnce() -> io::Result<gwt_agent::Session>,
) -> io::Result<VerificationCallerAuthority> {
    verify_runtime_not_revoked(worktree, session_id, load_stop_requests)?;
    let Some(execution) =
        execution_state::load(worktree).map_err(|_| verification_caller_authority_error())?
    else {
        return Ok(VerificationCallerAuthority {
            owner_number: None,
            execution_binding: None,
            session_binding: None,
        });
    };
    let owner = execution_state::ExecutionOwnerKey {
        kind: execution.owner_kind,
        number: execution.owner_number,
    };
    let current_binding = execution_state::current_execution_binding(worktree, owner)
        .map_err(|_| verification_caller_authority_error())?;
    let Some(current_binding) = current_binding else {
        return Ok(VerificationCallerAuthority {
            owner_number: Some(execution.owner_number),
            execution_binding: None,
            session_binding: None,
        });
    };
    let ledger = execution_state::load_generation_ledger(worktree, owner)
        .map_err(|_| verification_caller_authority_error())?
        .ok_or_else(verification_caller_authority_error)?;

    // The strict load has already validated this ledger and the current
    // worktree publication. Rechecking the same immutable ledger adds no
    // fresh authority evidence.
    if !execution_state::integrity_ok(&execution)
        || ledger.current_effective_status() != Some(execution.status)
        || !matches!(
            execution.status,
            execution_state::ExecutionControlStatus::Active
                | execution_state::ExecutionControlStatus::Blocked
        )
    {
        return Err(verification_caller_authority_error());
    }
    if execution.primary_session_id != session_id {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "{}{}",
                verification_caller_authority_error(),
                current_holder_recovery_guidance(worktree, Some(session_id)),
            ),
        ));
    }
    gwt_agent::validate_session_id_path_component(session_id)
        .map_err(|_| verification_caller_authority_error())?;
    let session = load_session().map_err(|_| verification_caller_authority_error())?;
    let session_binding = session
        .execution_binding
        .clone()
        .ok_or_else(verification_caller_authority_error)?;
    let canonical_worktree =
        dunce::canonicalize(worktree).map_err(|_| verification_caller_authority_error())?;
    let canonical_session_worktree = dunce::canonicalize(&session.worktree_path)
        .map_err(|_| verification_caller_authority_error())?;
    let repo_hash = gwt_core::repo_hash::detect_repo_hash(&canonical_worktree)
        .map(|value| value.as_str().to_string())
        .ok_or_else(verification_caller_authority_error)?;
    if canonical_session_worktree != canonical_worktree
        || session.id != session_id
        || session.repo_hash.as_deref() != Some(repo_hash.as_str())
        || session.linked_issue_number != Some(owner.number)
        || session_binding.schema_version
            != gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION
        || session_binding.session_id != session_id
        || session_binding.repo_hash != repo_hash
        || session_binding.owner_kind != owner.kind.as_str()
        || session_binding.owner_number != owner.number
        || session_binding.capability_generation == 0
    {
        return Err(verification_caller_authority_error());
    }
    if !execution_state::execution_binding_authorizes_current_generation(
        &canonical_worktree,
        owner,
        session_id,
        &session_binding.identity,
    )
    .map_err(|_| verification_caller_authority_error())?
    {
        return Err(verification_caller_authority_error());
    }

    let mut structural_validation = session;
    structural_validation.execution_binding = None;
    structural_validation
        .set_execution_binding(Some(session_binding.clone()))
        .map_err(|_| verification_caller_authority_error())?;
    if execution.status == execution_state::ExecutionControlStatus::Active
        && !execution_state::current_active_execution_binding_matches(
            &canonical_worktree,
            owner,
            session_id,
            &current_binding,
        )
        .map_err(|_| verification_caller_authority_error())?
    {
        return Err(verification_caller_authority_error());
    }

    Ok(VerificationCallerAuthority {
        owner_number: Some(owner.number),
        execution_binding: Some(current_binding),
        session_binding: Some(session_binding),
    })
}

type RuntimeStopRequests = Vec<crate::scheduler::SchedulerRuntimeStopRequest>;
type RuntimeStopRequestLoader = fn(&Path) -> io::Result<RuntimeStopRequests>;

pub(super) fn load_runtime_stop_requests(prefs_path: &Path) -> io::Result<RuntimeStopRequests> {
    crate::load_scheduler_prefs(prefs_path).map(|prefs| prefs.monitor_runtime_stop_requests)
}

/// A stopped runtime cannot borrow a resumed Session's sidecar to regain a slot.
/// Requests remain scoped to the captured process incarnation, not the ECR.
fn verify_runtime_not_revoked(
    worktree: &Path,
    session_id: &str,
    load_stop_requests: RuntimeStopRequestLoader,
) -> io::Result<()> {
    let denied = || {
        io::Error::new(
            ErrorKind::PermissionDenied,
            concat!(
                "verify.* requires current verification authority; this runtime was revoked ",
                "or its runtime proof is unavailable. Resume the owning Session to create ",
                "a new runtime incarnation, then retry",
            ),
        )
    };
    let requests = load_stop_requests(&crate::scheduler_prefs_path_for_repo_path(worktree))
        .map_err(|_| {
            io::Error::new(
                ErrorKind::PermissionDenied,
                concat!(
                    "verify.* requires current verification authority; Monitor runtime ",
                    "stop state is unavailable. Inspect issue.monitor.status and restore ",
                    "that state before retrying",
                ),
            )
        })?;
    let requests = requests
        .iter()
        .filter(|request| request.session_id == session_id)
        .collect::<Vec<_>>();
    if requests.is_empty() {
        return Ok(());
    }
    let recovery_source = crate::process::windows_recovery::capture_source();
    gwt_agent::validate_session_id_path_component(session_id).map_err(|_| denied())?;
    let path = gwt_core::env::var_os(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV)
        .map(PathBuf::from)
        .ok_or_else(denied)?;
    let host_pid = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|value| value.to_str())
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|pid| *pid > 0)
        .ok_or_else(denied)?;
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    let expected = gwt_agent::runtime_state_path_for_pid(&sessions_dir, host_pid, session_id);
    if dunce::canonicalize(&path).map_err(|_| denied())?
        != dunce::canonicalize(expected).map_err(|_| denied())?
    {
        return Err(denied());
    }
    let runtime = gwt_agent::SessionRuntimeState::load(&path).map_err(|_| denied())?;
    let session = gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml")))
        .map_err(|_| denied())?;
    let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
        .map_err(|_| denied())?
        .ok_or_else(denied)?;
    let child_pid = runtime
        .child_pid
        .filter(|pid| *pid > 0)
        .ok_or_else(denied)?;
    if runtime.execution_identity.as_ref() != Some(&identity)
        || runtime
            .runtime_incarnation
            .is_none_or(|incarnation| incarnation == 0)
        || runtime.host_started_at.is_none()
        || runtime.host_started_at != crate::process::host_process_start_time(host_pid)
        || runtime.child_started_at.is_none()
        || runtime.child_started_at != crate::process::host_process_start_time(child_pid)
        || !crate::process::checked_runtime_descendant_of(
            std::process::id(),
            child_pid,
            recovery_source,
        )
        .unwrap_or(false)
        || requests.iter().any(|request| {
            // A writable sidecar cannot revive the stopped OS process or
            // its callers. The child can outlive its original GUI host.
            crate::process::host_process_start_time(request.child_pid)
                == Some(request.child_started_at)
                && crate::process::checked_runtime_descendant_of(
                    std::process::id(),
                    request.child_pid,
                    recovery_source,
                )
                .unwrap_or(true)
        })
    {
        return Err(denied());
    }
    Ok(())
}

fn revalidate_verification_caller_authority(
    worktree: &Path,
    session_id: &str,
    expected: &VerificationCallerAuthority,
) -> io::Result<()> {
    let current = snapshot_verification_caller_authority(worktree, session_id)?;
    if &current != expected {
        return Err(verification_caller_authority_error());
    }
    Ok(())
}

/// The command root comes from spawn/accept, including Light commands that
/// have no heavy lease. Keep its producing identity separate from hook state.
struct VerificationCommandActivityContext {
    worktree: PathBuf,
    authority: VerificationCallerAuthority,
    execution_identity: gwt_agent::SessionExecutionIdentity,
    pane_runtime: crate::scheduler_worker::ActivitySessionRoot,
    command_pid: u32,
    command_started_at: u64,
}

impl VerificationCommandActivityContext {
    fn capture(worktree: &Path, session_id: &str, command_pid: u32) -> Option<Self> {
        let command_started_at = crate::process::host_process_start_time(command_pid)?;
        let worktree = dunce::canonicalize(worktree).ok()?;
        let authority = snapshot_verification_caller_authority(&worktree, session_id).ok()?;
        authority.execution_binding.as_ref()?;
        let binding = authority.session_binding.as_ref()?;
        let session = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
        )
        .ok()?;
        let execution_identity =
            gwt_agent::SessionExecutionIdentity::from_session(&session).ok()??;
        if &execution_identity.execution_binding != binding {
            return None;
        }
        let pane_runtime = crate::scheduler_worker::activity_session_root(&session)?;
        let context = Self {
            worktree,
            authority,
            execution_identity,
            pane_runtime,
            command_pid,
            command_started_at,
        };
        context.is_current().then_some(context)
    }

    fn is_current(&self) -> bool {
        if crate::process::host_process_start_time(self.command_pid)
            != Some(self.command_started_at)
        {
            return false;
        }
        let session_id = &self.execution_identity.session_id;
        let binding = &self.execution_identity.execution_binding;
        let kind = match binding.owner_kind.as_str() {
            "issue" => execution_state::ExecutionOwnerKind::Issue,
            "spec" => execution_state::ExecutionOwnerKind::Spec,
            _ => return false,
        };
        let owner = execution_state::ExecutionOwnerKey {
            kind,
            number: binding.owner_number,
        };
        // Verification can recover a Blocked execution; activity may only
        // refresh its currently Active producing generation.
        if revalidate_verification_caller_authority(&self.worktree, session_id, &self.authority)
            .is_err()
            || !execution_state::current_active_execution_binding_matches(
                &self.worktree,
                owner,
                session_id,
                &binding.identity,
            )
            .unwrap_or(false)
        {
            return false;
        }
        let Ok(session) = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
        ) else {
            return false;
        };
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .ok()
            .flatten();
        identity.as_ref() == Some(&self.execution_identity)
            && crate::scheduler_worker::activity_session_root(&session) == Some(self.pane_runtime)
            && crate::process::host_process_start_time(self.command_pid)
                == Some(self.command_started_at)
    }

    fn sample_payload(&self, stopped: &std::sync::atomic::AtomicBool) -> Option<serde_json::Value> {
        use std::sync::atomic::Ordering;

        if stopped.load(Ordering::Acquire) || !self.is_current() {
            return None;
        }
        // This exact command is still in its canonical wait scope, including
        // silent I/O waits. Stamp the successful observation before readback
        // or IPC can delay it.
        let at = UtcTimestamp::now().to_rfc3339();
        if stopped.load(Ordering::Acquire) || !self.is_current() || stopped.load(Ordering::Acquire)
        {
            return None;
        }
        Some(crate::runtime_daemon_events::scheduler_payload(
            "control",
            serde_json::json!({
                "child_progress": {
                    "session_id": self.execution_identity.session_id,
                    "execution_identity": self.execution_identity,
                    "pane_runtime": self.pane_runtime,
                    "command_pid": self.command_pid,
                    "command_started_at": self.command_started_at,
                    "at": at,
                }
            }),
            std::process::id(),
        ))
    }
}

/// Stop and join with the exact command scope, including cancellation.
struct VerificationCommandActivity {
    stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: std::sync::mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl VerificationCommandActivity {
    fn start(worktree: Option<&Path>, command_pid: u32) -> Option<Self> {
        let worktree = worktree?;
        let session_id = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV).ok()?;
        let context =
            VerificationCommandActivityContext::capture(worktree, &session_id, command_pid)?;
        #[cfg(test)]
        let home = gwt_core::test_support::gwt_home_override();
        Self::spawn(std::time::Duration::from_secs(30), move |stopped| {
            #[cfg(test)]
            let _home = home
                .as_ref()
                .map(gwt_core::test_support::ScopedGwtHome::set);
            let Some(payload) = context.sample_payload(stopped) else {
                return;
            };
            if stopped.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            let project_root = context
                .execution_identity
                .project_state_root
                .as_deref()
                .unwrap_or(&context.worktree);
            if let Err(error) =
                crate::daemon_publisher::publish_scheduler_control(project_root, payload)
            {
                tracing::debug!(%error, "verification command activity publication unconfirmed");
            }
        })
    }

    fn spawn(
        interval: std::time::Duration,
        mut observe: impl FnMut(&std::sync::atomic::AtomicBool) + Send + 'static,
    ) -> Option<Self> {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc,
        };

        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stopped = Arc::clone(&stopped);
        let (stop, receiver) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("verification-command-activity".to_string())
            .spawn(move || {
                if !worker_stopped.load(Ordering::Acquire) {
                    observe(&worker_stopped);
                }
                while matches!(
                    receiver.recv_timeout(interval),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    if worker_stopped.load(Ordering::Acquire) {
                        break;
                    }
                    observe(&worker_stopped);
                }
            })
            .ok()?;
        Some(Self {
            stopped,
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for VerificationCommandActivity {
    fn drop(&mut self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::Release);
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn board_decision_field<'a>(body: &'a str, label: &str) -> Option<&'a str> {
    body.lines().find_map(|line| {
        line.trim()
            .strip_prefix(label)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn validate_board_decision(
    worktree: &Path,
    entry_id: &str,
    record_id: &str,
    command: &str,
) -> io::Result<gwt_core::coordination::BoardEntry> {
    let entry = gwt_core::coordination::load_board_entry(worktree, entry_id)
        .map_err(|err| io::Error::other(err.to_string()))?
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "Board decision entry was not found"))?;
    if entry.kind != gwt_core::coordination::BoardEntryKind::Decision {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Board entry must have kind=decision",
        ));
    }
    if board_decision_field(&entry.body, "Verification record:") != Some(record_id) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Board decision does not name the exact verification record",
        ));
    }
    if board_decision_field(&entry.body, "Failing command:") != Some(command) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Board decision does not name the exact failing command",
        ));
    }
    if board_decision_field(&entry.body, "Reason:").is_none() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Board decision requires a non-empty Reason field",
        ));
    }
    Ok(entry)
}

fn attach_board_decision_for_caller(
    worktree: &Path,
    session_id: &str,
    record_id: &str,
    command: &str,
    board_entry_id: &str,
    authority: &VerificationCallerAuthority,
) -> io::Result<VerificationRunRecord> {
    crate::cli::trusted_store::with_write_lease(worktree, || {
        revalidate_verification_caller_authority(worktree, session_id, authority)?;
        let mut record = load(worktree)?.ok_or_else(|| {
            io::Error::new(ErrorKind::NotFound, "verification record was not found")
        })?;
        if !integrity_ok(&record) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "verification record failed integrity validation",
            ));
        }
        if record.record_id != record_id {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "adjudication targets a stale verification record",
            ));
        }
        if record.session_id != session_id
            || record.owner_number != authority.owner_number
            || record.execution_binding != authority.execution_binding
        {
            return Err(verification_caller_authority_error());
        }
        let matching = record
            .commands
            .iter()
            .filter(|result| result.command == command)
            .collect::<Vec<_>>();
        if matching.len() != 1 || matching[0].exit_code == 0 {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "adjudication must target one exact failing command",
            ));
        }
        validate_board_decision(worktree, board_entry_id, record_id, command)?;
        if record.adjudications.iter().any(|reference| {
            reference.board_entry_id == board_entry_id && reference.command == command
        }) {
            return Ok(record);
        }
        record.adjudications.push(VerificationAdjudicationRef {
            board_entry_id: board_entry_id.to_string(),
            command: command.to_string(),
            attached_at: UtcTimestamp::now(),
        });
        save(worktree, &record)?;
        load(worktree)?.ok_or_else(|| {
            io::Error::new(
                ErrorKind::NotFound,
                "verification record disappeared after adjudication",
            )
        })
    })
}

/// Authenticate the ambient caller against the exact durable Session for the
/// current generation, when this worktree has generation authority.
///
/// Legacy flat ECRs and unmanaged worktrees intentionally remain outside this
/// gate. Diagnostics name only the trusted holder, never caller-supplied
/// Session or binding capabilities.
pub(crate) fn authenticate_current_generation_caller(
    worktree: &Path,
    session_id: Option<&str>,
) -> io::Result<()> {
    snapshot_current_generation_caller_binding(worktree, session_id).map(|_| ())
}

/// Capture the exact durable Session capability epoch authenticated for the
/// current generation. PR mutations keep this snapshot across local payload
/// reads and lease it again immediately around external dispatch.
pub(crate) fn snapshot_current_generation_caller_binding(
    worktree: &Path,
    session_id: Option<&str>,
) -> io::Result<Option<gwt_agent::SessionExecutionBinding>> {
    snapshot_current_generation_caller_binding_with_session_loader(
        worktree,
        session_id,
        load_runtime_stop_requests,
        |id| {
            let session_path = gwt_core::paths::gwt_sessions_dir().join(format!("{id}.toml"));
            gwt_agent::Session::load(&session_path)
        },
    )
}

/// Read-only projection diagnosis uses its already parsed Session snapshot.
/// An absent snapshot remains absent; operation callers retain the disk loader.
pub(crate) fn snapshot_current_generation_caller_binding_for_projection(
    worktree: &Path,
    session_id: Option<&str>,
    session: Option<&gwt_agent::Session>,
) -> io::Result<Option<gwt_agent::SessionExecutionBinding>> {
    snapshot_current_generation_caller_binding_with_session_loader(
        worktree,
        session_id,
        execution_state::projection_runtime_stop_requests,
        |_| {
            session
                .cloned()
                .ok_or_else(verification_caller_authority_error)
        },
    )
}

fn snapshot_current_generation_caller_binding_with_session_loader(
    worktree: &Path,
    session_id: Option<&str>,
    load_stop_requests: RuntimeStopRequestLoader,
    load_session: impl FnOnce(&str) -> io::Result<gwt_agent::Session>,
) -> io::Result<Option<gwt_agent::SessionExecutionBinding>> {
    let (_, current_binding) =
        current_execution_context(worktree).map_err(|_| verification_caller_authority_error())?;
    if current_binding.is_none() {
        return Ok(None);
    }
    let session_id = session_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(verification_caller_authority_error)?;
    let authority = snapshot_verification_caller_authority_with_session_loader(
        worktree,
        session_id,
        load_stop_requests,
        || load_session(session_id),
    )?;
    if authority.execution_binding != current_binding {
        return Err(verification_caller_authority_error());
    }
    Ok(authority.session_binding)
}

/// Resolve the current linked owner and its exact generation identity from
/// the authoritative ECR/ledger pair. A flat legacy ECR intentionally
/// returns an owner with no binding.
fn current_execution_context(
    worktree: &Path,
) -> io::Result<(Option<u64>, Option<ExecutionBindingIdentity>)> {
    let Some(execution) = execution_state::load(worktree)? else {
        return Ok((None, None));
    };
    let owner = execution_state::ExecutionOwnerKey {
        kind: execution.owner_kind,
        number: execution.owner_number,
    };
    let binding = execution_state::current_execution_binding(worktree, owner)?;
    Ok((Some(execution.owner_number), binding))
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
        Err(error) => return evidence_read_error(&error),
    };
    let plan = match load_plan(worktree) {
        Ok(plan) => plan,
        Err(error) => return evidence_read_error(&error),
    };
    evaluate_evidence_snapshot(
        worktree,
        session_id,
        expected_owner_number,
        plan.as_ref(),
        &record,
    )
}

/// What the Session's newest `verify.run` is doing, read from its own attempt.
pub fn session_verification_view(
    worktree: &Path,
    session_id: &str,
) -> Option<crate::protocol::AgentVerificationView> {
    cancellation::session_view(worktree, session_id)
}

/// Evaluate evidence for the exact `pr.ready` handoff. Raw verification
/// remains failing. Fully typed quarantines are accepted without a Board
/// reference (the PR path separately revalidates their exact PR marker);
/// otherwise every failed command requires a readable exact decision entry.
pub(crate) fn evaluate_pr_ready_evidence(
    worktree: &Path,
    session_id: &str,
    expected_owner_number: Option<u64>,
) -> Result<Vec<VerificationAdjudicationRef>, EvidenceStatus> {
    let record = match load(worktree) {
        Ok(Some(record)) => record,
        Ok(None) => return Err(EvidenceStatus::MissingRecord),
        Err(error) => return Err(evidence_read_error(&error)),
    };
    let plan = load_plan(worktree).map_err(|error| evidence_read_error(&error))?;
    let status = evaluate_evidence_snapshot_inner(
        worktree,
        session_id,
        expected_owner_number,
        plan.as_ref(),
        &record,
        true,
        true,
    );
    if !matches!(
        status,
        EvidenceStatus::Fresh | EvidenceStatus::FreshWithQuarantine
    ) {
        return Err(status);
    }
    if record.all_passed || status == EvidenceStatus::FreshWithQuarantine {
        return Ok(Vec::new());
    }

    for reference in &record.adjudications {
        validate_board_decision(
            worktree,
            &reference.board_entry_id,
            &record.record_id,
            &reference.command,
        )
        .map_err(|_| EvidenceStatus::Failing)?;
    }

    let failed_commands = record
        .commands
        .iter()
        .filter(|result| result.exit_code != 0)
        .collect::<Vec<_>>();
    if failed_commands.is_empty() {
        return Err(EvidenceStatus::Failing);
    }
    failed_commands
        .into_iter()
        .map(|result| {
            record
                .adjudications
                .iter()
                .find(|reference| reference.command == result.command)
                .cloned()
                .ok_or(EvidenceStatus::Failing)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// CLI command surface (`verify.run`)
// ---------------------------------------------------------------------------

/// Commands of the `verify.*` JSON operation family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyCommand {
    Cancel {
        attempt_id: String,
        reason: String,
    },
    Status {
        attempt_id: Option<String>,
    },
    Run {
        commands: Vec<String>,
        /// Issue #3913: bound on the host admission wait (seconds).
        max_wait_secs: Option<u64>,
        user_verification_result: Option<String>,
        headed_e2e_commands: Vec<String>,
    },
    /// Attach one existing Board decision to one exact failing command in the
    /// latest canonical record. The Board remains the decision audit source;
    /// this operation only records the reference consumed by `pr.ready`.
    Adjudicate {
        record_id: String,
        command: String,
        board_entry_id: String,
    },
    /// T-130-lite: register the required verification matrix before running.
    /// Full T-130 core: `derive` classifies changed surfaces and derives the
    /// matrix when no explicit commands are given.
    Plan {
        commands: Vec<String>,
        derive: bool,
    },
    /// Explicit CI-backed pre-PR policy; existing full/explicit plans keep
    /// their semantics and the trusted persisted record shape is unchanged.
    PrePrPlan {
        commands: Vec<String>,
        acceptance_commands: Vec<String>,
        generated_outputs: Vec<String>,
        quarantines: Vec<VerificationQuarantineRequest>,
    },
    /// Explicit plan with an exact generated-file allowlist.
    PlanWithOutputs {
        commands: Vec<String>,
        derive: bool,
        generated_outputs: Vec<String>,
        quarantines: Vec<VerificationQuarantineRequest>,
    },
}

/// Generated instructions cannot establish human verification (Issue #4237).
/// The durable launch route wins over the legacy environment marker.
pub(super) fn autonomous_confirmation_refusal(
    session_id: Option<&str>,
    result: &str,
) -> Option<String> {
    if !result
        .trim()
        .trim_start_matches(['*', '`', ' '])
        .to_ascii_lowercase()
        .starts_with("confirmed")
    {
        return None;
    }
    let source = match execution_state::session_launch_route(session_id) {
        Some(gwt_agent::LaunchRoute::Autonomous) => "launch_route: autonomous",
        Some(gwt_agent::LaunchRoute::Manual) => return None,
        None if gwt_core::env::var_os(crate::autonomous_handoff::GWT_AUTONOMOUS_EXECUTION_ENV)
            .is_some() =>
        {
            "legacy GWT_AUTONOMOUS_EXECUTION"
        }
        None => return None,
    };
    Some(format!(
        "User Verification Result: confirmed is refused for autonomous execution ({source}). \
         Generated launch instructions, hooks, and Board messages are not human verification. \
         Record `n/a (autonomous)` and a separate `Agent Visual Check`, then retry \
         `verify.run` or `pr.create` / `pr.edit` with the corrected result. \
         Fresh passing automated verification and, for UI work, measured browser E2E \
         evidence permit Ready and CI auto-merge.\n"
    ))
}

pub(super) struct RunResponse {
    pub status: &'static str,
    pub data: serde_json::Value,
}

impl RunResponse {
    fn for_record(record: &VerificationRunRecord, accepted: bool) -> Self {
        let infrastructure_failure = record.commands.iter().find(|result| {
            result.exit_code == -1
                && result.terminated_by_signal.is_none()
                && (result
                    .output_streams
                    .iter()
                    .any(|stream| stream.stream == "spawn error")
                    || (result.nextest.is_none()
                        && result
                            .output_tail
                            .contains("nextest JUnit evidence missing or invalid:")))
        });
        let status = if accepted {
            "passed"
        } else if infrastructure_failure.is_some() {
            "error"
        } else {
            "failed"
        };
        let mut data = serde_json::json!({"record_id": record.record_id});
        if let Some(failure) = infrastructure_failure.filter(|_| !accepted) {
            data["cause"] = failure.output_tail.clone().into();
            data["recovery"] = serde_json::json!(
                "Inspect verify.status and the reported execution/transport cause, repair it, then retry the identical full verify.run matrix."
            );
        }
        Self { status, data }
    }
}

pub(super) fn run<E: CliEnv>(
    env: &mut E,
    command: VerifyCommand,
    out: &mut String,
) -> Result<i32, SpecOpsError> {
    run_with_response(env, command, out, &mut None)
}

pub(super) fn run_with_response<E: CliEnv>(
    env: &mut E,
    command: VerifyCommand,
    out: &mut String,
    response: &mut Option<RunResponse>,
) -> Result<i32, SpecOpsError> {
    let session_id = gwt_core::env::var(gwt_agent::GWT_SESSION_ID_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            SpecOpsError::from(ApiError::Unexpected(
                crate::cli::error_mapping::missing_session(
                    "verify.*",
                    gwt_agent::GWT_SESSION_ID_ENV,
                ),
            ))
        })?;
    let worktree = gwt_core::paths::resolve_current_worktree_root(env.repo_path());
    if let VerifyCommand::Status { attempt_id } = &command {
        let coordinator = crate::cli::verification_lease::open_coordinator()?;
        let value =
            cancellation::status(&worktree, &session_id, attempt_id.as_deref(), &coordinator)
                .map_err(|error| SpecOpsError::from(ApiError::Unexpected(error.to_string())))?;
        out.push_str(&format!("{value}\n"));
        return Ok(0);
    }
    let authority =
        snapshot_verification_caller_authority(&worktree, &session_id).map_err(|err| {
            SpecOpsError::from(ApiError::Unexpected(
                if matches!(&command, VerifyCommand::Cancel { .. }) {
                    format!("not your verification attempt: {err}")
                } else {
                    verification_entry_refusal(&err)
                },
            ))
        })?;
    let command = match command {
        VerifyCommand::Plan { commands, derive } => VerifyCommand::PlanWithOutputs {
            commands,
            derive,
            generated_outputs: Vec::new(),
            quarantines: Vec::new(),
        },
        other => other,
    };
    match command {
        VerifyCommand::Status { .. } => unreachable!("read-only status handled above"),
        VerifyCommand::Cancel { attempt_id, reason } => {
            let coordinator = crate::cli::verification_lease::open_coordinator()?;
            let key = crate::cli::verification_lease::verification_key(env)?;
            cancellation::cancel_for_caller(
                &worktree,
                &session_id,
                &attempt_id,
                &reason,
                &authority,
                &coordinator,
                &key,
            )
            .map_err(|error| SpecOpsError::from(ApiError::Unexpected(error.to_string())))?;
            let value =
                cancellation::status(&worktree, &session_id, Some(&attempt_id), &coordinator)
                    .map_err(|error| SpecOpsError::from(ApiError::Unexpected(error.to_string())))?;
            out.push_str(&format!("{value}\n"));
            Ok(0)
        }
        VerifyCommand::PrePrPlan {
            commands,
            acceptance_commands,
            generated_outputs,
            quarantines,
        } => {
            let (derived, plan) = derive_and_register_plan_for_caller(
                &worktree,
                &session_id,
                generated_outputs,
                quarantines,
                &authority,
                Some((&acceptance_commands, &commands)),
            )
            .map_err(|err| SpecOpsError::from(ApiError::Unexpected(err)))?;
            out.push_str(&format!(
                "verify: pre-pr derived matrix [{}]\n",
                derived.surfaces.join(", ")
            ));
            for command in &derived.commands {
                out.push_str(&format!("  - {command}\n"));
            }
            out.push_str(&format!(
                "verify: plan registered — {} command(s) for session {} (owner {:?}, derived)\n",
                plan.commands.len(),
                session_id,
                plan.owner_number
            ));
            Ok(0)
        }
        VerifyCommand::PlanWithOutputs {
            commands,
            derive,
            generated_outputs,
            quarantines,
        } => {
            let (commands, plan) = if derive {
                if !commands.is_empty() {
                    return Err(SpecOpsError::from(ApiError::Unexpected(
                        "verify.plan takes either params.derive:true or explicit params.commands, not both"
                            .to_string(),
                    )));
                }
                let (derived_plan, plan) = derive_and_register_plan_for_caller(
                    &worktree,
                    &session_id,
                    generated_outputs,
                    quarantines,
                    &authority,
                    None,
                )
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
                let plan = register_plan_for_caller(
                    &worktree,
                    &session_id,
                    commands.clone(),
                    generated_outputs,
                    quarantines,
                    false,
                    &authority,
                )
                .map_err(|err| {
                    SpecOpsError::from(if err.kind() == ErrorKind::PermissionDenied {
                        ApiError::Unexpected(err.to_string())
                    } else {
                        ApiError::Unexpected(crate::cli::trusted_store::store_health_error(
                            "updating verification state",
                            &err,
                        ))
                    })
                })?;
                // Issue #4349 AC-3: report the derived commands this explicit
                // plan leaves uncovered now, not after a heavy run. Derivation
                // is best-effort here — an underivable change set is not a
                // registration failure.
                if let Ok(derived) = crate::cli::verify_derivation::derive_excluding(
                    &worktree,
                    &plan.generated_outputs,
                ) {
                    if let Some(note) = derived_coverage_note(&commands, &derived) {
                        out.push_str(&note);
                    }
                }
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
        VerifyCommand::Plan { .. } => unreachable!("normalized above"),
        VerifyCommand::Adjudicate {
            record_id,
            command,
            board_entry_id,
        } => {
            let record = attach_board_decision_for_caller(
                &worktree,
                &session_id,
                &record_id,
                &command,
                &board_entry_id,
                &authority,
            )
            .map_err(|err| SpecOpsError::from(ApiError::Unexpected(err.to_string())))?;
            out.push_str(&format!(
                "verify: adjudication attached — record {} command {:?} Board decision {}\n",
                record.record_id, command, board_entry_id
            ));
            Ok(0)
        }
        VerifyCommand::Run {
            commands,
            max_wait_secs,
            user_verification_result,
            headed_e2e_commands,
        } => {
            // Refuse exhausted retries before taking a host lease or starting
            // a watchdog. The runner checks again under its write lease.
            crate::cli::trusted_store::with_write_lease(&worktree, || {
                revalidate_verification_caller_authority(&worktree, &session_id, &authority)?;
                // #4953: invalid plans must not spend a host admission turn.
                // The runner repeats this under its snapshot lease because
                // admission may wait while the plan or source changes.
                let plan = load_plan(&worktree)?;
                if let Some(plan) = plan.as_ref() {
                    let outputs = validate_generated_outputs(&worktree, &plan.generated_outputs)?;
                    let fingerprint = worktree_fingerprint_excluding(&worktree, &outputs)?;
                    validate_plan_run_context(
                        Some(plan),
                        &session_id,
                        authority.owner_number,
                        authority.execution_binding.as_ref(),
                        &fingerprint,
                    )?;
                }
                match interruption::previous_external_terminations(
                    &worktree,
                    current_head_sha(&worktree).ok().as_deref(),
                ) {
                    // A live predecessor must reach normal admission so heavy
                    // runs retain their deferred/wait semantics. The runner
                    // still refuses to overwrite it under the write lease.
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
                    result => result,
                }
            })
            .map_err(|error| SpecOpsError::from(ApiError::Unexpected(error.to_string())))?;
            if let Some(refusal) = user_verification_result
                .as_deref()
                .and_then(|result| autonomous_confirmation_refusal(Some(&session_id), result))
            {
                out.push_str(&refusal);
                return Ok(2);
            }
            // Issue #4409: decided before admission so a run that cannot be
            // given baseline priority is refused without first taking the
            // host-wide lease away from a claimant that could have used it.
            let (host, host_note) = crate::cli::daemon::verification_host::resolve(&worktree)
                .map_err(|error| SpecOpsError::from(ApiError::Unexpected(error)))?;
            // Issue #4823: classify each command and hold admission only for
            // its execution. The first-command timeout still writes no record;
            // subsequent timeouts preserve the preceding command evidence.
            let max_wait =
                crate::cli::verification_lease::admission::resolve_max_wait(max_wait_secs)?;
            let driver = driver::prepare(&worktree, &commands).map_err(|error| {
                SpecOpsError::from(ApiError::Unexpected(format!(
                    "failed to fix verification driver: {error}"
                )))
            })?;
            if let Some(driver) = &driver {
                out.push_str(&format!(
                    "verify: driver — {}; SHA256 {}; source HEAD {}\n",
                    driver.fixed_path.display(),
                    driver.sha256,
                    driver.source_head
                ));
            }
            match crate::cli::verification_lease::first_heavy_command(&commands) {
                Some(heavy) => {
                    out.push_str(&format!(
                        "verify: scope — heavy; admission is per command (first Heavy: `{heavy}`)\n"
                    ));
                }
                None => {
                    out.push_str(&format!(
                        "verify: scope — light; {count} command(s) narrowly scoped, so this run \
                         shares the host instead of claiming the lease\n",
                        count = commands.len()
                    ));
                }
            }
            let plan_for_quarantine = load_plan(&worktree).map_err(|error| {
                SpecOpsError::from(ApiError::Unexpected(format!(
                    "failed to load verification plan for quarantine preparation: {error}"
                )))
            })?;
            let (prepared_quarantines, quarantine_diagnostics) =
                prepare_quarantine_requests(env, plan_for_quarantine.as_ref());
            let key = crate::cli::verification_lease::verification_key(env)?;
            let coordinator = crate::cli::verification_lease::open_coordinator()?;
            let token = uuid::Uuid::new_v4().simple().to_string();
            let attempt = cancellation::begin_for_caller(
                &worktree,
                &session_id,
                &authority,
                &key,
                &commands,
                &token,
            )
            .map_err(|error| SpecOpsError::from(ApiError::Unexpected(error.to_string())))?;
            let mut attempt_watchdog = if cfg!(test) {
                None
            } else {
                let executable = driver
                    .as_ref()
                    .map(|driver| Ok(driver.fixed_path.clone()))
                    .unwrap_or_else(std::env::current_exe)
                    .map_err(|error| SpecOpsError::from(ApiError::Unexpected(error.to_string())))?;
                Some(
                    interruption::Watchdog::start(&worktree, attempt.id(), &token, &executable)
                        .map_err(|error| {
                            SpecOpsError::from(ApiError::Unexpected(error.to_string()))
                        })?,
                )
            };
            out.push_str(&format!(
                "verify: attempt — {} (inspect with verify.status; cancel with verify.cancel)\n",
                attempt.id()
            ));
            let check_cancelled = || attempt.cancelled().map_err(Into::into);
            let heavy_attempt = gwt_core::index_coordinator::HeavyAttempt {
                id: attempt.id(),
                check_cancelled: &check_cancelled,
            };
            out.push_str(&host_note);
            let publish_root = env.repo_path().to_path_buf();
            let mut admit_command = |command: &str, host: &VerificationHost| {
                if crate::cli::verification_lease::classify_command(command)
                    == crate::cli::verification_lease::CommandWeight::Light
                {
                    Ok(None)
                } else {
                    attempt
                        .set_admission_waiting(Some(command), Some(max_wait))
                        .map_err(|error| error.to_string())?;
                    // The page is told when a wait shows and when it ends, not
                    // while it goes on.
                    let shown = std::cell::Cell::new(false);
                    let on_wait = |reason| match attempt.set_wait_reason(reason) {
                        Ok(()) => {
                            shown.set(true);
                            crate::cli::workspace::publish_workspace_change(&publish_root);
                        }
                        Err(error) => {
                            tracing::warn!(%error, "verify.run wait reason not published");
                        }
                    };
                    let admission = crate::cli::verification_lease::admission::admit_for_attempt(
                        env,
                        &worktree,
                        Some(command),
                        max_wait,
                        |artifacts| {
                            if let Err(error) = attempt.mark_deferral_cleanup() {
                                tracing::warn!(%error, "verify.run deferral cleanup status not published");
                            }
                            let check = || attempt.cancelled().map_err(|error| error.to_string());
                            restore_gwtd_after_deferral_cancellable(
                                &worktree,
                                command,
                                host,
                                artifacts,
                                Some(&check),
                            )
                        },
                        &heavy_attempt,
                        &on_wait,
                    )?;
                    attempt
                        .set_admission_waiting(None, None)
                        .map_err(|error| error.to_string())?;
                    if shown.get() {
                        crate::cli::workspace::publish_workspace_change(&publish_root);
                    }
                    if !cfg!(test) && admission.waited() >= std::time::Duration::from_secs(5) {
                        if let Some(watchdog) = attempt_watchdog.as_mut() {
                            if let Err(error) = watchdog.resume_when_idle() {
                                tracing::warn!(%error, "verification admission resume notification failed");
                            }
                        }
                    }
                    Ok(Some(admission))
                }
            };
            let run = run_verification_for_caller(
                &worktree,
                &session_id,
                &commands,
                &authority,
                &prepared_quarantines,
                RunOptions {
                    attempt: Some(&attempt),
                    driver,
                    // Unit CLI fixtures are in-process, not a gwtd executable.
                    // Real runner death is covered by verification_admission_cli_test.
                    watch_runner: false,
                    user_verification_result: if crate::cli::execution_state::session_launch_route(
                        Some(&session_id),
                    ) == Some(gwt_agent::LaunchRoute::Autonomous)
                    {
                        Some("n/a (autonomous)")
                    } else {
                        user_verification_result.as_deref()
                    },
                    headed_e2e_commands: &headed_e2e_commands,
                    host,
                    admit_command: Some(&mut admit_command),
                    ..RunOptions::default()
                },
            );
            let run_error = run.as_ref().err().map(ToString::to_string);
            attempt
                .returned(run_error.as_deref(), &coordinator)
                .map_err(|error| SpecOpsError::from(ApiError::Unexpected(error.to_string())))?;
            let (record, transcript) = match run {
                Ok(result) => result,
                Err(VerificationError::Deferred(mut deferral)) => {
                    attempt.ensure_active().map_err(|error| {
                        SpecOpsError::from(ApiError::Unexpected(error.to_string()))
                    })?;
                    if let Some(watchdog) = attempt_watchdog.as_mut() {
                        match watchdog.resume_after_deferral() {
                            Ok(()) => deferral.resume_notification = Some("watchdog armed: capacity + own idle pane; one self-notification".to_string()),
                            Err(error) => deferral.resume_notification = Some(format!("not armed: {error}; retry or declare issue.monitor.wait explicitly")),
                        }
                    }
                    out.push_str(&format!("{deferral}\n"));
                    *response = Some(RunResponse {
                        status: "deferred",
                        data: serde_json::to_value(deferral).expect("deferral must serialize"),
                    });
                    return Ok(0);
                }
                Err(VerificationError::Failed(error)) => {
                    return Err(SpecOpsError::from(ApiError::Unexpected(error)));
                }
            };
            // T-131 core: surface the coverage map of the plan this run
            // covered, so the rationale travels with the evidence output.
            if record.plan_covered {
                if let Ok(Some(plan)) = load_plan(&worktree) {
                    if !plan.surfaces.is_empty() {
                        out.push_str(&format!(
                            "verify: coverage map [{}]\n",
                            plan.surfaces.join(", ")
                        ));
                    }
                }
            }
            let evidence = evaluate_evidence(&worktree, &session_id, record.owner_number);
            if evidence.is_delivery_acceptable() {
                // P11: only an all-passing run that covers the registered
                // plan settles implementation/verification obligations — a
                // plan-less trivial run must not (vacuous-settlement fix).
                crate::cli::action_obligation::settle_kinds_best_effort(
                    &worktree,
                    &session_id,
                    &[
                        crate::cli::action_obligation::ObligationKind::Verification,
                        crate::cli::action_obligation::ObligationKind::Implementation,
                    ],
                    &format!("verify.run {}", record.record_id),
                );
            }
            out.push_str(&quarantine_diagnostics);
            out.push_str(&transcript);
            if let Some(result) = &record.user_verification_result {
                out.push_str(&format!("User Verification Result: {result}\n"));
            }
            let registered_plan_uncovered =
                record.verification_plan_snapshot.is_some() && !record.plan_covered;
            let command_outcome_accepted = (record.all_passed && !registered_plan_uncovered)
                || evidence == EvidenceStatus::FreshWithQuarantine;
            *response = Some(RunResponse::for_record(&record, command_outcome_accepted));
            out.push_str(&RunOutcomeCounts::of(&record.commands).summary());
            if registered_plan_uncovered {
                for command in &record.planned_missing {
                    out.push_str(&format!("verify: planned command missing: {command}\n"));
                }
            }
            out.push_str(&format!(
                "verify: {status} — record {id} ({count} command(s), owner {owner})\n",
                status = run_status_label(
                    record.all_passed,
                    registered_plan_uncovered,
                    evidence == EvidenceStatus::FreshWithQuarantine,
                    &record.commands,
                ),
                id = record.record_id,
                count = record.commands.len(),
                owner = record
                    .owner_number
                    .map(|n| format!("#{n}"))
                    .unwrap_or_else(|| "none".to_string()),
            ));
            Ok(if command_outcome_accepted { 0 } else { 1 })
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gwt_core::test_support::{ScopedEnvOverride, ScopedEnvVar, ScopedGwtHome};

    #[test]
    fn verify_transport_failure_returns_cause_and_recovery() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().unwrap();
        let endpoint = gwt_core::daemon::DaemonEndpoint::new(
            gwt_core::daemon::RuntimeScope::from_project_root(
                worktree.path(),
                gwt_core::daemon::RuntimeTarget::Host,
            )
            .unwrap(),
            std::process::id(),
            if cfg!(windows) {
                format!(r"\\.\pipe\gwt-5085-missing-{}", uuid::Uuid::new_v4())
            } else {
                worktree
                    .path()
                    .join("missing.sock")
                    .to_string_lossy()
                    .into_owned()
            },
            "fixture-token".into(),
            "fixture".into(),
        );
        let (record, _) = run_verification_inner(
            worktree.path(),
            "session-5085-transport",
            &["git --version".into()],
            None,
            &[],
            RunOptions {
                host: VerificationHost::Daemon(Box::new(endpoint)),
                ..RunOptions::default()
            },
            || {},
        )
        .unwrap();
        assert_eq!(record.commands[0].exit_code, -1);
        let response = RunResponse::for_record(&record, false);
        assert_eq!(response.status, "error");
        assert!(response.data["cause"]
            .as_str()
            .unwrap()
            .contains("failed to spawn"));
        assert!(response.data["recovery"]
            .as_str()
            .unwrap()
            .contains("verify.run"));
        assert!(!response
            .data
            .to_string()
            .contains("unexpected server response"));
    }

    #[test]
    fn nextest_evidence_collection_failure_is_an_execution_error() {
        let directory = tempfile::tempdir().unwrap();
        let (mut record, _) = run_verification(
            directory.path(),
            "session-5085-nextest",
            &["git --version".into()],
        )
        .unwrap();
        let diagnostic = "nextest JUnit evidence missing or invalid: report is absent";
        record.commands[0].command = "cargo nextest run --profile gwt-verify".into();
        record.commands[0].output_tail = diagnostic.into();
        record.all_passed = false;
        // Evidence collection replaces a successful exit with -1; it must
        // not reclassify a raw nextest test failure that also lacks a report.
        for (exit_code, expected_status) in [(-1, "error"), (100, "failed")] {
            record.commands[0].exit_code = exit_code;
            let response = RunResponse::for_record(&record, false);
            assert_eq!(response.status, expected_status);
            if expected_status == "error" {
                assert_eq!(response.data["cause"], diagnostic);
                assert!(response.data["recovery"]
                    .as_str()
                    .unwrap()
                    .contains("verify.run"));
            }
        }
    }

    // A deadlock must fail this regression rather than hang the test runner.
    // The deadline is only a watchdog; admission below uses Duration::ZERO.
    fn bounded_artifact_lock_test(name: &str, exercise: impl FnOnce()) {
        if std::env::var("GWT_ARTIFACT_LOCK_CHILD").as_deref() == Ok(name) {
            exercise();
            return;
        }
        let mut child = gwt_core::process::hidden_command(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env("GWT_ARTIFACT_LOCK_CHILD", name)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // test-hygiene: allow-wall-clock-deadline A deadlocked child emits no completion event; the bound kills it so it cannot outlive this test.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let timed_out = loop {
            if child.try_wait().unwrap().is_some() {
                break false;
            }
            // test-hygiene: allow-wall-clock-deadline The watchdog comparison that turns a deadlock into a failure with the child's output.
            if std::time::Instant::now() >= deadline {
                child.kill().unwrap();
                break true;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        let output = child.wait_with_output().unwrap();
        assert!(
            !timed_out && output.status.success(),
            "artifact lock regression: timed_out={timed_out}; {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn timeout_recovery_keeps_real_artifact_guard() {
        bounded_artifact_lock_test(
            "cli::verification_record::tests::timeout_recovery_keeps_real_artifact_guard",
            || {
                use crate::cli::verification_lease as lease;
                use gwt_core::index_coordinator::{JobAdmission, JobPriority, TargetKey};
                use std::time::Duration;

                let _env_lock = crate::env_test_lock()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let home = tempfile::tempdir().unwrap();
                let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
                let original_home = dirs::home_dir().unwrap();
                let _cargo_home = ScopedEnvOverride::set(
                    "CARGO_HOME",
                    std::env::var_os("CARGO_HOME")
                        .unwrap_or_else(|| original_home.join(".cargo").into_os_string()),
                );
                let _rustup_home = ScopedEnvOverride::set(
                    "RUSTUP_HOME",
                    std::env::var_os("RUSTUP_HOME")
                        .unwrap_or_else(|| original_home.join(".rustup").into_os_string()),
                );
                let _home_env = ScopedEnvOverride::set("HOME", home.path());
                fs::create_dir_all(home.path().join(".gwt")).unwrap();
                fs::write(
                    gwt_config::Settings::global_config_path_for_home(home.path()),
                    "[verification]\nslots=1\ndisk_budget_bytes=0\n[build_artifact_gc]\nbelow_bytes=0\nbelow_percent=0\n",
                )
                .unwrap();
                let worktree = tempfile::tempdir().unwrap();
                let package = worktree.path().join("crates/gwt");
                fs::create_dir_all(package.join("src/bin")).unwrap();
                fs::write(
                    worktree.path().join("Cargo.toml"),
                    "[workspace]\nmembers=['crates/gwt']\nresolver='2'\n",
                )
                .unwrap();
                fs::write(
                    package.join("Cargo.toml"),
                    "[package]\nname='gwt'\nversion='0.0.0'\nedition='2021'\n[features]\ntest-gh-guard=[]\n[[bin]]\nname='gwtd'\npath='src/bin/gwtd.rs'\n",
                )
                .unwrap();
                fs::write(package.join("src/bin/gwtd.rs"), "fn main() {}\n").unwrap();
                let coordinator = lease::open_coordinator().unwrap();
                let JobAdmission::Owner(holder) = coordinator
                    .request_job(
                        &TargetKey::verification("other", "holder"),
                        JobPriority::ManualRebuild,
                        Duration::ZERO,
                    )
                    .unwrap()
                else {
                    panic!("private holder must be admitted");
                };
                let _heavy = holder
                    .acquire_exclusive_heavy_with_disk_budget(
                        Duration::ZERO,
                        Duration::from_secs(60),
                        &[],
                    )
                    .unwrap();
                let target = worktree.path().join("isolated target");
                let _target = ScopedEnvOverride::set("CARGO_TARGET_DIR", &target);
                let independent = worktree.path().join("independent-target");
                let mut env = crate::cli::TestEnv::new(worktree.path().to_path_buf());
                let recovery = |artifacts: Option<&lease::BuildArtifactGuard>| {
                    assert!(lease::try_lock_build_artifacts(&target).unwrap().is_none());
                    // Probe a fresh FD directly, so process-local bookkeeping
                    // alone cannot satisfy the target/GC exclusion assertions.
                    let lock_path = fs::read_dir(coordinator.root().join("build-artifacts"))
                        .unwrap()
                        .next()
                        .unwrap()
                        .unwrap()
                        .path();
                    let assert_kernel_held = || {
                        let probe = fs::OpenOptions::new()
                            .read(true)
                            .write(true)
                            .open(&lock_path)
                            .unwrap();
                        let error = fs2::FileExt::try_lock_exclusive(&probe).unwrap_err();
                        assert_eq!(
                            error.raw_os_error(),
                            fs2::lock_contended_error().raw_os_error()
                        );
                    };
                    assert_kernel_held();
                    let other = lease::lock_build_artifacts(&independent).unwrap();
                    let restored = restore_gwtd_after_deferral(
                        worktree.path(),
                        "cargo test --workspace",
                        &VerificationHost::Inherit,
                        artifacts,
                    );
                    assert!(restored.contains("restoration: restored"), "{restored}");
                    assert!(lease::try_lock_build_artifacts(&target).unwrap().is_none());
                    assert_kernel_held();
                    drop(other);
                    restored
                };
                let error = lease::admission::admit(
                    &mut env,
                    worktree.path(),
                    Some("cargo test --workspace"),
                    Duration::ZERO,
                    recovery,
                )
                .unwrap_err();
                assert!(error.to_string().contains("deferred"), "{error}");
                assert!(target.join("debug/gwtd").is_file());
                assert!(!worktree.path().join("target").exists());
                assert!(lease::try_lock_build_artifacts(&target).unwrap().is_some());
            },
        );
    }

    #[test]
    fn duplicate_artifact_lock_reports_holder_instead_of_hanging() {
        bounded_artifact_lock_test(
            "cli::verification_record::tests::duplicate_artifact_lock_reports_holder_instead_of_hanging",
            || {
                use crate::cli::verification_lease as lease;
                let home = tempfile::tempdir().unwrap();
                let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
                let target = home.path().join("target");
                let held = lease::lock_build_artifacts(&target).unwrap();
                let error = lease::lock_build_artifacts(&target).unwrap_err().to_string();
                for expected in ["already", "verification_record.rs", "build-artifacts", "pid"] {
                    assert!(error.contains(expected), "{error}");
                }
                #[cfg(unix)]
                assert!(error.contains("fd"), "{error}");
                #[cfg(windows)]
                assert!(error.contains("handle"), "{error}");
                drop(held);
                assert!(lease::lock_build_artifacts(&target).is_ok());
            },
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
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: session.to_string(),
                owner_number,
                execution_binding: None,
                commands: commands.to_vec(),
                derived: false,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        run_verification(worktree, session, commands).unwrap()
    }

    pub(super) fn passing_record(session: &str, fingerprint: &str) -> VerificationRunRecord {
        VerificationRunRecord::from(VerificationRunData {
            format_version: None,
            continuation: None,
            lifecycle: None,
            record_id: "vr-test".to_string(),
            user_verification_result: None,
            session_id: session.to_string(),
            owner_number: Some(3248),
            execution_binding: None,
            lease_id: None,
            worktree_fingerprint: fingerprint.to_string(),
            verified_head: None,
            driver: None,
            commands: vec![VerificationCommandResult {
                admission: None,
                measurement: None,
                headed_e2e: None,
                nextest: None,
                terminated_by_signal: None,
                command: "git --version".to_string(),
                exit_code: 0,
                output_tail: String::new(),
                output_streams: Vec::new(),
            }],
            all_passed: true,
            quarantined_failures: Vec::new(),
            adjudications: Vec::new(),
            started_at: Some(UtcTimestamp::now()),
            created_at: UtcTimestamp::now(),
            plan_covered: true,
            planned_missing: Vec::new(),
            skipped_after_failure: Vec::new(),
            verification_plan_hash: String::new(),
            verification_plan_snapshot: None,
            plan_derived: false,
            content_hash: String::new(),
        })
    }

    /// An authority refusal must explain how ordinary development can proceed
    /// without reserving a detached holder that has no canonical work to run.
    #[test]
    fn verification_entry_refusal_points_at_direct_development_checks() {
        let refused = verification_entry_refusal(&verification_caller_authority_error());
        assert!(
            refused.contains("verification authority"),
            "the refusal must keep naming its cause: {refused}"
        );
        assert!(
            !refused.contains("verify.lease.acquire")
                && refused.contains("verify.lease.status")
                && refused.contains("directly"),
            "the refusal must allow development checks without reserving an idle lease: {refused}"
        );

        let other = verification_entry_refusal(&io::Error::other("disk on fire"));
        assert!(
            other.contains("failed to resolve verification authority")
                && other.contains("disk on fire"),
            "a non-permission failure keeps its own diagnosis: {other}"
        );
        assert!(
            !other.contains("verify.lease.acquire"),
            "queue guidance belongs to the authority refusal only: {other}"
        );
    }

    // T-131 core: the Coverage Map (derived surface classification) is
    // persisted on the plan record, roundtrips, and is integrity-hash
    // covered — editing it after registration is tamper-evident.
    #[test]
    fn plan_surfaces_roundtrip_and_are_hash_covered() {
        let dir = tempfile::tempdir().unwrap();
        save_plan(
            dir.path(),
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-cov".to_string(),
                owner_number: Some(3248),
                execution_binding: None,
                commands: vec!["cargo test -p gwt --lib".to_string()],
                derived: true,
                surfaces: vec!["rust(gwt)".to_string(), "docs(1)".to_string()],
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                worktree_fingerprint: String::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let loaded = load_plan(dir.path()).unwrap().unwrap();
        assert_eq!(
            loaded.surfaces,
            vec!["rust(gwt)".to_string(), "docs(1)".to_string()]
        );
        assert!(plan_integrity_ok(&loaded));

        let mut tampered = loaded.clone();
        tampered.surfaces = vec!["docs(1)".to_string()];
        assert!(
            !plan_integrity_ok(&tampered),
            "coverage map edits must break the integrity hash"
        );
    }

    #[test]
    fn typed_quarantine_request_roundtrips_in_verification_plan() {
        let mut value = serde_json::to_value(VerificationPlanRecord::from(VerificationPlanData {
            format_version: Some(1),
            session_id: "sess-plan-quarantine".to_string(),
            owner_number: Some(3841),
            execution_binding: None,
            commands: vec!["cargo test -p gwt --all-features --lib".to_string()],
            derived: true,
            surfaces: vec!["rust(gwt)".to_string()],
            generated_outputs: Vec::new(),
            quarantines: Vec::new(),
            worktree_fingerprint: "fingerprint".to_string(),
            created_at: UtcTimestamp::now(),
            content_hash: String::new(),
        }))
        .unwrap();
        value["quarantines"] = serde_json::json!([{
            "failed_command": "cargo test -p gwt --all-features --lib",
            "test_identity": "app_runtime::tests::bounded_sync",
            "baseline_command": "cargo test -p gwt --all-features --lib app_runtime::tests::bounded_sync -- --exact",
            "owner_issue": 3755,
            "pr_number": 3854
        }]);

        let plan: VerificationPlanRecord = serde_json::from_value(value).unwrap();
        let roundtrip = serde_json::to_value(plan).unwrap();
        assert_eq!(
            roundtrip["quarantines"][0]["test_identity"],
            serde_json::json!("app_runtime::tests::bounded_sync"),
            "typed quarantine request was discarded from the plan"
        );
    }

    // T-131 core: verify.plan derive:true persists the surface
    // classification it derived from the change set.
    #[test]
    fn derived_registration_records_coverage_map() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_cargo_repo_with_origin(dir.path());
        let git = |args: &[&str]| {
            let status = gwt_core::process::hidden_command("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["update-ref", "refs/remotes/origin/develop", "HEAD"]);
        git(&["checkout", "-q", "-b", "work/coverage"]);
        let src = dir.path().join("crates/gwt-core/src/lib.rs");
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::write(&src, "pub fn x() {}").unwrap();
        let report = dir.path().join("artifacts/report.json");
        fs::create_dir_all(report.parent().unwrap()).unwrap();
        fs::write(&report, "{}").unwrap();

        let authority = snapshot_verification_caller_authority(dir.path(), "sess-cov").unwrap();
        let (derived, plan) = derive_and_register_plan_for_caller(
            dir.path(),
            "sess-cov",
            vec!["artifacts/report.json".to_string()],
            Vec::new(),
            &authority,
            None,
        )
        .unwrap();
        assert!(!derived.surfaces.is_empty());
        assert_eq!(plan.surfaces, derived.surfaces);
        assert_eq!(
            plan.generated_outputs,
            vec!["artifacts/report.json".to_string()]
        );
        assert!(plan.derived);
        let loaded = load_plan(dir.path()).unwrap().unwrap();
        assert_eq!(loaded.surfaces, derived.surfaces);
        assert!(plan_integrity_ok(&loaded));

        // #5197: unknown sources register a conservative fallback; generated
        // outputs remain excluded. Both reported extensions are in the change.
        let unknown_paths = [
            "scripts/pull-render-baseline.json",
            "scripts/verify-fallback.spec.cjs",
            "scripts/no-tests.mjs",
        ];
        for path in unknown_paths {
            let source = dir.path().join(path);
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            fs::write(&source, "").unwrap();
        }
        let (derived, fallback) = derive_and_register_plan_for_caller(
            dir.path(),
            "sess-cov",
            vec!["artifacts/report.json".to_string()],
            Vec::new(),
            &authority,
            None,
        )
        .expect("unknown source must register a workspace fallback");
        for path in unknown_paths {
            assert!(derived
                .surfaces
                .contains(&format!("fallback(workspace:{path})")));
        }
        assert!(!derived
            .surfaces
            .iter()
            .any(|s| s.contains("artifacts/report.json")));
        assert!(fallback.commands.iter().any(|c| c.contains("--workspace")));
        assert!(plan_integrity_ok(&fallback));
        assert_eq!(load_plan(dir.path()).unwrap().unwrap(), fallback);

        let commands = vec!["git --version".to_string()];
        register_plan_for_caller(
            dir.path(),
            "sess-cov",
            commands.clone(),
            Vec::new(),
            Vec::new(),
            false,
            &authority,
        )
        .unwrap();
        let (record, _) = run_verification(dir.path(), "sess-cov", &commands).unwrap();
        assert!(record.all_passed && record.plan_covered);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-cov", None),
            EvidenceStatus::Fresh
        );
    }

    #[test]
    fn pre_pr_context_read_allows_a_concurrent_trusted_writer() {
        crate::cli::test_support::with_fake_gh("pre-pr-writer-probe", |worktree| {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            crate::cli::trusted_store::init_cargo_repo_with_origin(worktree);
            assert!(gwt_core::process::hidden_command("git")
                .current_dir(worktree)
                .args(["update-ref", "refs/remotes/origin/develop", "HEAD"])
                .status()
                .unwrap()
                .success());
            assert!(gwt_core::process::hidden_command("git")
                .current_dir(worktree)
                .args(["checkout", "-q", "-b", "work/pre-pr-writer"])
                .status()
                .unwrap()
                .success());
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            for path in [
                "crates/gwt/Cargo.toml",
                ".github/workflows/test.yml",
                ".github/workflows/lint.yml",
                ".github/workflows/coverage.yml",
                ".github/workflows/coverage-ci.yml",
            ] {
                let destination = worktree.join(path);
                fs::create_dir_all(destination.parent().unwrap()).unwrap();
                fs::copy(root.join(path), destination).unwrap();
            }
            for args in [
                vec!["add", "."],
                vec!["commit", "-qm", "test: pre-pr baseline"],
                vec!["update-ref", "refs/remotes/origin/develop", "HEAD"],
            ] {
                assert!(gwt_core::process::hidden_command("git")
                    .current_dir(worktree)
                    .args(args)
                    .status()
                    .unwrap()
                    .success());
            }
            fs::write(worktree.join("crates/gwt/change.rs"), "// change\n").unwrap();
            fs::create_dir_all(worktree.join("artifacts")).unwrap();
            fs::write(worktree.join("artifacts/report.json"), "{}").unwrap();
            // Initialize the same kernel lease that registration uses; fake gh
            // attempts an independent writer while its API read is in progress.
            crate::cli::trusted_store::with_write_lease(worktree, || Ok(())).unwrap();
            let trusted = crate::cli::trusted_store::trusted_dir_for_worktree(worktree).unwrap();
            fs::write(
                gwt_core::env::var_os("GWT_FAKE_GH_STATE_FILE").unwrap(),
                trusted.join(".write-lease").to_str().unwrap(),
            )
            .unwrap();
            let authority =
                snapshot_verification_caller_authority(worktree, "sess-pre-pr").unwrap();
            let acceptance = vec!["git --version".to_string()];
            let (derived, plan) = derive_and_register_plan_for_caller(
                worktree,
                "sess-pre-pr",
                vec!["artifacts/report.json".to_string()],
                Vec::new(),
                &authority,
                Some((&acceptance, &[])),
            )
            .unwrap();
            assert_eq!(
                crate::cli::trusted_store::read(worktree, "pre-pr-writer-probe.json").unwrap(),
                Some("written".into())
            );
            assert!(derived
                .surfaces
                .iter()
                .any(|s| s.starts_with("ci-delegated(")));
            assert!(plan.commands.contains(&acceptance[0]));
            assert!(
                !derived.surfaces.iter().any(|s| s.starts_with("fallback(")),
                "{derived:?}"
            );
            assert!(plan_integrity_ok(&plan));
            assert_eq!(load_plan(worktree).unwrap().unwrap(), plan);
        });
    }

    // P9b (T-174 core): the repo-scoped trusted copy wins over a forged
    // worktree mirror — for both the run record and the registered plan.
    #[test]
    fn trusted_copies_override_worktree_mirror_edits() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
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

        let plan = VerificationPlanRecord::from(VerificationPlanData {
            format_version: Some(1),
            session_id: "sess-1".to_string(),
            owner_number: Some(3248),
            execution_binding: None,
            commands: vec!["cargo test -p gwt --lib".to_string()],
            derived: false,
            worktree_fingerprint: String::new(),
            surfaces: Vec::new(),
            generated_outputs: Vec::new(),
            quarantines: Vec::new(),
            created_at: UtcTimestamp::now(),
            content_hash: String::new(),
        });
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
        let _home = ScopedGwtHome::set(home.path());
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
        let _home = ScopedGwtHome::set(home.path());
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
        let mut forged_plan = VerificationPlanRecord::from(VerificationPlanData {
            format_version: Some(1),
            session_id: "sess-1".to_string(),
            owner_number: Some(3248),
            execution_binding: None,
            commands: vec!["git --version".to_string()],
            derived: false,
            worktree_fingerprint: String::new(),
            surfaces: Vec::new(),
            generated_outputs: Vec::new(),
            quarantines: Vec::new(),
            created_at: UtcTimestamp::now(),
            content_hash: String::new(),
        });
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
        // Leading assignments survive splitting; `execute_command` turns them
        // into process environment (#3698).
        assert_eq!(
            split_command_line(r#"RUSTDOCFLAGS="-D warnings" cargo doc --workspace"#).unwrap(),
            vec!["RUSTDOCFLAGS=-D warnings", "cargo", "doc", "--workspace"]
        );
    }

    #[test]
    fn take_env_assignments_consumes_only_leading_assignments() {
        let (env, args) = take_env_assignments(vec![
            "RUSTDOCFLAGS=-D warnings".into(),
            "cargo".into(),
            "doc".into(),
            "RUSTFLAGS=not-env".into(),
        ])
        .expect("leading assignment plus a command");
        assert_eq!(env, vec![("RUSTDOCFLAGS".into(), "-D warnings".into())]);
        assert_eq!(args, vec!["cargo", "doc", "RUSTFLAGS=not-env"]);

        // A bare command keeps every token.
        let (env, args) =
            take_env_assignments(vec!["cargo".into(), "doc".into()]).expect("plain command");
        assert!(env.is_empty());
        assert_eq!(args, vec!["cargo", "doc"]);

        // Tokens that merely contain `=` are arguments, not assignments.
        let (env, args) = take_env_assignments(vec!["=orphan".into(), "git".into()])
            .expect("non-assignment leading token");
        assert!(env.is_empty());
        assert_eq!(args, vec!["=orphan", "git"]);

        // Assignments with nothing to run are a command-authoring mistake.
        assert!(take_env_assignments(vec!["RUSTDOCFLAGS=-D warnings".into()]).is_err());
    }

    // #3698: CI's rustdoc gate is a plain `cargo doc` run plus an `env:`
    // mapping, and `cargo doc` has no `-- -D warnings` equivalent — so a
    // runner that cannot apply a leading `KEY=value` prefix cannot execute
    // the gate at all, which is why the derived matrix shipped without it.
    #[test]
    fn run_verification_applies_leading_env_assignments() {
        let dir = tempfile::tempdir().unwrap();
        let (record, transcript) = run_verification(
            dir.path(),
            "sess-env",
            &[concat!(
                r#"GIT_AUTHOR_NAME="verify env probe" "#,
                r#"GIT_AUTHOR_EMAIL=probe@example.com "#,
                "git var GIT_AUTHOR_IDENT"
            )
            .to_string()],
        )
        .unwrap();

        assert!(record.all_passed, "{transcript}");
        assert!(
            transcript.contains("verify env probe <probe@example.com>"),
            "leading assignments must reach the child process: {transcript}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_verify_run_launches_bare_npm_global_pnpm() {
        let project = tempfile::tempdir().unwrap();
        let global_bin = project.path().join("npm global");
        let package_bin = global_bin.join("node_modules/pnpm/bin");
        fs::create_dir_all(&package_bin).unwrap();
        fs::write(
            global_bin.join("pnpm.cmd"),
            "@echo off\r\nnode \"%dp0%\\node_modules\\pnpm\\bin\\pnpm.cjs\" %*\r\n",
        )
        .unwrap();
        fs::write(
            package_bin.join("pnpm.cjs"),
            "console.log(JSON.stringify(process.argv.slice(2)));",
        )
        .unwrap();
        let node = which::which("node.exe").expect("the Windows CI runner provides Node.js");
        let path = std::env::join_paths([global_bin.as_path(), node.parent().unwrap()]).unwrap();
        let command = format!(
            "PATH=\"{}\" PATHEXT=.CMD;.EXE pnpm --filter \"@example/test app\" check:api",
            path.to_string_lossy()
        );

        let (code, _, output, _) = execute_command_with_isolation(
            project.path(),
            &command,
            true,
            None,
            &VerificationHost::Inherit,
            None,
        )
        .unwrap();

        assert_eq!(code, 0, "{output}");
        assert!(
            output.contains(r#"["--filter","@example/test app","check:api"]"#),
            "{output}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_powershell_script_preserves_headed_arguments_and_unicode() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("日本語 probe.ps1");
        fs::write(&script, concat!(
            "\u{feff}param([string]$Label, [string]$Data, [switch]$Enabled, [Parameter(ValueFromRemainingArguments=$true)][string[]]$Remaining)\n",
            "@{label=$Label; data=$Data; enabled=$Enabled.IsPresent; args=$Remaining} | ConvertTo-Json -Compress | Set-Content -Encoding utf8 argv.json\n",
            "'日本語' | node -e \"process.stdin.pipe(require('fs').createWriteStream('stdin.txt'))\"\n"
        )).unwrap();
        let capture = headed_e2e::Capture::new(true).unwrap();
        for shell in ["pwsh", "powershell"] {
            let reporter = r"--reporter=list,C:\日本語 path\reporter.cjs";
            let command = format!(
                "{shell} -NoProfile -File \"{}\" -Label \"日本語 label=1\" \"-Data:C:\\日本語 path\" -Enabled:$true \"{reporter}\"",
                script.display()
            );
            let (code, _, output, _) = execute_command_with_isolation(
                dir.path(),
                &command,
                false,
                Some(&capture),
                &VerificationHost::Inherit,
                None,
            )
            .unwrap();
            assert_eq!(code, 0, "{shell}: {output}");
            let argv = fs::read_to_string(dir.path().join("argv.json")).unwrap();
            let argv: serde_json::Value =
                serde_json::from_str(argv.trim_start_matches('\u{feff}')).unwrap();
            assert_eq!(argv["label"], "日本語 label=1", "{shell}");
            assert_eq!(argv["data"], r"C:\日本語 path", "{shell}");
            assert_eq!(argv["enabled"], true, "{shell}");
            let expected: Vec<_> = std::iter::once(reporter.to_string())
                .chain(capture.arguments())
                .collect();
            assert_eq!(argv["args"], serde_json::json!(expected), "{shell}");
            assert_eq!(
                fs::read_to_string(dir.path().join("stdin.txt"))
                    .unwrap()
                    .trim(),
                "日本語",
                "{shell}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn powershell_command_arguments_are_not_file_host_options() {
        let args = [
            "pwsh",
            "-NoProfile",
            "-Command",
            "Write-Output $args",
            "-File",
            "literal.ps1",
        ]
        .map(str::to_string);
        assert_eq!(verification_command_arguments(&args, None), args);
    }

    #[cfg(windows)]
    #[test]
    fn split_reporter_launch_is_recorded_as_wrapper_defect() {
        let dir = tempfile::tempdir().unwrap();
        let drive = std::env::temp_dir()
            .display()
            .to_string()
            .chars()
            .next()
            .unwrap();
        let script = dir.path().join("broken-wrapper.ps1");
        fs::write(
            &script,
            format!("[Console]::Error.WriteLine(\"Cannot find module '{drive}'`n    at resolveReporter (playwright/lib/program.js:326:18)\"); exit 1"),
        )
        .unwrap();
        let commands = vec![format!("pwsh -NoProfile -File \"{}\"", script.display())];
        let (record, transcript) = run_verification_inner(
            dir.path(),
            "wrapper-probe",
            &commands,
            None,
            &[],
            RunOptions {
                headed_e2e_commands: &commands,
                ..RunOptions::default()
            },
            || {},
        )
        .unwrap();
        assert!(!record.all_passed);
        assert_eq!(
            record.commands[0].headed_e2e.as_ref().unwrap().status,
            "wrapper_defect",
            "{transcript}"
        );
        assert!(
            record.commands[0].output_tail.contains("wrapper defect"),
            "{transcript}"
        );
    }

    #[test]
    fn legacy_command_result_without_output_tail_remains_compatible() {
        let legacy = r#"{"command":"git --version","exit_code":0}"#;
        let result: VerificationCommandResult = serde_json::from_str(legacy).unwrap();

        assert!(result.output_tail.is_empty());
        assert_eq!(serde_json::to_string(&result).unwrap(), legacy);
    }

    #[test]
    fn legacy_record_content_hash_remains_valid_without_output_tail() {
        #[derive(Serialize)]
        struct LegacyCommandResult<'a> {
            command: &'a str,
            exit_code: i32,
        }

        #[derive(Serialize)]
        struct LegacyVerificationRunRecord<'a> {
            record_id: &'a str,
            session_id: &'a str,
            owner_number: u64,
            worktree_fingerprint: &'a str,
            commands: Vec<LegacyCommandResult<'a>>,
            all_passed: bool,
            created_at: UtcTimestamp,
            plan_covered: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            verification_plan_snapshot: Option<VerificationPlanData>,
        }

        let mut legacy = LegacyVerificationRunRecord {
            record_id: "vrr-legacy",
            session_id: "sess-legacy",
            owner_number: 3248,
            worktree_fingerprint: "abc",
            commands: vec![LegacyCommandResult {
                command: "git --version",
                exit_code: 0,
            }],
            all_passed: true,
            created_at: "2026-08-01T00:00:00.007980Z".parse().unwrap(),
            plan_covered: true,
            verification_plan_snapshot: None,
        };
        // This hash was produced from the previous Chrono-backed JSON projection.
        let hash = "79655994754f1ae027a5df960b7c6cd6f7dabc6164336075854732a8690762e5";
        let mut value = serde_json::to_value(&legacy).unwrap();
        value["content_hash"] = serde_json::json!(hash);

        let loaded: VerificationRunRecord = serde_json::from_value(value).unwrap();
        assert!(integrity_ok(&loaded));
        assert_eq!(compute_content_hash(&loaded), hash);
        assert!(loaded.commands[0].output_tail.is_empty());
        let mut edited = loaded;
        edited.created_at += time::Duration::nanoseconds(1);
        assert!(!integrity_ok(&edited));

        // A legacy embedded plan must keep struct order too, rather than
        // acquiring the sorted object order of the versioned wire adapter.
        legacy.verification_plan_snapshot = Some(VerificationPlanData {
            format_version: None,
            session_id: "sess-legacy".to_string(),
            owner_number: Some(3248),
            execution_binding: None,
            commands: vec!["git --version".to_string()],
            derived: false,
            surfaces: Vec::new(),
            generated_outputs: Vec::new(),
            quarantines: Vec::new(),
            worktree_fingerprint: String::new(),
            created_at: legacy.created_at,
            content_hash: String::new(),
        });
        let hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&legacy).unwrap()));
        let mut value = serde_json::to_value(legacy).unwrap();
        value["content_hash"] = serde_json::json!(hash);
        let loaded: VerificationRunRecord = serde_json::from_value(value).unwrap();
        assert!(integrity_ok(&loaded));
        assert_eq!(compute_content_hash(&loaded), hash);
    }

    #[test]
    fn verification_wire_roundtrip_preserves_unknown_fields_and_hash() {
        let mut value = serde_json::to_value(passing_record("skew", "abc")).unwrap();
        value["format_version"] = serde_json::json!(1);
        value["future_record_field"] = serde_json::json!({"nested": [1, 2]});
        value["commands"][0]["future_command_field"] = serde_json::json!("measured");
        value["quarantined_failures"] = serde_json::json!([{
            "failed_command": "cargo test", "test_identity": "test", "owner_issue": 5064,
            "head_sha": "head", "merge_base_sha": "base", "baseline_command": "cargo test",
            "baseline_exit_code": 1, "baseline_result_line": "FAILED", "pr_number": 1,
            "future_failure": "opaque",
            "pr_reference": {"kind": "body", "marker": "marker", "future_reference": true}
        }]);
        value.as_object_mut().unwrap().remove("content_hash");
        let hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&value).unwrap()));
        value["content_hash"] = serde_json::json!(hash);

        let record: VerificationRunRecord = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&record).unwrap(), value);
        assert!(integrity_ok(&record));
        assert_eq!(compute_content_hash(&record), hash);

        let mut edited = record;
        edited.commands[0].exit_code = 1;
        assert!(!integrity_ok(&edited), "known fields remain hash-covered");
        value["future_record_field"]["nested"][0] = serde_json::json!(3);
        let edited: VerificationRunRecord = serde_json::from_value(value).unwrap();
        assert!(!integrity_ok(&edited), "unknown fields remain hash-covered");
    }

    #[test]
    fn verification_wire_n_minus_one_reader_accepts_writer_continuation() {
        // Freeze a v1 reader projection from before continuation was known.
        #[derive(Serialize, Deserialize)]
        struct PreviousReader {
            format_version: u32,
            record_id: String,
            commands: Vec<VerificationCommandResult>,
        }
        let mut writer = passing_record("skew", "abc");
        writer.format_version = Some(VERIFICATION_FORMAT_VERSION);
        writer.continuation = Some(continuation::Continuation {
            commands: vec!["git --version".to_string()],
            headed_e2e_commands: Vec::new(),
            authority_hash: "test-authority".to_string(),
            command_indices: vec![0],
            previous: None,
        });
        writer.content_hash = compute_content_hash(&writer);
        let produced = serde_json::to_value(&writer).unwrap();
        let reader: wire::WireRecord<PreviousReader> =
            serde_json::from_value(produced.clone()).unwrap();
        let mut roundtrip = serde_json::to_value(reader).unwrap();
        assert_eq!(roundtrip, produced);
        roundtrip.as_object_mut().unwrap().remove("content_hash");
        assert_eq!(wire::canonical_hash(&roundtrip), writer.content_hash);
    }

    #[test]
    fn verification_wire_plan_extensions_are_integrity_and_meaning_covered() {
        let dir = tempfile::tempdir().unwrap();
        plan_and_run(dir.path(), "skew", &["git --version".to_string()]);
        let plan = load_plan(dir.path()).unwrap().unwrap();
        let mut value = serde_json::to_value(plan).unwrap();
        value["future_input"] = serde_json::json!({"checks": ["new"]});
        value["quarantines"] = serde_json::json!([{
            "failed_command": "cargo test", "test_identity": "test",
            "baseline_command": "cargo test", "owner_issue": 5064, "pr_number": 1,
            "future_request": "opaque"
        }]);
        assert!(
            serde_json::from_value::<VerificationQuarantineRequest>(
                value["quarantines"][0].clone()
            )
            .is_err(),
            "user input remains strict"
        );
        value.as_object_mut().unwrap().remove("content_hash");
        value["content_hash"] = serde_json::json!(wire::canonical_hash(&value));
        let extended: VerificationPlanRecord = serde_json::from_value(value.clone()).unwrap();
        assert!(plan_integrity_ok(&extended));
        assert_eq!(serde_json::to_value(&extended).unwrap(), value);

        value["future_input"]["checks"][0] = serde_json::json!("changed");
        let edited: VerificationPlanRecord = serde_json::from_value(value).unwrap();
        assert!(!plan_integrity_ok(&edited));
        assert_eq!(
            changed_plan_fields(&extended, &edited),
            vec!["unknown_fields"]
        );
    }

    #[test]
    fn verification_wire_newer_format_reports_version_instead_of_tampering() {
        let dir = tempfile::tempdir().unwrap();
        let mut value = serde_json::to_value(passing_record("skew", "no-git")).unwrap();
        value["format_version"] = serde_json::json!(999);
        // A newer format may change even recognized nested fields. Diagnose
        // the version before attempting to decode that payload.
        value["commands"] = serde_json::json!("newer command representation");
        fs::create_dir_all(state_path(dir.path()).parent().unwrap()).unwrap();
        fs::write(state_path(dir.path()), serde_json::to_vec(&value).unwrap()).unwrap();

        let status = evaluate_evidence(dir.path(), "skew", Some(3248));
        let message = status.describe();
        assert!(
            message.contains("format version 999"),
            "{status:?}: {message}"
        );
        assert!(message.contains("upgrade"), "{message}");
        assert!(
            !message.contains("tamper") && !message.contains("rerun"),
            "{message}"
        );
    }

    #[test]
    fn successful_commands_omit_output_tail() {
        let dir = tempfile::tempdir().unwrap();
        let (record, transcript) =
            run_verification(dir.path(), "sess-success", &["git --version".to_string()]).unwrap();

        assert!(record.all_passed, "{transcript}");
        assert!(record.commands[0].output_tail.is_empty());
        let serialized = serde_json::to_value(&record.commands[0]).unwrap();
        assert!(serialized.get("output_tail").is_none(), "{serialized}");
    }

    #[test]
    fn verification_timeout_fixture() {
        let Ok(directory) = std::env::var("GWT_VERIFY_TIMEOUT_FIXTURE") else {
            return;
        };
        let directory = PathBuf::from(directory);
        let mut grandchild = if std::env::var_os("GWT_VERIFY_TIMEOUT_GRANDCHILD").is_some() {
            fs::write(
                directory.join("grandchild.pid"),
                std::process::id().to_string(),
            )
            .unwrap();
            None
        } else {
            let grandchild = gwt_core::process::hidden_command(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "cli::verification_record::tests::verification_timeout_fixture",
                ])
                .env("GWT_VERIFY_TIMEOUT_GRANDCHILD", "1")
                .spawn()
                .unwrap();
            // test-hygiene: allow-wall-clock-deadline This fixture body runs in its own process and is never told the test failed; the bound keeps it from orphaning.
            let safety = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !directory.join("grandchild.pid").exists() {
                assert!(
                    // test-hygiene: allow-wall-clock-deadline Self-termination of the separate fixture process when its grandchild never starts.
                    std::time::Instant::now() < safety,
                    "grandchild did not start"
                );
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            println!("partial-stdout");
            eprintln!("partial-stderr");
            fs::write(directory.join("ready"), "ready").unwrap();
            Some(grandchild)
        };
        if grandchild.is_some() && std::env::var_os("GWT_VERIFY_TIMEOUT_LEADER_EXIT").is_some() {
            // Leave the grandchild to the bounded runner's completion cleanup.
            std::process::exit(0);
        }
        // test-hygiene: allow-wall-clock-deadline The fixture's own lifetime is the contract: outliving it writes fixture-deadline-elapsed for the tests to assert on.
        let safety = std::time::Instant::now() + std::time::Duration::from_secs(30);
        // test-hygiene: allow-wall-clock-deadline Self-termination of the separate fixture process; no test can signal it after being killed.
        while !directory.join("release").exists() && std::time::Instant::now() < safety {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if !directory.join("release").exists() {
            fs::write(directory.join("fixture-deadline-elapsed"), "elapsed").unwrap();
        }
        if let Some(grandchild) = &mut grandchild {
            grandchild.wait().unwrap();
        }
    }

    #[test]
    fn command_timeout_bounds_unknown_exclusive_work_and_preserves_short_gates() {
        use std::time::Duration;

        let shared = CommandProgress::default();
        let exclusive = CommandProgress::with_exclusive_timeout();
        assert_eq!(command_timeout("python runner.py", None), None);
        assert_eq!(command_timeout("python runner.py", Some(&shared)), None);
        assert_eq!(
            command_timeout("python runner.py", Some(&exclusive)),
            Some(Duration::from_secs(20 * 60))
        );
        for progress in [None, Some(&shared), Some(&exclusive)] {
            assert_eq!(
                command_timeout("git diff --check", progress),
                Some(Duration::from_secs(60))
            );
        }
    }

    #[test]
    fn inherited_interactive_authentication_reclaims_only_its_command_tree() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let fixture = "cli::verification_record::tests::verification_timeout_fixture";
        let mut process = gwt_core::process::hidden_command(std::env::current_exe().unwrap());
        process
            .args(["--exact", fixture])
            .env("GWT_VERIFY_TIMEOUT_FIXTURE", root)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let unrelated_directory = tempfile::tempdir().unwrap();
        let mut unrelated = gwt_core::process::hidden_command(std::env::current_exe().unwrap())
            .args(["--exact", fixture])
            .env("GWT_VERIFY_TIMEOUT_FIXTURE", unrelated_directory.path())
            .env("GWT_VERIFY_TIMEOUT_GRANDCHILD", "1")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut child = InheritedVerificationChild::spawn(&mut process).unwrap();
        let child_pid = child.spawned.child.id();
        let mut detected_pid = None;
        let (_, stopped) = child
            .wait_cancellable_with_detector(None, &mut Instant::now, None, &mut |pid| {
                if !root.join("ready").exists() {
                    return None;
                }
                detected_pid = Some(pid);
                Some("interactive authentication fixture".to_string())
            })
            .unwrap();
        let unrelated_survived = unrelated.try_wait().unwrap().is_none();
        unrelated.kill().unwrap();
        unrelated.wait().unwrap();
        let grandchild_pid = fs::read_to_string(root.join("grandchild.pid"))
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        // test-hygiene: allow-wall-clock-deadline OS process reclamation has no completion event available to this fixture.
        let safety = Instant::now() + Duration::from_secs(30);
        // test-hygiene: allow-wall-clock-deadline Observe actual process death; this does not decide the command timeout.
        while crate::process::is_process_alive(grandchild_pid) && Instant::now() < safety {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(detected_pid, Some(child_pid));
        assert!(
            matches!(stopped, Some(InheritedCommandStop::InteractiveAuthentication(message))
            if message == "interactive authentication fixture")
        );
        assert!(!crate::process::is_process_alive(grandchild_pid));
        assert!(
            unrelated_survived,
            "only the owned command tree may be reclaimed"
        );
    }

    #[test]
    fn inherited_short_command_timeout_keeps_output_and_reclaims_its_tree() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let fixture = "cli::verification_record::tests::verification_timeout_fixture";
        let mut process = gwt_core::process::hidden_command(std::env::current_exe().unwrap());
        process
            .args(["--exact", fixture, "--nocapture"])
            .env("GWT_VERIFY_TIMEOUT_FIXTURE", root);
        let unrelated_directory = tempfile::tempdir().unwrap();
        let mut unrelated = gwt_core::process::hidden_command(std::env::current_exe().unwrap())
            .args(["--exact", fixture, "--nocapture"])
            .env("GWT_VERIFY_TIMEOUT_FIXTURE", unrelated_directory.path())
            .env("GWT_VERIFY_TIMEOUT_GRANDCHILD", "1")
            .spawn()
            .unwrap();
        let started = Instant::now();
        let mut clock_calls = 0;
        let result = execute_inherited_command(
            &mut process,
            root,
            "git diff --check",
            Some(Duration::from_secs(60)),
            None,
            None,
            || {
                clock_calls += 1;
                if clock_calls == 1 {
                    return started;
                }
                while !root.join("ready").exists() {
                    std::thread::sleep(Duration::from_millis(100));
                }
                started + Duration::from_secs(60)
            },
        )
        .unwrap();
        let unrelated_alive = unrelated.try_wait().unwrap().is_none();
        unrelated.kill().unwrap();
        unrelated.wait().unwrap();
        let grandchild = fs::read_to_string(root.join("grandchild.pid"))
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        while crate::process::is_process_alive(grandchild) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(result.0, 124, "{}", result.2);
        assert_eq!(result.1, None, "owned timeout is not external interruption");
        assert!(result.2.contains("partial-stdout"), "{}", result.2);
        assert!(result.2.contains("partial-stderr"), "{}", result.2);
        assert!(result.2.contains("timed out after 60s"), "{}", result.2);
        assert!(result.2.contains("retry"), "{}", result.2);
        assert!(!crate::process::is_process_alive(grandchild));
        assert!(unrelated_alive, "reclamation must stay in the owned tree");
    }

    #[test]
    fn inherited_known_node_gate_timeout_reclaims_its_tree_after_five_minutes() {
        use std::time::{Duration, Instant};

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _node_options = gwt_core::test_support::ScopedEnvOverride::unset("NODE_OPTIONS");
        let command = r#"node --test "scripts/coverage-summary.test.mjs""#;
        let timeout = command_timeout(command, None).expect("known Node gate must be bounded");
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut process = gwt_core::process::hidden_command(std::env::current_exe().unwrap());
        process
            .args([
                "--exact",
                "cli::verification_record::tests::verification_timeout_fixture",
                "--nocapture",
            ])
            .env("GWT_VERIFY_TIMEOUT_FIXTURE", root);
        let started = Instant::now();
        let mut clock_calls = 0;
        let result = execute_inherited_command(
            &mut process,
            root,
            command,
            Some(timeout),
            None,
            None,
            || {
                clock_calls += 1;
                if clock_calls == 1 {
                    return started;
                }
                if clock_calls == 2 {
                    // test-hygiene: allow-wall-clock-deadline Bounds OS child readiness; the execution deadline uses the injected clock.
                    let safety = Instant::now() + Duration::from_secs(30);
                    while !root.join("ready").exists() {
                        // test-hygiene: allow-wall-clock-deadline This safety assertion guards OS startup, not the injected 299/301s budget.
                        assert!(Instant::now() < safety, "the fixture did not start");
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    return started + Duration::from_secs(299);
                }
                let grandchild = fs::read_to_string(root.join("grandchild.pid"))
                    .unwrap()
                    .trim()
                    .parse::<u32>()
                    .unwrap();
                assert!(
                    crate::process::is_process_alive(grandchild),
                    "owned child tree did not survive the 299s deadline check"
                );
                started + Duration::from_secs(301)
            },
        )
        .unwrap();
        let grandchild = fs::read_to_string(root.join("grandchild.pid"))
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        // test-hygiene: allow-wall-clock-deadline Bounds real process reaping after timeout; the 300s budget uses the injected clock.
        let safety = Instant::now() + Duration::from_secs(30);
        // test-hygiene: allow-wall-clock-deadline This OS reap watchdog prevents a hung test; cleanup is asserted separately below.
        while crate::process::is_process_alive(grandchild) && Instant::now() < safety {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(
            clock_calls, 3,
            "known Node gate must survive 299s and reach the 301s sample: {}",
            result.2
        );
        assert_eq!(result.0, 124, "{}", result.2);
        assert_eq!(result.1, None, "owned timeout is not external interruption");
        assert!(result.2.contains("timed out after 300s"), "{}", result.2);
        assert!(result.2.contains("partial-stdout"), "{}", result.2);
        assert!(result.2.contains("partial-stderr"), "{}", result.2);
        assert!(!crate::process::is_process_alive(grandchild));
        assert!(
            !root.join("fixture-deadline-elapsed").exists(),
            "owned child tree escaped timeout reclamation"
        );
    }

    #[test]
    fn inherited_short_command_completion_reclaims_descendants() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut process = gwt_core::process::hidden_command(std::env::current_exe().unwrap());
        process
            .args([
                "--exact",
                "cli::verification_record::tests::verification_timeout_fixture",
                "--nocapture",
            ])
            .env("GWT_VERIFY_TIMEOUT_FIXTURE", root)
            .env("GWT_VERIFY_TIMEOUT_LEADER_EXIT", "1");
        let result = execute_inherited_command(
            &mut process,
            root,
            "git diff --check",
            Some(Duration::from_secs(60)),
            None,
            None,
            Instant::now,
        )
        .unwrap();
        let grandchild = fs::read_to_string(root.join("grandchild.pid"))
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        while crate::process::is_process_alive(grandchild)
            && !root.join("fixture-deadline-elapsed").exists()
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        // A natural fixture exit is not proof that the runner reclaimed it.
        let survived = crate::process::is_process_alive(grandchild)
            || root.join("fixture-deadline-elapsed").exists();
        fs::write(root.join("release"), "release").unwrap();
        while crate::process::is_process_alive(grandchild) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(result.0, 0, "{}", result.2);
        assert_eq!(result.1, None, "{}", result.2);
        assert!(result.2.contains("partial-stdout"), "{}", result.2);
        assert!(result.2.contains("partial-stderr"), "{}", result.2);
        assert!(!survived, "bounded completion left its descendant running");
    }

    #[test]
    fn canonical_output_retains_inventory_before_long_stdout_and_stderr() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".gwt")).unwrap();
        for stream in ["stdout", "stderr"] {
            fs::write(
                dir.path().join(format!(".gwt/{stream}-fixture")),
                format!(
                    "failures:\n    {stream}_inventory_before_noise\n{}\nAuthorization: Bearer ghp_abcdef0123456789abcdef\n",
                    "診断".repeat(10_000)
                ),
            )
            .unwrap();
        }
        #[cfg(unix)]
        let command = "sh -c 'cat .gwt/stdout-fixture; cat .gwt/stderr-fixture >&2; printf %s \"$TMPDIR\" > .gwt/child-temp; exit 1'";
        #[cfg(windows)]
        let command = r#"powershell -NoProfile -Command "[Console]::Out.Write([IO.File]::ReadAllText('.gwt/stdout-fixture')); [Console]::Error.Write([IO.File]::ReadAllText('.gwt/stderr-fixture')); [IO.File]::WriteAllText('.gwt/child-temp',$env:TEMP); exit 1""#;
        let (record, _) =
            run_verification(dir.path(), "sess-inventory", &[command.into()]).unwrap();
        assert!(!record.all_passed);
        let persisted = load(dir.path()).unwrap().unwrap();
        let result = serde_json::to_value(&persisted.commands[0]).unwrap();
        let streams = result["output_streams"]
            .as_array()
            .expect("canonical records must reference complete stdout/stderr");
        assert_eq!(streams.len(), 2);
        for stream in streams {
            let text = fs::read_to_string(stream["path"].as_str().unwrap()).unwrap();
            let name = stream["stream"].as_str().unwrap();
            assert!(text.contains(&format!("{name}_inventory_before_noise")));
            assert!(!text.contains("ghp_abcdef0123456789abcdef"));
            assert_eq!(stream["bytes"].as_u64().unwrap(), text.len() as u64);
            let start = stream["tail_start_byte"].as_u64().unwrap() as usize;
            assert!(start > 0 && text.is_char_boundary(start));
            assert!(text.len() - start <= OUTPUT_TAIL_LIMIT);
            assert_eq!(
                stream["sha256"],
                format!("{:x}", Sha256::digest(text.as_bytes()))
            );
        }
        let child_temp = fs::read_to_string(dir.path().join(".gwt/child-temp")).unwrap();
        assert!(!Path::new(&child_temp).exists());
        assert!(!persisted.commands[0]
            .output_tail
            .contains("inventory_before_noise"));
    }

    #[test]
    fn canonical_output_save_failure_retains_command_capture() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".gwt")).unwrap();
        fs::write(dir.path().join(".gwt/skill-state"), "not a directory").unwrap();
        #[cfg(unix)]
        let command =
            "sh -c 'printf inventory_before_save_failure; printf %s \"$TMPDIR\" > .gwt/child-temp'";
        #[cfg(windows)]
        let command = r#"powershell -NoProfile -Command "[Console]::Out.Write('inventory_before_save_failure'); [IO.File]::WriteAllText('.gwt/child-temp',$env:TEMP)""#;
        let error = execute_command_with_isolation(
            dir.path(),
            command,
            false,
            None,
            &VerificationHost::Inherit,
            None,
        )
        .unwrap_err();
        let captured = fs::read_to_string(dir.path().join(".gwt/child-temp")).unwrap();
        assert!(
            error.contains("failed to persist verification stdout"),
            "{error}"
        );
        assert!(
            error.contains(&captured),
            "capture recovery path must be reported: {error}"
        );
        assert!(fs::read_to_string(Path::new(&captured).join("stdout"))
            .unwrap()
            .contains("inventory_before_save_failure"));
        fs::remove_dir_all(captured).unwrap();
    }

    #[test]
    fn auxiliary_baseline_output_does_not_create_unreferenced_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let (code, _, output, streams) = execute_command_with_isolation(
            dir.path(),
            "git --version",
            true,
            None,
            &VerificationHost::Inherit,
            None,
        )
        .unwrap();
        assert_eq!(code, 0, "{output}");
        assert!(streams.is_empty());
        assert!(!dir.path().join(".gwt/skill-state").exists());
    }

    #[test]
    fn command_children_have_distinct_temporary_directories() {
        let worktree = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let command = r#"pwsh -NoProfile -Command 'Write-Output ($env:TEMP + "|" + $env:TMP + "|" + $env:TMPDIR)'"#;
        #[cfg(unix)]
        let command = r#"sh -c 'printf "%s|%s|%s" "$TEMP" "$TMP" "$TMPDIR"'"#;
        let mut paths = Vec::new();
        for _ in 0..2 {
            let (code, _, output, _) = execute_command_with_isolation(
                worktree.path(),
                command,
                false,
                None,
                &VerificationHost::Inherit,
                None,
            )
            .unwrap();
            assert_eq!(code, 0, "{output}");
            let line = output.lines().find(|line| line.contains('|')).unwrap();
            let directories: Vec<_> = line.trim().split('|').collect();
            assert_eq!(directories.len(), 3, "{output}");
            assert!(!directories[0].is_empty());
            assert_eq!(directories[0], directories[1]);
            assert_eq!(directories[0], directories[2]);
            paths.push(directories[0].to_string());
        }
        assert_ne!(
            paths[0], paths[1],
            "canonical children must not share test temp names"
        );
        assert!(paths.iter().all(|path| !Path::new(path).exists()));
    }

    #[test]
    fn non_admitted_cargo_reports_failed_target_resolution() {
        let worktree = tempfile::tempdir().unwrap();
        fs::write(worktree.path().join("Cargo.toml"), "invalid manifest").unwrap();
        for (command, isolated_baseline) in [
            ("cargo test -p target-fixture --lib regression", false),
            ("cargo build -p gwt --bin gwtd --target-dir target", true),
        ] {
            let error = execute_command_with_isolation(
                worktree.path(),
                command,
                isolated_baseline,
                None,
                &VerificationHost::Inherit,
                None,
            )
            .unwrap_err();
            assert!(error.contains("Cargo target resolution failed"), "{error}");
            assert!(error.contains("Cargo.toml"), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_admitted_cargo_rejects_unresolved_artifact_target() {
        let worktree = tempfile::tempdir().unwrap();
        let cargo = worktree.path().join("cargo");
        gwt_core::test_support::write_executable_script(
            &cargo,
            "#!/bin/sh\ncase \"$*\" in metadata*--format-version*) if [ -f metadata.json ]; then cat metadata.json; exit 0; else exit 1; fi;; esac\nprintf '%s\\n' \"$*\" >> executed\n",
        )
        .unwrap();
        let execute = |arguments: &str| {
            execute_command_with_isolation(
                worktree.path(),
                &format!("{} {arguments}", serde_json::to_string(&cargo).unwrap()),
                false,
                None,
                &VerificationHost::Inherit,
                None,
            )
        };

        for arguments in [
            "build -p gwt --bin gwtd --target-dir target",
            "doc --no-deps",
            "--config fmt test -p metadata",
        ] {
            let result = execute(arguments);
            assert!(
                !worktree.path().join("executed").exists(),
                "unresolved artifact command must not spawn: {arguments} / {result:?}"
            );
            assert!(
                result
                    .unwrap_err()
                    .contains("Cargo target resolution failed"),
                "{arguments}"
            );
        }
        for (metadata, diagnostic) in [
            ("not JSON", "invalid metadata JSON"),
            ("{}", "target_directory"),
            (r#"{"target_directory":42}"#, "target_directory"),
            (r#"{"target_directory":""}"#, "target_directory"),
        ] {
            fs::write(worktree.path().join("metadata.json"), metadata).unwrap();
            let error = execute("build -p gwt --bin gwtd").unwrap_err();
            assert!(error.contains(diagnostic), "{error}");
            assert!(
                !worktree.path().join("executed").exists(),
                "invalid metadata must not spawn the artifact workload"
            );
        }
        for arguments in ["--config test fmt --all --check", "metadata --no-deps"] {
            assert_eq!(execute(arguments).unwrap().0, 0, "{arguments}");
        }
        assert_eq!(
            fs::read_to_string(worktree.path().join("executed")).unwrap(),
            "--config test fmt --all --check\nmetadata --no-deps\n"
        );
    }

    #[test]
    fn non_admitted_cargo_holds_the_build_artifact_boundary() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let worktree = tempfile::tempdir().unwrap();
        fs::create_dir_all(worktree.path().join("src")).unwrap();
        fs::write(
            worktree.path().join("Cargo.toml"),
            "[package]\nname='resource-boundary-fixture'\nversion='0.0.0'\nedition='2021'\n",
        )
        .unwrap();
        fs::write(
            worktree.path().join("src/lib.rs"),
            "#[test] fn resource_fixture() {}",
        )
        .unwrap();
        fs::write(
            worktree.path().join("build.rs"),
            r#"fn main() {
                let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
                std::fs::write(root.join("entered"), "").unwrap();
                while !root.join("release").exists() {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }"#,
        )
        .unwrap();
        let root = worktree.path().to_path_buf();
        let child_home = home.path().to_path_buf();
        let child = std::thread::spawn(move || {
            let _home = gwt_core::test_support::ScopedGwtHome::set(child_home);
            execute_command_with_isolation(
                &root,
                "cargo t --lib resource_fixture --target-dir target",
                false,
                None,
                &VerificationHost::Inherit,
                None,
            )
        });
        // The build script enters, or Cargo exits without reaching it.
        while !worktree.path().join("entered").exists() && !child.is_finished() {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let entered = worktree.path().join("entered").exists();
        let protected = entered
            && crate::cli::verification_lease::try_lock_build_artifacts(
                &worktree.path().join("target"),
            )
            .unwrap()
            .is_none();
        // Release the real build child before asserting, including on RED.
        fs::write(worktree.path().join("release"), "").unwrap();
        let (code, _, output, _) = child.join().unwrap().unwrap();
        assert_eq!(code, 0, "{output}");
        assert!(
            entered,
            "the Cargo build script must exercise the execution interval"
        );
        assert!(
            protected,
            "non-admitted Cargo must participate in the GC target boundary"
        );
    }

    /// Issue #4409: the daemon-hosted path assembles its child from an
    /// explicit request instead of a `Command`, so everything the in-process
    /// path expresses through `Capture::configure` has to be restated. Both
    /// halves matter — arguments alone give the run no report path, the
    /// environment variable alone gives it no reporter — and losing either one
    /// fails silently: the command still passes, the evidence is just never
    /// written, and every headed command reads as `status: "missing"`.
    #[test]
    fn a_delegated_headed_command_carries_the_same_reporter_the_in_process_one_does() {
        let dir = tempfile::tempdir().unwrap();
        let capture = headed_e2e::Capture::new(true).unwrap();
        let args = vec!["bunx".to_string(), "playwright".to_string()];
        let request = delegated_spawn_request(
            dir.path(),
            &args,
            &[],
            false,
            Some(&capture),
            dir.path().join("stdout"),
            dir.path().join("stderr"),
        );

        for argument in capture.arguments() {
            assert!(
                request.args.contains(&argument),
                "delegated child lost {argument}: {:?}",
                request.args
            );
        }
        assert_eq!(
            request.args[0], "playwright",
            "the reporter arguments must be appended to the command's own, not replace them"
        );
        let (key, value) = capture.environment();
        assert_eq!(
            request
                .env
                .iter()
                .filter(|(existing, _)| *existing == key)
                .map(|(_, value)| value.as_str())
                .collect::<Vec<_>>(),
            vec![value.as_str()],
            "the report path must be present exactly once"
        );

        // Without a capture the request stays exactly the command asked for,
        // so an ordinary matrix entry never picks up headed flags.
        let plain = delegated_spawn_request(
            dir.path(),
            &args,
            &[],
            false,
            None,
            dir.path().join("stdout"),
            dir.path().join("stderr"),
        );
        assert_eq!(plain.args, vec!["playwright".to_string()]);
        assert!(!plain.env.iter().any(|(existing, _)| *existing == key));
    }

    /// #3698: a leading `KEY=value` token is the only way to express CI's
    /// rustdoc gate (`cargo doc` has no `-- -D warnings`), so the delegated
    /// child has to receive it as environment just like the in-process one
    /// does. Dropping it here would make the daemon-hosted matrix pass a
    /// rustdoc gate that never enforced `-D warnings`.
    #[test]
    fn a_delegated_command_carries_its_leading_env_assignments() {
        let dir = tempfile::tempdir().unwrap();
        let (assignments, args) = take_env_assignments(
            split_command_line(r#"RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps"#)
                .unwrap(),
        )
        .unwrap();

        let request = delegated_spawn_request(
            dir.path(),
            &args,
            &assignments,
            false,
            None,
            dir.path().join("stdout"),
            dir.path().join("stderr"),
        );

        assert_eq!(request.program, "cargo");
        assert_eq!(
            request
                .env
                .iter()
                .filter(|(key, _)| key == "RUSTDOCFLAGS")
                .map(|(_, value)| value.as_str())
                .collect::<Vec<_>>(),
            vec!["-D warnings"],
            "the delegated child must get the assignment exactly once: {:?}",
            request.env
        );
    }

    #[test]
    #[cfg(unix)]
    fn missing_headed_report_cannot_be_adjudicated_as_passing() {
        let dir = tempfile::tempdir().unwrap();
        let commands = vec!["sh -c 'exit 0'".to_string()];
        let (record, transcript) = run_verification_inner(
            dir.path(),
            "sess-headed",
            &commands,
            None,
            &[],
            RunOptions {
                user_verification_result: None,
                headed_e2e_commands: &commands,
                ..RunOptions::default()
            },
            || {},
        )
        .unwrap();
        assert_eq!(record.commands[0].exit_code, 0, "{transcript}");
        assert!(!record.all_passed, "{transcript}");
        assert!(
            record.commands[0].headed_e2e.is_some(),
            "missing nominated evidence must remain visible"
        );
        assert_eq!(
            evaluate_evidence_snapshot_inner(
                dir.path(),
                "sess-headed",
                None,
                None,
                &record,
                false,
                true,
            ),
            EvidenceStatus::Failing,
            "adjudication must not waive missing browser evidence"
        );
    }

    /// Issue #9937 AC-2: in the gwt repository a nominated browser command
    /// that asks for a window is refused by name before any command of the
    /// matrix starts. Another project's command is not gwtd's to refuse.
    #[test]
    #[cfg(unix)]
    fn a_nominated_command_that_asks_for_a_window_is_refused_before_anything_starts() {
        let gwt = tempfile::tempdir().unwrap();
        fs::create_dir_all(gwt.path().join("crates/gwt")).unwrap();
        fs::write(
            gwt.path().join("Cargo.toml"),
            "[workspace]\nmembers=['crates/gwt']\n",
        )
        .unwrap();
        fs::write(
            gwt.path().join("crates/gwt/Cargo.toml"),
            "[package]\nname='gwt'\n[features]\ntest-gh-guard=[]\n[[bin]]\nname='gwtd'\npath='src/bin/gwtd.rs'\n",
        )
        .unwrap();
        assert!(is_gwt_checkout(gwt.path()));
        let marker = gwt.path().join("started");
        // `--` keeps what follows a file name for every `touch`.
        let touch = format!("touch -- {}", marker.display());
        let run = |worktree: &Path, commands: &[String], nominated: &[String]| {
            run_verification_inner(
                worktree,
                "sess-window",
                commands,
                None,
                &[],
                RunOptions {
                    user_verification_result: None,
                    headed_e2e_commands: nominated,
                    ..RunOptions::default()
                },
                || {},
            )
        };
        for (command, switch) in [
            (format!("{touch} --headed"), "--headed"),
            (format!("{touch} --debug"), "--debug"),
            (format!("{touch} --ui"), "--ui"),
            (format!("PWDEBUG=1 {touch}"), "PWDEBUG"),
            (format!("GWT_HEADED_E2E=1 {touch}"), "GWT_HEADED_E2E"),
        ] {
            let commands = vec![touch.clone(), command];
            let error = run(gwt.path(), &commands, &commands[1..])
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(switch) && error.contains("headless only"),
                "{error}"
            );
            assert!(!marker.exists(), "no command may start: {error}");
            assert!(load(gwt.path()).unwrap().is_none(), "no record is written");
        }
        // The variable of the Session counts as the one of the command does.
        {
            let commands = vec![touch.clone()];
            let _session = ScopedEnvOverride::set("GWT_HEADED_E2E", "1");
            let error = run(gwt.path(), &commands, &commands)
                .unwrap_err()
                .to_string();
            assert!(error.contains("GWT_HEADED_E2E"), "{error}");
            assert!(!marker.exists());
        }
        // Outside the gwt repository the same nomination starts: the mode of
        // another project's tests is that project's to decide.
        let elsewhere = tempfile::tempdir().unwrap();
        let started = elsewhere.path().join("started");
        // The shell takes the file as `$0` and ignores what verify.run adds.
        let commands = vec![format!(
            "sh -c 'touch \"$0\"' {} --headed",
            started.display()
        )];
        let (record, transcript) = run(elsewhere.path(), &commands, &commands).unwrap();
        assert_eq!(record.commands[0].exit_code, 0, "{transcript}");
        assert!(started.exists());
        assert!(
            !record.all_passed,
            "a run without a report is still no evidence: {transcript}"
        );
    }

    #[test]
    fn failed_output_is_sanitized_before_persistence() {
        let sanitized = bounded_output_tail(
            b"\x1b[31mAuthorization: Bearer ghp_abcdef0123456789abcdef\x1b[0m\n",
        );
        let output = persisted_failure_output(1, &sanitized);

        assert!(!output.contains('\u{1b}'), "{output:?}");
        assert!(!output.contains("ghp_abcdef0123456789abcdef"), "{output}");
        assert!(output.contains(gwt_core::process_console::REDACTED));
        assert!(persisted_failure_output(0, "failure-looking success output").is_empty());
    }

    #[test]
    fn bounded_output_tail_sanitizes_before_clipping() {
        let input = format!(
            "{}\u{1b}[31mghp_abcdef0123456789abcdef\u{1b}[0m\0\u{7}\u{8}visible",
            "https://a@example.test ".repeat(2_000)
        );

        let output = bounded_output_tail(input.as_bytes());

        assert!(output.contains("...[truncated]"), "{output}");
        assert!(
            output.len() <= OUTPUT_TAIL_LIMIT + 32,
            "sanitized output exceeded the stream tail budget: {} bytes",
            output.len()
        );
        assert!(!output.contains("https://a@"), "{output}");
        assert!(!output.contains("ghp_abcdef0123456789abcdef"), "{output}");
        assert!(
            output
                .chars()
                .all(|ch| !ch.is_control() || matches!(ch, '\n' | '\t')),
            "{output:?}"
        );
    }

    #[test]
    fn failed_cargo_test_output_is_bounded_and_persisted() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            r#"[package]
name = "verification-failure-fixture"
version = "0.0.0"
edition = "2021"

[lib]
path = "lib.rs"
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("lib.rs"),
            r#"#[cfg(test)]
mod tests {
    #[test]
    fn named_failure_for_verification_record() {
        eprintln!("{}", "診断".repeat(10_000));
        panic!("intentional verification fixture failure");
    }
}
"#,
        )
        .unwrap();

        let (record, transcript) =
            run_verification(dir.path(), "sess-failure", &["cargo test".to_string()]).unwrap();

        assert!(!record.all_passed, "{transcript}");
        let persisted = load(dir.path()).unwrap().unwrap();
        assert_eq!(
            persisted.commands.len(),
            1,
            "an unrelated Cargo project must not receive a gwt artifact build"
        );
        let output_tail = &persisted.commands[0].output_tail;
        assert!(
            output_tail.contains("tests::named_failure_for_verification_record"),
            "{output_tail}"
        );
        assert!(output_tail.contains("...[truncated]"), "{output_tail}");
        assert!(
            output_tail.len() <= OUTPUT_TAIL_LIMIT * 2 + 128,
            "persisted output exceeded the stdout+stderr tail budget: {} bytes",
            output_tail.len()
        );
    }

    #[test]
    fn nextest_restores_gwtd_only_in_the_gwt_workspace() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _target = ScopedEnvOverride::unset("CARGO_TARGET_DIR");
        let temporary = dunce::canonicalize(std::env::temp_dir()).unwrap();
        let dir = tempfile::tempdir_in(temporary).unwrap();
        // Cargo metadata resolves the temporary-root symlink, unlike absolute overrides.
        let expected_root = dunce::canonicalize(dir.path()).unwrap();
        let commands = ["cargo nextest run -p gwt --lib".to_string()];
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"unrelated\"\nversion = \"0.0.0\"\n",
        )
        .unwrap();
        assert!(gwtd_artifact_restoration(dir.path(), &commands)
            .unwrap()
            .is_empty());

        let package = dir.path().join("crates/gwt");
        fs::create_dir_all(&package).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/gwt\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            package.join("Cargo.toml"),
            "[package]\nname = \"gwt\"\nversion = \"0.0.0\"\n\
             [features]\ntest-gh-guard = []\n\
             [[bin]]\nname = \"gwtd\"\npath = \"src/bin/gwtd.rs\"\n",
        )
        .unwrap();
        let targets = |commands: &[String]| {
            gwtd_artifact_restoration(dir.path(), commands)
                .unwrap()
                .iter()
                .map(|restore| {
                    crate::cli::verification_lease::effective_cargo_target(
                        dir.path(),
                        restore,
                        true,
                    )
                    .unwrap()
                    .unwrap()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(targets(&commands), vec![expected_root.join("target")]);
        let ambient = dir.path().join("ambient target");
        let _ambient = ScopedEnvOverride::set("CARGO_TARGET_DIR", &ambient);
        assert_eq!(targets(&[
            commands[0].clone(),
            r#"RUSTFLAGS="-D warnings" cargo nextest run -p gwt --lib"#.to_string(),
            r#"CARGO_TARGET_DIR=ignored cargo test -p gwt --lib --target-dir "explicit target's""#.to_string(),
            "CARGO_TARGET_DIR='inline target' cargo test -p gwt --lib".to_string(),
        ]), vec![ambient, expected_root.join("explicit target's"), expected_root.join("inline target")]);
        assert!(targets(&["cargo nextest list".to_string()]).is_empty());
        assert!(gwtd_artifact_restoration(
            dir.path(),
            &["cargo test --manifest-path missing/Cargo.toml".to_string()]
        )
        .is_err());
    }

    #[test]
    fn explicit_trailing_gwtd_build_serves_as_the_restoration() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _target = ScopedEnvOverride::unset("CARGO_TARGET_DIR");
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("crates/gwt");
        fs::create_dir_all(&package).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/gwt\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            package.join("Cargo.toml"),
            "[package]\nname = \"gwt\"\nversion = \"0.0.0\"\n\
             [features]\ntest-gh-guard = []\n\
             [[bin]]\nname = \"gwtd\"\npath = \"src/bin/gwtd.rs\"\n",
        )
        .unwrap();
        let test = "cargo test -p gwt --lib --target-dir target".to_string();
        let build = "cargo build -p gwt --bin gwtd --target-dir target".to_string();

        // Issue #7318: the registered trailing build is the restoration.
        let commands = [test.clone(), build.clone()];
        let (effective, start, by_command) =
            matrix_with_gwtd_restoration(dir.path(), &commands).unwrap();
        assert_eq!(effective, commands.to_vec());
        assert_eq!(start, 2);
        assert_eq!(by_command, vec![(test.clone(), build.clone())]);

        // A build before the arming test does not restore its artifact.
        let commands = [build.clone(), test.clone()];
        let (effective, start, by_command) =
            matrix_with_gwtd_restoration(dir.path(), &commands).unwrap();
        assert_eq!(effective.len(), 3);
        assert_eq!(start, 2);
        assert_eq!(by_command, vec![(test, effective[2].clone())]);
    }

    #[test]
    fn isolated_integration_test_restores_unarmed_gwtd_after_all_features_clippy() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("isolated target");
        let _target_dir = ScopedEnvOverride::set("CARGO_TARGET_DIR", &target);
        let candidate = dir
            .path()
            .join("target/debug")
            .join(format!("gwtd{}", std::env::consts::EXE_SUFFIX));
        fs::create_dir_all(candidate.parent().unwrap()).unwrap();
        fs::write(&candidate, "preserved candidate").unwrap();
        let package = dir.path().join("crates/gwt");
        fs::create_dir_all(package.join("src/bin")).unwrap();
        fs::create_dir_all(package.join("tests")).unwrap();
        fs::create_dir_all(dir.path().join(".config")).unwrap();
        fs::write(
            dir.path().join(".config/nextest.toml"),
            "[profile.gwt-verify]\nretries = 0\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/gwt\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            package.join("Cargo.toml"),
            "[package]\nname = \"gwt\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\
             [features]\ntest-gh-guard = []\n\
             [[bin]]\nname = \"gwtd\"\npath = \"src/bin/gwtd.rs\"\n\
             [dev-dependencies]\ngwt = { path = \".\", features = [\"test-gh-guard\"] }\n",
        )
        .unwrap();
        fs::write(package.join("src/lib.rs"), "").unwrap();
        fs::write(
            package.join("src/bin/gwtd.rs"),
            "fn main() { println!(\"{}\", if cfg!(feature = \"test-gh-guard\") { \"guarded\" } else { \"operational\" }); }\n",
        )
        .unwrap();
        fs::write(
            package.join("tests/artifact_state.rs"),
            r#"#[test]
fn default_integration_test_builds_a_guarded_binary() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_gwtd")).output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "guarded");
}
"#,
        )
        .unwrap();

        let (record, transcript) = run_verification(
            dir.path(),
            "sess-artifact-default",
            &[
                "cargo clippy -p gwt --all-features --all-targets -- -D warnings".to_string(),
                r#"RUSTFLAGS="-D warnings" cargo test -p gwt --test artifact_state"#.to_string(),
                r#"RUSTFLAGS="-D warnings" cargo nextest run -p gwt --test artifact_state --profile gwt-verify --retries 0"#.to_string(),
            ],
        )
        .unwrap();

        assert!(record.all_passed, "{transcript}");
        assert_eq!(record.commands.len(), 4, "{transcript}");
        assert!(
            fs::read(&candidate).unwrap() == b"preserved candidate",
            "candidate artifact was overwritten"
        );
        let restored = restore_gwtd_after_deferral_cancellable(
            dir.path(),
            "cargo test -p gwt --test artifact_state",
            &VerificationHost::Inherit,
            None,
            None,
        );
        assert!(restored.contains("restoration: restored"), "{restored}");
        assert!(
            fs::read(&candidate).unwrap() == b"preserved candidate",
            "deferred recovery overwrote candidate"
        );
        let output = gwt_core::process::hidden_command(
            target
                .join("debug")
                .join(format!("gwtd{}", std::env::consts::EXE_SUFFIX)),
        )
        .output()
        .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            (
                String::from_utf8(output.stdout).unwrap().trim(),
                record.commands[2]
                    .nextest
                    .as_ref()
                    .map(|evidence| evidence.total_tests)
            ),
            ("operational", Some(1)),
            "verification must restore the attempt's artifact and retain prefixed Nextest evidence"
        );
        assert_eq!(
            crate::cli::verification_lease::effective_cargo_target(
                dir.path(),
                &record.commands[3].command,
                false
            )
            .unwrap(),
            Some(target)
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn gwtd_artifact_restoration_failure_is_recorded_after_passing_tests() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let expected_root = dunce::canonicalize(dir.path()).unwrap();
        let _target = ScopedEnvOverride::unset("CARGO_TARGET_DIR");
        let package = dir.path().join("crates/gwt");
        fs::create_dir_all(package.join("src")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/gwt\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            package.join("Cargo.toml"),
            "[package]\nname = \"gwt\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\
             [features]\ntest-gh-guard = []\n\
             [[bin]]\nname = \"gwtd\"\npath = \"src/bin/gwtd.rs\"\n",
        )
        .unwrap();
        // The library passes, but restoring the intentionally missing binary fails.
        fs::write(package.join("src/lib.rs"), "#[test] fn passes() {}\n").unwrap();

        let (record, transcript) = run_verification(
            dir.path(),
            "sess-artifact",
            &["cargo test -p gwt --all-features --lib".to_string()],
        )
        .unwrap();

        assert_eq!(record.commands[0].exit_code, 0, "{transcript}");
        assert_eq!(record.commands.len(), 2, "{transcript}");
        assert_eq!(
            crate::cli::verification_lease::effective_cargo_target(
                dir.path(),
                &record.commands[1].command,
                true
            )
            .unwrap(),
            Some(expected_root.join("target"))
        );
        assert_ne!(record.commands[1].exit_code, 0, "{transcript}");
        assert!(!record.all_passed, "{transcript}");
        let persisted = load(dir.path()).unwrap().unwrap();
        assert!(!persisted.commands[1].output_tail.is_empty());
        let recovery = restore_gwtd_after_deferral(
            dir.path(),
            "cargo test -p gwt --lib",
            &VerificationHost::Inherit,
            None,
        );
        assert!(
            recovery.contains("gwtd artifact restoration: failed"),
            "{recovery}"
        );
        assert!(
            recovery.contains("cargo build -p gwt --bin gwtd"),
            "{recovery}"
        );
        assert!(recovery.contains("gwtd.rs"), "{recovery}");
        assert_eq!(load(dir.path()).unwrap().unwrap(), persisted);
    }

    /// Issue #7319: after admission deferral, restoration runs
    /// `cargo build -p gwt --bin gwtd`. Windows refuses to delete a running
    /// `gwtd.exe` with os error 5. The holder must stay alive and the new
    /// executable must still be published.
    #[cfg(windows)]
    #[test]
    fn deferred_restoration_replaces_a_running_gwtd_image() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let _target_dir = ScopedEnvOverride::set("CARGO_TARGET_DIR", &target);
        let package = dir.path().join("crates/gwt");
        fs::create_dir_all(package.join("src/bin")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/gwt\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            package.join("Cargo.toml"),
            "[package]\nname = \"gwt\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\
             [features]\ntest-gh-guard = []\n\
             [[bin]]\nname = \"gwtd\"\npath = \"src/bin/gwtd.rs\"\n",
        )
        .unwrap();
        let source = package.join("src/bin/gwtd.rs");
        fs::write(
            &source,
            "fn main() {\n    \
             if std::env::args().any(|arg| arg == \"--hold\") {\n        \
             let mut byte = [0u8; 1];\n        \
             let _ = std::io::Read::read(&mut std::io::stdin(), &mut byte);\n    \
             }\n}\n",
        )
        .unwrap();
        let built = gwt_core::process::hidden_command("cargo")
            .args(["build", "-p", "gwt", "--bin", "gwtd", "--offline"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(built.success(), "fixture gwtd build failed");
        let exe = target.join("debug").join("gwtd.exe");
        struct HolderKill(std::process::Child);
        impl Drop for HolderKill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut holder = HolderKill(
            gwt_core::process::hidden_command(&exe)
                .arg("--hold")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        fs::write(&source, "fn main() { println!(\"operational\"); }\n").unwrap();

        let restored = restore_gwtd_after_deferral_cancellable(
            dir.path(),
            "cargo test -p gwt --bin gwtd",
            &VerificationHost::Inherit,
            None,
            None,
        );

        assert!(
            restored.contains("gwtd artifact restoration: restored"),
            "{restored}"
        );
        assert!(!restored.contains("os error 5"), "{restored}");
        assert!(holder.0.try_wait().unwrap().is_none(), "holder exited");
        let output = gwt_core::process::hidden_command(&exe).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            "operational"
        );
    }

    // Issue #5094 AC-2: fail-fast still restores the operational gwtd.
    #[test]
    fn raw_failure_still_runs_gwtd_artifact_restoration() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temporary = dunce::canonicalize(std::env::temp_dir()).unwrap();
        let dir = tempfile::tempdir_in(temporary).unwrap();
        let expected_root = dunce::canonicalize(dir.path()).unwrap();
        let _target = ScopedEnvOverride::unset("CARGO_TARGET_DIR");
        let candidate = dir
            .path()
            .join("target/debug")
            .join(format!("gwtd{}", std::env::consts::EXE_SUFFIX));
        fs::create_dir_all(candidate.parent().unwrap()).unwrap();
        fs::write(&candidate, "preserved candidate").unwrap();
        let package = dir.path().join("crates/gwt");
        fs::create_dir_all(package.join("src/bin")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/gwt\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            package.join("Cargo.toml"),
            "[package]\nname = \"gwt\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\
             [features]\ntest-gh-guard = []\n\
             [[bin]]\nname = \"gwtd\"\npath = \"src/bin/gwtd.rs\"\n",
        )
        .unwrap();
        fs::write(package.join("src/bin/gwtd.rs"), "fn main() {}\n").unwrap();
        fs::write(
            package.join("src/lib.rs"),
            "#[test] fn passes() {}\n#[test] fn fails() { panic!() }\n",
        )
        .unwrap();

        let (record, transcript) = run_verification(
            dir.path(),
            "sess-artifact-fail",
            &[
                "cargo test -p gwt --lib passes --target-dir 'first target'".to_string(),
                "cargo test -p gwt --lib fails --target-dir 'isolated target'".to_string(),
                "cargo test -p gwt --lib".to_string(),
                "git --version".to_string(),
            ],
        )
        .unwrap();

        assert_eq!(record.commands[0].exit_code, 0, "{transcript}");
        assert_ne!(record.commands[1].exit_code, 0, "{transcript}");
        assert_eq!(record.commands.len(), 4, "{transcript}");
        for (result, target) in record.commands[2..]
            .iter()
            .zip(["first target", "isolated target"])
        {
            assert_eq!(
                crate::cli::verification_lease::effective_cargo_target(
                    dir.path(),
                    &result.command,
                    true
                )
                .unwrap(),
                Some(expected_root.join(target))
            );
            assert_eq!(result.exit_code, 0, "{transcript}");
        }
        assert!(!record.all_passed, "{transcript}");
        assert_eq!(
            &record.skipped_after_failure[..2],
            &["cargo test -p gwt --lib", "git --version"]
        );
        assert!(
            fs::read(&candidate).unwrap() == b"preserved candidate",
            "unused target candidate was overwritten"
        );

        // A command-specific config may become unreadable after its test.
        // Restoration must reuse its target without re-reading that config.
        let config = dir.path().join("command-config.toml");
        fs::write(&config, "").unwrap();
        fs::write(
            package.join("src/lib.rs"),
            format!(
                "#[test] fn corrupts_config() {{ std::fs::write({config:?}, \"[\").unwrap(); panic!(); }}\n"
            ),
        )
        .unwrap();
        let command = "cargo test -p gwt --lib corrupts_config --config command-config.toml --target-dir 'failed target'".to_string();
        let (record, transcript) = run_verification(
            dir.path(),
            "sess-artifact-invalid-config",
            std::slice::from_ref(&command),
        )
        .unwrap();
        assert_eq!(record.commands.len(), 2, "{transcript}");
        assert_ne!(record.commands[0].exit_code, 0, "{transcript}");
        assert_eq!(record.commands[1].exit_code, 0, "{transcript}");
        assert!(!record.all_passed, "{transcript}");
        assert!(gwtd_artifact_restoration(dir.path(), &[command]).is_err());
        assert_eq!(
            load(dir.path()).unwrap().unwrap().record_id,
            record.record_id
        );
    }

    // Re-entered in child processes so this regression also runs on Windows.
    #[test]
    fn verification_output_holder_fixture() {
        let Ok(directory) = std::env::var("GWT_VERIFY_OUTPUT_HOLDER") else {
            return;
        };
        let directory = PathBuf::from(directory);
        if std::env::var_os("GWT_VERIFY_OUTPUT_GRANDCHILD").is_some() {
            fs::write(directory.join("holding"), "ready").unwrap();
            // test-hygiene: allow-wall-clock-deadline This grandchild is a separate process that is never told the test failed; the bound keeps it from orphaning.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            // test-hygiene: allow-wall-clock-deadline Self-termination of the output-holding grandchild when no release ever arrives.
            while !directory.join("release").exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            fs::write(directory.join("released"), "done").unwrap();
            return;
        }
        // Exit while the grandchild holds output. The runner owns its tree;
        // the parent test also has a release fallback for a broken runner.
        #[allow(clippy::zombie_processes)]
        let _grandchild = gwt_core::process::hidden_command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "cli::verification_record::tests::verification_output_holder_fixture",
                "--nocapture",
            ])
            .env("GWT_VERIFY_OUTPUT_GRANDCHILD", "1")
            .spawn()
            .unwrap();
        // test-hygiene: allow-wall-clock-deadline This fixture body runs in its own process and is never told the test failed; the bound keeps it from orphaning.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !directory.join("holding").exists() {
            assert!(
                // test-hygiene: allow-wall-clock-deadline Self-termination of the separate fixture process when its grandchild never starts.
                std::time::Instant::now() < deadline,
                "grandchild did not start"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        println!("direct child stdout");
        eprintln!("direct child stderr");
        std::process::exit(7);
    }

    #[test]
    fn verification_records_exit_while_grandchild_holds_output() {
        let directory = tempfile::tempdir().unwrap();
        let worktree = directory.path().to_path_buf();
        let executable = std::env::current_exe().unwrap();
        let command = format!(
            "GWT_VERIFY_OUTPUT_HOLDER='{}' '{}' --exact \
             cli::verification_record::tests::verification_output_holder_fixture --nocapture",
            worktree.display(),
            executable.display(),
        );
        let (sender, receiver) = std::sync::mpsc::channel();
        let runner = std::thread::spawn(move || {
            let result = run_verification(&worktree, "sess-output-holder", &[command]);
            let _ = sender.send(result);
        });
        // Release only AFTER observing completion (or the failure deadline).
        // Thus no sleep duration determines when the grandchild closes output.
        // test-hygiene: allow-wall-clock-deadline The bound is the contract: the grandchild self-releases after 60s, so an unbounded wait would pass a runner that waited for its EOF.
        let result = receiver.recv_timeout(std::time::Duration::from_secs(45));
        fs::write(directory.path().join("release"), "release").unwrap();
        runner.join().unwrap();
        // Successful completion reclaims the grandchild, so it need not
        // survive long enough to acknowledge the fallback release file.
        let (record, transcript) = result
            .expect("verification must finish without waiting for grandchild output EOF")
            .unwrap();
        assert_eq!(record.commands[0].exit_code, 7, "{transcript}");
        let persisted = load(directory.path()).unwrap().unwrap();
        assert_eq!(persisted.commands[0].exit_code, 7);
        assert!(persisted.commands[0]
            .output_tail
            .contains("direct child stdout"));
        assert!(persisted.commands[0]
            .output_tail
            .contains("direct child stderr"));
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

    /// Issue #4528 AC-2/AC-3: a command killed from outside (the #3566
    /// `exit -1`) is not a test failure. It is recorded and counted apart,
    /// while spawn failures — which also report `-1` — stay failures, and the
    /// run itself still does not pass.
    #[cfg(unix)]
    #[test]
    fn external_signal_termination_is_counted_apart_from_failure() {
        let dir = tempfile::tempdir().unwrap();
        let commands = [
            r#"sh -c "kill -TERM $$""#.to_string(),
            "false".to_string(),
            "definitely-not-a-real-binary-xyz".to_string(),
            "git --version".to_string(),
        ];
        let (record, transcript) = run_verification(dir.path(), "sess-signal", &commands).unwrap();

        assert!(!record.all_passed, "an interrupted run must never pass");
        assert_eq!(record.commands.len(), 1, "{transcript}");
        assert_eq!(record.skipped_after_failure, commands[1..]);
        assert_eq!(record.commands[0].exit_code, -1);
        assert_eq!(record.commands[0].terminated_by_signal, Some(15));
        // Fail-fast stops this matrix; observe the other outcome types in
        // independent runs without weakening their accounting assertions.
        let mut results = record.commands.clone();
        for command in &commands[1..] {
            let independent_dir = tempfile::tempdir().unwrap();
            let (independent, output) = run_verification(
                independent_dir.path(),
                "sess-single-outcome",
                std::slice::from_ref(command),
            )
            .unwrap();
            assert_eq!(independent.commands.len(), 1, "{output}");
            results.extend(independent.commands.iter().cloned());
        }
        assert_eq!(results[1].terminated_by_signal, None);
        assert_eq!(results[2].exit_code, -1);
        assert_eq!(results[2].terminated_by_signal, None);
        assert!(
            transcript.contains("exit: -1 (terminated by external signal 15)"),
            "{transcript}"
        );
        let counts = RunOutcomeCounts::of(&results);
        assert_eq!(
            (counts.passed, counts.failed, counts.interrupted),
            (1, 2, 1)
        );
        let persisted = load(dir.path()).unwrap().unwrap();
        assert_eq!(persisted.commands[0].terminated_by_signal, Some(15));
        assert!(integrity_ok(&persisted));
    }

    #[test]
    fn run_status_separates_interruption_from_failure() {
        let result = |exit_code, terminated_by_signal| VerificationCommandResult {
            admission: None,
            measurement: None,
            command: "cmd".to_string(),
            exit_code,
            output_tail: String::new(),
            output_streams: Vec::new(),
            headed_e2e: None,
            nextest: None,
            terminated_by_signal,
        };
        let interrupted = [result(0, None), result(-1, Some(9))];
        let mixed = [result(1, None), result(-1, Some(9))];

        assert_eq!(run_status_label(true, false, false, &interrupted), "PASS");
        assert_eq!(
            run_status_label(true, true, false, &interrupted),
            "PLAN_NOT_COVERED"
        );
        assert_eq!(run_status_label(false, false, true, &mixed), "QUARANTINED");
        assert_eq!(
            run_status_label(false, false, false, &interrupted),
            "INTERRUPTED"
        );
        assert_eq!(run_status_label(false, false, false, &mixed), "FAIL");
        assert_eq!(
            RunOutcomeCounts::of(&mixed).summary(),
            "verify: outcome — 0 passed, 1 failed, 1 interrupted by external signal\n"
        );
    }

    #[test]
    fn performance_environment_is_not_reported_as_a_product_failure() {
        let result: VerificationCommandResult = serde_json::from_value(serde_json::json!({
            "command": "GWT_VERIFY_PERFORMANCE=1 git --version",
            "exit_code": 125,
            "measurement": {
                "status": "environment_incompatible",
                "reason": "ancestor Job remains capped at 8%",
                "admission_wait_ms": 100,
                "cap_relief_wait_ms": 15000,
                "raw_exit_code": null,
                "targets": []
            }
        }))
        .unwrap();
        assert_eq!(
            run_status_label(false, false, false, std::slice::from_ref(&result)),
            "ENVIRONMENT_INCOMPATIBLE"
        );
        assert_eq!(RunOutcomeCounts::of(&[result]).failed, 0);
    }

    #[test]
    fn performance_commands_persist_pid_and_environment_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(dir.path().join("home"));
        let command = "GWT_VERIFY_PERFORMANCE=1 git --version".to_string();
        let (record, _) = run_verification(dir.path(), "sess-measurement", &[command]).unwrap();
        let value = serde_json::to_value(&record.commands[0]).unwrap();
        let measurement = &value["measurement"];
        assert!(measurement.is_object(), "{value}");
        assert!(measurement["cap_relief_wait_ms"].is_u64());
        assert!(measurement["admission_wait_ms"].is_u64());
        assert_eq!(measurement["targets"][0]["pid"], std::process::id());
        assert!(measurement["targets"][0]["cpu_time_ms"].is_u64());
        assert!(measurement["targets"][0]["job_caps"].is_array());
        #[cfg(not(windows))]
        assert!(
            record.all_passed,
            "an uncapped performance command must remain valid"
        );
        let saved = load(dir.path()).unwrap().unwrap();
        assert!(integrity_ok(&saved));
        assert_eq!(serde_json::to_value(&saved.commands[0]).unwrap(), value);
    }

    /// Issue #4528 AC-1/AC-3: the lease a heavy run was admitted under is part
    /// of the integrity-covered record, and a light run records none.
    #[test]
    fn run_record_keeps_the_admitting_lease_id() {
        let dir = tempfile::tempdir().unwrap();
        let (record, _) = run_verification_inner(
            dir.path(),
            "sess-lease",
            &["git --version".to_string()],
            None,
            &[],
            RunOptions {
                lease_id: Some("lease-4528".to_string()),
                ..RunOptions::default()
            },
            || {},
        )
        .unwrap();
        assert_eq!(record.lease_id.as_deref(), Some("lease-4528"));
        let persisted = load(dir.path()).unwrap().unwrap();
        assert_eq!(persisted.lease_id.as_deref(), Some("lease-4528"));
        assert!(integrity_ok(&persisted));

        let (light, _) =
            run_verification(dir.path(), "sess-lease", &["git --version".to_string()]).unwrap();
        assert_eq!(light.lease_id, None);
        let serialized = serde_json::to_value(&light).unwrap();
        assert!(serialized.get("lease_id").is_none(), "{serialized}");
    }

    #[test]
    fn spawn_failure_output_is_bounded_and_sanitized() {
        let dir = tempfile::tempdir().unwrap();
        let secret = "ghp_abcdef0123456789abcdef";
        let command = format!(
            "definitely-not-real-{}-{secret}\u{7}",
            "x".repeat(OUTPUT_TAIL_LIMIT * 2)
        );

        let (record, _) = run_verification(dir.path(), "sess-spawn", &[command]).unwrap();

        assert_eq!(record.commands[0].exit_code, -1);
        let output_tail = &record.commands[0].output_tail;
        assert!(
            output_tail.len() <= OUTPUT_TAIL_LIMIT + 64,
            "spawn output exceeded the tail budget: {} bytes",
            output_tail.len()
        );
        assert!(!output_tail.contains(secret), "{output_tail}");
        assert!(
            output_tail
                .chars()
                .all(|ch| !ch.is_control() || matches!(ch, '\n' | '\t')),
            "{output_tail:?}"
        );
    }

    #[test]
    fn record_roundtrips_and_missing_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()).unwrap(), None);
        let record = VerificationRunRecord::from(VerificationRunData {
            format_version: Some(1),
            continuation: None,
            lifecycle: None,
            record_id: "vrr-test".to_string(),
            user_verification_result: None,
            session_id: "sess-1".to_string(),
            owner_number: Some(3248),
            execution_binding: None,
            lease_id: None,
            worktree_fingerprint: "abc".to_string(),
            verified_head: None,
            driver: None,
            commands: vec![VerificationCommandResult {
                admission: None,
                measurement: None,
                headed_e2e: None,
                nextest: None,
                terminated_by_signal: None,
                command: "git --version".to_string(),
                exit_code: 0,
                output_tail: String::new(),
                output_streams: Vec::new(),
            }],
            all_passed: true,
            quarantined_failures: Vec::new(),
            adjudications: Vec::new(),
            started_at: Some(UtcTimestamp::now()),
            created_at: UtcTimestamp::now(),
            plan_covered: true,
            planned_missing: Vec::new(),
            skipped_after_failure: Vec::new(),
            verification_plan_hash: String::new(),
            verification_plan_snapshot: None,
            plan_derived: false,
            content_hash: String::new(),
        });
        save(dir.path(), &record).unwrap();
        let loaded = load(dir.path()).unwrap().unwrap();
        assert!(integrity_ok(&loaded));
        assert!(!loaded.content_hash.is_empty());
        let mut normalized = loaded.clone();
        normalized.content_hash = String::new();
        assert_eq!(normalized, record);
    }

    // T-110: verify.run executes real commands, records exit codes, and the
    /// SPEC #4093 AC-11 (Issue #3850): the live GitHub opt-in set in the
    /// operator's shell must not reach the `cargo test` child, whose fixtures
    /// rely on the gh guard failing closed. The child re-enters this test
    /// binary and checks its own environment. Issue #4878: autonomous launch
    /// markers must not misclassify a manual fixture in that child either.
    #[test]
    fn verify_run_strips_live_gh_opt_in_from_test_child_and_warns_once() {
        const CHILD_PROBE: &str = "GWT_VERIFY_LIVE_GH_CHILD_PROBE";
        const TEST_NAME: &str =
            "cli::verification_record::tests::verify_run_strips_live_gh_opt_in_from_test_child_and_warns_once";

        if std::env::var_os(CHILD_PROBE).is_some() {
            assert!(
                std::env::var_os("GWT_ALLOW_REAL_GH").is_none(),
                "verify.run must not expose its live GitHub opt-in to a test child"
            );
            assert_eq!(std::env::var("GCM_INTERACTIVE").as_deref(), Ok("never"));
            for key in ["GWT_AUTONOMOUS_EXECUTION", "GWT_AUTONOMOUS_ISSUE"] {
                assert!(std::env::var_os(key).is_none(), "inherited {key}");
            }
            assert!(autonomous_confirmation_refusal(None, "confirmed").is_none());
            return;
        }
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let current_exe = std::env::current_exe().unwrap();
        let command = format!(
            r#""{}" --exact {TEST_NAME} --nocapture"#,
            current_exe.display()
        );
        let _probe = ScopedEnvOverride::set(CHILD_PROBE, "1");
        let _allow_live = ScopedEnvOverride::set("GWT_ALLOW_REAL_GH", "1");
        let _autonomous = ScopedEnvOverride::set("GWT_AUTONOMOUS_EXECUTION", "1");
        let _issue = ScopedEnvOverride::set("GWT_AUTONOMOUS_ISSUE", "4878");
        let _interactive = ScopedEnvOverride::set("GCM_INTERACTIVE", "true");

        let (record, transcript) = run_verification(dir.path(), "sess-env", &[command]).unwrap();

        assert!(record.all_passed, "{transcript}");
        assert_eq!(
            gwt_core::env::var("GWT_AUTONOMOUS_EXECUTION").as_deref(),
            Ok("1")
        );
        assert_eq!(
            gwt_core::env::var("GWT_AUTONOMOUS_ISSUE").as_deref(),
            Ok("4878")
        );
        assert_eq!(gwt_core::env::var("GCM_INTERACTIVE").as_deref(), Ok("true"));
        assert_eq!(
            transcript.matches("GWT_ALLOW_REAL_GH").count(),
            1,
            "one warning names the ignored opt-in: {transcript}"
        );
        assert_eq!(
            gwt_core::env::var_os("GWT_ALLOW_REAL_GH").as_deref(),
            Some("1".as_ref()),
            "the operator's own environment is left alone"
        );
    }

    // #4182 AC-7 / AC-11: the child environment is one declared contract,
    // not a pile of per-symptom patches at the spawn site. Pinning the list
    // here is what makes a future omission visible before a Windows host
    // hangs on it again.
    #[test]
    fn verify_run_child_environment_contract_is_declared_in_one_place() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _parameters = ScopedEnvOverride::unset("GIT_CONFIG_PARAMETERS");
        let _autonomous = ScopedEnvOverride::set("GWT_AUTONOMOUS_EXECUTION", "1");
        let _issue = ScopedEnvOverride::set("GWT_AUTONOMOUS_ISSUE", "4878");
        assert_eq!(
            child_environment_contract()
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                ("GWT_ALLOW_REAL_GH", None),
                ("GWT_AUTONOMOUS_EXECUTION", None),
                ("GWT_AUTONOMOUS_ISSUE", None),
                ("GIT_TERMINAL_PROMPT", Some("0")),
                ("GIT_ASKPASS", Some("")),
                ("GCM_INTERACTIVE", Some("never")),
                ("GIT_CONFIG_PARAMETERS", Some("'credential.helper='")),
            ],
            "the verify.run child environment contract changed — update #4182's rationale with it"
        );
        // The daemon gets a complete environment from the same contract.
        for key in ["GWT_AUTONOMOUS_EXECUTION", "GWT_AUTONOMOUS_ISSUE"] {
            assert!(!resolved_child_environment(false)
                .iter()
                .any(|(existing, _)| existing == key));
        }

        // #4255: the daemon's explicit environment must preserve PATH too.
        // The original Windows NotFound came from parallel tests replacing
        // process-global PATH, fixed by process isolation in #4750.
        let path = std::env::var("PATH").expect("test host PATH");
        for isolated_baseline in [false, true] {
            let environment = resolved_child_environment(isolated_baseline);
            let inherited_path = environment
                .iter()
                .find(|(key, _)| {
                    if cfg!(windows) {
                        key.eq_ignore_ascii_case("PATH")
                    } else {
                        key == "PATH"
                    }
                })
                .map(|(_, value)| value);
            assert_eq!(inherited_path, Some(&path));
        }

        // Resolve Git inside the child, so Windows' parent-side executable
        // lookup cannot hide a missing child PATH.
        #[cfg(windows)]
        let command = "cmd /d /c git --version";
        #[cfg(not(windows))]
        let command = "/bin/sh -c 'git --version'";
        let dir = tempfile::tempdir().unwrap();
        let (code, signal, output, _) = execute_command_with_isolation(
            dir.path(),
            command,
            false,
            None,
            &VerificationHost::Inherit,
            None,
        )
        .unwrap();
        assert_eq!(code, 0, "{output}");
        assert_eq!(signal, None, "{output}");
        assert!(output.contains("git version "), "{output}");
    }

    // #4182 AC-7: a test that fetches an unreachable remote makes Windows'
    // `git-credential-manager` prompt for input on a child with no console,
    // and the whole run blocks there forever while holding the host-wide
    // verification lease. CI never sees it because GitHub's runners set this
    // variable for every step; verify.run has to do the same.
    #[test]
    fn verify_run_child_cannot_be_blocked_by_a_git_credential_prompt() {
        let mut process = gwt_core::process::hidden_command("git");
        apply_child_environment_contract(&mut process);
        let terminal_prompt = process
            .get_envs()
            .find(|(key, _)| *key == std::ffi::OsStr::new("GIT_TERMINAL_PROMPT"))
            .map(|(_, value)| value);
        assert_eq!(
            terminal_prompt,
            Some(Some(std::ffi::OsStr::new("0"))),
            "verify.run children must never be able to open a credential prompt"
        );
        assert_eq!(
            process
                .get_envs()
                .find(|(key, _)| *key == std::ffi::OsStr::new("GCM_INTERACTIVE"))
                .map(|(_, value)| value),
            Some(Some(std::ffi::OsStr::new("never"))),
            "credential manager must fail instead of opening a GUI or TTY prompt"
        );
        assert!(resolved_child_environment(false)
            .contains(&("GCM_INTERACTIVE".to_string(), "never".to_string())));
    }

    #[test]
    fn verify_run_fake_remote_fetch_fails_without_invoking_credentials() {
        use std::io::{Read, Write};

        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("helper-invoked");
        let askpass_marker = dir.path().join("askpass-invoked");
        let askpass = dir.path().join("fixture-askpass");
        fs::write(
            &askpass,
            format!(
                "#!/bin/sh\necho invoked > '{}'\n",
                askpass_marker.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&askpass, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let _askpass = ScopedEnvOverride::set("GIT_ASKPASS", &askpass);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(gwt_core::deadline_budget::HANG_GUARD))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                assert_eq!(stream.read(&mut byte).unwrap(), 1);
                request.push(byte[0]);
            }
            stream
                .write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        assert!(gwt_core::process::hidden_command("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success());
        // A helper that records its invocation without risking a real prompt.
        let helper = format!(
            "!echo invoked > '{}'",
            marker.to_string_lossy().replace('\\', "/")
        );
        // Git -c settings inherited through hooks outrank GIT_CONFIG_COUNT.
        let _parameters = ScopedEnvOverride::set(
            "GIT_CONFIG_PARAMETERS",
            format!(
                "'credential.helper={}'",
                helper.replace('\\', "\\\\").replace('\'', "'\\''")
            ),
        );
        assert!(gwt_core::process::hidden_command("git")
            .args(["config", "credential.helper", &helper])
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success());
        let command = format!("git -c http.proxy= fetch http://{address}/missing.git");
        let mut process = gwt_core::process::hidden_command("git");
        apply_child_environment_contract(&mut process);
        process
            .args([
                "-c",
                "http.proxy=",
                "fetch",
                &format!("http://{address}/missing.git"),
            ])
            .current_dir(dir.path());
        let result = execute_inherited_command(
            &mut process,
            dir.path(),
            &command,
            Some(std::time::Duration::from_secs(30)),
            None,
            None,
            std::time::Instant::now,
        );
        // Wake accept if Git failed before connecting; the request assertion
        // then reports that failure instead of leaving the fixture waiting.
        let _ = std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(1));
        server.join().unwrap();
        let (exit_code, signal, transcript, _) = result.unwrap();
        assert_ne!(exit_code, 0, "{transcript}");
        assert_eq!(signal, None, "{transcript}");
        assert!(
            transcript.contains("terminal prompts disabled"),
            "{transcript}"
        );
        assert!(!transcript.contains("timed out"), "{transcript}");
        assert!(
            !marker.exists(),
            "credential helper was invoked: {transcript}"
        );
        assert!(
            !askpass_marker.exists(),
            "inherited askpass was invoked: {transcript}"
        );
    }

    // record is written even when a command fails.
    #[test]
    fn run_verification_records_pass_and_fail() {
        let dir = tempfile::tempdir().unwrap();
        // The documented recovery for unreadable verification evidence is
        // rerunning verify.run; retry admission must preserve that contract.
        crate::cli::trusted_store::write_with_mirror(
            dir.path(),
            "verification-run.json",
            &state_path(dir.path()),
            b"not-json",
        )
        .unwrap();
        assert_eq!(load(dir.path()).unwrap_err().kind(), ErrorKind::InvalidData);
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

    // Issue #5094: a raw FAIL already settles the run as non-PASS, so later
    // commands must neither wait for admission nor occupy a host slot.
    #[test]
    fn raw_failure_stops_admitting_and_running_later_commands() {
        let dir = tempfile::tempdir().unwrap();
        let commands = vec![
            "git --version".to_string(),
            "git definitely-not-a-subcommand".to_string(),
            "git --exec-path".to_string(),
        ];
        let mut admitted = Vec::new();
        let mut admit = |command: &str, _: &VerificationHost| {
            admitted.push(command.to_string());
            Ok(None)
        };
        let (record, transcript) = run_verification_inner(
            dir.path(),
            "sess-fail-fast",
            &commands,
            None,
            &[],
            RunOptions {
                admit_command: Some(&mut admit),
                ..RunOptions::default()
            },
            || {},
        )
        .unwrap();
        assert_eq!(admitted, commands[..2].to_vec());
        assert_eq!(record.commands.len(), 2, "{transcript}");
        assert!(!record.all_passed);
        assert_eq!(record.skipped_after_failure, vec!["git --exec-path"]);
        assert!(
            transcript.contains("skipped after raw FAIL"),
            "{transcript}"
        );
        assert!(integrity_ok(&load(dir.path()).unwrap().unwrap()));
    }

    // Issue #5094 AC-3: Board adjudication of the failing command cannot turn
    // a truncated matrix into Ready evidence; the skipped commands never ran.
    #[test]
    fn truncated_run_is_rejected_even_with_adjudication() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let command = "git definitely-not-a-subcommand".to_string();
        let (record, _) = plan_and_run(
            dir.path(),
            "sess-truncated",
            &[command.clone(), "git --version".to_string()],
        );
        let decision = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "PM",
            gwt_core::coordination::BoardEntryKind::Decision,
            format!(
                "Verification record: {}\nFailing command: {command}\nReason: unrelated known failure",
                record.record_id
            ),
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        let decision_id = decision.id.clone();
        gwt_core::coordination::post_entry(dir.path(), decision).unwrap();
        run_verify_cli_as(
            dir.path(),
            "sess-truncated",
            VerifyCommand::Adjudicate {
                record_id: record.record_id.clone(),
                command,
                board_entry_id: decision_id,
            },
        )
        .expect("attach Board decision");
        assert_eq!(
            evaluate_pr_ready_evidence(dir.path(), "sess-truncated", None),
            Err(EvidenceStatus::Failing)
        );
    }

    #[test]
    fn diagnostic_mirror_failure_does_not_reverse_the_recorded_outcome() {
        let dir = tempfile::tempdir().unwrap();
        // An unwritable diagnostic destination cannot invalidate a successful
        // authoritative write or turn the CLI result into a different verdict.
        fs::create_dir_all(dir.path().join(".gwt/tmp/verify-run.json")).unwrap();
        let (record, _) = run_verification(dir.path(), "sess-1", &["git --version".into()])
            .expect("diagnostic mirror is best effort");
        assert!(record.all_passed);
        assert_eq!(load(dir.path()).unwrap().unwrap(), record);
    }

    #[test]
    fn an_older_runner_cannot_overwrite_a_replacement_record() {
        let dir = tempfile::tempdir().unwrap();
        let replacement = passing_record("replacement", "no-git");
        let result = run_verification_inner(
            dir.path(),
            "sess-1",
            &["git --version".into()],
            None,
            &[],
            RunOptions::default(),
            || save(dir.path(), &replacement).unwrap(),
        );
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("replaced or interrupted"));
        assert_eq!(
            load(dir.path()).unwrap().unwrap().record_id,
            replacement.record_id
        );
    }

    // Issue #3841 / SPEC #3248 FR-036/FR-053: typed quarantine evidence is
    // part of the integrity-protected Run Record. Unknown JSON fields being
    // silently dropped would turn the policy into handwritten prose.
    #[test]
    fn typed_quarantined_failure_roundtrips_without_rewriting_raw_failure() {
        let mut value = serde_json::to_value(passing_record("sess-quarantine", "fingerprint"))
            .expect("serialize fixture");
        value["commands"][0]["exit_code"] = serde_json::json!(1);
        value["commands"][0]["output_tail"] =
            serde_json::json!("failures:\n    app_runtime::tests::bounded_sync\n\ntest result: FAILED. 0 passed; 1 failed");
        value["all_passed"] = serde_json::json!(false);
        value["quarantined_failures"] = serde_json::json!([{
            "failed_command": "git --version",
            "test_identity": "app_runtime::tests::bounded_sync",
            "owner_issue": 3755,
            "head_sha": "head-sha",
            "merge_base_sha": "base-sha",
            "baseline_command": "cargo test -p gwt app_runtime::tests::bounded_sync -- --exact",
            "baseline_exit_code": 0,
            "baseline_result_line": "test app_runtime::tests::bounded_sync ... ok",
            "pr_number": 3854,
            "pr_reference": {
                "kind": "comment",
                "comment_id": 99,
                "marker": "gwt-verification-quarantine:v1 test=app_runtime::tests::bounded_sync owner=#3755"
            }
        }]);

        let record: VerificationRunRecord =
            serde_json::from_value(value).expect("typed record must deserialize");
        let roundtrip = serde_json::to_value(record).expect("typed record must serialize");
        assert_eq!(roundtrip["all_passed"], serde_json::json!(false));
        assert_eq!(roundtrip["commands"][0]["exit_code"], serde_json::json!(1));
        assert_eq!(
            roundtrip["quarantined_failures"][0]["owner_issue"],
            serde_json::json!(3755),
            "typed quarantine evidence was discarded from the run record"
        );
    }

    #[test]
    fn adjudication_attaches_exact_board_decision_without_changing_raw_failure() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let command = "git definitely-not-a-subcommand".to_string();
        let (record, _) = plan_and_run(
            dir.path(),
            "sess-adjudicate",
            std::slice::from_ref(&command),
        );
        assert!(!record.all_passed);

        let decision = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "PM",
            gwt_core::coordination::BoardEntryKind::Decision,
            format!(
                "Verification record: {}\nFailing command: {command}\nReason: unrelated known failure",
                record.record_id
            ),
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        let decision_id = decision.id.clone();

        let wrong_kind = gwt_core::coordination::BoardEntry::new(
            gwt_core::coordination::AuthorKind::Agent,
            "PM",
            gwt_core::coordination::BoardEntryKind::Status,
            decision.body.clone(),
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        let wrong_kind_id = wrong_kind.id.clone();
        gwt_core::coordination::post_entry(dir.path(), wrong_kind).unwrap();
        let error = run_verify_cli_as(
            dir.path(),
            "sess-adjudicate",
            VerifyCommand::Adjudicate {
                record_id: record.record_id.clone(),
                command: command.clone(),
                board_entry_id: wrong_kind_id,
            },
        )
        .expect_err("non-decision Board entry must fail closed");
        assert!(error.to_string().contains("kind=decision"), "{error}");

        gwt_core::coordination::post_entry(dir.path(), decision).unwrap();

        let (code, output) = run_verify_cli_as(
            dir.path(),
            "sess-adjudicate",
            VerifyCommand::Adjudicate {
                record_id: record.record_id.clone(),
                command: command.clone(),
                board_entry_id: decision_id.clone(),
            },
        )
        .expect("attach Board decision");
        assert_eq!(code, 0, "{output}");

        let attached = load(dir.path()).unwrap().unwrap();
        assert!(
            !attached.all_passed,
            "raw verification result must stay failing"
        );
        assert!(integrity_ok(&attached));
        assert_eq!(
            attached.adjudications,
            vec![VerificationAdjudicationRef {
                board_entry_id: decision_id,
                command,
                attached_at: attached.adjudications[0].attached_at,
            }]
        );
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-adjudicate", None),
            EvidenceStatus::Failing,
            "completion/recovery evidence must ignore PR-only adjudication"
        );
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
                // Held until both writers returned; a dropped sender also releases.
                let _ = release_rx.recv();
                Ok(())
            })
            .unwrap();
        });
        acquired_rx.recv().unwrap();

        let plan_result = save_plan(
            dir.path(),
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-1".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec!["git --version".to_string()],
                derived: true,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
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

    // Issue #3841: raw command failure remains visible, while a completely
    // typed owner/base/PR disposition receives its own delivery status.
    #[test]
    fn typed_quarantine_is_distinct_from_raw_pass_and_plain_failure() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname='quarantine-target-fixture'\nversion='0.0.0'\n[lib]\npath='lib.rs'\n",
        )
        .unwrap();
        fs::write(dir.path().join("lib.rs"), "").unwrap();
        let test_identity = "app_runtime::tests::bounded_sync";
        let command = "cargo test -p definitely-missing-package --lib".to_string();
        let baseline_command = format!("{command} {test_identity} -- --exact");
        let (mut record, _) = plan_and_run(
            dir.path(),
            "sess-quarantine",
            std::slice::from_ref(&command),
        );
        assert!(!record.all_passed);
        record.commands[0].output_tail =
            format!("failures:\n    {test_identity}\n\ntest result: FAILED. 0 passed; 1 failed");
        record.quarantined_failures = vec![TypedQuarantinedFailure {
            failed_command: command.clone(),
            test_identity: test_identity.to_string(),
            owner_issue: 3755,
            head_sha: "head-sha".to_string(),
            merge_base_sha: "base-sha".to_string(),
            baseline_command: baseline_command.clone(),
            baseline_exit_code: 0,
            baseline_result_line:
                "test app_runtime::tests::bounded_sync ... ok".to_string(),
            pr_number: 3854,
            pr_reference: PrQuarantineReference {
                kind: PrQuarantineReferenceKind::Comment,
                comment_id: Some(99),
                marker: "gwt-verification-quarantine:v1 test=app_runtime::tests::bounded_sync owner=#3755"
                    .to_string(),
            },
        }];
        let mut plan = load_plan(dir.path()).unwrap().unwrap();
        plan.quarantines = vec![VerificationQuarantineRequest {
            failed_command: command,
            test_identity: test_identity.to_string(),
            baseline_command,
            owner_issue: 3755,
            pr_number: 3854,
        }];
        save_plan(dir.path(), &plan).unwrap();
        let plan = load_plan(dir.path()).unwrap().unwrap();
        record.verification_plan_hash = plan.content_hash.clone();
        record.verification_plan_snapshot = Some(plan);
        record.content_hash.clear();
        save(dir.path(), &record).unwrap();

        let status = evaluate_evidence(dir.path(), "sess-quarantine", None);
        assert_eq!(
            status.describe(),
            "verification evidence is fresh with typed quarantined failures",
            "typed quarantine must not be collapsed into raw PASS or plain failure: {status:?}"
        );

        let plan = load_plan(dir.path()).unwrap().unwrap();
        let mut hashless = load(dir.path()).unwrap().unwrap();
        hashless.content_hash.clear();
        assert_eq!(
            evaluate_evidence_snapshot(dir.path(), "sess-quarantine", None, Some(&plan), &hashless,),
            EvidenceStatus::Tampered,
            "typed quarantine must never inherit the legacy hashless compatibility path"
        );
    }

    /// Issue #7326 (#6210): a known flake must be quarantinable before the
    /// first Ready PR exists. The request omits `pr_number`, the marker is
    /// bound to the PR create body, and every later gate re-reads the real PR.
    #[test]
    fn first_pr_typed_quarantine_binds_to_the_create_body_then_the_created_pr() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname='quarantine-target-fixture'\nversion='0.0.0'\n[lib]\npath='lib.rs'\n",
        )
        .unwrap();
        fs::write(dir.path().join("lib.rs"), "").unwrap();
        let test_identity = "app_runtime::tests::bounded_sync";
        let command = "cargo test -p definitely-missing-package --lib".to_string();
        let baseline_command = format!("{command} {test_identity} -- --exact");
        let request: VerificationQuarantineRequest = serde_json::from_value(serde_json::json!({
            "failed_command": command,
            "test_identity": test_identity,
            "baseline_command": baseline_command,
            "owner_issue": 3755,
        }))
        .expect("pr_number may be omitted before the first PR exists");
        assert_eq!(request.pr_number, 0);
        assert!(request.validate().is_ok());

        // Preparation needs only the owner Issue; no PR context is fetched.
        let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
        env.client.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: IssueNumber(3755),
            title: "Flaky bounded sync".to_string(),
            body: String::new(),
            labels: Vec::new(),
            state: gwt_github::IssueState::Open,
            updated_at: gwt_github::client::UpdatedAt::new("2026-09-01T00:00:00Z"),
            comments: Vec::new(),
        });
        let (mut plan_record, _) =
            plan_and_run(dir.path(), "sess-first-pr", std::slice::from_ref(&command));
        let mut plan = load_plan(dir.path()).unwrap().unwrap();
        plan.quarantines = vec![request.clone()];
        save_plan(dir.path(), &plan).unwrap();
        let plan = load_plan(dir.path()).unwrap().unwrap();
        let (prepared, diagnostics) = prepare_quarantine_requests(&mut env, Some(&plan));
        assert_eq!(prepared.len(), 1, "{diagnostics}");
        let marker = quarantine_marker(test_identity, 3755);
        assert_eq!(
            prepared[0].pr_reference,
            PrQuarantineReference {
                kind: PrQuarantineReferenceKind::CreateBody,
                comment_id: None,
                marker: marker.clone(),
            }
        );

        plan_record.commands[0].output_tail =
            format!("failures:\n    {test_identity}\n\ntest result: FAILED. 0 passed; 1 failed");
        plan_record.quarantined_failures = vec![TypedQuarantinedFailure {
            failed_command: command.clone(),
            test_identity: test_identity.to_string(),
            owner_issue: 3755,
            head_sha: "head-sha".to_string(),
            merge_base_sha: "base-sha".to_string(),
            baseline_command,
            baseline_exit_code: 0,
            baseline_result_line: format!("test {test_identity} ... ok"),
            pr_number: 0,
            pr_reference: prepared[0].pr_reference.clone(),
        }];
        plan_record.verification_plan_hash = plan.content_hash.clone();
        plan_record.verification_plan_snapshot = Some(plan);
        save(dir.path(), &plan_record).unwrap();
        let record = load(dir.path()).unwrap().unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-first-pr", None),
            EvidenceStatus::FreshWithQuarantine
        );

        // pr.create: the submitted body must carry the exact typed marker.
        let refusal = pr_create_quarantine_refusal(
            dir.path(),
            "sess-first-pr",
            &record,
            "User Verification Result: n/a (autonomous)\n",
        )
        .expect("a create body without the marker must refuse");
        assert!(refusal.contains(&marker), "{refusal}");
        assert_eq!(
            pr_create_quarantine_refusal(
                dir.path(),
                "sess-first-pr",
                &record,
                &format!("## Verification\n<!-- {marker} -->\n"),
            ),
            None
        );

        // After creation the marker is re-read from the real PR.
        assert!(validate_current_quarantine_references(&mut env, &record, None).is_err());
        env.pr_quarantine_contexts.insert(
            7,
            crate::cli::pr::PrQuarantineContext {
                number: 7,
                body: "edited away".to_string(),
                comments: Vec::new(),
            },
        );
        assert!(validate_current_quarantine_references(&mut env, &record, Some(7)).is_err());
        env.pr_quarantine_contexts.get_mut(&7).unwrap().body = format!("<!-- {marker} -->");
        assert_eq!(
            validate_current_quarantine_references(&mut env, &record, Some(7)),
            Ok(())
        );
    }

    #[test]
    fn pr_quarantine_reference_requires_exact_body_or_durable_comment_marker() {
        let marker = quarantine_marker("app_runtime::tests::bounded_sync", 3755);
        let body = crate::cli::pr::PrQuarantineContext {
            number: 3854,
            body: format!("## Verification\n<!-- {marker} -->"),
            comments: Vec::new(),
        };
        assert_eq!(
            find_pr_quarantine_reference(&body, "app_runtime::tests::bounded_sync", 3755),
            Some(PrQuarantineReference {
                kind: PrQuarantineReferenceKind::Body,
                comment_id: None,
                marker: marker.clone(),
            })
        );

        let comment = crate::cli::pr::PrQuarantineContext {
            number: 3854,
            body: String::new(),
            comments: vec![crate::cli::pr::PrQuarantineComment {
                id: 99,
                body: marker.clone(),
            }],
        };
        assert!(matches!(
            find_pr_quarantine_reference(&comment, "app_runtime::tests::bounded_sync", 3755),
            Some(PrQuarantineReference {
                kind: PrQuarantineReferenceKind::Comment,
                comment_id: Some(99),
                ..
            })
        ));

        let prose = crate::cli::pr::PrQuarantineContext {
            number: 3854,
            body: format!("Quarantine {marker} because PM approved it."),
            comments: Vec::new(),
        };
        assert_eq!(
            find_pr_quarantine_reference(&prose, "app_runtime::tests::bounded_sync", 3755),
            None,
            "free-form prose must not satisfy the machine marker contract"
        );
    }

    #[test]
    fn current_pr_validation_requires_the_recorded_durable_reference() {
        let marker = quarantine_marker("app_runtime::tests::bounded_sync", 3755);
        let mut record = passing_record("sess", "fingerprint");
        record.all_passed = false;
        record.quarantined_failures = vec![TypedQuarantinedFailure {
            failed_command: "cargo test -p gwt --all-features --lib".to_string(),
            test_identity: "app_runtime::tests::bounded_sync".to_string(),
            owner_issue: 3755,
            head_sha: "head".to_string(),
            merge_base_sha: "base".to_string(),
            baseline_command:
                "cargo test -p gwt --all-features --lib app_runtime::tests::bounded_sync -- --exact"
                    .to_string(),
            baseline_exit_code: 0,
            baseline_result_line: "test app_runtime::tests::bounded_sync ... ok".to_string(),
            pr_number: 3854,
            pr_reference: PrQuarantineReference {
                kind: PrQuarantineReferenceKind::Comment,
                comment_id: Some(99),
                marker: marker.clone(),
            },
        }];
        let mut env = crate::cli::TestEnv::new(std::path::PathBuf::from("."));
        env.pr_quarantine_contexts.insert(
            3854,
            crate::cli::pr::PrQuarantineContext {
                number: 3854,
                body: marker.clone(),
                comments: vec![crate::cli::pr::PrQuarantineComment {
                    id: 99,
                    body: marker.clone(),
                }],
            },
        );
        assert!(validate_current_quarantine_references(&mut env, &record, Some(3854)).is_ok());

        env.pr_quarantine_contexts.get_mut(&3854).unwrap().comments[0]
            .body
            .clear();
        assert!(
            validate_current_quarantine_references(&mut env, &record, Some(3854)).is_err(),
            "a new body marker must not replace the recorded durable comment reference"
        );
        assert!(validate_current_quarantine_references(&mut env, &record, Some(9999)).is_err());
    }

    #[test]
    fn quarantine_preparation_requires_owner_issue_and_exact_pr_marker() {
        let request = VerificationQuarantineRequest {
            failed_command: "cargo test -p gwt --all-features --lib".to_string(),
            test_identity: "app_runtime::tests::bounded_sync".to_string(),
            baseline_command:
                "cargo test -p gwt --all-features --lib app_runtime::tests::bounded_sync -- --exact"
                    .to_string(),
            owner_issue: 3755,
            pr_number: 3854,
        };
        let plan = VerificationPlanRecord::from(VerificationPlanData {
            format_version: Some(1),
            session_id: "sess".to_string(),
            owner_number: Some(3841),
            execution_binding: None,
            commands: vec![request.failed_command.clone()],
            derived: true,
            surfaces: vec!["rust(gwt)".to_string()],
            generated_outputs: Vec::new(),
            quarantines: vec![request.clone()],
            worktree_fingerprint: "fingerprint".to_string(),
            created_at: UtcTimestamp::now(),
            content_hash: "hash".to_string(),
        });
        let mut env = crate::cli::TestEnv::new(std::path::PathBuf::from("."));
        env.pr_quarantine_contexts.insert(
            3854,
            crate::cli::pr::PrQuarantineContext {
                number: 3854,
                body: quarantine_marker(&request.test_identity, request.owner_issue),
                comments: Vec::new(),
            },
        );
        let (missing_owner, diagnostics) = prepare_quarantine_requests(&mut env, Some(&plan));
        assert!(missing_owner.is_empty());
        assert!(diagnostics.contains("owner Issue #3755"));

        env.client.seed(gwt_github::IssueSnapshot {
            author_login: None,
            number: IssueNumber(3755),
            title: "Flaky bounded sync".to_string(),
            body: String::new(),
            labels: Vec::new(),
            state: gwt_github::IssueState::Closed,
            updated_at: gwt_github::client::UpdatedAt::new("2026-09-01T00:00:00Z"),
            comments: Vec::new(),
        });
        let (prepared, diagnostics) = prepare_quarantine_requests(&mut env, Some(&plan));
        assert_eq!(prepared.len(), 1, "{diagnostics}");
        assert_eq!(prepared[0].request, request);
    }

    #[test]
    fn baseline_command_requires_an_exact_libtest_execution() {
        let request = |baseline_command: &str| VerificationQuarantineRequest {
            failed_command: "cargo test -p gwt --all-features --lib".to_string(),
            test_identity: "app_runtime::tests::bounded_sync".to_string(),
            baseline_command: baseline_command.to_string(),
            owner_issue: 3755,
            pr_number: 3854,
        };

        assert!(request(
            "cargo test -p gwt --all-features --lib app_runtime::tests::bounded_sync -- --exact"
        )
        .validate()
        .is_ok());
        assert!(
            request("cargo test -p other app_runtime::tests::bounded_sync -- --exact")
                .validate()
                .is_err()
        );
        assert!(request(
            "cargo test --manifest-path /tmp/other/Cargo.toml app_runtime::tests::bounded_sync -- --exact"
        )
        .validate()
        .is_err());
        let external_manifest = VerificationQuarantineRequest {
            failed_command:
                "cargo test --manifest-path /tmp/other/Cargo.toml --all-features".to_string(),
            test_identity: "app_runtime::tests::bounded_sync".to_string(),
            baseline_command: "cargo test --manifest-path /tmp/other/Cargo.toml --all-features app_runtime::tests::bounded_sync -- --exact".to_string(),
            owner_issue: 3755,
            pr_number: 3854,
        };
        assert!(external_manifest.validate().is_err());
        let broad_target = VerificationQuarantineRequest {
            failed_command: "cargo test -p gwt --all-features".to_string(),
            test_identity: "app_runtime::tests::bounded_sync".to_string(),
            baseline_command:
                "cargo test -p gwt --all-features app_runtime::tests::bounded_sync -- --exact"
                    .to_string(),
            owner_issue: 3755,
            pr_number: 3854,
        };
        assert!(broad_target.validate().is_err());
        let mixed_doc_target = VerificationQuarantineRequest {
            failed_command: "cargo test -p gwt --lib --doc".to_string(),
            test_identity: "app_runtime::tests::bounded_sync".to_string(),
            baseline_command:
                "cargo test -p gwt --lib --doc app_runtime::tests::bounded_sync -- --exact"
                    .to_string(),
            owner_issue: 3755,
            pr_number: 3854,
        };
        assert!(mixed_doc_target.validate().is_err());
        assert!(request(
            "cargo test -p gwt prefix-app_runtime::tests::bounded_sync-suffix -- --exact"
        )
        .validate()
        .is_err());
        assert!(
            request("cargo test -p gwt app_runtime::tests::bounded_sync")
                .validate()
                .is_err()
        );
        assert!(
            request("cargo test -p gwt app_runtime::tests::bounded_sync -- --exact --no-run")
                .validate()
                .is_err()
        );
        assert!(parse_libtest_failure_inventory(
            "failures:\n    first\n\ntest result: FAILED. 0 passed; 1 failed\n\nfailures:\n    second\n\ntest result: FAILED. 0 passed; 1 failed"
        )
        .is_none());
    }

    #[test]
    fn typed_quarantine_runner_measures_exact_pass_at_merge_base() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().expect("quarantine repository");
        let git = |args: &[&str]| {
            let mut command = gwt_core::process::hidden_command("git");
            command.args(args).current_dir(dir.path());
            gwt_core::process::scrub_git_env(&mut command);
            assert!(command.status().expect("run git").success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["config", "user.name", "Test"]);
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname='quarantine-fixture'\nversion='0.1.0'\nedition='2021'\n",
        )
        .unwrap();
        fs::write(dir.path().join(".gitignore"), "/target\nCargo.lock\n").unwrap();
        fs::write(
            dir.path().join("src/lib.rs"),
            "#[cfg(test)] mod tests { #[test] fn flake() { assert!(true); } }\n",
        )
        .unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "base"]);
        let base = current_head_sha(dir.path()).unwrap();
        git(&["update-ref", "refs/remotes/origin/develop", &base]);
        fs::write(
            dir.path().join("src/lib.rs"),
            "#[cfg(test)] mod tests { #[test] fn flake() { assert!(false); } }\n",
        )
        .unwrap();

        let failed_command =
            "cargo test -p quarantine-fixture --lib tests::flake -- --exact".to_string();
        let request = VerificationQuarantineRequest {
            failed_command: failed_command.clone(),
            test_identity: "tests::flake".to_string(),
            baseline_command: failed_command.clone(),
            owner_issue: 3755,
            pr_number: 3854,
        };
        save_plan(
            dir.path(),
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-quarantine-runner".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec![failed_command.clone()],
                derived: false,
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: vec![request.clone()],
                worktree_fingerprint: worktree_fingerprint(dir.path()),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let prepared = PreparedQuarantineRequest {
            request,
            pr_reference: PrQuarantineReference {
                kind: PrQuarantineReferenceKind::Comment,
                comment_id: Some(99),
                marker: quarantine_marker("tests::flake", 3755),
            },
        };

        let (record, transcript) = run_verification_inner(
            dir.path(),
            "sess-quarantine-runner",
            &[failed_command],
            None,
            &[prepared],
            RunOptions::default(),
            || {},
        )
        .unwrap();

        assert!(!record.all_passed, "raw failure must remain visible");
        assert_eq!(record.quarantined_failures.len(), 1, "{transcript}");
        assert_eq!(record.quarantined_failures[0].merge_base_sha, base);
        assert_eq!(
            record.quarantined_failures[0].baseline_result_line,
            "test tests::flake ... ok"
        );
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-quarantine-runner", None),
            EvidenceStatus::FreshWithQuarantine
        );

        let _session =
            ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "sess-quarantine-runner");
        let marker = quarantine_marker("tests::flake", 3755);
        let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
        env.prs.insert(
            3854,
            gwt_git::PrStatus {
                head_ref_name: String::new(),
                check_counts: None,
                number: 3854,
                title: "typed quarantine".to_string(),
                state: gwt_git::pr_status::PrState::Open,
                url: "https://example.invalid/pull/3854".to_string(),
                created_at: None,
                ci_status: "SUCCESS".to_string(),
                mergeable: "MERGEABLE".to_string(),
                merge_state_status: "CLEAN".to_string(),
                review_status: "APPROVED".to_string(),
            },
        );
        env.pr_quarantine_contexts.insert(
            3854,
            crate::cli::pr::PrQuarantineContext {
                number: 3854,
                body: marker.clone(),
                comments: Vec::new(),
            },
        );
        let mut out = String::new();
        assert_eq!(
            crate::cli::pr::run(
                &mut env,
                crate::cli::PrCommand::Ready { number: 3854 },
                &mut out,
            )
            .unwrap(),
            2,
            "the body marker must not replace the recorded comment: {out}"
        );
        assert!(env.pr_ready_call_log.is_empty());

        env.pr_quarantine_contexts.get_mut(&3854).unwrap().comments =
            vec![crate::cli::pr::PrQuarantineComment {
                id: 99,
                body: marker,
            }];
        out.clear();
        assert_eq!(
            crate::cli::pr::run(
                &mut env,
                crate::cli::PrCommand::Ready { number: 3854 },
                &mut out,
            )
            .unwrap(),
            0,
            "current exact marker should authorize ready: {out}"
        );
        assert_eq!(env.pr_ready_call_log, vec![3854]);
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

    #[test]
    fn fingerprint_preserves_shard_addition_commits_but_rejects_shard_rewrites() {
        let fixture = WorkEventGitFixture::tracked_shards();
        plan_and_run(&fixture.repo, "sess-shards", &["git --version".to_string()]);
        let record = load(&fixture.repo).unwrap().unwrap();
        fixture.write_event_shard("pr-created", b"{\"id\":\"pr-created\"}\n");
        fixture.stage_event_shards();
        fixture.commit("chore(work): record PR creation");
        fixture.push();
        assert_eq!(
            evaluate_evidence(&fixture.repo, "sess-shards", None),
            EvidenceStatus::Fresh,
            "canonical Work shard additions must preserve the existing run"
        );
        assert_eq!(load(&fixture.repo).unwrap().unwrap(), record);

        fs::write(
            fixture.event_shard_path("pr-created"),
            b"{\"id\":\"rewritten\"}\n",
        )
        .unwrap();
        fixture.stage_event_shards();
        fixture.commit("chore(work): rewrite shard");
        assert_eq!(
            evaluate_evidence(&fixture.repo, "sess-shards", None),
            EvidenceStatus::StaleFingerprint,
            "only additions qualify; immutable shard rewrites must not be exempt"
        );
        assert!(EvidenceStatus::StaleFingerprint
            .describe()
            .contains("source"));
        assert!(EvidenceStatus::StaleFingerprint
            .describe()
            .contains("pr.create"));
    }

    #[test]
    fn fingerprint_fixture_preserves_completed_evidence_across_home_changes() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let original_home = tempfile::tempdir().unwrap();
        // The subject is a process HOME that another writer moves underneath
        // the fixture's own thread-local pin, so these stay process writes.
        // test-hygiene: allow-process-env #4072 the process HOME under the fixture's pin is the subject
        let _home = ScopedEnvVar::set("HOME", original_home.path());
        // test-hygiene: allow-process-env #4072 the process HOME under the fixture's pin is the subject
        let _userprofile = ScopedEnvVar::set("USERPROFILE", original_home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let commands = ["git --version".to_string()];
        plan_and_run(&fixture.repo, "sess-home", &commands);

        let other_home = tempfile::tempdir().unwrap();
        let mut changed_home = None;
        // Force the parallel HOME writer's interleaving at the existing seam:
        // Running is already persisted, but Completed has not been written.
        let (record, _) = run_verification_inner(
            &fixture.repo,
            "sess-home",
            &commands,
            None,
            &[],
            RunOptions::default(),
            || {
                changed_home = Some((
                    // test-hygiene: allow-process-env #4072 the process HOME under the fixture's pin is the subject
                    ScopedEnvVar::set("HOME", other_home.path()),
                    // test-hygiene: allow-process-env #4072 the process HOME under the fixture's pin is the subject
                    ScopedEnvVar::set("USERPROFILE", other_home.path()),
                ));
            },
        )
        .unwrap();
        drop(changed_home);

        assert!(record.all_passed);
        assert_eq!(
            evaluate_evidence(&fixture.repo, "sess-home", None),
            EvidenceStatus::Fresh,
            "the fixture must read Completed, not an earlier HOME's Running checkpoint"
        );
    }

    #[test]
    fn fingerprint_preserves_base_merges_without_source_changes() {
        let fixture = WorkEventGitFixture::tracked_shards();
        fixture.git_ok(&["branch", "develop"]);
        fixture.git_ok(&["commit", "--allow-empty", "-qm", "feature history"]);
        plan_and_run(&fixture.repo, "sess-merge", &["git --version".to_string()]);
        let record = load(&fixture.repo).unwrap().unwrap();

        fixture.git_ok(&["checkout", "-q", "develop"]);
        fixture.git_ok(&["commit", "--allow-empty", "-qm", "base history"]);
        fixture.git_ok(&["checkout", "-q", "main"]);
        fixture.git_ok(&["merge", "--no-ff", "-qm", "sync base", "develop"]);
        assert_eq!(
            evaluate_evidence(&fixture.repo, "sess-merge", None),
            EvidenceStatus::Fresh,
            "a base merge with an identical tree must preserve verification"
        );

        fixture.git_ok(&["checkout", "-q", "develop"]);
        fixture.write_event_shard("base-delivery", b"{\"id\":\"base-delivery\"}\n");
        fixture.stage_event_shards();
        fixture.commit("chore(work): base delivery");
        fixture.git_ok(&["checkout", "-q", "main"]);
        fixture.git_ok(&["merge", "--no-ff", "-qm", "sync base delivery", "develop"]);
        assert_eq!(
            evaluate_evidence(&fixture.repo, "sess-merge", None),
            EvidenceStatus::Fresh,
            "base merges and pr.create must share the shard-addition rule"
        );
        assert_eq!(load(&fixture.repo).unwrap().unwrap(), record);
    }

    #[test]
    fn fingerprint_rejects_base_merge_source_changes_and_names_paths() {
        let fixture = WorkEventGitFixture::tracked_shards();
        fixture.git_ok(&["branch", "develop"]);
        fixture.git_ok(&["commit", "--allow-empty", "-qm", "feature history"]);
        plan_and_run(&fixture.repo, "sess-merge", &["git --version".to_string()]);
        fixture.git_ok(&["checkout", "-q", "develop"]);
        fs::write(fixture.repo.join("src.txt"), "changed base source\n").unwrap();
        fixture.git_ok(&["add", "src.txt"]);
        fixture.commit("fix: change base source");
        fixture.git_ok(&["checkout", "-q", "main"]);
        fixture.git_ok(&["merge", "--no-ff", "-qm", "sync changed base", "develop"]);

        let status = evaluate_evidence(&fixture.repo, "sess-merge", None);
        assert_ne!(status, EvidenceStatus::Fresh);
        assert!(
            status.describe().contains("src.txt"),
            "{}",
            status.describe()
        );
        assert!(status.describe().contains("verify.run"));
    }

    /// The remote may take as long as it likes to answer. Other writers of this
    /// worktree's receipts go on meanwhile, and what they wrote is kept.
    #[cfg(unix)]
    #[test]
    fn a_slow_remote_does_not_keep_other_receipt_writers_out() {
        use gwt_core::workspace_projection::{
            WorkEvent, WorkEventKind, WorkspaceJournalEntry, WorkspaceStatusCategory,
        };

        let fixture = WorkEventGitFixture::tracked_shards();
        let home = fixture._root.path();
        let (fetching, answer) = (home.join("fetching"), home.join("answer"));
        let upload_pack = home.join("slow-upload-pack");
        gwt_core::test_support::write_executable_script(
            &upload_pack,
            &format!(
                "#!/bin/sh\n: > '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\nexec git-upload-pack \"$@\"\n",
                fetching.display(),
                answer.display()
            ),
        )
        .unwrap();
        fixture.git_ok(&[
            "config",
            "remote.origin.uploadpack",
            upload_pack.to_str().unwrap(),
        ]);
        let updated_at = UtcTimestamp::now();
        let mut event = WorkEvent::new(WorkEventKind::Done, "work-meanwhile", updated_at);
        event.agent_session_id = Some("session-meanwhile".to_string());
        let journal_entry = WorkspaceJournalEntry {
            id: "journal-meanwhile".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-meanwhile".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };

        let refreshed = std::thread::scope(|scope| {
            let refresh = scope.spawn(|| {
                let _home = ScopedGwtHome::set(home);
                save_work_event_settlement_record(&fixture.repo, "session-refresh", false)
            });
            while !fetching.exists() && !refresh.is_finished() {
                // test-hygiene: allow-short-duration Polling interval; the file the fake remote writes ends the wait.
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let prepared = prepare_work_event_settlement_record(
                &fixture.repo,
                "session-meanwhile",
                &event,
                &journal_entry,
            );
            fs::write(&answer, b"").unwrap();
            prepared.expect("another writer while the remote is slow");
            refresh.join().unwrap().expect("refresh")
        });

        assert_eq!(refreshed.session_id, "session-meanwhile");
        assert!(refreshed.obligation_open);
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo).unwrap(),
            Some(refreshed)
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

        // Names git quotes in its line format, and content that cannot be read.
        for (name, before, after) in [
            ("メモ.txt", "a", "b"),
            ("two  spaces.txt", "a", "b"),
            (" leading.txt", "a", "b"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, before).unwrap();
            plan_and_run(dir.path(), "sess-1", &["git --version".to_string()]);
            assert_eq!(
                evaluate_evidence(dir.path(), "sess-1", None),
                EvidenceStatus::Fresh,
                "{name}"
            );
            std::fs::write(&path, after).unwrap();
            assert_eq!(
                evaluate_evidence(dir.path(), "sess-1", None),
                EvidenceStatus::StaleFingerprint,
                "{name}"
            );
        }
    }

    #[test]
    fn declared_generated_output_keeps_evidence_fresh_but_source_mutation_does_not() {
        let dir = tempfile::tempdir().unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "t@example.com"],
            vec!["config", "user.name", "t"],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap()
                .success());
        }
        fs::write(dir.path().join("src.txt"), "v1").unwrap();
        assert!(gwt_core::process::hidden_command("git")
            .args(["add", "."])
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success());
        assert!(gwt_core::process::hidden_command("git")
            .args(["commit", "-qm", "init"])
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success());
        let commands = vec!["git --version".to_string()];
        save_plan(
            dir.path(),
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-generated".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: commands.clone(),
                derived: false,
                surfaces: Vec::new(),
                generated_outputs: vec!["artifacts/report.json".to_string()],
                quarantines: Vec::new(),
                worktree_fingerprint: String::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();

        let (record, transcript) = run_verification_inner(
            dir.path(),
            "sess-generated",
            &commands,
            None,
            &[],
            RunOptions::default(),
            || {
                fs::create_dir_all(dir.path().join("artifacts")).unwrap();
                fs::write(dir.path().join("artifacts/report.json"), "{}").unwrap();
                let mut plan = load_plan(dir.path()).unwrap().unwrap();
                plan.created_at += time::Duration::seconds(1);
                save_plan(dir.path(), &plan).unwrap();
            },
        )
        .unwrap();
        assert!(record.plan_covered, "{transcript}");
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-generated", None),
            EvidenceStatus::Fresh
        );

        let plan = load_plan(dir.path()).unwrap().unwrap();
        let mut changed = plan.clone();
        changed.commands = vec!["git --exec-path".to_string()];
        save_plan(dir.path(), &changed).unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-generated", None),
            EvidenceStatus::PlanChangedFields(vec!["commands"])
        );
        save_plan(dir.path(), &plan).unwrap();

        fs::write(dir.path().join("src.txt"), "v2").unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-generated", None),
            EvidenceStatus::StaleFingerprint
        );
    }

    #[test]
    fn generated_output_validation_rejects_unsafe_or_duplicate_paths() {
        let dir = tempfile::tempdir().unwrap();
        assert!(validate_generated_outputs(dir.path(), &["/tmp/out".to_string()]).is_err());
        assert!(validate_generated_outputs(dir.path(), &["../out".to_string()]).is_err());
        assert!(validate_generated_outputs(
            dir.path(),
            &["out.json".to_string(), "out.json".to_string()]
        )
        .is_err());

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
            assert!(
                validate_generated_outputs(dir.path(), &["escape/report.json".to_string()])
                    .is_err()
            );
        }

        for args in [
            ["init", "-q"].as_slice(),
            ["config", "user.email", "t@example.com"].as_slice(),
            ["config", "user.name", "t"].as_slice(),
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap()
                .success());
        }
        fs::write(dir.path().join("tracked-report.json"), "{}").unwrap();
        for args in [
            ["add", "tracked-report.json"].as_slice(),
            ["commit", "-qm", "init"].as_slice(),
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap()
                .success());
        }
        let error = validate_generated_outputs(dir.path(), &["tracked-report.json".to_string()])
            .unwrap_err();
        assert!(
            error.to_string().contains("tracked repository file"),
            "{error}"
        );
    }

    #[test]
    fn mixed_generated_and_source_mutation_invalidates_the_run() {
        let dir = tempfile::tempdir().unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "t@example.com"],
            vec!["config", "user.name", "t"],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap()
                .success());
        }
        fs::write(dir.path().join("src.txt"), "v1").unwrap();
        for args in [vec!["add", "."], vec!["commit", "-qm", "init"]] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap()
                .success());
        }
        let commands = vec!["git --version".to_string()];
        save_plan(
            dir.path(),
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-mixed".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: commands.clone(),
                derived: false,
                surfaces: Vec::new(),
                generated_outputs: vec!["report.json".to_string()],
                quarantines: Vec::new(),
                worktree_fingerprint: String::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();

        let (record, _) = run_verification_inner(
            dir.path(),
            "sess-mixed",
            &commands,
            None,
            &[],
            RunOptions::default(),
            || {
                fs::write(dir.path().join("report.json"), "{}").unwrap();
                fs::write(dir.path().join("src.txt"), "v2").unwrap();
            },
        )
        .unwrap();
        assert_eq!(
            record.worktree_fingerprint,
            "invalidated-by-concurrent-change"
        );
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-mixed", None),
            EvidenceStatus::StaleFingerprint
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
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-1".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec!["git --version".to_string(), "git --exec-path".to_string()],
                derived: false,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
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
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-other".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec!["git --version".to_string()],
                derived: false,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let (record, _) =
            run_verification(dir.path(), "sess-1", &["git --version".to_string()]).unwrap();
        assert!(!record.plan_covered);
    }

    #[test]
    fn evidence_preserves_pass_after_identical_plan_registration() {
        let dir = tempfile::tempdir().unwrap();
        let commands = vec!["git --version".to_string()];
        let authority = snapshot_verification_caller_authority(dir.path(), "sess-1").unwrap();
        let register = || {
            register_plan_for_caller(
                dir.path(),
                "sess-1",
                commands.clone(),
                Vec::new(),
                Vec::new(),
                false,
                &authority,
            )
            .unwrap()
        };
        register();
        let (run, _) = run_verification(dir.path(), "sess-1", &commands).unwrap();
        assert!(run.all_passed);
        let mut plan = register();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );
        // Change metadata deterministically; no sleep or clock deadline.
        plan.created_at += time::Duration::seconds(1);
        save_plan(dir.path(), &plan).unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );
        // Registration metadata is not the verification target. The run's
        // source fingerprint is still checked against the actual worktree.
        plan.worktree_fingerprint = "registration-metadata".to_string();
        save_plan(dir.path(), &plan).unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );
        assert_eq!(load(dir.path()).unwrap().unwrap(), run);
    }

    #[test]
    fn identical_registration_preserves_legacy_pass_without_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let (mut run, _) = plan_and_run(dir.path(), "sess-1", &["git --version".to_string()]);
        run.verification_plan_snapshot = None;
        save(dir.path(), &run).unwrap();
        let previous = load_plan(dir.path()).unwrap().unwrap();
        let mut plan = previous.clone();
        plan.created_at += time::Duration::seconds(1);
        save_plan(dir.path(), &plan).unwrap();
        assert_eq!(load_plan(dir.path()).unwrap().unwrap(), previous);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-1", None),
            EvidenceStatus::Fresh
        );
    }

    // #4707: changed verification content still invalidates the old run.
    #[test]
    fn evidence_rejects_plan_replacement_after_run() {
        let dir = tempfile::tempdir().unwrap();
        let commands = vec!["git --version".to_string()];
        save_plan(
            dir.path(),
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-1".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: commands.clone(),
                derived: true,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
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
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-1".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec!["git --exec-path".to_string()],
                derived: true,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let status = evaluate_evidence(dir.path(), "sess-1", None);
        assert!(!status.is_delivery_acceptable());
        assert!(
            status.describe().contains("commands"),
            "{}",
            status.describe()
        );
    }

    // FR-195: a derived matrix belongs to the exact change set from which it
    // was derived. Adding a new surface after plan registration must not let
    // the old matrix bind itself to the newer run fingerprint.
    #[test]
    fn derived_plan_rejects_worktree_drift_before_run() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let excludes = home.path().join("empty-git-excludes");
        fs::write(&excludes, b"").unwrap();
        let output = gwt_core::test_support::fixture_git_command(dir.path())
            .args(["config", "--local", "core.excludesFile"])
            .arg(&excludes)
            .output()
            .expect("isolate the fixture's Git ignore rules");
        assert!(output.status.success(), "{output:?}");
        let commands = vec!["git --version".to_string()];
        save_plan(
            dir.path(),
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-1".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: commands.clone(),
                derived: true,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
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
            EvidenceStatus::PlanChangedFields(vec!["worktree_fingerprint"])
        );
    }

    // verify.run command surface: session binding is required.
    #[test]
    fn verify_run_op_requires_session() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _session = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV);
        let dir = tempfile::tempdir().unwrap();
        let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
        let err = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(VerifyCommand::Run {
                commands: vec!["git --version".to_string()],
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            }),
        )
        .expect_err("missing GWT_SESSION_ID must fail");
        assert!(err.to_string().contains("GWT_SESSION_ID"), "{err}");
    }

    /// Issue #4196 AC-2 / AC-4: `verify.run` decides on host admission by
    /// reading the commands it was given. A matrix narrowed to one named test
    /// target starts while another target holds the host lease — before this,
    /// admission ran unconditionally and the same matrix answered `deferred`
    /// after waiting out its whole budget.
    #[test]
    fn verify_run_skips_host_admission_for_a_light_matrix() {
        use gwt_core::index_coordinator::{IndexCoordinator, JobAdmission, JobPriority, TargetKey};

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "sess-light");
        let _node_options = ScopedEnvOverride::unset("NODE_OPTIONS");
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());

        let coordinator = IndexCoordinator::open_default_verification().unwrap();
        let other = TargetKey::verification("other-repo", "other-worktree");
        let JobAdmission::Owner(guard) = coordinator
            .request_job(
                &other,
                JobPriority::ManualRebuild,
                std::time::Duration::from_millis(250),
            )
            .unwrap()
        else {
            panic!("a private lease root must admit the owner");
        };
        let _lease = guard
            .acquire_heavy_with_ttl(
                std::time::Duration::from_millis(250),
                std::time::Duration::from_secs(60),
            )
            .unwrap();

        // Narrowed to one named integration test of one package. Metadata
        // resolves the target, but the missing test answers immediately: the
        // command's outcome is irrelevant here, its classification is not.
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname='gwt'\nversion='0.0.0'\n[lib]\npath='lib.rs'\n",
        )
        .unwrap();
        fs::write(dir.path().join("lib.rs"), "").unwrap();
        // #5086: execute the real short gates while a Heavy holder is active.
        fs::create_dir(dir.path().join("scripts")).unwrap();
        fs::write(
            dir.path().join("scripts/check-coverage-threshold.mjs"),
            include_str!("../../../../scripts/check-coverage-threshold.mjs"),
        )
        .unwrap();
        fs::write(
            dir.path().join("summary.json"),
            r#"{"data":[{"files":[{"filename":"fixture.rs","summary":{"lines":{"covered":100,"count":100}}}]}]}"#,
        )
        .unwrap();
        let short_gates = [
            "git diff --check",
            "node scripts/check-coverage-threshold.mjs summary.json 90",
        ];
        let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
        let (_code, out) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(VerifyCommand::Run {
                // The absent target fails raw, so it runs last: #5094 skips
                // every command after a blocking raw FAIL.
                commands: short_gates
                    .into_iter()
                    .chain(std::iter::once(
                        "cargo test -p gwt --test issue-4196-absent",
                    ))
                    .map(str::to_owned)
                    .collect(),
                headed_e2e_commands: vec![],
                max_wait_secs: Some(0),
                user_verification_result: None,
            }),
        )
        .unwrap_or_else(|err| panic!("a light matrix must not queue behind the host lease: {err}"));
        assert!(
            out.contains("scope — light"),
            "the run must report the classification it acted on: {out}"
        );
        assert!(
            !out.contains("host admission"),
            "a light matrix must not claim the host lease: {out}"
        );
        let record = load(dir.path()).unwrap().unwrap();
        for command in short_gates {
            let result = record
                .commands
                .iter()
                .find(|result| result.command == command)
                .unwrap();
            assert_eq!(result.exit_code, 0, "{}", result.output_tail);
            assert!(
                result.admission.is_none(),
                "short gates must bypass Heavy admission"
            );
        }

        // #4953: a stale plan must be diagnosed before even attempting the
        // occupied host lease. max_wait=0 observes admission without sleeping.
        let authority = snapshot_verification_caller_authority(dir.path(), "sess-light").unwrap();
        let mut plan = register_plan_for_caller(
            dir.path(),
            "sess-light",
            vec!["cargo test -p gwt --all-features".to_string()],
            Vec::new(),
            Vec::new(),
            false,
            &authority,
        )
        .unwrap();
        plan.worktree_fingerprint = "stale-source".to_string();
        save_plan(dir.path(), &plan).unwrap();
        assert_eq!(
            crate::cli::verification_lease::first_heavy_command(&plan.commands),
            plan.commands.first(),
        );
        let before = verification_artifact_bytes(dir.path());
        let error = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(VerifyCommand::Run {
                commands: plan.commands.clone(),
                headed_e2e_commands: Vec::new(),
                max_wait_secs: Some(0),
                user_verification_result: None,
            }),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("fingerprint"), "{error}");
        assert!(error.contains("verify.plan"), "{error}");
        assert!(!error.contains("deferred"), "{error}");
        assert_eq!(verification_artifact_bytes(dir.path()), before);
    }

    #[test]
    fn verify_run_rejects_plan_mismatches_without_executing_commands() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "sess-preflight");
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _home_env = ScopedEnvOverride::set("HOME", home.path());
        let _profile_env = ScopedEnvOverride::set("USERPROFILE", home.path());
        fs::create_dir_all(home.path().join(".gwt")).unwrap();
        fs::write(
            gwt_config::Settings::global_config_path_for_home(home.path()),
            "[verification]\ndisk_budget_bytes=0\n[build_artifact_gc]\nbelow_bytes=0\nbelow_percent=0\n",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let marker = home.path().join("command-ran");
        let commands = vec![format!(
            "git config --file \"{}\" fixture.ran yes",
            marker.display()
        )];
        let authority =
            snapshot_verification_caller_authority(dir.path(), "sess-preflight").unwrap();
        let plan = register_plan_for_caller(
            dir.path(),
            "sess-preflight",
            commands.clone(),
            vec!["generated-report.json".to_string()],
            Vec::new(),
            false,
            &authority,
        )
        .unwrap();
        let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
        for mismatch in ["session", "owner", "binding", "fingerprint"] {
            let mut stale = plan.clone();
            let diagnosis = match mismatch {
                "session" => {
                    stale.session_id = "other-session".to_string();
                    "session"
                }
                "owner" => {
                    stale.owner_number = Some(4953);
                    "binding"
                }
                "binding" => {
                    stale.execution_binding = Some(ExecutionBindingIdentity {
                        generation_id: "previous-generation".to_string(),
                        binding_id: "previous-binding".to_string(),
                        ledger_head_hash: "previous-head".to_string(),
                    });
                    "binding"
                }
                _ => {
                    fs::write(dir.path().join("source.txt"), "changed").unwrap();
                    "fingerprint"
                }
            };
            crate::cli::trusted_store::with_write_lease(dir.path(), || {
                save_plan_unleased(dir.path(), &stale)
            })
            .unwrap();
            let before = verification_artifact_bytes(dir.path());
            let result = crate::cli::run_collect(
                &mut env,
                crate::cli::CliCommand::Verify(VerifyCommand::Run {
                    commands: commands.clone(),
                    headed_e2e_commands: Vec::new(),
                    max_wait_secs: Some(0),
                    user_verification_result: None,
                }),
            );
            assert!(
                !marker.exists(),
                "{mismatch}: a refused plan must execute no commands"
            );
            let error = result.unwrap_err().to_string();
            assert!(error.contains(diagnosis), "{error}");
            assert!(error.contains("verify.plan"), "{error}");
            assert_eq!(verification_artifact_bytes(dir.path()), before);

            // Recheck at dispatch too: admission may have waited while the
            // plan or source changed.
            let error = run_verification_for_caller(
                dir.path(),
                "sess-preflight",
                &commands,
                &authority,
                &[],
                RunOptions::default(),
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.contains(diagnosis) && error.contains("verify.plan"),
                "{error}"
            );
            assert!(!marker.exists());
            assert_eq!(verification_artifact_bytes(dir.path()), before);
        }
        // The advertised recovery must allow legitimate work immediately.
        register_plan_for_caller(
            dir.path(),
            "sess-preflight",
            commands.clone(),
            plan.generated_outputs.clone(),
            Vec::new(),
            false,
            &authority,
        )
        .unwrap();
        fs::write(dir.path().join("generated-report.json"), "{}").unwrap();
        let (code, output) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(VerifyCommand::Run {
                commands,
                headed_e2e_commands: Vec::new(),
                max_wait_secs: Some(0),
                user_verification_result: None,
            }),
        )
        .unwrap();
        assert_eq!(code, 0, "{output}");
        assert!(marker.exists());
        assert!(load(dir.path()).unwrap().unwrap().plan_covered);
    }

    #[test]
    fn mixed_matrix_keeps_light_results_when_heavy_admission_defers() {
        use gwt_core::index_coordinator::{IndexCoordinator, JobAdmission, JobPriority, TargetKey};
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "sess-mixed");
        let original_home = dirs::home_dir().unwrap();
        let cargo_home = std::env::var_os("CARGO_HOME")
            .unwrap_or_else(|| original_home.join(".cargo").into_os_string());
        let rustup_home = std::env::var_os("RUSTUP_HOME")
            .unwrap_or_else(|| original_home.join(".rustup").into_os_string());
        let _cargo_home = ScopedEnvOverride::set("CARGO_HOME", cargo_home);
        let _rustup_home = ScopedEnvOverride::set("RUSTUP_HOME", rustup_home);
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _home_env = ScopedEnvOverride::set("HOME", home.path());
        let _profile_env = ScopedEnvOverride::set("USERPROFILE", home.path());
        fs::create_dir_all(home.path().join(".gwt")).unwrap();
        fs::write(
            gwt_config::Settings::global_config_path_for_home(home.path()),
            "[verification]\ndisk_budget_bytes=0\n[build_artifact_gc]\nbelow_bytes=0\nbelow_percent=0\n",
        )
        .unwrap();
        let coordinator = IndexCoordinator::open_default_verification().unwrap();
        let other = TargetKey::verification("other-repo", "other-worktree");
        let JobAdmission::Owner(guard) = coordinator
            .request_job(
                &other,
                JobPriority::ManualRebuild,
                std::time::Duration::from_secs(1),
            )
            .unwrap()
        else {
            panic!("private owner");
        };
        let lease = guard
            .acquire_heavy_with_ttl(
                std::time::Duration::from_secs(1),
                std::time::Duration::from_secs(60),
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
        let commands = vec![
            "cargo fmt --version".to_string(),
            "git --version".to_string(),
        ];
        let run = || {
            crate::cli::CliCommand::Verify(VerifyCommand::Run {
                commands: commands.clone(),
                headed_e2e_commands: vec![],
                max_wait_secs: Some(0),
                user_verification_result: None,
            })
        };
        let (code, output) = crate::cli::run_collect(&mut env, run()).unwrap();
        assert_eq!(code, 0, "{output}");
        assert!(output.contains("deferred"), "{output}");
        let record = load(dir.path())
            .unwrap()
            .expect("partial results must survive deferral");
        assert_eq!(record.commands.len(), 1);
        assert_eq!(record.commands[0].command, commands[0]);
        assert!(!record.all_passed && !record.plan_covered);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-mixed", None),
            EvidenceStatus::Deferred
        );
        assert_eq!(
            serde_json::to_value(&record).unwrap()["lifecycle"]["status"],
            "deferred"
        );
        drop(lease);
        drop(guard);
        // Issue #4998: a concurrent fork may retain the legacy heavy lock
        // after its owner drops it. Observe kernel release before ZERO retry.
        let probe = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(coordinator.heavy_lock_path())
            .unwrap();
        while let Err(error) = fs2::FileExt::try_lock_exclusive(&probe) {
            assert_eq!(
                error.raw_os_error(),
                fs2::lock_contended_error().raw_os_error(),
                "heavy release probe failed: {error}"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        // Unlock explicitly so inherited copies cannot retain the probe lock.
        fs2::FileExt::unlock(&probe).unwrap();
        crate::cli::run_collect(&mut env, run()).unwrap();
        let retried = load(dir.path()).unwrap().unwrap();
        assert_eq!(retried.commands.len(), 2, "retry runs the entire matrix");
        assert!(retried.commands[0].admission.is_none());
        assert!(retried.commands[1].admission.is_some());
        assert!(retried.lifecycle.is_none());
        assert!(!coordinator.heavy_lease_status().unwrap().held);
    }

    #[test]
    fn admission_deferred_continuation_skips_passes_and_prioritizes_remaining_light() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        fs::create_dir_all(dir.path().join(".gwt")).unwrap();
        fs::write(
            dir.path().join(".gwt/passed-inventory"),
            format!(
                "test passed_inventory_before_noise ... ok\n{}",
                "x".repeat(20_000)
            ),
        )
        .unwrap();
        let commands = vec![
            if cfg!(windows) {
                r#"powershell -NoProfile -Command "[IO.File]::AppendAllText('.gwt/command-count','x'); [Console]::Out.Write([IO.File]::ReadAllText('.gwt/passed-inventory'))""#
            } else {
                "sh -c 'printf x >> .gwt/command-count; cat .gwt/passed-inventory'"
            }
            .to_string(),
            "git --version".to_string(),
            "cargo fmt --version".to_string(),
        ];
        let authority = snapshot_verification_caller_authority(dir.path(), "sess-resume").unwrap();
        register_plan_for_caller(
            dir.path(),
            "sess-resume",
            commands.clone(),
            Vec::new(),
            Vec::new(),
            false,
            &authority,
        )
        .unwrap();
        let mut admit = |command: &str, _: &VerificationHost| {
            if command == commands[1] {
                Err(VerificationError::Deferred(Box::new(
                    super::super::verification_lease::admission::Deferral::new(
                        std::time::Duration::ZERO,
                        std::time::Duration::ZERO,
                        std::time::Duration::ZERO,
                        "admission timeout",
                        None,
                    ),
                )))
            } else {
                Ok(None)
            }
        };
        let error = run_verification_for_caller(
            dir.path(),
            "sess-resume",
            &commands,
            &authority,
            &[],
            RunOptions {
                admit_command: Some(&mut admit),
                ..RunOptions::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("deferred"));
        assert!(
            error.contains(&state_path(dir.path()).display().to_string()),
            "{error}"
        );
        let mut predecessor = load(dir.path()).unwrap().unwrap();
        let result = serde_json::to_value(&predecessor.commands[0]).unwrap();
        let saved_path = result["output_streams"][0]["path"].as_str().unwrap();
        assert!(fs::read_to_string(saved_path)
            .unwrap()
            .contains("passed_inventory_before_noise"));
        assert!(
            error.contains(saved_path),
            "deferred response must expose retained transcript: {error}"
        );
        let mut document = serde_json::to_value(&predecessor).unwrap();
        document["commands"][0]["future_measurement"] = serde_json::json!({"count": 7});
        predecessor = serde_json::from_value(document).unwrap();
        save(dir.path(), &predecessor).unwrap();
        let predecessor = load(dir.path()).unwrap().unwrap();
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-resume", None),
            EvidenceStatus::Deferred
        );
        let mut admitted = Vec::new();
        let mut admit = |command: &str, _: &VerificationHost| {
            admitted.push(command.to_string());
            Ok(None)
        };
        let (record, transcript) = run_verification_for_caller(
            dir.path(),
            "sess-resume",
            &commands,
            &authority,
            &[],
            RunOptions {
                admit_command: Some(&mut admit),
                ..RunOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            fs::read(dir.path().join(".gwt/command-count")).unwrap(),
            b"x",
            "a successful Heavy command must not run twice"
        );
        assert_eq!(admitted, vec![commands[2].clone(), commands[1].clone()]);
        assert_eq!(record.started_at, predecessor.started_at);
        assert_eq!(record.commands[0], predecessor.commands[0]);
        assert_eq!(
            serde_json::to_value(&record).unwrap()["commands"][0]["future_measurement"],
            serde_json::json!({"count": 7})
        );
        assert!(transcript.contains(&predecessor.record_id));
        assert!(record.all_passed && record.plan_covered);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-resume", None),
            EvidenceStatus::Fresh
        );
    }

    #[test]
    fn derived_trivial_plan_allows_empty_run_and_fresh_evidence() {
        let dir = tempfile::tempdir().unwrap();
        save_plan(
            dir.path(),
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-trivial".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: Vec::new(),
                derived: true,
                worktree_fingerprint: String::new(),
                surfaces: vec!["trivial(ledger_only)".to_string()],
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();

        let (record, transcript) = run_verification(dir.path(), "sess-trivial", &[]).unwrap();

        assert!(record.commands.is_empty());
        assert!(record.all_passed);
        assert!(record.plan_covered, "{transcript}");
        assert!(record.plan_derived);
        assert_eq!(
            evaluate_evidence(dir.path(), "sess-trivial", None),
            EvidenceStatus::Fresh
        );
    }

    #[test]
    fn empty_run_without_canonical_trivial_plan_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let error = run_verification(dir.path(), "sess-trivial", &[]).unwrap_err();
        assert!(error.contains("trivial derived plan"), "{error}");
    }

    // P11 review fix: only a plan-covering all-passing run settles
    // implementation/verification obligations — a plan-less trivial run
    // must not (vacuous-settlement guard).
    #[test]
    fn verify_run_settles_obligations_only_when_plan_covered() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, "sess-ob");
        let home = tempfile::tempdir().unwrap();
        let _home_guard = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _home_env = ScopedEnvOverride::set("HOME", home.path());
        let _profile_env = ScopedEnvOverride::set("USERPROFILE", home.path());
        fs::create_dir_all(home.path().join(".gwt")).unwrap();
        fs::write(
            gwt_config::Settings::global_config_path_for_home(home.path()),
            "[verification]\ndisk_budget_bytes=0\n[build_artifact_gc]\nbelow_bytes=0\nbelow_percent=0\n",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        crate::cli::action_obligation::mark_from_prompt(dir.path(), "sess-ob", "バグを修正して")
            .unwrap();

        // Plan-less run: passes, but does not cover any registered plan.
        let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
        let (code, out) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(VerifyCommand::Run {
                commands: vec!["git --version".to_string()],
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            }),
        )
        .unwrap();
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("verify: PASS"), "{out}");
        assert_eq!(
            crate::cli::action_obligation::open_kinds(dir.path(), "sess-ob"),
            vec![crate::cli::action_obligation::ObligationKind::Implementation],
            "plan-less run must not settle obligations"
        );

        // A passing subset of a registered plan is not an accepted run.
        save_plan(
            dir.path(),
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-ob".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec!["git --version".to_string(), "git --exec-path".to_string()],
                derived: false,
                worktree_fingerprint: String::new(),
                surfaces: Vec::new(),
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();
        let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
        let (code, out) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(VerifyCommand::Run {
                commands: vec!["git --version".to_string()],
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            }),
        )
        .unwrap();
        assert_eq!(code, 1, "{out}");
        assert!(out.contains("verify: PLAN_NOT_COVERED"), "{out}");
        assert!(out.contains("git --exec-path"), "{out}");
        assert!(load(dir.path()).unwrap().unwrap().all_passed);
        assert_eq!(
            crate::cli::action_obligation::open_kinds(dir.path(), "sess-ob"),
            vec![crate::cli::action_obligation::ObligationKind::Implementation],
        );

        // A covering run settles the registered plan's obligations.
        let mut env = crate::cli::TestEnv::new(dir.path().to_path_buf());
        let (code, out) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Verify(VerifyCommand::Run {
                commands: vec!["git --version".to_string(), "git --exec-path".to_string()],
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            }),
        )
        .unwrap();
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("verify: PASS"), "{out}");
        assert!(
            crate::cli::action_obligation::open_kinds(dir.path(), "sess-ob").is_empty(),
            "plan-covering run must settle implementation obligations"
        );
    }

    const WORK_EVENTS_PATH: &str = ".gwt/work/events.jsonl";
    const WORK_EVENT_SHARDS_PATH: &str = ".gwt/work/events";

    pub(crate) struct WorkEventGitFixture {
        _gwt_home: Option<ScopedGwtHome>,
        _root: tempfile::TempDir,
        pub(crate) repo: PathBuf,
        remote: PathBuf,
    }

    impl WorkEventGitFixture {
        pub(crate) fn tracked() -> Self {
            Self::new(true)
        }

        fn tracked_shards() -> Self {
            let mut fixture = Self::new(false);
            // These fixtures read trusted verification state while sibling
            // tests change HOME. Pin the store for the fixture's whole life.
            fixture._gwt_home = Some(ScopedGwtHome::set(fixture._root.path()));
            fixture.write_event_shard(
                "base",
                br#"{"id":"base"}
"#,
            );
            fixture.stage_event_shards();
            fixture.commit("chore(work): seed immutable Work event store");
            fixture.push();
            fixture
        }

        fn without_tracked_event_log() -> Self {
            Self::new(false)
        }

        fn new(track_event_log: bool) -> Self {
            let root = tempfile::tempdir().expect("git fixture root");
            let repo = root.path().join("repo");
            let remote = root.path().join("upstream.git");
            fs::create_dir_all(&repo).expect("create fixture repository");

            let bare = gwt_core::test_support::fixture_git_command(root.path())
                .args(["init", "--bare", "-q"])
                .arg(&remote)
                .output()
                .expect("initialize bare upstream");
            assert!(
                bare.status.success(),
                "initialize bare upstream: {}",
                String::from_utf8_lossy(&bare.stderr)
            );
            let init = gwt_core::test_support::fixture_git_command(root.path())
                .args(["init", "-q", "-b", "main"])
                .arg(&repo)
                .output()
                .expect("initialize fixture repository");
            assert!(
                init.status.success(),
                "initialize fixture repository: {}",
                String::from_utf8_lossy(&init.stderr)
            );

            let fixture = Self {
                _gwt_home: None,
                _root: root,
                repo,
                remote,
            };
            fixture.git_ok(&["config", "user.email", "settlement@example.com"]);
            fixture.git_ok(&["config", "user.name", "Settlement Test"]);
            fixture.git_ok(&["config", "commit.gpgsign", "false"]);
            // Settlement reads back this temporary file remote using normal Git.
            fixture.git_ok(&["config", "--local", "protocol.file.allow", "always"]);
            fixture.git_ok(&[
                "remote",
                "add",
                "origin",
                fixture.remote.to_str().expect("UTF-8 remote path"),
            ]);
            fs::write(fixture.repo.join("src.txt"), "initial source\n")
                .expect("write initial source");
            if track_event_log {
                fixture.write_event_log("base");
            }
            fixture.git_ok(&["add", "--all"]);
            fixture.git_ok(&["commit", "-qm", "feat: initial source and Work event"]);
            fixture.git_ok(&["push", "-qu", "origin", "main"]);
            fixture
        }

        fn git_output(&self, args: &[&str]) -> std::process::Output {
            gwt_core::test_support::fixture_git_command(&self.repo)
                .args(args)
                .output()
                .unwrap_or_else(|error| panic!("spawn git {args:?}: {error}"))
        }

        fn git_ok(&self, args: &[&str]) {
            let output = self.git_output(args);
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn git_stdout(&self, args: &[&str]) -> String {
            let output = self.git_output(args);
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout)
                .expect("UTF-8 git output")
                .trim()
                .to_string()
        }

        fn event_path(&self) -> PathBuf {
            self.repo.join(WORK_EVENTS_PATH)
        }

        fn write_event_log(&self, marker: &str) {
            let path = self.event_path();
            fs::create_dir_all(path.parent().expect("event parent"))
                .expect("create Work event directory");
            fs::write(path, format!(r#"{{"id":"{marker}"}}"#) + "\n")
                .expect("write Work event log");
        }

        pub(crate) fn append_event(&self, marker: &str) {
            let path = self.event_path();
            let mut contents = fs::read_to_string(&path).unwrap_or_default();
            contents.push_str(&format!(r#"{{"id":"{marker}"}}"#));
            contents.push('\n');
            fs::create_dir_all(path.parent().expect("event parent"))
                .expect("create Work event directory");
            fs::write(path, contents).expect("append Work event");
        }

        fn append_typed_event(&self, event: &gwt_core::workspace_projection::WorkEvent) {
            let path = self.event_path();
            let mut contents = fs::read_to_string(&path).unwrap_or_default();
            contents.push_str(&serde_json::to_string(event).expect("serialize Work event"));
            contents.push('\n');
            fs::create_dir_all(path.parent().expect("event parent"))
                .expect("create Work event directory");
            fs::write(path, contents).expect("append typed Work event");
        }

        fn event_shard_path(&self, event_id: &str) -> PathBuf {
            gwt_core::paths::gwt_repo_local_work_event_shard_path(&self.repo, event_id)
        }

        fn write_event_shard(&self, event_id: &str, contents: &[u8]) {
            let path = self.event_shard_path(event_id);
            fs::create_dir_all(path.parent().expect("event shard parent"))
                .expect("create Work event shard directory");
            fs::write(path, contents).expect("write Work event shard");
        }

        fn append_typed_event_shard(&self, event: &gwt_core::workspace_projection::WorkEvent) {
            let mut bytes = serde_json::to_vec(event).expect("serialize Work event shard");
            bytes.push(b'\n');
            self.write_event_shard(&event.id, &bytes);
        }

        pub(crate) fn stage_events(&self) {
            self.git_ok(&["add", "--", WORK_EVENTS_PATH]);
        }

        fn stage_event_shards(&self) {
            self.git_ok(&["add", "--", WORK_EVENT_SHARDS_PATH]);
        }

        pub(crate) fn commit(&self, subject: &str) {
            self.git_ok(&["commit", "-qm", subject]);
        }

        pub(crate) fn push(&self) {
            self.git_ok(&["push", "-q", "origin", "main"]);
        }

        fn latest_event_commit(&self) -> String {
            self.git_stdout(&[
                "rev-list",
                "-1",
                "HEAD",
                "--",
                WORK_EVENTS_PATH,
                WORK_EVENT_SHARDS_PATH,
            ])
        }

        fn upstream_ref(&self) -> String {
            self.git_stdout(&["rev-parse", "--symbolic-full-name", "@{upstream}"])
        }

        fn settled_status(&self) -> WorkEventSettlementStatus {
            WorkEventSettlementStatus::Settled {
                event_commit: self.latest_event_commit(),
                upstream_ref: self.upstream_ref(),
            }
        }

        fn advance_remote_from_peer(&self) {
            let peer = self._root.path().join("peer");
            let clone = gwt_core::test_support::fixture_git_command(self._root.path())
                .args(["clone", "-q", "--branch", "main"])
                .arg(&self.remote)
                .arg(&peer)
                .output()
                .expect("clone peer fixture");
            assert!(
                clone.status.success(),
                "clone peer fixture: {}",
                String::from_utf8_lossy(&clone.stderr)
            );
            for args in [
                ["config", "user.email", "peer@example.com"].as_slice(),
                ["config", "user.name", "Settlement Peer"].as_slice(),
                ["config", "commit.gpgsign", "false"].as_slice(),
            ] {
                let output = gwt_core::test_support::fixture_git_command(&peer)
                    .args(args)
                    .output()
                    .expect("configure peer fixture");
                assert!(output.status.success(), "configure peer: {args:?}");
            }
            fs::write(peer.join("peer.txt"), "remote source change\n").expect("write peer source");
            for args in [
                ["add", "peer.txt"].as_slice(),
                ["commit", "-qm", "fix: advance remote source"].as_slice(),
                ["push", "-q", "origin", "main"].as_slice(),
            ] {
                let output = gwt_core::test_support::fixture_git_command(&peer)
                    .args(args)
                    .output()
                    .expect("advance peer fixture");
                assert!(
                    output.status.success(),
                    "peer git {args:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
    }

    fn generation_scoped_owner() -> crate::cli::execution_state::ExecutionOwnerKey {
        crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Spec,
            number: 2359,
        }
    }

    fn generation_scoped_successor_request(
        operation_id: &str,
        session_id: &str,
    ) -> crate::cli::execution_state::SuccessorRequest {
        crate::cli::execution_state::SuccessorRequest {
            operation_id: operation_id.to_string(),
            principal_id: format!("principal-{operation_id}"),
            work_id: None,
            source: "continue-work".to_string(),
            session_binding_id: format!("binding-{operation_id}"),
            initial_session_id: session_id.to_string(),
            entrypoint: "continue-work".to_string(),
            requested_at: UtcTimestamp::now(),
        }
    }

    fn initialize_generation_scoped_execution(
        worktree: &Path,
        session_id: &str,
    ) -> gwt_agent::session::ExecutionBindingIdentity {
        let owner = generation_scoped_owner();
        crate::cli::execution_state::materialize_at_launch(
            worktree,
            owner.kind,
            owner.number,
            session_id,
            "gwt-execute",
            false,
        )
        .expect("materialize legacy Active execution");
        crate::cli::execution_state::ensure_generation_ledger(
            worktree,
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .expect("import Active execution generation");
        crate::cli::execution_state::current_execution_binding(worktree, owner)
            .expect("load current execution binding")
            .expect("execution generation binding exists")
    }

    fn take_over_work_event_generation(worktree: &Path, from: &str, to: &str) {
        let request = crate::cli::execution_state::GenerationTakeoverRequest {
            operation_id: format!("receipt-takeover-{to}"),
            principal_id: "receipt-takeover-principal".to_string(),
            work_id: None,
            source: Some("continue-work:handoff".to_string()),
            from_session_id: from.to_string(),
            to_session_id: to.to_string(),
            reason: "verified stale owner".to_string(),
            requested_at: UtcTimestamp::now(),
        };
        let owner = generation_scoped_owner();
        crate::cli::execution_state::prepare_generation_takeover(worktree, owner, &request)
            .expect("prepare receipt generation takeover");
        crate::cli::execution_state::activate_generation_takeover(worktree, owner, &request)
            .expect("activate receipt generation takeover");
    }

    fn persist_generation_scoped_session(
        worktree: &Path,
        session_id: &str,
        identity: gwt_agent::ExecutionBindingIdentity,
        capability_generation: u64,
    ) -> gwt_agent::SessionExecutionBinding {
        let owner = generation_scoped_owner();
        let branch = gwt_git::Repository::open(worktree)
            .expect("open generation fixture repository")
            .current_branch()
            .expect("read generation fixture branch")
            .expect("generation fixture has a branch");
        let mut session = gwt_agent::Session::new(worktree, branch, gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.project_state_root = Some(worktree.to_path_buf());
        session.linked_issue_number = Some(owner.number);
        let binding = gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            repo_hash: session
                .repo_hash
                .clone()
                .expect("generation fixture repository hash"),
            owner_kind: owner.kind.as_str().to_string(),
            owner_number: owner.number,
            identity,
            capability_generation,
        };
        session
            .set_execution_binding(Some(binding.clone()))
            .expect("bind generation-scoped Session");
        session
            .save(&gwt_core::paths::gwt_sessions_dir())
            .expect("persist generation-scoped Session");
        binding
    }

    fn advance_generation_scoped_session_binding(
        session_id: &str,
        identity: gwt_agent::ExecutionBindingIdentity,
    ) -> gwt_agent::SessionExecutionBinding {
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let path = sessions_dir.join(format!("{session_id}.toml"));
        let mut session = gwt_agent::Session::load(&path).expect("load generation-scoped Session");
        let mut binding = session
            .execution_binding
            .clone()
            .expect("Session carries execution binding");
        binding.identity = identity;
        binding.capability_generation += 1;
        session
            .set_execution_binding(Some(binding.clone()))
            .expect("advance generation-scoped Session binding");
        session
            .save(&sessions_dir)
            .expect("persist advanced generation-scoped Session binding");
        binding
    }

    #[test]
    fn verification_child_activity_fixture() {
        use std::io::Read;

        let Some(ready) = std::env::var_os("GWT_VERIFY_CHILD_ACTIVITY_FIXTURE") else {
            return;
        };
        fs::write(ready, "ready").unwrap();
        let _ = std::io::stdin().read_exact(&mut [0]);
    }

    #[test]
    fn issue_3809_verification_child_progress_uses_exact_command_and_current_authority() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvOverride::set("HOME", home.path());
        let _userprofile = ScopedEnvOverride::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let session_id = "session-command-progress";
        let binding = initialize_generation_scoped_execution(dir.path(), session_id);
        persist_generation_scoped_session(dir.path(), session_id, binding.clone(), 1);
        let session = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
        )
        .unwrap();
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let started = crate::process::host_process_start_time(std::process::id()).unwrap();
        let runtime_path =
            gwt_agent::runtime_state_path(&gwt_core::paths::gwt_sessions_dir(), session_id);
        let mut runtime = gwt_agent::SessionRuntimeState::for_execution_process(
            gwt_agent::AgentStatus::Running,
            &identity,
            1,
            started,
            std::process::id(),
            started,
        );
        runtime.save(&runtime_path).unwrap();
        let ready = dir.path().join("command-ready");
        let mut command = gwt_core::process::hidden_command(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "cli::verification_record::tests::verification_child_activity_fixture",
            ])
            .env("GWT_VERIFY_CHILD_ACTIVITY_FIXTURE", &ready)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = InheritedVerificationChild::spawn(&mut command).unwrap();
        // test-hygiene: allow-wall-clock-deadline Readiness comes from the child; the deadline only bounds a failed launch.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !ready.exists() {
            assert!(
                // test-hygiene: allow-wall-clock-deadline The child readiness event determines success; this only bounds a failed launch.
                std::time::Instant::now() < deadline,
                "child never became ready"
            );
            assert!(child.spawned.child.try_wait().unwrap().is_none());
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let pid = child.spawned.child.id();
        let context = VerificationCommandActivityContext::capture(dir.path(), session_id, pid)
            .expect("a managed command has exact producing authority");
        let stopped = AtomicBool::new(false);
        let payload = context
            .sample_payload(&stopped)
            .expect("a real command blocked on I/O must publish while its exact root lives");
        let crate::runtime_daemon_events::RuntimeDaemonEvent::Scheduler { event } =
            crate::runtime_daemon_events::decode_runtime_daemon_event(
                crate::runtime_daemon_events::SCHEDULER_CHANNEL,
                payload.clone(),
                0,
            )
            .expect("the actual publication must satisfy the receiver's wire envelope")
        else {
            panic!("command progress must use Issues control channel");
        };
        assert_eq!(payload["source_pid"], std::process::id());
        assert_eq!(event["event"], "control");
        let payload = &event["payload"];
        assert_eq!(payload["child_progress"]["session_id"], session_id);
        assert_eq!(payload["child_progress"]["command_pid"], pid);
        assert_eq!(
            payload["child_progress"]["pane_runtime"],
            serde_json::json!({
                "process": [std::process::id() as u64, started],
                "host": [std::process::id() as u64, started],
                "incarnation": 1,
            })
        );
        assert_eq!(
            payload["child_progress"]["command_started_at"],
            context.command_started_at
        );
        assert_eq!(
            payload["child_progress"]["execution_identity"],
            serde_json::to_value(&context.execution_identity).unwrap()
        );
        assert!(
            UtcTimestamp::parse_rfc3339(payload["child_progress"]["at"].as_str().unwrap())
                .is_some()
        );
        runtime.runtime_incarnation = Some(2);
        runtime.save(&runtime_path).unwrap();
        assert!(
            context.sample_payload(&stopped).is_none(),
            "an unchanged Session and capability cannot lend an old command to a new pane"
        );
        runtime.runtime_incarnation = Some(1);
        runtime.save(&runtime_path).unwrap();
        stopped.store(true, Ordering::Release);
        assert!(context.sample_payload(&stopped).is_none());
        stopped.store(false, Ordering::Release);
        advance_generation_scoped_session_binding(session_id, binding);
        assert!(
            context.sample_payload(&stopped).is_none(),
            "an observer with superseded authority must fail closed"
        );
        let session = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
        )
        .unwrap();
        runtime.execution_identity =
            gwt_agent::SessionExecutionIdentity::from_session(&session).unwrap();
        runtime.save(&runtime_path).unwrap();
        let current = VerificationCommandActivityContext::capture(dir.path(), session_id, pid)
            .expect("the same live command can capture the current authority");
        child.reclaim();
        child.spawned.child.wait().unwrap();
        child.reaped = true;
        assert!(
            current.sample_payload(&stopped).is_none(),
            "the exact command root must still be alive"
        );
    }

    #[test]
    fn issue_3809_verification_child_observer_joins_on_drop() {
        use std::{sync::mpsc, time::Duration};

        assert!(VerificationCommandActivity::start(None, std::process::id()).is_none());
        let (sent, received) = mpsc::channel();
        let observer = VerificationCommandActivity::spawn(Duration::from_secs(30), move |_| {
            sent.send(()).unwrap();
        })
        .unwrap();
        received
            // test-hygiene: allow-wall-clock-deadline The channel observes admission; the timeout only bounds a missing initial notification.
            .recv_timeout(Duration::from_secs(5))
            .expect("the command scope must publish before its periodic interval");
        drop(observer);
        while received.try_recv().is_ok() {}
        assert_eq!(
            received.try_recv(),
            Err(mpsc::TryRecvError::Disconnected),
            "scope teardown must stop and join before returning"
        );
    }

    #[derive(Debug, PartialEq, Eq)]
    struct VerificationArtifactBytes {
        trusted_plan: Option<Vec<u8>>,
        trusted_run: Option<Vec<u8>>,
        mirror_plan: Option<Vec<u8>>,
        mirror_run: Option<Vec<u8>>,
    }

    fn verification_artifact_bytes(worktree: &Path) -> VerificationArtifactBytes {
        fn read_optional(path: &Path) -> Option<Vec<u8>> {
            match fs::read(path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == ErrorKind::NotFound => None,
                Err(error) => panic!("read verification artifact {}: {error}", path.display()),
            }
        }

        let trusted = crate::cli::trusted_store::trusted_dir_for_worktree(worktree);
        VerificationArtifactBytes {
            trusted_plan: trusted
                .as_ref()
                .and_then(|dir| read_optional(&dir.join("verification-plan.json"))),
            trusted_run: trusted
                .as_ref()
                .and_then(|dir| read_optional(&dir.join("verification-run.json"))),
            mirror_plan: read_optional(&plan_state_path(worktree)),
            mirror_run: read_optional(&state_path(worktree)),
        }
    }

    fn assert_verification_authority_denial(
        error: &gwt_github::SpecOpsError,
        reflected_secret: &str,
    ) {
        let diagnostic = error.to_string();
        assert!(
            diagnostic.contains("current verification authority"),
            "denial must be actionable: {diagnostic}"
        );
        assert!(
            !diagnostic.contains(reflected_secret),
            "denial must not reflect caller authority: {diagnostic}"
        );
    }

    fn run_verify_cli_as(
        worktree: &Path,
        session_id: &str,
        command: VerifyCommand,
    ) -> Result<(i32, String), gwt_github::SpecOpsError> {
        let _session = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_ID_ENV, session_id);
        let mut env = crate::cli::TestEnv::new(worktree.to_path_buf());
        crate::cli::run_collect(&mut env, crate::cli::CliCommand::Verify(command))
    }

    #[test]
    fn generation_scoped_verify_plan_rejects_foreign_session_before_current_identity_stamp() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().expect("generation-scoped caller authority repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());

        let current =
            initialize_generation_scoped_execution(dir.path(), "session-current-authority");
        persist_generation_scoped_session(
            dir.path(),
            "session-current-authority",
            current.clone(),
            1,
        );
        persist_generation_scoped_session(
            dir.path(),
            "session-foreign-authority-secret",
            current,
            1,
        );

        let artifacts_before = verification_artifact_bytes(dir.path());
        let error = run_verify_cli_as(
            dir.path(),
            "session-foreign-authority-secret",
            VerifyCommand::Plan {
                commands: vec!["git --version".to_string()],
                derive: false,
            },
        )
        .expect_err("foreign Session must not stamp the current generation identity");
        assert_verification_authority_denial(&error, "session-foreign-authority-secret");
        assert!(error.to_string().contains("session-current-authority"));
        assert!(error.to_string().contains("execution.adopt"));
        let pr_error = snapshot_current_generation_caller_binding(
            dir.path(),
            Some("session-foreign-authority-secret"),
        )
        .expect_err("a foreign PR caller must receive the same recovery guidance");
        assert!(pr_error.to_string().contains("session-current-authority"));
        assert!(pr_error.to_string().contains("execution.adopt"));
        assert!(
            load_plan(dir.path())
                .expect("inspect rejected plan")
                .is_none(),
            "foreign authority must be rejected before plan persistence"
        );
        assert_eq!(
            verification_artifact_bytes(dir.path()),
            artifacts_before,
            "foreign authority denial must not mutate verification evidence"
        );
    }

    #[test]
    fn generation_scoped_verify_run_rejects_foreign_session_before_command_dispatch() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().expect("generation-scoped run authority repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());

        let current =
            initialize_generation_scoped_execution(dir.path(), "session-current-run-authority");
        persist_generation_scoped_session(
            dir.path(),
            "session-current-run-authority",
            current.clone(),
            1,
        );
        persist_generation_scoped_session(
            dir.path(),
            "session-foreign-run-authority-secret",
            current,
            1,
        );

        let marker = dir.path().join("foreign-command-ran");
        let artifacts_before = verification_artifact_bytes(dir.path());
        let error = run_verify_cli_as(
            dir.path(),
            "session-foreign-run-authority-secret",
            VerifyCommand::Run {
                commands: vec![format!("touch {}", marker.display())],
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            },
        )
        .expect_err("foreign Session must be rejected before command dispatch");

        assert_verification_authority_denial(&error, "session-foreign-run-authority-secret");
        assert!(error.to_string().contains("session-current-run-authority"));
        assert!(error.to_string().contains("execution.adopt"));
        assert!(
            !marker.exists(),
            "foreign verification command must never be dispatched"
        );
        assert_eq!(
            verification_artifact_bytes(dir.path()),
            artifacts_before,
            "foreign run denial must not mutate verification evidence"
        );
    }

    #[test]
    fn generation_scoped_verify_rejects_missing_malformed_and_stale_durable_session() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().expect("invalid durable Session repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let session_id = "session-invalid-authority-secret";
        let current = initialize_generation_scoped_execution(dir.path(), session_id);

        let missing_before = verification_artifact_bytes(dir.path());
        let missing_error = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Plan {
                commands: vec!["git --version".to_string()],
                derive: false,
            },
        )
        .expect_err("missing durable Session must fail closed");
        assert_verification_authority_denial(&missing_error, session_id);
        assert_eq!(
            verification_artifact_bytes(dir.path()),
            missing_before,
            "missing Session denial must be zero-write"
        );

        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        fs::create_dir_all(&sessions_dir).expect("create Session directory");
        fs::write(
            sessions_dir.join(format!("{session_id}.toml")),
            "this is not valid = [toml",
        )
        .expect("persist malformed Session");
        let malformed_before = verification_artifact_bytes(dir.path());
        let malformed_error = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Plan {
                commands: vec!["git --version".to_string()],
                derive: false,
            },
        )
        .expect_err("malformed durable Session must fail closed");
        assert_verification_authority_denial(&malformed_error, session_id);
        assert_eq!(
            verification_artifact_bytes(dir.path()),
            malformed_before,
            "malformed Session denial must be zero-write"
        );

        let mut stale_identity = current;
        stale_identity.ledger_head_hash = "stale-ledger-head-secret".to_string();
        persist_generation_scoped_session(dir.path(), session_id, stale_identity, 1);
        let stale_before = verification_artifact_bytes(dir.path());
        let stale_error = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Plan {
                commands: vec!["git --version".to_string()],
                derive: false,
            },
        )
        .expect_err("stale durable Session binding must fail closed");
        assert_verification_authority_denial(&stale_error, "stale-ledger-head-secret");
        assert_eq!(
            verification_artifact_bytes(dir.path()),
            stale_before,
            "stale Session denial must be zero-write"
        );
    }

    #[test]
    fn completed_generation_rejects_exact_terminal_session_without_writes_or_dispatch() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().expect("completed generation repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let owner = generation_scoped_owner();
        let session_id = "session-completed-authority-secret";

        let active = initialize_generation_scoped_execution(dir.path(), session_id);
        persist_generation_scoped_session(dir.path(), session_id, active, 1);
        assert!(matches!(
            crate::cli::execution_state::settle(
                dir.path(),
                session_id,
                crate::cli::execution_state::ExecutionSettlement::Completed,
            )
            .expect("settle completed generation"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        let terminal = crate::cli::execution_state::current_execution_binding(dir.path(), owner)
            .expect("load completed generation binding")
            .expect("completed generation binding exists");
        advance_generation_scoped_session_binding(session_id, terminal);

        let artifacts_before = verification_artifact_bytes(dir.path());
        let plan_error = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Plan {
                commands: vec!["git --version".to_string()],
                derive: false,
            },
        )
        .expect_err("Completed generation must not register evidence");
        assert_verification_authority_denial(&plan_error, session_id);

        let marker = dir.path().join("completed-command-ran");
        let run_error = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Run {
                commands: vec![format!("touch {}", marker.display())],
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            },
        )
        .expect_err("Completed generation must not dispatch verification commands");
        assert_verification_authority_denial(&run_error, session_id);
        assert!(
            !marker.exists(),
            "Completed generation must be rejected before command dispatch"
        );
        assert_eq!(
            verification_artifact_bytes(dir.path()),
            artifacts_before,
            "terminal authority denial must not mutate verification evidence"
        );
    }

    // Issue #4029 AC-1 / AC-2 / AC-3: `execution.status` advertises
    // `verify.plan` / `verify.run` through the exact gate `verify.*` enforces.
    // The owning Session of a Blocked (terminal) record keeps them; another
    // Session loses them but can adopt the dead holder's record (Issue #4154).
    #[test]
    fn execution_status_advertises_verify_recoveries_only_to_the_authorized_session() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().expect("blocked status recovery repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let owner_session = "session-4029-owner";
        let other_session = "session-4029-other";

        let active = initialize_generation_scoped_execution(dir.path(), owner_session);
        persist_generation_scoped_session(dir.path(), owner_session, active.clone(), 1);
        persist_generation_scoped_session(dir.path(), other_session, active, 1);
        assert!(matches!(
            crate::cli::execution_state::settle(
                dir.path(),
                owner_session,
                crate::cli::execution_state::ExecutionSettlement::Blocked {
                    reason: "startup recovery found only dead Hosts".to_string(),
                    missing_verification: Some("startup Active holder liveness".to_string()),
                },
            )
            .expect("settle blocked generation"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));

        let owner_status = crate::cli::execution_state::diagnose(dir.path(), Some(owner_session));
        assert_eq!(
            owner_status.binding_state,
            crate::cli::execution_state::ExecutionBindingState::Terminal
        );
        assert!(
            snapshot_verification_caller_authority(dir.path(), owner_session).is_ok(),
            "the owning Session keeps verification authority on a Blocked record"
        );
        for operation in ["verify.plan", "verify.run"] {
            assert!(
                owner_status
                    .available_recoveries
                    .contains(&operation.to_string()),
                "owning Session must keep `{operation}`: {:?}",
                owner_status.available_recoveries
            );
        }
        assert_eq!(
            owner_status.recovery_hint, None,
            "the owning Session can still recover in place"
        );

        let other_status = crate::cli::execution_state::diagnose(dir.path(), Some(other_session));
        assert_eq!(
            other_status.binding_state,
            crate::cli::execution_state::ExecutionBindingState::Terminal
        );
        let denial = snapshot_verification_caller_authority(dir.path(), other_session)
            .expect_err("another Session has no verification authority")
            .to_string();
        assert!(
            denial.contains("current verification authority"),
            "denial must be the same gate `verify.*` enforces: {denial}"
        );
        assert_eq!(
            other_status.available_recoveries,
            vec!["execution.adopt"],
            "another Session can adopt the dead holder's record, but cannot run `verify.*`"
        );
        assert_eq!(
            other_status.recovery_hint, None,
            "a Session with an available ownership transfer does not need a fresh launch"
        );
        for operation in ["verify.plan", "verify.run"] {
            let probe = other_status
                .recovery_probes
                .iter()
                .find(|probe| probe.operation == operation)
                .unwrap_or_else(|| panic!("{operation} probe"));
            assert_eq!(
                probe.state,
                crate::cli::governance::RecoveryProbeState::Unavailable
            );
            assert_eq!(
                probe.governance.cause,
                Some(crate::cli::governance::GovernanceCause::Authority)
            );
            let reason = probe.reason.as_deref().unwrap_or_default();
            assert!(
                reason.contains("unavailable is a consequence")
                    && reason.contains("recover the owning Session authority"),
                "authority loss must explain verification unavailability and recovery: {probe:?}"
            );
        }
    }

    #[test]
    fn revoked_monitor_runtime_cannot_verify_but_a_new_incarnation_can_recover() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvOverride::set("HOME", home.path());
        let _userprofile = ScopedEnvOverride::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let session_id = "session-revoked-monitor-runtime";
        let binding = initialize_generation_scoped_execution(dir.path(), session_id);
        persist_generation_scoped_session(dir.path(), session_id, binding, 1);
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let session =
            gwt_agent::Session::load(&sessions.join(format!("{session_id}.toml"))).unwrap();
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let pid = std::process::id();
        let started = crate::process::host_process_start_time(pid).unwrap();
        let mut runtime = gwt_agent::SessionRuntimeState::for_execution_process(
            gwt_agent::AgentStatus::Running,
            &identity,
            17,
            started,
            pid,
            started,
        );
        let path = gwt_agent::runtime_state_path_for_pid(&sessions, pid, session_id);
        runtime.save(&path).unwrap();
        let _runtime = ScopedEnvOverride::set(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV, &path);
        assert!(snapshot_verification_caller_authority(dir.path(), session_id).is_ok());

        let mut prefs = serde_json::to_value(crate::SchedulerPrefs::default()).unwrap();
        prefs["monitor_runtime_stop_requests"] = serde_json::json!([{
            "issue_number": generation_scoped_owner().number,
            "window_id": "gone-window", "session_id": session_id,
            "execution_identity": identity, "host_pid": pid, "host_started_at": started,
            "runtime_incarnation": 17, "child_pid": pid, "child_started_at": started,
            "requested_at": UtcTimestamp::now().to_rfc3339(),
        }]);
        let mut prefs: crate::SchedulerPrefs = serde_json::from_value(prefs).unwrap();
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(dir.path());
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        let before = verification_artifact_bytes(dir.path());
        let error = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Run {
                commands: vec!["git --version".into()],
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            },
        )
        .expect_err("revoked runtime must be rejected before lease admission or dispatch");
        assert!(error.to_string().contains("runtime"));
        assert!(error.to_string().contains("incarnation"));
        assert_eq!(verification_artifact_bytes(dir.path()), before);
        assert_eq!(
            execution_state::load(dir.path()).unwrap().unwrap().status,
            execution_state::ExecutionControlStatus::Active,
            "runtime revocation must preserve the ECR recovery contract",
        );

        runtime.runtime_incarnation = Some(18);
        runtime.save(&path).unwrap();
        assert!(
            snapshot_verification_caller_authority(dir.path(), session_id).is_err(),
            "changing only the sidecar incarnation cannot revive the revoked OS process"
        );
        assert_eq!(verification_artifact_bytes(dir.path()), before);

        // The actual caller is beneath this still-live OS parent. Retargeting
        // the sidecar child to the caller cannot escape its revoked ancestry.
        let mut processes = sysinfo::System::new().expect("capture caller ancestry");
        let caller = sysinfo::Pid::from_u32(pid);
        processes.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&[caller]),
            true,
            sysinfo::ProcessRefreshKind::nothing(),
        );
        let parent_pid = processes
            .process(caller)
            .and_then(sysinfo::Process::parent)
            .unwrap()
            .as_u32();
        let parent_started = crate::process::host_process_start_time(parent_pid).unwrap();
        assert!(crate::process::is_descendant_of(pid, parent_pid).unwrap());
        prefs.monitor_runtime_stop_requests[0].child_pid = parent_pid;
        prefs.monitor_runtime_stop_requests[0].child_started_at = parent_started;
        // The revoked child remains authoritative after its old host is gone.
        prefs.monitor_runtime_stop_requests[0].host_started_at = started.saturating_sub(1);
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        assert!(
            snapshot_verification_caller_authority(dir.path(), session_id).is_err(),
            "a descendant of the revoked process cannot use a retargeted sidecar"
        );
        assert_eq!(verification_artifact_bytes(dir.path()), before);

        // Model a historical receipt whose PID has since been reused by this
        // new OS process. Its actual start identity is independently validated.
        prefs.monitor_runtime_stop_requests[0].child_pid = pid;
        prefs.monitor_runtime_stop_requests[0].child_started_at = started.saturating_sub(1);
        crate::save_scheduler_prefs(&prefs_path, &prefs).unwrap();
        assert!(
            snapshot_verification_caller_authority(dir.path(), session_id).is_ok(),
            "a fresh OS process incarnation can resume without a full-matrix recovery"
        );
        let _missing_runtime = ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV);
        assert!(
            snapshot_verification_caller_authority(dir.path(), session_id).is_err(),
            "a revoked Session cannot omit runtime evidence to regain admission"
        );
    }

    #[test]
    fn blocked_generation_accepts_exact_same_session_for_recovery_evidence() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedEnvOverride::set("HOME", home.path());
        let _userprofile = ScopedEnvOverride::set("USERPROFILE", home.path());
        fs::create_dir_all(home.path().join(".gwt")).unwrap();
        fs::write(
            gwt_config::Settings::global_config_path_for_home(home.path()),
            "[verification]\ndisk_budget_bytes=0\n[build_artifact_gc]\nbelow_bytes=0\nbelow_percent=0\n",
        )
        .unwrap();
        let dir = tempfile::tempdir().expect("blocked generation recovery repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let owner = generation_scoped_owner();
        let session_id = "session-blocked-recovery-authority";

        let active = initialize_generation_scoped_execution(dir.path(), session_id);
        persist_generation_scoped_session(dir.path(), session_id, active, 1);
        assert!(matches!(
            crate::cli::execution_state::settle(
                dir.path(),
                session_id,
                crate::cli::execution_state::ExecutionSettlement::Blocked {
                    reason: "verification evidence required".to_string(),
                    missing_verification: Some("verify.run".to_string()),
                },
            )
            .expect("settle blocked generation"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        let blocked = crate::cli::execution_state::current_execution_binding(dir.path(), owner)
            .expect("load blocked generation binding")
            .expect("blocked generation binding exists");
        let commands = vec!["git --version".to_string()];

        let (plan_code, _) = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Plan {
                commands: commands.clone(),
                derive: false,
            },
        )
        .expect("exact Blocked owner Session may register recovery plan");
        assert_eq!(plan_code, 0);
        let (run_code, _) = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Run {
                commands: commands.clone(),
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            },
        )
        .expect("exact Blocked owner Session may produce recovery evidence");
        assert_eq!(run_code, 0);

        let plan = load_plan(dir.path())
            .expect("load Blocked recovery plan")
            .expect("Blocked recovery plan exists");
        let record = load(dir.path())
            .expect("load Blocked recovery run")
            .expect("Blocked recovery run exists");
        assert_eq!(plan.execution_binding.as_ref(), Some(&blocked));
        assert_eq!(record.execution_binding.as_ref(), Some(&blocked));
        assert_eq!(
            evaluate_evidence(dir.path(), session_id, Some(owner.number)),
            EvidenceStatus::Fresh
        );
    }

    #[test]
    fn ledgerless_execution_preserves_legacy_verify_cli_compatibility() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedEnvOverride::set("HOME", home.path());
        let _userprofile = ScopedEnvOverride::set("USERPROFILE", home.path());
        fs::create_dir_all(home.path().join(".gwt")).unwrap();
        fs::write(
            gwt_config::Settings::global_config_path_for_home(home.path()),
            "[verification]\ndisk_budget_bytes=0\n[build_artifact_gc]\nbelow_bytes=0\nbelow_percent=0\n",
        )
        .unwrap();
        let dir = tempfile::tempdir().expect("ledgerless compatibility repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let owner = generation_scoped_owner();
        let session_id = "session-ledgerless-legacy";
        crate::cli::execution_state::materialize_at_launch(
            dir.path(),
            owner.kind,
            owner.number,
            session_id,
            "gwt-execute",
            false,
        )
        .expect("materialize ledgerless legacy execution");
        let commands = vec!["git --version".to_string()];

        assert_eq!(
            run_verify_cli_as(
                dir.path(),
                session_id,
                VerifyCommand::Plan {
                    commands: commands.clone(),
                    derive: false,
                },
            )
            .expect("ledgerless verify.plan remains compatible")
            .0,
            0
        );
        assert_eq!(
            run_verify_cli_as(
                dir.path(),
                session_id,
                VerifyCommand::Run {
                    commands: commands.clone(),
                    max_wait_secs: None,
                    headed_e2e_commands: Vec::new(),
                    user_verification_result: None,
                },
            )
            .expect("ledgerless verify.run remains compatible")
            .0,
            0
        );
        let plan = load_plan(dir.path())
            .expect("load legacy plan")
            .expect("legacy plan exists");
        let record = load(dir.path())
            .expect("load legacy run")
            .expect("legacy run exists");
        assert_eq!(plan.owner_number, Some(owner.number));
        assert_eq!(record.owner_number, Some(owner.number));
        assert_eq!(plan.execution_binding, None);
        assert_eq!(record.execution_binding, None);
    }

    #[test]
    fn verify_plan_rejects_capability_rotation_after_dispatch_before_commit() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().expect("verify.plan capability race repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let session_id = "session-plan-capability-race";
        let current = initialize_generation_scoped_execution(dir.path(), session_id);
        persist_generation_scoped_session(dir.path(), session_id, current.clone(), 1);
        let artifacts_before = verification_artifact_bytes(dir.path());
        let session_for_hook = session_id.to_string();
        crate::cli::trusted_store::set_write_lease_acquired_hook(move || {
            advance_generation_scoped_session_binding(&session_for_hook, current);
        });

        let error = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Plan {
                commands: vec!["git --version".to_string()],
                derive: false,
            },
        )
        .expect_err("capability rotation before plan commit must fail closed");
        assert_verification_authority_denial(&error, session_id);
        assert_eq!(
            verification_artifact_bytes(dir.path()),
            artifacts_before,
            "capability race must leave plan/run evidence byte-equivalent"
        );
    }

    #[test]
    fn verify_run_rejects_capability_rotation_before_command_dispatch() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let dir = tempfile::tempdir().expect("verify.run dispatch race repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let session_id = "session-run-dispatch-capability-race";
        let current = initialize_generation_scoped_execution(dir.path(), session_id);
        persist_generation_scoped_session(dir.path(), session_id, current.clone(), 1);
        run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Plan {
                commands: vec!["git --version".to_string()],
                derive: false,
            },
        )
        .expect("register plan before dispatch race");
        let artifacts_before = verification_artifact_bytes(dir.path());
        let marker = dir.path().join("capability-race-command-ran");
        let session_for_hook = session_id.to_string();
        crate::cli::trusted_store::set_write_lease_acquired_hook(move || {
            advance_generation_scoped_session_binding(&session_for_hook, current);
        });

        let error = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Run {
                commands: vec![format!("touch {}", marker.display())],
                max_wait_secs: None,
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            },
        )
        .expect_err("capability rotation before dispatch must fail closed");
        assert_verification_authority_denial(&error, session_id);
        assert!(
            !marker.exists(),
            "revoked capability must be rejected before command dispatch"
        );
        assert_eq!(
            verification_artifact_bytes(dir.path()),
            artifacts_before,
            "dispatch denial must leave verification evidence byte-equivalent"
        );
    }

    #[test]
    fn verify_run_rejects_capability_rotation_after_commands_before_commit() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedEnvOverride::set("HOME", home.path());
        let _userprofile = ScopedEnvOverride::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().expect("verify.run capability race repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let session_id = "session-run-capability-race";
        let current = initialize_generation_scoped_execution(dir.path(), session_id);
        persist_generation_scoped_session(dir.path(), session_id, current.clone(), 1);
        let commands = vec!["git --version".to_string()];
        run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Plan {
                commands: commands.clone(),
                derive: false,
            },
        )
        .expect("register plan before run race");
        let authority = snapshot_verification_caller_authority(dir.path(), session_id)
            .expect("snapshot verification caller before run");
        let mut artifacts_before_rotation = None;
        let session_for_hook = session_id.to_string();

        let error = run_verification_inner(
            dir.path(),
            session_id,
            &commands,
            Some(&authority),
            &[],
            RunOptions::default(),
            || {
                artifacts_before_rotation = Some(verification_artifact_bytes(dir.path()));
                advance_generation_scoped_session_binding(&session_for_hook, current);
            },
        )
        .expect_err("capability rotation before run commit must fail closed")
        .to_string();
        assert!(
            error.contains("current verification authority"),
            "run commit denial must be actionable: {error}"
        );
        assert!(
            !error.contains(session_id),
            "run commit denial must not reflect caller identity: {error}"
        );
        assert_eq!(
            verification_artifact_bytes(dir.path()),
            artifacts_before_rotation.expect("snapshot immediately before authority rotation"),
            "revoked capability must leave the running evidence byte-equivalent"
        );
    }

    #[test]
    fn generation_scoped_verification_plan_and_run_bind_exact_execution_identity() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedEnvOverride::set("HOME", home.path());
        let _userprofile = ScopedEnvOverride::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().expect("generation-scoped verification repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());

        let expected = initialize_generation_scoped_execution(dir.path(), "session-generation-a");
        let commands = vec!["git --version".to_string()];
        let (run, _) = plan_and_run(dir.path(), "session-generation-a", &commands);
        let plan = load_plan(dir.path())
            .expect("load generation-scoped plan")
            .expect("generation-scoped plan exists");

        assert_eq!(plan.execution_binding.as_ref(), Some(&expected));
        assert_eq!(run.execution_binding.as_ref(), Some(&expected));
        assert_eq!(
            evaluate_evidence(dir.path(), "session-generation-a", Some(2359)),
            EvidenceStatus::Fresh
        );
    }

    #[test]
    fn generation_scoped_successor_rejects_predecessor_verification_evidence() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _spawn_host = crate::cli::test_support::declare_inherited_spawn_host();
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedEnvOverride::set("HOME", home.path());
        let _userprofile = ScopedEnvOverride::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().expect("generation-scoped predecessor repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        // This recovery test needs successful admission in its private HOME,
        // independent of the host's free disk space.
        fs::create_dir_all(home.path().join(".gwt")).unwrap();
        fs::write(
            gwt_config::Settings::global_config_path_for_home(home.path()),
            "[verification]\nslots=1\ndisk_budget_bytes=0\n[build_artifact_gc]\nbelow_bytes=0\nbelow_percent=0\n",
        )
        .unwrap();
        let owner = generation_scoped_owner();

        let predecessor = initialize_generation_scoped_execution(dir.path(), "session-predecessor");
        let commands = vec!["git --version".to_string()];
        let (run, _) = plan_and_run(dir.path(), "session-predecessor", &commands);
        assert_eq!(run.execution_binding.as_ref(), Some(&predecessor));
        assert!(matches!(
            crate::cli::execution_state::settle(
                dir.path(),
                "session-predecessor",
                crate::cli::execution_state::ExecutionSettlement::Completed,
            )
            .expect("settle predecessor generation"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));

        let request =
            generation_scoped_successor_request("successor-verification", "session-successor");
        crate::cli::execution_state::prepare_successor(dir.path(), owner, &request)
            .expect("prepare successor generation");
        crate::cli::execution_state::activate_successor(dir.path(), owner, &request)
            .expect("activate successor generation");
        let successor = crate::cli::execution_state::current_execution_binding(dir.path(), owner)
            .expect("load successor binding")
            .expect("successor binding exists");
        assert_ne!(successor, predecessor);

        assert_eq!(
            evaluate_evidence(dir.path(), "session-predecessor", Some(2359)),
            EvidenceStatus::WrongGeneration,
            "same owner/session/fingerprint predecessor evidence must not satisfy the successor"
        );

        // Simulate a GUI restart that lost both runner and watchdog, followed
        // by another host process reusing the old runner's PID.
        let mut unfinished = run;
        unfinished.lifecycle = Some(interruption::RunLifecycle::running("old-runner"));
        let mut document = serde_json::to_value(unfinished).unwrap();
        document["lifecycle"]["runner_started_at"] =
            (crate::process::host_process_start_time(std::process::id()).unwrap() + 1).into();
        save(dir.path(), &serde_json::from_value(document).unwrap()).unwrap();
        persist_generation_scoped_session(dir.path(), "session-successor", successor.clone(), 1);
        run_verify_cli_as(
            dir.path(),
            "session-successor",
            VerifyCommand::Plan {
                commands: commands.clone(),
                derive: false,
            },
        )
        .unwrap();
        let (code, output) = run_verify_cli_as(
            dir.path(),
            "session-successor",
            VerifyCommand::Run {
                commands,
                max_wait_secs: Some(0),
                headed_e2e_commands: Vec::new(),
                user_verification_result: None,
            },
        )
        .unwrap();
        assert_eq!(code, 0, "{output}");
        let completed = load(dir.path()).unwrap().unwrap();
        assert_eq!(
            completed.execution_binding.as_ref(),
            Some(&successor),
            "{output}"
        );
        assert!(completed.all_passed);
        assert_eq!(
            evaluate_evidence(dir.path(), "session-successor", Some(2359)),
            EvidenceStatus::Fresh
        );
    }

    #[test]
    fn generation_scoped_legacy_evidence_becomes_audit_only_after_ledger_import() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedEnvOverride::set("HOME", home.path());
        let _userprofile = ScopedEnvOverride::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().expect("legacy evidence repository");
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        let owner = generation_scoped_owner();

        crate::cli::execution_state::materialize_at_launch(
            dir.path(),
            owner.kind,
            owner.number,
            "session-legacy-evidence",
            "gwt-execute",
            false,
        )
        .expect("materialize legacy execution");
        let commands = vec!["git --version".to_string()];
        let (legacy_run, _) = plan_and_run(dir.path(), "session-legacy-evidence", &commands);
        assert!(
            legacy_run.execution_binding.is_none(),
            "pre-ledger evidence remains readable as legacy audit history"
        );
        assert_eq!(
            evaluate_evidence(dir.path(), "session-legacy-evidence", Some(2359)),
            EvidenceStatus::Fresh
        );
        assert!(matches!(
            crate::cli::execution_state::settle(
                dir.path(),
                "session-legacy-evidence",
                crate::cli::execution_state::ExecutionSettlement::Completed,
            )
            .expect("settle legacy execution"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        crate::cli::execution_state::ensure_generation_ledger(
            dir.path(),
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Unknown,
        )
        .expect("import verified legacy terminal generation");

        assert_eq!(
            evaluate_evidence(dir.path(), "session-legacy-evidence", Some(2359)),
            EvidenceStatus::WrongGeneration,
            "legacy unbound evidence must not authorize a generation-aware completion gate"
        );
    }

    #[test]
    fn generation_scoped_work_settlement_accepts_completed_lifecycle_prefix() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let owner = generation_scoped_owner();
        let session_id = "session-settlement-completed";

        let active = initialize_generation_scoped_execution(&fixture.repo, session_id);
        let receipt = save_work_event_settlement_record(&fixture.repo, session_id, true)
            .expect("persist Active-head Work settlement receipt");
        assert!(receipt.status.is_settled());
        assert_eq!(receipt.execution_binding.as_ref(), Some(&active));

        assert!(matches!(
            crate::cli::execution_state::settle(
                &fixture.repo,
                session_id,
                crate::cli::execution_state::ExecutionSettlement::Completed,
            )
            .expect("settle the receipt-owning generation"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        let completed =
            crate::cli::execution_state::current_execution_binding(&fixture.repo, owner)
                .expect("load Completed binding")
                .expect("Completed binding exists");
        assert_eq!(completed.generation_id, active.generation_id);
        assert_eq!(completed.binding_id, active.binding_id);
        assert_ne!(completed.ledger_head_hash, active.ledger_head_hash);

        assert_eq!(
            work_event_settlement_refusal(&fixture.repo),
            None,
            "an authentic same-Session lifecycle prefix must authorize Completed PR handoff",
        );
    }

    #[test]
    fn generation_scoped_work_settlement_rejects_foreign_or_tampered_receipt_identity() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let session_id = "session-settlement-owner";

        initialize_generation_scoped_execution(&fixture.repo, session_id);
        let mut receipt = save_work_event_settlement_record(&fixture.repo, session_id, true)
            .expect("persist owning Session Work settlement receipt");
        assert!(receipt.status.is_settled());
        receipt.session_id = "session-settlement-foreign".to_string();
        persist_work_event_settlement_record(&fixture.repo, &receipt)
            .expect("persist foreign-provenance receipt fixture");

        let refusal = work_event_settlement_refusal(&fixture.repo)
            .expect("a foreign receipt Session must fail closed");
        assert!(refusal.contains("generation"), "{refusal}");
        assert!(!refusal.contains("predecessor"), "{refusal}");
        assert!(refusal.contains("Session or ledger binding"), "{refusal}");

        receipt.session_id = session_id.to_string();
        receipt
            .execution_binding
            .as_mut()
            .expect("receipt is generation-bound")
            .ledger_head_hash = "arbitrary-ledger-head".to_string();
        persist_work_event_settlement_record(&fixture.repo, &receipt)
            .expect("persist arbitrary-head receipt fixture");
        let refusal = work_event_settlement_refusal(&fixture.repo)
            .expect("an arbitrary same-generation receipt head must fail closed");
        assert!(refusal.contains("generation"), "{refusal}");
        assert!(!refusal.contains("predecessor"), "{refusal}");
        assert!(refusal.contains("Session or ledger binding"), "{refusal}");
    }

    #[test]
    fn generation_scoped_work_settlement_accepts_audited_takeover_history() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let session_id = "session-settlement-before-takeover";

        initialize_generation_scoped_execution(&fixture.repo, session_id);
        let receipt = save_work_event_settlement_record(&fixture.repo, session_id, false)
            .expect("persist pre-takeover Work settlement receipt");
        assert!(receipt.status.is_settled());
        take_over_work_event_generation(
            &fixture.repo,
            session_id,
            "session-settlement-after-takeover",
        );

        assert_eq!(
            crate::cli::execution_state::diagnose(&fixture.repo, None)
                .work_event_receipt_matches_current_generation,
            Some(true),
            "an audited takeover preserves the receipt's generation provenance",
        );
        assert_eq!(work_event_settlement_refusal(&fixture.repo), None);
        assert!(
            open_obligation_is_superseded(&fixture.repo, &receipt),
            "the new writer's Done must still be able to replace an inherited receipt"
        );
    }

    #[test]
    fn completed_legacy_execution_preserves_foreign_work_receipt() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let owner = generation_scoped_owner();
        let current_session = "legacy-current-writer";
        execution_state::materialize_at_launch(
            &fixture.repo,
            owner.kind,
            owner.number,
            current_session,
            "gwt-execute",
            false,
        )
        .unwrap();
        fixture.append_event("foreign-legacy-work");
        let foreign =
            save_work_event_settlement_record(&fixture.repo, "foreign-legacy-writer", true)
                .unwrap();
        assert!(foreign.obligation_open);
        assert!(foreign.execution_binding.is_none());
        plan_and_run(
            &fixture.repo,
            current_session,
            &["git --version".to_string()],
        );
        assert!(execution_state::settle_completed_best_effort_guarded(
            &fixture.repo,
            current_session,
            owner.number,
            None,
        ));
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .unwrap()
                .unwrap(),
            foreign,
            "a ledgerless completion cannot inherit a foreign Session's obligation"
        );
    }

    #[test]
    fn session_launch_after_completed_execution_preserves_work_event_settlement() {
        use crate::project_runtime::launch_payload::{ActiveAgentSession, WorkspaceResumeContext};
        use crate::project_runtime::workspace::{
            save_resumed_workspace_projection, save_start_work_workspace_projection,
        };

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let owner = generation_scoped_owner();
        let previous_session = "session-before-completion";
        initialize_generation_scoped_execution(&fixture.repo, previous_session);
        seed_canonical_work(&fixture, previous_session, true);
        fixture.stage_event_shards();
        fixture.commit("chore(work): deliver terminal Work");
        fixture.push();
        assert!(matches!(
            execution_state::settle(
                &fixture.repo,
                previous_session,
                execution_state::ExecutionSettlement::Completed,
            )
            .unwrap(),
            execution_state::SettleResult::Settled(_)
        ));
        let receipt =
            save_work_event_settlement_record(&fixture.repo, previous_session, false).unwrap();
        assert!(receipt.status.is_settled());

        let mut session = ActiveAgentSession {
            window_id: "window-start".into(),
            session_id: "session-after-start".into(),
            agent_id: "codex".into(),
            branch_name: "main".into(),
            display_name: "Codex".into(),
            worktree_path: fixture.repo.clone(),
            agent_project_root: fixture.repo.display().to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            tab_id: "tab".into(),
        };
        save_start_work_workspace_projection(
            &fixture.repo,
            &session,
            "origin/main",
            Some(owner.number),
            Some(owner),
            None,
            None,
        )
        .unwrap();
        session.window_id = "window-resume".into();
        session.session_id = "session-after-resume".into();
        save_resumed_workspace_projection(
            &fixture.repo,
            &session,
            None,
            Some(owner.number),
            Some(owner),
            &WorkspaceResumeContext {
                title: None,
                owner: None,
                summary: None,
                next_action: None,
            },
            None,
        )
        .unwrap();

        let refreshed =
            save_work_event_settlement_record(&fixture.repo, previous_session, false).unwrap();
        assert!(refreshed.status.is_settled(), "{:?}", refreshed.status);
        let diagnosis = execution_state::diagnose(&fixture.repo, None);
        assert_eq!(diagnosis.settlement_severity, "clear");
        assert!(diagnosis.settlement_dirty_paths.is_empty());
        assert_eq!(work_event_settlement_refusal(&fixture.repo), None);
        assert!(canonical_work_for_worktree_is_terminal(&fixture.repo));
        let projection = gwt_core::workspace_projection::load_workspace_projection(&fixture.repo)
            .unwrap()
            .unwrap();
        for session_id in ["session-after-start", "session-after-resume"] {
            assert!(projection
                .unassigned_agents()
                .any(|agent| agent.session_id == session_id));
        }
    }

    #[test]
    fn generation_scoped_work_settlement_rejects_predecessor_receipt() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let owner = generation_scoped_owner();

        initialize_generation_scoped_execution(&fixture.repo, "session-settlement-predecessor");
        assert!(matches!(
            crate::cli::execution_state::settle(
                &fixture.repo,
                "session-settlement-predecessor",
                crate::cli::execution_state::ExecutionSettlement::CompletedWithEvidence {
                    evidence: execution_state::ExecutionCompletionEvidence {
                        verification_record_id: "predecessor-run".into(),
                        verification_run_hash: "predecessor-run-hash".into(),
                        verification_plan_hash: "predecessor-plan-hash".into(),
                        used_typed_quarantine: false,
                    },
                },
            )
            .expect("settle predecessor before its delivery receipt"),
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        let predecessor =
            crate::cli::execution_state::current_execution_binding(&fixture.repo, owner)
                .expect("load terminal predecessor binding")
                .expect("terminal predecessor binding exists");
        let completed = execution_state::load(&fixture.repo).unwrap().unwrap();
        let receipt = save_work_event_settlement_record(
            &fixture.repo,
            "session-settlement-predecessor",
            true,
        )
        .expect("persist predecessor Work settlement");
        assert!(receipt.status.is_settled());
        assert_eq!(receipt.execution_binding.as_ref(), Some(&predecessor));

        let request =
            generation_scoped_successor_request("successor-settlement", "session-settlement-next");
        crate::cli::execution_state::prepare_successor(&fixture.repo, owner, &request)
            .expect("prepare settlement successor");
        crate::cli::execution_state::activate_successor(&fixture.repo, owner, &request)
            .expect("activate settlement successor");

        let refusal = work_event_settlement_refusal(&fixture.repo)
            .expect("predecessor settlement must not authorize successor completion");
        assert!(
            refusal.contains("generation") && refusal.contains("predecessor"),
            "generation mismatch must be actionable without leaking secrets: {refusal}"
        );
        // #4011: a live canonical Work can still receive this generation's own
        // terminal update, so the refusal must name that exact step instead of
        // a generic "settle and push" that the agent cannot map to an operation.
        assert!(
            refusal.contains("workspace.update") && refusal.contains("current generation"),
            "a live Work refusal must name the terminal workspace.update the current generation still owes: {refusal}"
        );

        let mut current_receipt = receipt;
        current_receipt.session_id = request.initial_session_id;
        current_receipt.execution_binding =
            execution_state::current_execution_binding(&fixture.repo, owner).unwrap();
        current_receipt.obligation_open = true;
        persist_work_event_settlement_record(&fixture.repo, &current_receipt).unwrap();
        close_completed_work_event_obligation_locked(&fixture.repo, &completed).unwrap();
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .unwrap()
                .unwrap(),
            current_receipt,
            "a predecessor completion must not close the current generation's receipt"
        );
    }

    #[test]
    fn delivered_successor_can_record_no_action_without_inheriting_predecessor_receipt() {
        use crate::cli::delivered_owner::{self, NoActionOutcome, NoActionRefusal};

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let owner = generation_scoped_owner();
        let predecessor_session = "delivered-predecessor";
        initialize_generation_scoped_execution(&fixture.repo, predecessor_session);
        let receipt =
            save_work_event_settlement_record(&fixture.repo, predecessor_session, true).unwrap();
        execution_state::settle(
            &fixture.repo,
            predecessor_session,
            execution_state::ExecutionSettlement::Completed,
        )
        .unwrap();
        let request = generation_scoped_successor_request(
            "delivered-successor",
            "delivered-successor-session",
        );
        execution_state::prepare_successor(&fixture.repo, owner, &request).unwrap();
        execution_state::activate_successor(&fixture.repo, owner, &request).unwrap();
        persist_generation_scoped_session(
            &fixture.repo,
            &request.initial_session_id,
            execution_state::current_execution_binding(&fixture.repo, owner)
                .unwrap()
                .unwrap(),
            1,
        );
        assert!(work_event_settlement_refusal(&fixture.repo)
            .unwrap()
            .contains("predecessor execution generation"));
        assert!(
            !work_event_receipt_authorizes_current_generation(&fixture.repo, &receipt).unwrap()
        );

        // Issue #7501: source still awaiting delivery must keep refusing No Action.
        let source = fixture.repo.join("undelivered.rs");
        fs::write(&source, "undelivered source").unwrap();
        let before = execution_state::record_contents(&fixture.repo).unwrap();
        assert!(matches!(
            delivered_owner::record_no_action(
                &fixture.repo,
                &request.initial_session_id,
                "delivered"
            )
            .unwrap(),
            NoActionOutcome::Refused(NoActionRefusal::SourceChanges { .. })
        ));
        assert_eq!(
            execution_state::record_contents(&fixture.repo).unwrap(),
            before
        );
        fs::remove_file(source).unwrap();

        // Once the base contains the source, one operation settles this generation
        // without promoting the predecessor's receipt or claiming fresh verification.
        assert!(matches!(
            delivered_owner::record_no_action(
                &fixture.repo,
                &request.initial_session_id,
                "delivered"
            )
            .unwrap(),
            NoActionOutcome::Recorded(_)
        ));
        let settled = execution_state::load(&fixture.repo).unwrap().unwrap();
        assert_eq!(
            settled.status,
            execution_state::ExecutionControlStatus::Completed
        );
        assert!(settled.completion_evidence.is_none());
        assert!(
            !work_event_receipt_authorizes_current_generation(&fixture.repo, &receipt).unwrap()
        );
    }

    // #4011: the receipt is generation-bound, but once the canonical Work is
    // terminal no later generation can mint its own — `workspace.update`
    // refuses terminal targets. A predecessor receipt therefore has to behave
    // like a missing one (#3459): the delivered event log is the only fact left
    // to check, while the status projection keeps the generation gap visible.
    #[test]
    fn active_successor_does_not_inherit_discarded_work_receipt_waiver() {
        use gwt_core::workspace_projection::{
            WorkEvent, WorkEventKind, WorkspaceExecutionContainerRef,
        };
        use sha2::Digest;
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let root_id = gwt_core::workspace_projection::canonical_work_id(
            &fixture.repo,
            Some("main"),
            Some(&fixture.repo),
        )
        .unwrap();
        let mut start = WorkEvent::new(WorkEventKind::Start, &root_id, UtcTimestamp::now());
        start.owner = Some("Issue #4074".to_string());
        start.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("main".to_string()),
            worktree_path: Some(fixture.repo.clone()),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        gwt_core::workspace_projection::record_workspace_work_event(&fixture.repo, start.clone())
            .unwrap();
        gwt_core::workspace_projection::record_workspace_work_event(
            &fixture.repo,
            WorkEvent::new(WorkEventKind::Discard, &root_id, UtcTimestamp::now()),
        )
        .unwrap();
        assert!(canonical_work_for_worktree_is_terminal(&fixture.repo));
        let mut successor = WorkEvent::new(
            WorkEventKind::Start,
            format!(
                "work-successor-{}",
                hex::encode(sha2::Sha256::digest(root_id.as_bytes()))
            ),
            UtcTimestamp::now(),
        );
        successor.owner = start.owner;
        successor.execution_container = start.execution_container;
        successor.related_work_item_id = Some(root_id);
        gwt_core::workspace_projection::record_workspace_work_event(&fixture.repo, successor)
            .unwrap();
        assert!(
            !canonical_work_for_worktree_is_terminal(&fixture.repo),
            "an active successor must mint its own settlement receipt"
        );
    }

    #[test]
    fn terminal_canonical_work_with_predecessor_receipt_does_not_refuse_delivered_events() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let owner = generation_scoped_owner();
        let predecessor_session = "session-predecessor-terminal-work";

        let predecessor =
            initialize_generation_scoped_execution(&fixture.repo, predecessor_session);
        seed_canonical_work(&fixture, predecessor_session, true);
        fixture.stage_events();
        fixture.stage_event_shards();
        fixture.commit("chore(work): deliver the terminalized Work events");
        fixture.push();
        let receipt = save_work_event_settlement_record(&fixture.repo, predecessor_session, true)
            .expect("persist the predecessor generation's settled receipt");
        assert!(receipt.status.is_settled());
        assert!(!receipt.obligation_open);
        assert_eq!(receipt.execution_binding.as_ref(), Some(&predecessor));

        // Relaunch: the Active predecessor is continued by a fresh generation,
        // exactly the SPEC #3885 Phase 2b shape (no open obligation, clean and
        // pushed branch, receipt left behind by the predecessor).
        let mut request = generation_scoped_successor_request(
            "successor-terminal-work",
            "session-successor-terminal-work",
        );
        request.source = "execution-continue".to_string();
        crate::cli::execution_state::prepare_active_continuation_successor(
            &fixture.repo,
            owner,
            &request,
        )
        .expect("prepare continuation successor");
        crate::cli::execution_state::activate_successor(&fixture.repo, owner, &request)
            .expect("activate continuation successor");

        let status = crate::cli::execution_state::diagnose(&fixture.repo, None);
        assert_eq!(
            status.work_event_receipt_generation_id.as_deref(),
            Some(predecessor.generation_id.as_str())
        );
        assert_ne!(
            status.generation_id.as_deref(),
            Some(predecessor.generation_id.as_str()),
            "the status projection must expose which generation is current"
        );
        assert_eq!(
            status.work_event_receipt_matches_current_generation,
            Some(false),
            "the status projection must keep the generation gap observable"
        );
        assert_eq!(
            work_event_settlement_refusal(&fixture.repo),
            None,
            "a terminal canonical Work can never re-mint the receipt, so a predecessor              receipt must not refuse a delivered event log",
        );

        // #4368: delivery survives deletion of the feature upstream after
        // integration. Read the remote base, not only the old receipt.
        fixture.git_ok(&["push", "-q", "origin", "HEAD:refs/heads/develop"]);
        fixture.git_ok(&[
            "--git-dir",
            fixture.remote.to_str().unwrap(),
            "symbolic-ref",
            "HEAD",
            "refs/heads/develop",
        ]);
        fixture.git_ok(&["push", "-q", "origin", "--delete", "main"]);
        assert_eq!(
            work_event_settlement_refusal(&fixture.repo),
            None,
            "delivered HEAD on develop must settle after its old upstream disappears"
        );
        assert!(load_work_event_settlement_record(&fixture.repo).unwrap().unwrap().status.is_settled(),
            "remote integration containment must be recorded as delivery, not waived as a readback warning");

        fs::write(fixture.repo.join("src.txt"), "unpublished source\n").unwrap();
        fixture.git_ok(&["add", "src.txt"]);
        fixture.commit("fix: not delivered yet");
        assert_eq!(
            work_event_settlement_refusal(&fixture.repo),
            None,
            "SPEC #3590 FR-027: an unpublished source commit is delivery's business; \
             the event commit is already on the remote base"
        );

        let base_sha = fixture.git_stdout(&["rev-parse", "refs/remotes/origin/develop"]);
        fixture.append_event("undelivered-after-upstream-deletion");
        fixture.stage_events();
        fixture.commit("chore(work): undelivered event after integration");
        let event_commit = fixture.latest_event_commit();
        let refusal =
            work_event_settlement_refusal(&fixture.repo).expect("event is not on develop");
        assert!(refusal.contains(&event_commit), "{refusal}");
        assert!(refusal.contains("origin/develop"), "{refusal}");
        assert!(refusal.contains(&base_sha), "{refusal}");
        assert!(!refusal.contains("refs/remotes/origin/main"), "{refusal}");
    }

    #[test]
    fn terminal_canonical_work_with_predecessor_receipt_still_refuses_undelivered_events() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let owner = generation_scoped_owner();
        let predecessor_session = "session-predecessor-undelivered";

        initialize_generation_scoped_execution(&fixture.repo, predecessor_session);
        let receipt = save_work_event_settlement_record(&fixture.repo, predecessor_session, true)
            .expect("persist the predecessor generation's receipt");
        assert!(receipt.status.is_settled());
        seed_canonical_work(&fixture, predecessor_session, true);

        let mut request = generation_scoped_successor_request(
            "successor-undelivered",
            "session-successor-undelivered",
        );
        request.source = "execution-continue".to_string();
        crate::cli::execution_state::prepare_active_continuation_successor(
            &fixture.repo,
            owner,
            &request,
        )
        .expect("prepare continuation successor");
        crate::cli::execution_state::activate_successor(&fixture.repo, owner, &request)
            .expect("activate continuation successor");

        let refusal = work_event_settlement_refusal(&fixture.repo)
            .expect("undelivered Work events must still fail closed behind a predecessor receipt");
        assert!(
            refusal.contains("dirty") && refusal.contains("push"),
            "the refusal must name the delivery step the agent can still perform: {refusal}"
        );
    }

    /// Drive this worktree's canonical Work to the requested lifecycle so the
    /// missing-receipt tests can distinguish "the terminal update is still
    /// reachable" from "it can never happen again".
    fn seed_canonical_work(fixture: &WorkEventGitFixture, session_id: &str, terminal: bool) {
        let work_id = gwt_core::workspace_projection::canonical_work_id(
            &fixture.repo,
            Some("main"),
            Some(fixture.repo.as_path()),
        )
        .expect("canonical Work id");
        let now = UtcTimestamp::now();
        let mut start = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Start,
            &work_id,
            now,
        );
        start.title = Some("Settlement escape".to_string());
        start.agent_session_id = Some(session_id.to_string());
        gwt_core::workspace_projection::record_workspace_work_event(&fixture.repo, start)
            .expect("record the live canonical Work");
        if terminal {
            // `build.abort` terminalizes through Discard, which never mints a
            // settlement receipt.
            let mut discard = gwt_core::workspace_projection::WorkEvent::new(
                gwt_core::workspace_projection::WorkEventKind::Discard,
                &work_id,
                now + time::Duration::seconds(1),
            );
            discard.agent_session_id = Some(session_id.to_string());
            gwt_core::workspace_projection::record_workspace_work_event(&fixture.repo, discard)
                .expect("terminalize the canonical Work");
        }
        assert_eq!(
            gwt_core::workspace_projection::load_workspace_work_items(&fixture.repo)
                .expect("load seeded WorkItems")
                .expect("seeded WorkItems")
                .work_items
                .iter()
                .find(|item| item.id == work_id)
                .expect("seeded canonical Work")
                .is_terminal(),
            terminal,
        );
    }

    // #3459: the settlement receipt is minted only by a terminal
    // `workspace.update`, and `workspace.update` resolves its target with
    // `allow_terminal: false`. Once the canonical Work is terminal the demanded
    // receipt can never exist, so refusing on its absence closes completion for
    // good. The delivered tracked event log is the only fact still worth
    // checking there.
    #[test]
    fn terminal_canonical_work_without_a_receipt_does_not_refuse_delivered_events() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let session_id = "session-terminal-work-escape";

        initialize_generation_scoped_execution(&fixture.repo, session_id);
        seed_canonical_work(&fixture, session_id, true);
        // W-33b: `record_workspace_work_event` writes immutable shards, so the
        // delivery this test performs has to stage the shard store as well as
        // the frozen legacy monolith.
        fixture.stage_events();
        fixture.stage_event_shards();
        fixture.commit("chore(work): deliver the terminalized Work events");
        fixture.push();

        assert!(
            load_work_event_settlement_record(&fixture.repo)
                .expect("read settlement receipt")
                .is_none(),
            "the fixture must model a generation that never minted a receipt"
        );
        assert_eq!(
            work_event_settlement_refusal(&fixture.repo),
            None,
            "a terminal canonical Work can never mint the demanded receipt, so its \
             absence must not refuse a delivered event log",
        );
    }

    #[test]
    fn terminal_canonical_work_without_a_receipt_still_refuses_undelivered_events() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let session_id = "session-terminal-work-undelivered";

        initialize_generation_scoped_execution(&fixture.repo, session_id);
        seed_canonical_work(&fixture, session_id, true);

        let refusal = work_event_settlement_refusal(&fixture.repo)
            .expect("undelivered Work events must still fail closed");
        assert!(
            refusal.contains("dirty") && refusal.contains("push"),
            "the refusal must name the delivery step the agent can still perform: {refusal}"
        );
    }

    #[test]
    fn live_canonical_work_without_a_receipt_still_requires_its_terminal_update() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let session_id = "session-live-work-still-gated";

        initialize_generation_scoped_execution(&fixture.repo, session_id);
        seed_canonical_work(&fixture, session_id, false);
        // W-33b: the seeded events land in immutable shards, not the frozen
        // legacy monolith, so both paths belong in this delivery commit.
        fixture.stage_events();
        fixture.stage_event_shards();
        fixture.commit("chore(work): deliver the live Work events");
        fixture.push();

        let refusal = work_event_settlement_refusal(&fixture.repo)
            .expect("a reachable terminal Work update must stay required");
        assert!(
            refusal.contains("terminal Work update"),
            "a live canonical Work keeps the ordinary instruction: {refusal}"
        );
    }

    fn assert_path_dirty(fixture: &WorkEventGitFixture, states: Vec<WorkEventPathState>) {
        let status = evaluate_work_event_settlement(&fixture.repo);
        assert_eq!(
            status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::PathDirty { states })
        );
        assert_eq!(status.severity(), WorkEventSettlementSeverity::Blocked);
        let WorkEventSettlementStatus::Blocked(blocker) = &status else {
            unreachable!()
        };
        let message = work_event_settlement_blocker_description_with_gate(blocker, false, None);
        assert!(message.contains("bookkeeping delivery"), "{message}");
        assert!(message.contains("verification evidence"), "{message}");
    }

    #[test]
    fn work_event_settlement_rejects_every_exact_path_dirty_state() {
        let staged = WorkEventGitFixture::tracked();
        staged.append_event("staged");
        staged.stage_events();
        assert_path_dirty(&staged, vec![WorkEventPathState::Staged]);

        let unstaged = WorkEventGitFixture::tracked();
        unstaged.append_event("unstaged");
        assert_path_dirty(&unstaged, vec![WorkEventPathState::Unstaged]);

        let untracked = WorkEventGitFixture::without_tracked_event_log();
        untracked.write_event_log("untracked");
        assert_path_dirty(&untracked, vec![WorkEventPathState::Untracked]);

        let deleted = WorkEventGitFixture::tracked();
        fs::remove_file(deleted.event_path()).expect("delete tracked Work event log");
        assert_path_dirty(&deleted, vec![WorkEventPathState::Deleted]);
    }

    #[test]
    fn work_event_settlement_sorts_and_deduplicates_multiple_path_states() {
        let fixture = WorkEventGitFixture::tracked();
        fixture.append_event("staged-version");
        fixture.stage_events();
        fixture.append_event("unstaged-version");

        assert_path_dirty(
            &fixture,
            vec![WorkEventPathState::Staged, WorkEventPathState::Unstaged],
        );
    }

    #[test]
    fn work_event_settlement_rejects_dirty_immutable_event_shards() {
        let untracked = WorkEventGitFixture::tracked_shards();
        untracked.write_event_shard("untracked-shard", b"{}\n");
        assert_path_dirty(&untracked, vec![WorkEventPathState::Untracked]);

        let staged = WorkEventGitFixture::tracked_shards();
        staged.write_event_shard("staged-shard", b"{}\n");
        staged.stage_event_shards();
        assert_path_dirty(&staged, vec![WorkEventPathState::Staged]);

        let deleted = WorkEventGitFixture::tracked_shards();
        fs::remove_file(deleted.event_shard_path("base")).expect("delete tracked Work event shard");
        assert_path_dirty(&deleted, vec![WorkEventPathState::Deleted]);
    }

    #[test]
    fn issue_5535_recovery_archives_only_untracked_canonical_work_shards() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = WorkEventGitFixture::tracked_shards();
        let event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Resume,
            "recovery-work",
            UtcTimestamp::now(),
        );
        fixture.append_typed_event_shard(&event);
        let source = fixture.event_shard_path(&event.id);
        let original = fs::read(&source).unwrap();
        fixture.write_event_shard("invalid-event", b"{}\n");
        let staged = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Update,
            "staged-work",
            UtcTimestamp::now(),
        );
        fixture.append_typed_event_shard(&staged);
        fixture.git_ok(&[
            "add",
            "--",
            fixture.event_shard_path(&staged.id).to_str().unwrap(),
        ]);
        fs::write(fixture.repo.join("source.rs"), "uncommitted source").unwrap();

        assert_eq!(
            archive_untracked_work_events_for_recovery(&fixture.repo).unwrap(),
            1
        );
        let archive = gwt_core::paths::gwt_work_event_shard_path(
            &gwt_core::paths::gwt_project_dir_for_repo_path(&fixture.repo)
                .join("recovered-work-events")
                .join("events"),
            &event.id,
        );
        assert_eq!(fs::read(archive).unwrap(), original);
        assert!(!source.exists());
        // Issue #8121: the removal, and only it, is recorded for the ingest.
        let retired = gwt_core::work_events_intake::read_retired_worktree_sources(
            &gwt_core::paths::gwt_workspace_work_events_intake_state_path_for_repo_path(
                &fixture.repo,
            ),
        )
        .into_iter()
        .collect::<Vec<_>>();
        let [retired] = retired.as_slice() else {
            panic!("exactly the archived shard is retired: {retired:?}");
        };
        let worktree = dunce::canonicalize(&fixture.repo).unwrap();
        assert_eq!(retired.worktree, worktree.display().to_string());
        assert_eq!(
            dunce::canonicalize(source.parent().unwrap())
                .unwrap()
                .join(source.file_name().unwrap()),
            worktree.join(&retired.path)
        );
        assert!(fixture.event_shard_path("invalid-event").exists());
        assert!(fixture.event_shard_path(&staged.id).exists());
        assert_eq!(
            fs::read_to_string(fixture.repo.join("source.rs")).unwrap(),
            "uncommitted source"
        );
        assert_eq!(
            archive_untracked_work_events_for_recovery(&fixture.repo).unwrap(),
            0
        );
        assert_eq!(work_event_dirty_paths(&fixture.repo).unwrap().len(), 2);
    }

    #[test]
    fn work_event_settlement_refusal_detects_deleted_shard_only_store_without_a_receipt() {
        let fixture = WorkEventGitFixture::tracked_shards();
        fs::remove_dir_all(fixture.repo.join(WORK_EVENT_SHARDS_PATH))
            .expect("delete the tracked shard-only store");

        let refusal = work_event_settlement_refusal(&fixture.repo);

        assert!(
            refusal.is_some_and(|reason| reason.contains("dirty")),
            "tracked shards must keep settlement in scope when the legacy monolith and store directory are both absent"
        );
    }

    #[test]
    fn work_event_settlement_rejects_commit_that_has_not_reached_upstream() {
        let fixture = WorkEventGitFixture::tracked();
        fixture.append_event("committed-not-pushed");
        fixture.stage_events();
        fixture.commit("chore(work): commit final Work event");

        let status = evaluate_work_event_settlement(&fixture.repo);
        assert_eq!(
            status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::CommitNotPushed)
        );
        assert_eq!(status.severity(), WorkEventSettlementSeverity::Blocked);
    }

    #[test]
    fn work_event_settlement_needs_only_the_event_commit_on_upstream() {
        // SPEC #3590 FR-027: the bookkeeping gate judges the event commit it
        // records, not every later source commit on HEAD.
        let fixture = WorkEventGitFixture::tracked();
        fixture.append_event("pushed-event");
        fixture.stage_events();
        fixture.commit("chore(work): push final Work event");
        fixture.push();
        let settled = fixture.settled_status();

        fs::write(fixture.repo.join("src.txt"), "local source after event\n")
            .expect("write source-only local change");
        fixture.git_ok(&["add", "--", "src.txt"]);
        fixture.commit("fix: source after final Work event");
        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            settled,
            "an unpushed source commit after the pushed event commit must not block bookkeeping"
        );

        fixture.advance_remote_from_peer();
        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            settled,
            "a remote that moved past the pushed event commit still contains it"
        );
    }

    #[test]
    fn work_event_settlement_refusal_names_the_compared_refs_and_shas() {
        // SPEC #3590 FR-028: an unpushed-event refusal must show what it
        // compared, so "HEAD equals upstream yet refused" is diagnosable.
        let fixture = WorkEventGitFixture::tracked();
        let upstream_sha = fixture.git_stdout(&["rev-parse", &fixture.upstream_ref()]);
        fixture.append_event("unpushed-event");
        fixture.stage_events();
        fixture.commit("chore(work): unpushed Work event");
        let event_commit = fixture.latest_event_commit();

        fs::write(fixture.repo.join("src.txt"), "later local source\n").unwrap();
        fixture.git_ok(&["add", "--", "src.txt"]);
        fixture.commit("fix: source after unpushed Work event");
        let source_commit = fixture.git_stdout(&["rev-parse", "HEAD"]);

        let refusal = work_event_settlement_refusal(&fixture.repo)
            .expect("an unpushed event commit is refused");
        assert!(refusal.contains(&event_commit), "{refusal}");
        assert!(refusal.contains(&fixture.upstream_ref()), "{refusal}");
        assert!(refusal.contains(&upstream_sha), "{refusal}");
        assert!(
            refusal.contains("Push the existing event commit"),
            "{refusal}"
        );
        assert!(!refusal.contains("Commit `"), "{refusal}");
        assert!(!refusal.contains("force-add"), "{refusal}");
        assert!(!refusal.contains("related source changes"), "{refusal}");

        let gated = work_event_settlement_blocker_description_with_gate(
            &WorkEventSettlementBlocker::CommitNotPushed,
            true,
            None,
        );
        assert!(gated.contains("Lift the gate first"), "{gated}");
        assert!(!gated.contains("commit and push"), "{gated}");
        assert!(!gated.contains("Then commit"), "{gated}");

        fixture.git_ok(&[
            "push",
            "-q",
            "origin",
            &format!("{event_commit}:refs/heads/main"),
        ]);
        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            fixture.settled_status()
        );
        assert_eq!(
            fixture.git_stdout(&["rev-parse", &fixture.upstream_ref()]),
            event_commit
        );
        assert_eq!(fixture.git_stdout(&["rev-parse", "HEAD"]), source_commit);
    }

    #[test]
    fn work_event_settlement_accepts_clean_commit_after_remote_readback() {
        let fixture = WorkEventGitFixture::tracked();
        fixture.append_event("committed-and-pushed");
        fixture.stage_events();
        fixture.commit("chore(work): deliver final Work event");
        fixture.push();

        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            fixture.settled_status()
        );
    }

    #[test]
    fn work_event_settlement_uses_latest_immutable_shard_commit_for_provenance_and_push() {
        let fixture = WorkEventGitFixture::tracked_shards();
        fixture.write_event_shard("committed-shard", b"{}\n");
        fs::write(
            fixture.repo.join("src.txt"),
            "source delivered with shard\n",
        )
        .expect("write source change");
        fixture.git_ok(&["add", "--", WORK_EVENT_SHARDS_PATH, "src.txt"]);
        fixture.commit("fix: deliver source with immutable Work event");

        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::CommitNotPushed),
            "the latest shard commit must remain blocked before its HEAD reaches upstream"
        );

        fixture.push();
        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            fixture.settled_status(),
            "the pushed shard commit must become the settlement provenance"
        );
    }

    #[test]
    fn work_event_settlement_applies_work_only_commit_policy_to_immutable_shards() {
        let valid = WorkEventGitFixture::tracked_shards();
        valid.write_event_shard("valid-work-only-shard", b"{}\n");
        valid.stage_event_shards();
        valid.commit("chore(work): deliver immutable Work event");
        valid.push();
        assert_eq!(
            evaluate_work_event_settlement(&valid.repo),
            valid.settled_status()
        );

        let invalid = WorkEventGitFixture::tracked_shards();
        invalid.write_event_shard("invalid-work-only-shard", b"{}\n");
        invalid.stage_event_shards();
        invalid.commit("fix: misclassify immutable Work event bookkeeping");
        assert_eq!(
            evaluate_work_event_settlement(&invalid.repo),
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::InvalidWorkOnlyCommit)
        );
        let description = work_event_settlement_blocker_description_with_gate(
            &WorkEventSettlementBlocker::InvalidWorkOnlyCommit,
            false,
            None,
        );
        assert!(
            description.contains("existing bookkeeping-only event commit's subject")
                && description.contains("authorized history repair process")
                && description.contains("exact `chore(work):` prefix"),
            "{description}"
        );
        assert!(
            !description.contains("Commit `")
                && !description.contains("related source changes")
                && !description.contains("force-add"),
            "{description}"
        );
        let tree = invalid.git_stdout(&["rev-parse", "HEAD^{tree}"]);
        invalid.git_ok(&[
            "commit",
            "--amend",
            "-qm",
            "chore(work): correct Work commit subject",
        ]);
        assert_eq!(invalid.git_stdout(&["rev-parse", "HEAD^{tree}"]), tree);
        assert_eq!(
            fs::read(invalid.event_shard_path("invalid-work-only-shard")).unwrap(),
            b"{}\n"
        );
        assert_eq!(
            evaluate_work_event_settlement(&invalid.repo),
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::CommitNotPushed)
        );
        invalid.push();
        assert_eq!(
            evaluate_work_event_settlement(&invalid.repo),
            invalid.settled_status()
        );
    }

    #[test]
    fn work_event_settlement_rejects_missing_configured_upstream() {
        let fixture = WorkEventGitFixture::tracked();
        let head = fixture.git_stdout(&["rev-parse", "HEAD"]);
        let work_bytes = fs::read(fixture.event_path()).unwrap();
        fixture.git_ok(&["branch", "--unset-upstream"]);

        let status = evaluate_work_event_settlement(&fixture.repo);
        assert_eq!(
            status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::MissingUpstream)
        );
        assert_eq!(status.severity(), WorkEventSettlementSeverity::Warning);

        let description = work_event_settlement_blocker_description_with_gate(
            &WorkEventSettlementBlocker::MissingUpstream,
            false,
            None,
        );
        assert!(
            description.contains("Restore the owning branch environment")
                && description.contains("usable configured upstream"),
            "{description}"
        );
        assert!(
            !description.contains("Commit `")
                && !description.contains("related source changes")
                && !description.contains("force-add"),
            "{description}"
        );
        fixture.git_ok(&["branch", "--set-upstream-to=origin/main"]);
        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            fixture.settled_status()
        );
        assert_eq!(fixture.git_stdout(&["rev-parse", "HEAD"]), head);
        assert_eq!(fs::read(fixture.event_path()).unwrap(), work_bytes);

        let detached = WorkEventGitFixture::tracked();
        detached.git_ok(&["checkout", "--detach", "-q"]);
        let status = evaluate_work_event_settlement(&detached.repo);
        assert_eq!(
            status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::MissingUpstream)
        );
        assert_eq!(status.severity(), WorkEventSettlementSeverity::Warning);
    }

    #[test]
    fn work_event_settlement_distinguishes_remote_divergence_from_unpushed_commit() {
        let fixture = WorkEventGitFixture::tracked();
        fixture.append_event("local-divergent-event");
        fs::write(fixture.repo.join("src.txt"), "local divergent source\n")
            .expect("write local divergent source");
        fixture.git_ok(&["add", "--", WORK_EVENTS_PATH, "src.txt"]);
        fixture.commit("fix: local source and Work event");
        let event_commit = fixture.latest_event_commit();
        let event_bytes = fs::read(fixture.event_path()).unwrap();
        fs::write(fixture.repo.join("src.txt"), "later local source\n").unwrap();
        fixture.git_ok(&["add", "--", "src.txt"]);
        fixture.commit("fix: source after divergent Work event");
        let source_commit = fixture.git_stdout(&["rev-parse", "HEAD"]);
        fixture.advance_remote_from_peer();
        fixture.git_ok(&["fetch", "-q", "origin", "main"]);

        let status = evaluate_work_event_settlement(&fixture.repo);
        assert_eq!(
            status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::RemoteDiverged)
        );
        assert_eq!(status.severity(), WorkEventSettlementSeverity::Blocked);
        let refusal =
            work_event_settlement_refusal(&fixture.repo).expect("diverged event is refused");
        assert!(
            refusal.contains(&fixture.latest_event_commit()),
            "{refusal}"
        );
        assert!(refusal.contains(&fixture.upstream_ref()), "{refusal}");
        let upstream_sha = fixture.git_stdout(&["rev-parse", &fixture.upstream_ref()]);
        assert!(refusal.contains(&upstream_sha), "{refusal}");
        assert!(
            refusal.contains("Integrate the existing event commit"),
            "{refusal}"
        );
        assert!(!refusal.contains("Commit `"), "{refusal}");
        assert!(!refusal.contains("force-add"), "{refusal}");
        assert!(!refusal.contains("related source changes"), "{refusal}");

        let peer = fixture._root.path().join("peer");
        let peer = peer.to_str().unwrap();
        fixture.git_ok(&[
            "-C",
            peer,
            "fetch",
            "-q",
            fixture.repo.to_str().unwrap(),
            &event_commit,
        ]);
        fixture.git_ok(&[
            "-C",
            peer,
            "merge",
            "-qm",
            "fix: integrate existing Work event",
            "FETCH_HEAD",
        ]);
        fixture.git_ok(&["-C", peer, "push", "-q", "origin", "main"]);
        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            fixture.settled_status()
        );
        assert_eq!(fixture.git_stdout(&["rev-parse", "HEAD"]), source_commit);
        assert_eq!(
            fixture
                .git_output(&[
                    "merge-base",
                    "--is-ancestor",
                    &source_commit,
                    &fixture.upstream_ref(),
                ])
                .status
                .code(),
            Some(1)
        );
        assert_eq!(fs::read(fixture.event_path()).unwrap(), event_bytes);
    }

    #[test]
    fn work_event_settlement_fails_closed_when_git_status_is_unreadable() {
        let fixture = WorkEventGitFixture::tracked();
        let head = fixture.git_stdout(&["rev-parse", "HEAD"]);
        let work_bytes = fs::read(fixture.event_path()).unwrap();
        let index_path = fixture.repo.join(".git/index");
        let index_bytes = fs::read(&index_path).unwrap();
        fs::write(&index_path, b"corrupt-index").expect("corrupt fixture index");

        let status = evaluate_work_event_settlement(&fixture.repo);
        assert_eq!(
            status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::GitStatusError)
        );
        assert_eq!(status.severity(), WorkEventSettlementSeverity::Warning);

        let description = work_event_settlement_blocker_description_with_gate(
            &WorkEventSettlementBlocker::GitStatusError,
            false,
            None,
        );
        assert!(
            description.contains("Restore the Git environment")
                && description.contains("Work event store and existing commit information"),
            "{description}"
        );
        assert!(
            !description.contains("Commit `")
                && !description.contains("related source changes")
                && !description.contains("force-add"),
            "{description}"
        );
        fs::write(index_path, index_bytes).expect("restore fixture index");
        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            fixture.settled_status()
        );
        assert_eq!(fixture.git_stdout(&["rev-parse", "HEAD"]), head);
        assert_eq!(fs::read(fixture.event_path()).unwrap(), work_bytes);
    }

    #[test]
    fn work_event_settlement_fails_closed_when_remote_readback_fails() {
        let fixture = WorkEventGitFixture::tracked();
        let head = fixture.git_stdout(&["rev-parse", "HEAD"]);
        let work_bytes = fs::read(fixture.event_path()).unwrap();
        let missing_remote = fixture._root.path().join("missing-upstream.git");
        fixture.git_ok(&[
            "remote",
            "set-url",
            "origin",
            missing_remote.to_str().expect("UTF-8 missing remote path"),
        ]);

        let status = evaluate_work_event_settlement(&fixture.repo);
        assert_eq!(
            status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::RemoteReadbackError)
        );
        assert_eq!(status.severity(), WorkEventSettlementSeverity::Warning);

        let description = work_event_settlement_blocker_description_with_gate(
            &WorkEventSettlementBlocker::RemoteReadbackError,
            false,
            None,
        );
        assert!(
            description.contains("Restore the Git environment")
                && description.contains("access to the configured upstream"),
            "{description}"
        );
        assert!(
            !description.contains("Commit `")
                && !description.contains("related source changes")
                && !description.contains("force-add"),
            "{description}"
        );
        fixture.git_ok(&[
            "remote",
            "set-url",
            "origin",
            fixture.remote.to_str().unwrap(),
        ]);
        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            fixture.settled_status()
        );
        assert_eq!(fixture.git_stdout(&["rev-parse", "HEAD"]), head);
        assert_eq!(fs::read(fixture.event_path()).unwrap(), work_bytes);
    }

    /// launch-wizard AC-131: GitHub does not have a branch started by hand
    /// until its first push. The reminder to commit and push what the work
    /// recorded stays what it is for a branch GitHub has.
    #[test]
    fn a_branch_that_was_never_pushed_is_reminded_of_its_first_push() {
        let fixture = WorkEventGitFixture::tracked();
        fixture.git_ok(&["remote", "set-head", "origin", "main"]);
        let started = fixture._root.path().join("by-hand");
        gwt_git::WorktreeManager::new(&fixture.repo)
            .create_from_base_tracking_unpublished_remote("origin/main", "work/by-hand", &started)
            .unwrap();
        let git = |args: &[&str]| {
            let output = gwt_core::test_support::fixture_git_command(&started)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
        };
        let blocked = |blocker| {
            let status = evaluate_work_event_settlement(&started);
            assert_eq!(status, WorkEventSettlementStatus::Blocked(blocker));
            status
        };

        // Nothing of its own yet, so there is nothing to deliver.
        assert!(evaluate_work_event_settlement(&started).is_settled());
        // The same when it starts from a branch with events of its own.
        fixture.git_ok(&["checkout", "-qb", "feature/x"]);
        fixture.append_event("feature");
        fixture.git_ok(&["commit", "-qam", "chore(work): feature"]);
        fixture.git_ok(&["push", "-qu", "origin", "feature/x"]);
        let other = fixture._root.path().join("from-feature");
        gwt_git::WorktreeManager::new(&fixture.repo)
            .create_from_base_tracking_unpublished_remote("origin/feature/x", "work/two", &other)
            .unwrap();
        assert!(evaluate_work_event_settlement(&other).is_settled());

        let log = started.join(WORK_EVENTS_PATH);
        let mut events = fs::read_to_string(&log).unwrap();
        events.push_str("{\"id\":\"by-hand\"}\n");
        fs::write(&log, events).unwrap();
        let states = vec![WorkEventPathState::Unstaged];
        let dirty = blocked(WorkEventSettlementBlocker::PathDirty { states });
        assert_eq!(dirty.severity(), WorkEventSettlementSeverity::Blocked);

        git(&["commit", "-qam", "chore(work): by hand"]);
        blocked(WorkEventSettlementBlocker::CommitNotPushed);
        git(&["branch", "-m", "work/renamed"]);
        blocked(WorkEventSettlementBlocker::CommitNotPushed);
        git(&["branch", "-m", "work/by-hand"]);

        // Without an answer from GitHub nothing is known, as ever.
        let origin = fixture.remote.to_str().unwrap();
        let nowhere = fixture._root.path().join("missing-upstream.git");
        git(&["remote", "set-url", "origin", nowhere.to_str().unwrap()]);
        blocked(WorkEventSettlementBlocker::RemoteReadbackError);
        git(&["remote", "set-url", "origin", origin]);

        git(&["push", "-q"]);
        assert!(evaluate_work_event_settlement(&started).is_settled());
        assert!(!gwt_git::is_unpublished(&fixture.repo, "work/by-hand"));
    }

    #[test]
    fn dirty_work_event_is_warning_while_remote_is_unreachable() {
        let fixture = WorkEventGitFixture::tracked();
        fixture.append_event("offline-dirty-event");
        let head = fixture.git_stdout(&["rev-parse", "HEAD"]);
        let work_bytes = fs::read(fixture.event_path()).unwrap();
        let missing_remote = fixture._root.path().join("missing-upstream.git");
        fixture.git_ok(&[
            "remote",
            "set-url",
            "origin",
            missing_remote.to_str().expect("UTF-8 missing remote path"),
        ]);

        let status = evaluate_work_event_settlement(&fixture.repo);
        assert_eq!(
            status,
            WorkEventSettlementStatus::Blocked(
                WorkEventSettlementBlocker::PathDirtyInUnreachableEnvironment {
                    states: vec![WorkEventPathState::Unstaged],
                    environment: WorkEventSettlementEnvironment::RemoteReadbackError,
                }
            )
        );
        assert_eq!(status.severity(), WorkEventSettlementSeverity::Warning);
        assert!(
            work_event_settlement_refusal(&fixture.repo).is_none(),
            "an offline environment must not turn a dirty fact into an unreachable Stop block"
        );
        let WorkEventSettlementStatus::Blocked(blocker) = &status else {
            unreachable!()
        };
        let description = work_event_settlement_blocker_description_with_gate(blocker, false, None);
        assert!(
            description.contains("Restore the Git environment")
                && description.contains("then retry to inspect the remaining Work event changes"),
            "{description}"
        );
        assert!(
            !description.contains("Commit `")
                && !description.contains("with the related source changes")
                && !description.contains("force-add"),
            "{description}"
        );
        fixture.git_ok(&[
            "remote",
            "set-url",
            "origin",
            fixture.remote.to_str().unwrap(),
        ]);
        assert_path_dirty(&fixture, vec![WorkEventPathState::Unstaged]);
        assert_eq!(fixture.git_stdout(&["rev-parse", "HEAD"]), head);
        assert_eq!(fs::read(fixture.event_path()).unwrap(), work_bytes);
    }

    #[test]
    fn work_event_settlement_commit_policy_distinguishes_source_and_bookkeeping_only_changes() {
        let with_source = WorkEventGitFixture::tracked();
        with_source.append_event("with-source");
        fs::write(with_source.repo.join("src.txt"), "implemented behavior\n")
            .expect("write changed source");
        with_source.git_ok(&["add", "--", WORK_EVENTS_PATH, "src.txt"]);
        with_source.commit("fix: implement behavior with Work event");
        with_source.push();
        assert_eq!(
            evaluate_work_event_settlement(&with_source.repo),
            with_source.settled_status(),
            "a normal commit may carry the Work event when it also contains a source change"
        );

        let work_only_chore = WorkEventGitFixture::tracked();
        work_only_chore.append_event("work-only-chore");
        work_only_chore.stage_events();
        work_only_chore.commit("chore(work): repair final Work event");
        work_only_chore.push();
        assert_eq!(
            evaluate_work_event_settlement(&work_only_chore.repo),
            work_only_chore.settled_status(),
            "an exact chore(work): prefix is the explicit no-source exception"
        );

        let invalid_work_only = WorkEventGitFixture::tracked();
        invalid_work_only.append_event("work-only-invalid");
        invalid_work_only.stage_events();
        invalid_work_only.commit("fix: claim source delivery without source");
        invalid_work_only.push();
        assert_eq!(
            evaluate_work_event_settlement(&invalid_work_only.repo),
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::InvalidWorkOnlyCommit),
            "an event-only commit without exact chore(work): prefix must fail closed"
        );
    }

    #[test]
    fn work_event_settlement_accepts_pushed_merge_commit_with_event_and_source_changes() {
        let fixture = WorkEventGitFixture::tracked();
        fixture.git_ok(&["checkout", "-qb", "settlement-feature"]);
        fixture.append_event("feature-terminal-event");
        fs::write(fixture.repo.join("src.txt"), "feature source delivery\n")
            .expect("write feature source change");
        fixture.git_ok(&["add", "--", WORK_EVENTS_PATH, "src.txt"]);
        fixture.commit("fix: implement feature with Work event");

        fixture.git_ok(&["checkout", "-q", "main"]);
        fixture.append_event("main-side-event");
        fixture.stage_events();
        fixture.commit("chore(work): record concurrent main Work event");

        let merge = fixture.git_output(&["merge", "--no-ff", "--no-commit", "settlement-feature"]);
        assert!(
            !merge.status.success(),
            "the fixture must require an explicit event-log merge resolution"
        );
        fs::write(
            fixture.event_path(),
            concat!(
                "{\"id\":\"base\"}\n",
                "{\"id\":\"main-side-event\"}\n",
                "{\"id\":\"feature-terminal-event\"}\n",
                "{\"id\":\"merge-resolution-event\"}\n",
            ),
        )
        .expect("resolve merged Work event log");
        fixture.git_ok(&["add", "--", WORK_EVENTS_PATH, "src.txt"]);
        fixture.commit("fix: merge source and Work event delivery");
        let merge_commit = fixture.git_stdout(&["rev-parse", "HEAD"]);
        assert_eq!(
            fixture.latest_event_commit(),
            merge_commit,
            "the path-limited event commit must be the merge itself"
        );
        fixture.push();

        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            fixture.settled_status(),
            "a pushed merge carrying both source and the Work event must satisfy commit policy"
        );
    }

    #[test]
    fn work_event_settlement_rejects_bookkeeping_only_merge_when_other_parent_contains_source() {
        let fixture = WorkEventGitFixture::tracked();

        fixture.git_ok(&["checkout", "-qb", "settlement-topic"]);
        fixture.append_event("topic-terminal-event");
        fixture.stage_events();
        fixture.commit("chore(work): record topic Work event");

        fixture.git_ok(&["checkout", "-q", "main"]);
        fixture.append_event("main-side-event");
        fs::write(fixture.repo.join("src.txt"), "main source delivery\n")
            .expect("write main-side source change");
        fixture.git_ok(&["add", "--", WORK_EVENTS_PATH, "src.txt"]);
        fixture.commit("fix: advance main source and Work event");

        let merge = fixture.git_output(&["merge", "--no-ff", "--no-commit", "settlement-topic"]);
        assert!(
            !merge.status.success(),
            "the fixture must require an explicit event-log merge resolution"
        );
        fs::write(
            fixture.event_path(),
            concat!(
                "{\"id\":\"base\"}\n",
                "{\"id\":\"main-side-event\"}\n",
                "{\"id\":\"topic-terminal-event\"}\n",
                "{\"id\":\"merge-resolution-event\"}\n",
            ),
        )
        .expect("resolve merged Work event log");
        fixture.git_ok(&["add", "--", WORK_EVENTS_PATH]);
        fixture.commit("fix: merge Work event delivery");
        assert_eq!(
            fixture.latest_event_commit(),
            fixture.git_stdout(&["rev-parse", "HEAD"]),
            "the path-limited event commit must be the merge itself"
        );
        fixture.push();

        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::InvalidWorkOnlyCommit),
            "source inherited from another parent must not satisfy the merge commit policy"
        );
    }

    #[test]
    fn work_event_settlement_checks_only_the_exact_tracked_event_path_for_dirtiness() {
        let fixture = WorkEventGitFixture::tracked();
        fs::write(
            fixture.repo.join("unrelated-source.txt"),
            "untracked source\n",
        )
        .expect("write unrelated dirty path");
        fs::write(fixture.repo.join(".gwt/work/other.json"), "{}\n")
            .expect("write unrelated bookkeeping path");

        assert_eq!(
            evaluate_work_event_settlement(&fixture.repo),
            fixture.settled_status(),
            "unrelated dirtiness must not be misreported as exact Work event path dirtiness"
        );
    }

    #[test]
    fn work_event_settlement_record_is_mirrorless_and_sticky_until_settled() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        fixture.append_event("pending-terminal-update");
        let fingerprint_before = worktree_fingerprint(&fixture.repo);

        let opened = save_work_event_settlement_record(&fixture.repo, "session-a", true)
            .expect("persist open settlement obligation");
        assert!(opened.obligation_open);
        assert_eq!(
            opened.status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::PathDirty {
                states: vec![WorkEventPathState::Unstaged],
            })
        );
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .expect("read settlement record")
                .expect("settlement record exists"),
            opened
        );
        assert_eq!(
            worktree_fingerprint(&fixture.repo),
            fingerprint_before,
            "machine-local settlement state must not alter verification freshness"
        );

        let duplicate_open = save_work_event_settlement_record(&fixture.repo, "session-b", true)
            .expect("record duplicate settlement obligation");
        assert!(duplicate_open.obligation_open);
        assert_eq!(
            duplicate_open.session_id, "session-a",
            "a duplicate open must preserve the originating session provenance"
        );

        let refreshed = save_work_event_settlement_record(&fixture.repo, "session-c", false)
            .expect("refresh blocked settlement obligation");
        assert!(
            refreshed.obligation_open,
            "an existing obligation cannot auto-close while settlement is blocked"
        );
        assert_eq!(
            refreshed.session_id, "session-a",
            "a foreign-session refresh must not replace the originating session provenance"
        );

        let trusted_dir = crate::cli::trusted_store::trusted_dir_for_worktree(&fixture.repo)
            .expect("fixture has a repo-scoped trusted store");
        assert!(trusted_dir
            .join(WORK_EVENT_SETTLEMENT_RECORD_FILE)
            .is_file());
        assert!(
            !fixture
                .repo
                .join(".gwt/skill-state")
                .join(WORK_EVENT_SETTLEMENT_RECORD_FILE)
                .exists(),
            "settlement obligations must never be mirrored into the worktree"
        );

        fixture.stage_events();
        fixture.commit("chore(work): settle terminal update");
        fixture.push();
        let settled = save_work_event_settlement_record(&fixture.repo, "session-d", false)
            .expect("persist settled status");
        assert!(!settled.obligation_open);
        assert_eq!(
            settled.session_id, "session-a",
            "the settled receipt must retain the obligation's originating session"
        );
        assert_eq!(settled.status, fixture.settled_status());
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .expect("read settled record")
                .expect("settled record exists"),
            settled
        );

        let foreign_refresh = save_work_event_settlement_record(&fixture.repo, "session-e", false)
            .expect("refresh settled receipt from another session");
        assert!(!foreign_refresh.obligation_open);
        assert_eq!(
            foreign_refresh.session_id, "session-a",
            "ordinary refreshes must retain the settled generation's author provenance"
        );

        fixture.append_event("next-terminal-update");
        let next_generation = save_work_event_settlement_record(&fixture.repo, "session-e", true)
            .expect("open the next settlement generation");
        assert!(next_generation.obligation_open);
        assert_eq!(
            next_generation.session_id, "session-e",
            "an explicit new obligation must establish a new author generation"
        );
        assert_eq!(
            next_generation.status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::PathDirty {
                states: vec![WorkEventPathState::Unstaged],
            })
        );

        let duplicate_next_generation =
            save_work_event_settlement_record(&fixture.repo, "session-f", true)
                .expect("record duplicate obligation in the next generation");
        assert_eq!(
            duplicate_next_generation.session_id, "session-e",
            "duplicate opens must preserve the current generation's author provenance"
        );
    }

    #[test]
    fn legacy_pending_work_event_settlement_accepts_the_exact_event_from_the_monolith() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let updated_at = UtcTimestamp::now();
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-pending-terminal",
            updated_at,
        );
        event.agent_session_id = Some("session-pending-terminal".to_string());
        let journal_entry = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-pending-terminal".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-pending-terminal".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };

        let prepared = prepare_work_event_settlement_record(
            &fixture.repo,
            "session-pending-terminal",
            &event,
            &journal_entry,
        )
        .expect("prepare write-ahead settlement receipt");
        let mut legacy_prepared = prepared.clone();
        legacy_prepared.schema_version = WORK_EVENT_SETTLEMENT_GENERATION_SCHEMA_VERSION;
        persist_work_event_settlement_record(&fixture.repo, &legacy_prepared)
            .expect("downgrade the fixture to the pre-shard receipt schema");
        assert!(prepared.obligation_open);
        assert_eq!(
            prepared.status,
            WorkEventSettlementStatus::PendingMutation {
                event_id: event.id.clone(),
                work_id: event.work_item_id.clone(),
                journal_entry_id: journal_entry.id.clone(),
                event_session_id: "session-pending-terminal".to_string(),
            }
        );

        let pre_persist_refresh =
            save_work_event_settlement_record(&fixture.repo, "session-pending-terminal", false)
                .expect("refresh before event persistence");
        assert_eq!(pre_persist_refresh.status, prepared.status);
        assert!(pre_persist_refresh.obligation_open);
        assert!(
            work_event_settlement_refusal(&fixture.repo)
                .is_some_and(|message| message.contains("not been persisted")),
            "Stop refresh must fail closed while the prepared event is absent"
        );

        fixture.append_typed_event(&event);
        assert!(
            work_event_settlement_refusal(&fixture.repo)
                .is_some_and(|message| message.contains("dirty")),
            "the pending receipt must transition to ordinary path settlement without a post-write refresh"
        );

        fixture.stage_events();
        fixture.commit("chore(work): settle prepared terminal event");
        fixture.push();
        assert_eq!(work_event_settlement_refusal(&fixture.repo), None);
        let settled = load_work_event_settlement_record(&fixture.repo)
            .expect("load settled receipt")
            .expect("settlement receipt exists");
        assert!(!settled.obligation_open);
        assert!(matches!(
            settled.status,
            WorkEventSettlementStatus::Settled { .. }
        ));
    }

    #[test]
    fn pending_work_event_settlement_requires_the_exact_valid_immutable_shard() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let updated_at = UtcTimestamp::now();
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-pending-shard",
            updated_at,
        );
        event.agent_session_id = Some("session-pending-shard".to_string());
        let journal_entry = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-pending-shard".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-pending-shard".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        let prepared = prepare_work_event_settlement_record(
            &fixture.repo,
            "session-pending-shard",
            &event,
            &journal_entry,
        )
        .expect("prepare shard settlement receipt");

        fixture.append_typed_event(&event);
        let legacy_only =
            save_work_event_settlement_record(&fixture.repo, "session-pending-shard", false)
                .expect("refresh with only a legacy copy");
        assert_eq!(
            legacy_only.status, prepared.status,
            "a new receipt must not accept a legacy append in place of its exact shard"
        );
        assert!(
            work_event_settlement_refusal(&fixture.repo)
                .is_some_and(|message| message.contains("exact shard")),
            "a missing exact shard must keep terminal gates closed"
        );

        fixture.append_typed_event_shard(&event);
        let persisted =
            save_work_event_settlement_record(&fixture.repo, "session-pending-shard", false)
                .expect("refresh after exact shard persistence");
        assert_eq!(
            persisted.status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::PathDirty {
                states: vec![WorkEventPathState::Untracked],
            }),
            "a validated exact shard must advance to ordinary delivery settlement"
        );

        fs::remove_file(fixture.event_path()).expect("remove rejected legacy-only copy");
        fs::remove_file(fixture.event_shard_path(&event.id))
            .expect("remove the validated but uncommitted exact shard");
        let removed =
            save_work_event_settlement_record(&fixture.repo, "session-pending-shard", false)
                .expect("refresh after deleting the validated exact shard");
        assert!(
            removed.obligation_open && !removed.status.is_settled(),
            "local validation must not discard exact delivery identity before commit/push"
        );
        fixture.append_typed_event_shard(&event);

        fixture.stage_event_shards();
        fixture.commit("chore(work): settle prepared immutable Work event");
        let event_commit = fixture.latest_event_commit();
        let upstream_sha = fixture.git_stdout(&["rev-parse", &fixture.upstream_ref()]);
        fixture.write_event_shard("later-unrelated-event", b"{}\n");
        fixture.stage_event_shards();
        fixture.commit("chore(work): later unrelated Work event");
        let later_commit = fixture.latest_event_commit();
        let refusal =
            work_event_settlement_refusal(&fixture.repo).expect("exact event is unpushed");
        assert!(refusal.contains(&event_commit), "{refusal}");
        assert!(!refusal.contains(&later_commit), "{refusal}");
        assert!(refusal.contains(&fixture.upstream_ref()), "{refusal}");
        assert!(refusal.contains(&upstream_sha), "{refusal}");
        let stop = crate::cli::hook::work_event_settlement_stop_check::handle_with_input(
            &fixture.repo,
            "{}",
            Some("session-pending-shard"),
        );
        let crate::cli::hook::HookOutput::StopBlock { reason } = stop else {
            panic!("an unpushed exact event must block Stop: {stop:?}");
        };
        assert!(reason.contains(&event_commit), "{reason}");
        assert!(!reason.contains(&later_commit), "{reason}");
        assert!(reason.contains(&fixture.upstream_ref()), "{reason}");
        assert!(reason.contains(&upstream_sha), "{reason}");
        fixture.push();
        let final_refresh =
            save_work_event_settlement_record(&fixture.repo, "session-pending-shard", false)
                .expect("refresh after the exact shard reaches upstream");
        assert!(final_refresh.status.is_settled(), "{final_refresh:?}");
        assert_eq!(work_event_settlement_refusal(&fixture.repo), None);
    }

    #[test]
    fn pending_work_event_shard_relative_path_keeps_the_canonical_bucket() {
        let fixture = WorkEventGitFixture::tracked_shards();
        let event_id = "event-with-a-bucketed-settlement-path";
        let digest = format!("{:x}", Sha256::digest(event_id.as_bytes()));

        let relative = pending_work_event_shard_relative_path(&fixture.repo, event_id)
            .expect("derive canonical relative path");

        assert_eq!(
            relative,
            format!(".gwt/work/events/{}/{}.jsonl", &digest[..2], digest)
        );
        assert!(
            !relative.contains('\\'),
            "Git path must use slash separators"
        );
    }

    #[test]
    fn work_event_dirty_paths_reads_ignored_shards_with_one_git_process() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = WorkEventGitFixture::tracked_shards();
        fs::write(fixture.repo.join(".git/info/exclude"), ".gwt/\n").unwrap();
        fixture.write_event_shard("ignored-first", b"{}\n");
        fixture.write_event_shard("ignored-second", b"{}\n");
        fixture.write_event_log("ignored-legacy");
        fs::write(
            fixture
                .repo
                .join(WORK_EVENT_STORE_RELATIVE)
                .join("invalid.jsonl"),
            b"{}\n",
        )
        .unwrap();
        let shard = fixture.event_shard_path("ignored-first");
        fs::write(
            shard.with_file_name(format!(
                ".{}.create-temp",
                shard.file_name().unwrap().to_str().unwrap()
            )),
            b"{}\n",
        )
        .unwrap();
        let trace_path = fixture.repo.join("git-trace.log");
        let _trace = ScopedEnvOverride::set("GIT_TRACE2_EVENT", &trace_path);

        let mut dirty = work_event_dirty_paths(&fixture.repo).unwrap();
        dirty.sort_by(|a, b| a.path.cmp(&b.path));
        let mut expected = ["ignored-first", "ignored-second"].map(|id| WorkEventDirtyPath {
            path: pending_work_event_shard_relative_path(&fixture.repo, id).unwrap(),
            state: WorkEventPathState::Untracked,
            basis: WorkEventDirtyBasis::GwtIgnoredShard,
        });
        expected.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(dirty, expected);
        let trace = fs::read(trace_path).unwrap();
        assert_eq!(
            git_starts_on_repository(&trace, &fixture.repo),
            1,
            "one fresh Git operation: {}",
            String::from_utf8_lossy(&trace)
        );
    }

    /// Counts the Git processes a `GIT_TRACE2_EVENT` log shows opening `repo`.
    fn git_starts_on_repository(trace: &[u8], repo: &Path) -> usize {
        let repo = dunce::canonicalize(repo).unwrap();
        trace
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .filter_map(
                |line| match serde_json::from_slice::<serde_json::Value>(line) {
                    Ok(event) => Some(event),
                    // Git is still appending this line (Issue #8147).
                    Err(error) if error.is_eof() => None,
                    Err(error) => panic!("corrupt Git trace line: {error}"),
                },
            )
            .filter(|event| {
                event["event"] == "def_repo"
                    && event["worktree"]
                        .as_str()
                        .is_some_and(|path| dunce::canonicalize(path).ok().as_ref() == Some(&repo))
            })
            .count()
    }

    #[test]
    fn git_starts_on_repository_skips_a_line_still_being_appended() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("作業");
        fs::create_dir(&repo).unwrap();
        let line = |event: &str| {
            let mut line = serde_json::to_vec(&serde_json::json!({
                "event": event,
                "worktree": repo.to_str().unwrap(),
            }))
            .unwrap();
            line.push(b'\n');
            line
        };
        let mut complete = line("version");
        complete.extend(line("def_repo"));
        let pending = line("def_repo");

        // Every cut short of the closing brace, including inside a character.
        for written in 0..pending.len() - 1 {
            let mut trace = complete.clone();
            trace.extend(&pending[..written]);
            assert_eq!(
                git_starts_on_repository(&trace, &repo),
                1,
                "{written} bytes of the next line were written"
            );
        }
        complete.extend(&pending);
        assert_eq!(git_starts_on_repository(&complete, &repo), 2);
    }

    /// Issue #7616: a repeated diagnosis of an unchanged Work event store
    /// must not start Git again, and a written or committed Work event must
    /// still be re-read.
    #[test]
    fn work_event_diagnosis_scan_reuses_result_until_the_store_changes() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = WorkEventGitFixture::tracked_shards();
        fixture.write_event_shard("pending-first", b"{}\n");
        // Judge the fixture's fresh timestamps as settled without waiting.
        let now = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        let scans = std::cell::Cell::new(0);
        let scan = || {
            scans.set(scans.get() + 1);
            let trace_path = fixture
                ._root
                .path()
                .join(format!("git-trace-{}.log", scans.get()));
            let _trace = ScopedEnvOverride::set("GIT_TRACE2_EVENT", &trace_path);
            let mut dirty = work_event_dirty_paths_for_diagnosis_at(&fixture.repo, now)
                .0
                .unwrap();
            dirty.sort_by(|a, b| a.path.cmp(&b.path));
            // A scan that starts no Git leaves no trace file.
            let trace = fs::read(&trace_path).unwrap_or_default();
            let git_started = git_starts_on_repository(&trace, &fixture.repo);
            (
                dirty
                    .into_iter()
                    .map(|dirty| dirty.path)
                    .collect::<Vec<_>>(),
                git_started,
            )
        };
        let shard = |id| pending_work_event_shard_relative_path(&fixture.repo, id).unwrap();

        assert_eq!(scan(), (vec![shard("pending-first")], 1));
        assert_eq!(
            scan(),
            (vec![shard("pending-first")], 0),
            "an unchanged store must not start Git"
        );

        fixture.write_event_shard("pending-second", b"{}\n");
        let mut expected = vec![shard("pending-first"), shard("pending-second")];
        expected.sort();
        assert_eq!(scan(), (expected, 1), "a written Work event is re-read");

        fixture.stage_event_shards();
        fixture.commit("chore(work): record pending Work events");
        assert_eq!(scan(), (Vec::new(), 1), "a commit is re-read");
        assert_eq!(scan(), (Vec::new(), 0));
    }

    #[test]
    fn work_event_diagnosis_scan_skips_recheck_for_unsettled_store() {
        let fixture = WorkEventGitFixture::tracked_shards();
        fixture.write_event_shard("pending-first", b"{}\n");
        WORK_EVENT_FINGERPRINT_READS.set(0);
        let (dirty, stamp) =
            work_event_dirty_paths_for_diagnosis_at(&fixture.repo, std::time::UNIX_EPOCH);
        assert_eq!(dirty.unwrap().len(), 1);
        assert!(stamp.is_none());
        assert_eq!(WORK_EVENT_FINGERPRINT_READS.get(), 1);
    }

    #[test]
    fn projection_dirty_scan_shares_one_observation_and_checks_the_next_build() {
        let fixture = WorkEventGitFixture::tracked_shards();
        fixture.write_event_shard("pending-first", b"{}\n");
        // Publish a settled observation without wall-clock sleeps.
        let now = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        let (first, stamp) = work_event_dirty_paths_for_diagnosis_at(&fixture.repo, now);
        let first = first.unwrap();
        assert_eq!(first.len(), 1);
        assert!(stamp.is_some());

        let mut build = ProjectionWorkEventScans::default();
        assert_eq!(build.read(&fixture.repo).unwrap(), first);
        let dependencies = build.dependencies();
        assert!(dependencies.unchanged());

        fixture.write_event_shard("pending-second", b"{}\n");
        assert_eq!(build.read(&fixture.repo).unwrap(), first);
        assert!(
            !dependencies.unchanged(),
            "a concurrent writer vetoes caching the completed projection"
        );

        let mut next = ProjectionWorkEventScans::default();
        let current = work_event_dirty_paths(&fixture.repo).unwrap();
        assert_eq!(current.len(), 2);
        assert_eq!(next.read(&fixture.repo).unwrap(), current);
    }

    #[test]
    fn projection_dirty_scan_stays_live_when_the_store_cannot_be_fingerprinted() {
        let fixture = WorkEventGitFixture::tracked_shards();
        fixture.write_event_shard("pending-before-replacement", b"{}\n");
        let now = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        let (first, stamp) = work_event_dirty_paths_for_diagnosis_at(&fixture.repo, now);
        assert!(stamp.is_some());
        let mut original = ProjectionWorkEventScans::default();
        assert_eq!(original.read(&fixture.repo), first);
        let dependencies = original.dependencies();
        assert!(dependencies.unchanged());

        let store = fixture.repo.join(WORK_EVENT_STORE_RELATIVE);
        let backup = store.with_file_name("saved-events");
        fs::rename(&store, &backup).unwrap();
        fs::write(&store, b"temporary file where the store belongs\n").unwrap();
        assert!(work_event_store_fingerprint(&fixture.repo).is_none());
        assert!(!dependencies.unchanged());
        let mut build = ProjectionWorkEventScans::default();
        let direct = work_event_dirty_paths(&fixture.repo).unwrap();
        assert_eq!(build.read(&fixture.repo), Ok(direct));

        fs::remove_file(&store).unwrap();
        fs::rename(backup, store).unwrap();
        fixture.write_event_shard("pending-after-replacement", b"{}\n");
        let direct = work_event_dirty_paths(&fixture.repo).unwrap();
        assert_eq!(direct.len(), 2);
        assert_eq!(build.read(&fixture.repo), Ok(direct));
    }

    #[test]
    fn pending_work_event_settlement_requires_every_exact_ignored_shard() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        fs::write(fixture.repo.join(".gitignore"), ".gwt/\n").expect("ignore managed root");
        fixture.git_ok(&["add", ".gitignore"]);
        fixture.commit("chore: ignore managed project state");
        fixture.push();

        let updated_at = UtcTimestamp::now();
        let session_id = "session-ignored-shard";
        let mut prior_event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Update,
            "work-ignored-shard",
            updated_at,
        );
        prior_event.agent_session_id = Some(session_id.to_string());
        fixture.append_typed_event_shard(&prior_event);
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-ignored-shard",
            updated_at,
        );
        event.agent_session_id = Some(session_id.to_string());
        let journal = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-ignored-shard".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some(session_id.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        prepare_work_event_settlement_record(&fixture.repo, session_id, &event, &journal)
            .expect("prepare ignored-shard settlement receipt");
        fixture.append_typed_event_shard(&event);

        let ordinary_add = fixture.git_output(&["add", "--", WORK_EVENT_SHARDS_PATH]);
        assert!(
            !ordinary_add.status.success(),
            "ordinary add must not override a target repository's broad ignore"
        );
        let relative = pending_work_event_shard_relative_path(&fixture.repo, &event.id)
            .expect("exact ignored shard path");
        let tracked = fixture.git_output(&["ls-files", "--error-unmatch", "--", &relative]);
        assert!(
            !tracked.status.success(),
            "ordinary add must not stage ignored shard"
        );
        assert!(
            work_event_settlement_refusal(&fixture.repo).is_some(),
            "an ignored, undelivered shard must keep terminal settlement blocked"
        );

        fixture.git_ok(&["add", "-f", "--", &relative]);
        fixture.commit("chore(work): deliver exact ignored Work event shard");
        fixture.push();

        let incomplete = save_work_event_settlement_record(&fixture.repo, session_id, false)
            .expect("refresh force-added exact shard");
        assert_eq!(
            incomplete.status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::PathDirty {
                states: vec![WorkEventPathState::Untracked],
            }),
            "an earlier ignored immutable event must keep delivery open"
        );

        let prior_relative = pending_work_event_shard_relative_path(&fixture.repo, &prior_event.id)
            .expect("prior exact ignored shard path");
        fixture.git_ok(&["add", "-f", "--", &prior_relative]);
        fixture.commit("chore(work): deliver prior ignored Work event shard");
        fixture.push();

        let settled = save_work_event_settlement_record(&fixture.repo, session_id, false)
            .expect("refresh after every exact ignored shard is delivered");
        assert!(settled.status.is_settled(), "{settled:?}");
    }

    #[test]
    fn pending_work_event_settlement_applies_provenance_to_the_exact_shard_commit() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let updated_at = UtcTimestamp::now();
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-exact-provenance",
            updated_at,
        );
        event.agent_session_id = Some("session-exact-provenance".to_string());
        let journal_entry = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-exact-provenance".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-exact-provenance".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        prepare_work_event_settlement_record(
            &fixture.repo,
            "session-exact-provenance",
            &event,
            &journal_entry,
        )
        .expect("prepare exact provenance receipt");
        fixture.append_typed_event_shard(&event);
        fixture.stage_event_shards();
        fixture.commit("fix: invalid bookkeeping provenance for exact shard");
        fixture.push();
        fixture.write_event_shard("later-valid-shard", b"{}\n");
        fixture.stage_event_shards();
        fixture.commit("chore(work): later unrelated Work event");
        fixture.push();

        let refreshed =
            save_work_event_settlement_record(&fixture.repo, "session-exact-provenance", false)
                .expect("refresh exact provenance receipt");

        assert_eq!(
            refreshed.status,
            WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::InvalidWorkOnlyCommit),
            "a later valid shard commit must not substitute for the exact shard's provenance"
        );
        assert!(refreshed.obligation_open);
    }

    // #4011: a predecessor generation's undelivered terminal event must not pin
    // the receipt forever. The current generation's own terminal update
    // supersedes it; an undelivered predecessor shard still dirties the store,
    // so no delivery pressure is lost.
    #[test]
    fn prepare_work_event_settlement_supersedes_a_predecessor_generation_obligation() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let owner = generation_scoped_owner();
        let predecessor_session = "session-predecessor-open";
        let successor_session = "session-successor-open";

        let predecessor =
            initialize_generation_scoped_execution(&fixture.repo, predecessor_session);
        let updated_at = UtcTimestamp::now();
        let mut first = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-superseded-obligation",
            updated_at,
        );
        first.agent_session_id = Some(predecessor_session.to_string());
        let first_journal = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-predecessor-open".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some(predecessor_session.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        let prepared = prepare_work_event_settlement_record(
            &fixture.repo,
            predecessor_session,
            &first,
            &first_journal,
        )
        .expect("prepare the predecessor generation's terminal update");
        assert_eq!(prepared.execution_binding.as_ref(), Some(&predecessor));
        assert!(prepared.obligation_open);

        let mut request =
            generation_scoped_successor_request("successor-open-obligation", successor_session);
        request.source = "execution-continue".to_string();
        crate::cli::execution_state::prepare_active_continuation_successor(
            &fixture.repo,
            owner,
            &request,
        )
        .expect("prepare continuation successor");
        crate::cli::execution_state::activate_successor(&fixture.repo, owner, &request)
            .expect("activate continuation successor");
        let current = crate::cli::execution_state::current_execution_binding(&fixture.repo, owner)
            .expect("load successor binding")
            .expect("successor binding exists");
        assert_ne!(current.generation_id, predecessor.generation_id);

        let mut second = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-superseded-obligation",
            updated_at,
        );
        second.agent_session_id = Some(successor_session.to_string());
        let mut second_journal = first_journal.clone();
        second_journal.id = "journal-successor-open".to_string();
        second_journal.agent_session_id = Some(successor_session.to_string());

        let superseded = prepare_work_event_settlement_record(
            &fixture.repo,
            successor_session,
            &second,
            &second_journal,
        )
        .expect(
            "the current generation's own terminal update must supersede a predecessor obligation",
        );
        assert_eq!(superseded.execution_binding.as_ref(), Some(&current));
        assert_eq!(superseded.session_id, successor_session);
        assert!(superseded.obligation_open);
        assert!(
            matches!(
                &superseded.status,
                WorkEventSettlementStatus::PendingMutation { event_id, .. } if *event_id == second.id
            ),
            "{:?}",
            superseded.status
        );
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .expect("reload superseding receipt")
                .expect("superseding receipt exists"),
            superseded
        );
    }

    // #4011 (AC-6): when the pending shard is gone, a refresh must not keep
    // reporting the Git state it saw earlier. The honest fact on a clean
    // worktree is that the terminal event has not been persisted yet.
    #[test]
    fn refresh_reports_pending_mutation_when_the_pending_shard_is_missing() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let session_id = "session-shard-lost";
        initialize_generation_scoped_execution(&fixture.repo, session_id);
        let updated_at = UtcTimestamp::now();
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-shard-lost",
            updated_at,
        );
        event.agent_session_id = Some(session_id.to_string());
        let journal = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-shard-lost".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some(session_id.to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        let prepared =
            prepare_work_event_settlement_record(&fixture.repo, session_id, &event, &journal)
                .expect("prepare the terminal update");

        // A previous refresh observed the store while it was dirty; the shard
        // has since vanished (fresh materialization) and the worktree is clean.
        let mut stale = prepared.clone();
        stale.status = WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::PathDirty {
            states: vec![WorkEventPathState::Unstaged],
        });
        persist_work_event_settlement_record(&fixture.repo, &stale)
            .expect("persist the stale settlement view");

        let refreshed = save_work_event_settlement_record(&fixture.repo, session_id, false)
            .expect("refresh the settlement view");
        assert!(refreshed.obligation_open);
        assert!(
            matches!(
                &refreshed.status,
                WorkEventSettlementStatus::PendingMutation { event_id, .. } if *event_id == event.id
            ),
            "a clean worktree must not keep reporting path_dirty: {:?}",
            refreshed.status
        );
        let refusal = work_event_settlement_refusal(&fixture.repo)
            .expect("an unpersisted terminal event still fails closed");
        assert!(
            !refusal.contains("dirty") && refusal.contains("has not been persisted"),
            "{refusal}"
        );

        // FR-3590-T1: a verified takeover completes without resending the
        // predecessor's unconfirmed terminal mutation or losing its identity.
        let current_session = "session-shard-lost-takeover";
        take_over_work_event_generation(&fixture.repo, session_id, current_session);
        let owner = generation_scoped_owner();
        let binding = execution_state::current_execution_binding(&fixture.repo, owner)
            .unwrap()
            .unwrap();
        persist_generation_scoped_session(&fixture.repo, current_session, binding, 1);
        plan_and_run(
            &fixture.repo,
            current_session,
            &["git --version".to_string()],
        );
        assert!(execution_state::settle_completed_best_effort_guarded(
            &fixture.repo,
            current_session,
            owner.number,
            None,
        ));
        let completed = load_work_event_settlement_record(&fixture.repo)
            .unwrap()
            .unwrap();
        assert!(
            !completed.obligation_open,
            "audited takeover must close the obligation"
        );
        assert_eq!(completed.status, refreshed.status);
        assert_eq!(completed.pending_delivery, refreshed.pending_delivery);
        assert_eq!(completed.session_id, refreshed.session_id);
        assert_eq!(completed.execution_binding, refreshed.execution_binding);
        assert!(!fixture.event_shard_path(&event.id).exists());
        assert_eq!(
            save_work_event_settlement_record(&fixture.repo, session_id, false).unwrap(),
            completed,
            "completion must preserve the pending event as audit evidence"
        );
    }

    #[test]
    fn prepare_work_event_settlement_preserves_an_existing_open_identity() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let updated_at = UtcTimestamp::now();
        let mut first = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-first-pending",
            updated_at,
        );
        first.agent_session_id = Some("session-first-pending".to_string());
        let first_journal = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-first-pending".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-first-pending".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        let prepared = prepare_work_event_settlement_record(
            &fixture.repo,
            "session-first-pending",
            &first,
            &first_journal,
        )
        .expect("prepare first identity");
        let mut second = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-second-pending",
            updated_at,
        );
        second.agent_session_id = Some("session-second-pending".to_string());
        let mut second_journal = first_journal.clone();
        second_journal.id = "journal-second-pending".to_string();
        second_journal.agent_session_id = Some("session-second-pending".to_string());

        let error = prepare_work_event_settlement_record(
            &fixture.repo,
            "session-second-pending",
            &second,
            &second_journal,
        )
        .expect_err("a second event must not overwrite an undelivered receipt");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .expect("reload existing receipt")
                .expect("existing receipt remains"),
            prepared
        );
    }

    #[test]
    fn prepare_work_event_settlement_requires_semantic_match_for_same_identity_retry() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let updated_at = UtcTimestamp::now();
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-same-identity-retry",
            updated_at,
        );
        event.summary = Some("original terminal summary".to_string());
        event.agent_session_id = Some("session-same-identity-retry".to_string());
        let journal = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-same-identity-retry".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: Some("original terminal summary".to_string()),
            progress_summary: None,
            agent_session_id: Some("session-same-identity-retry".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        let prepared = prepare_work_event_settlement_record(
            &fixture.repo,
            "session-same-identity-retry",
            &event,
            &journal,
        )
        .expect("prepare same-identity receipt");
        let trusted_dir = required_work_event_settlement_trusted_dir(&fixture.repo)
            .expect("settlement trusted dir");
        let receipt_path = trusted_dir.join(WORK_EVENT_SETTLEMENT_RECORD_FILE);
        let receipt_before = fs::read(&receipt_path).expect("read prepared receipt");

        let identical = prepare_work_event_settlement_record(
            &fixture.repo,
            "session-same-identity-retry",
            &event,
            &journal,
        )
        .expect("an identical retry must be idempotent");
        assert_eq!(identical, prepared);
        assert_eq!(
            fs::read(&receipt_path).expect("read receipt after identical retry"),
            receipt_before,
            "an identical retry must not rewrite its durable receipt"
        );

        let mut same_event = event.clone();
        let mut regenerated_journal = journal.clone();
        regenerated_journal.id = "journal-regenerated-for-same-event".to_string();
        let recovered = prepare_work_event_settlement_record_with_held_lease(
            &trusted_dir,
            &fixture.repo,
            "session-same-identity-retry",
            &mut same_event,
            &mut regenerated_journal,
        )
        .expect("same semantic retry must recover the durable journal identity");
        assert_eq!(recovered, prepared);
        assert_eq!(same_event.id, event.id);
        assert_eq!(regenerated_journal.id, journal.id);
        assert_eq!(
            fs::read(&receipt_path).expect("read receipt after journal identity recovery"),
            receipt_before,
            "journal identity recovery must not rewrite its durable receipt"
        );

        let mut divergent_event = event.clone();
        divergent_event.summary = Some("divergent terminal summary".to_string());
        let mut divergent_journal = journal.clone();
        divergent_journal.summary = Some("divergent terminal summary".to_string());
        let error = prepare_work_event_settlement_record(
            &fixture.repo,
            "session-same-identity-retry",
            &divergent_event,
            &divergent_journal,
        )
        .expect_err("the same ids must not authorize a semantically different retry");

        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read(&receipt_path).expect("read receipt after divergent retry"),
            receipt_before,
            "a divergent retry must leave the original receipt byte-exact"
        );
    }

    #[test]
    fn prepare_work_event_settlement_reuses_durable_identity_for_the_same_request_retry() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let updated_at = UtcTimestamp::now();
        let mut first = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-retry-pending",
            updated_at,
        );
        first.agent_session_id = Some("session-retry-pending".to_string());
        let first_journal = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-retry-pending-a".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-retry-pending".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        let prepared = prepare_work_event_settlement_record(
            &fixture.repo,
            "session-retry-pending",
            &first,
            &first_journal,
        )
        .expect("prepare first durable identity");

        let retry_at = updated_at + time::Duration::seconds(1);
        let mut retry = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-retry-pending",
            retry_at,
        );
        retry.agent_session_id = Some("session-retry-pending".to_string());
        let retry_generated_id = retry.id.clone();
        let mut retry_journal = first_journal.clone();
        retry_journal.id = "journal-retry-pending-b".to_string();
        retry_journal.updated_at = retry_at;
        let trusted_dir = required_work_event_settlement_trusted_dir(&fixture.repo)
            .expect("settlement trusted dir");

        let recovered = prepare_work_event_settlement_record_with_held_lease(
            &trusted_dir,
            &fixture.repo,
            "session-retry-pending",
            &mut retry,
            &mut retry_journal,
        )
        .expect("same terminal request retry must recover the first identity");

        assert_eq!(recovered, prepared);
        assert_ne!(retry_generated_id, first.id);
        assert_eq!(retry.id, first.id);
        assert_eq!(retry_journal.id, first_journal.id);
    }

    #[test]
    fn pending_work_event_settlement_rejects_malformed_or_mismatched_exact_shards() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let updated_at = UtcTimestamp::now();
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-invalid-shard",
            updated_at,
        );
        event.agent_session_id = Some("session-invalid-shard".to_string());
        let journal_entry = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-invalid-shard".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-invalid-shard".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        let prepared = prepare_work_event_settlement_record(
            &fixture.repo,
            "session-invalid-shard",
            &event,
            &journal_entry,
        )
        .expect("prepare invalid-shard settlement receipt");

        fixture.write_event_shard(&event.id, b"{\"id\":\"truncated\"}");
        assert!(
            work_event_settlement_refusal(&fixture.repo)
                .is_some_and(|message| message.contains("could not be validated")),
            "Stop/terminal gates must refuse an invalid exact shard rather than fail open"
        );
        let malformed =
            save_work_event_settlement_record(&fixture.repo, "session-invalid-shard", false)
                .expect_err("an incomplete shard must fail closed");
        assert_eq!(malformed.kind(), ErrorKind::InvalidData);
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .expect("reload receipt after malformed shard")
                .expect("receipt remains present"),
            prepared,
            "invalid shard validation must not mutate the pending receipt"
        );

        let mut mismatched = event.clone();
        mismatched.id = "different-event-id".to_string();
        let mut mismatched_bytes =
            serde_json::to_vec(&mismatched).expect("serialize mismatched event");
        mismatched_bytes.push(b'\n');
        fixture.write_event_shard(&event.id, &mismatched_bytes);
        let mismatch =
            save_work_event_settlement_record(&fixture.repo, "session-invalid-shard", false)
                .expect_err("a shard whose event id disagrees with its path must fail closed");
        assert_eq!(mismatch.kind(), ErrorKind::InvalidData);
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .expect("reload receipt after mismatched shard")
                .expect("receipt remains present"),
            prepared,
            "mismatched shard validation must not mutate the pending receipt"
        );
    }

    #[cfg(unix)]
    #[test]
    fn pending_work_event_settlement_rejects_symlinked_store_ancestors() {
        use std::os::unix::fs::symlink;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());

        for index in 0..4 {
            let fixture = WorkEventGitFixture::tracked_shards();
            let session_id = format!("session-symlinked-store-{index}");
            let updated_at = UtcTimestamp::now();
            let mut event = gwt_core::workspace_projection::WorkEvent::new(
                gwt_core::workspace_projection::WorkEventKind::Done,
                format!("work-symlinked-store-{index}"),
                updated_at,
            );
            event.agent_session_id = Some(session_id.clone());
            let journal = gwt_core::workspace_projection::WorkspaceJournalEntry {
                id: format!("journal-symlinked-store-{index}"),
                project_root: fixture.repo.clone(),
                title: None,
                status_category: Some(
                    gwt_core::workspace_projection::WorkspaceStatusCategory::Done,
                ),
                status_text: None,
                owner: None,
                next_action: None,
                summary: None,
                progress_summary: None,
                agent_session_id: Some(session_id.clone()),
                agent_current_focus: None,
                agent_title_summary: None,
                updated_at,
            };
            prepare_work_event_settlement_record(&fixture.repo, &session_id, &event, &journal)
                .expect("prepare symlinked-store receipt");
            let trusted_dir = required_work_event_settlement_trusted_dir(&fixture.repo)
                .expect("settlement trusted dir");
            let receipt_path = trusted_dir.join(WORK_EVENT_SETTLEMENT_RECORD_FILE);
            let receipt_before = fs::read(&receipt_path).expect("read prepared receipt");

            let exact_path =
                gwt_core::paths::gwt_repo_local_work_event_shard_path(&fixture.repo, &event.id);
            let resolved_repo = gwt_core::paths::resolve_current_worktree_root(&fixture.repo);
            let (ancestor, ancestor_path) = match index {
                0 => (".gwt", resolved_repo.join(".gwt")),
                1 => (".gwt/work", resolved_repo.join(".gwt/work")),
                2 => (
                    WORK_EVENT_STORE_RELATIVE,
                    resolved_repo.join(WORK_EVENT_STORE_RELATIVE),
                ),
                _ => (
                    "canonical digest bucket",
                    exact_path
                        .parent()
                        .expect("exact shard bucket")
                        .to_path_buf(),
                ),
            };
            let descendant = exact_path
                .strip_prefix(&ancestor_path)
                .expect("exact shard descends from canonical ancestor");
            let external = tempfile::tempdir().expect("external event store");
            let external_shard = external.path().join(descendant);
            fs::create_dir_all(external_shard.parent().expect("external shard parent"))
                .expect("create external shard parent");
            let mut bytes = serde_json::to_vec(&event).expect("serialize external exact shard");
            bytes.push(b'\n');
            fs::write(&external_shard, bytes).expect("write external exact shard");
            // The digest bucket of an event that was never written does not
            // exist yet, so only the ancestors the fixture materialized can be
            // removed before the symlink takes their place.
            match fs::remove_dir_all(&ancestor_path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir_all(ancestor_path.parent().expect("canonical ancestor parent"))
                        .expect("create canonical ancestor parent");
                }
                Err(error) => panic!("remove canonical ancestor {ancestor}: {error}"),
            }
            symlink(external.path(), &ancestor_path).expect("symlink canonical ancestor");

            let error = save_work_event_settlement_record(&fixture.repo, &session_id, false)
                .expect_err("a symlinked canonical ancestor must fail closed");

            assert_eq!(error.kind(), ErrorKind::InvalidData, "{ancestor}");
            assert_eq!(
                fs::read(&receipt_path).expect("read receipt after rejected symlink"),
                receipt_before,
                "rejecting symlinked ancestor {ancestor} must preserve receipt bytes"
            );
            let retained = load_work_event_settlement_record(&fixture.repo)
                .expect("reload retained receipt")
                .expect("retained receipt exists");
            assert!(
                pending_shard_refresh_failure_must_block(&retained),
                "Stop must remain blocked for symlinked ancestor {ancestor}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn pending_work_event_settlement_refuses_when_the_exact_shard_is_unreadable() {
        use std::os::unix::fs::PermissionsExt;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let updated_at = UtcTimestamp::now();
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-unreadable-shard",
            updated_at,
        );
        event.agent_session_id = Some("session-unreadable-shard".to_string());
        let journal_entry = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-unreadable-shard".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-unreadable-shard".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        prepare_work_event_settlement_record(
            &fixture.repo,
            "session-unreadable-shard",
            &event,
            &journal_entry,
        )
        .expect("prepare unreadable shard settlement receipt");
        fixture.append_typed_event_shard(&event);
        let shard_dir = fixture
            .event_shard_path(&event.id)
            .parent()
            .unwrap()
            .to_path_buf();
        fs::set_permissions(&shard_dir, fs::Permissions::from_mode(0o000))
            .expect("make exact shard unreadable");

        let refusal = work_event_settlement_refusal(&fixture.repo);

        fs::set_permissions(&shard_dir, fs::Permissions::from_mode(0o700))
            .expect("restore shard directory permissions");
        assert!(
            refusal.is_some_and(|message| message.contains("could not be validated")),
            "an unreadable exact shard must keep terminal settlement closed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn pending_work_event_settlement_refuses_when_the_event_store_is_uninspectable() {
        use std::os::unix::fs::PermissionsExt;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let updated_at = UtcTimestamp::now();
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-uninspectable-store",
            updated_at,
        );
        event.agent_session_id = Some("session-uninspectable-store".to_string());
        let journal_entry = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-uninspectable-store".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-uninspectable-store".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        prepare_work_event_settlement_record(
            &fixture.repo,
            "session-uninspectable-store",
            &event,
            &journal_entry,
        )
        .expect("prepare uninspectable store settlement receipt");
        let work_dir = fixture.repo.join(".gwt/work");
        fs::set_permissions(&work_dir, fs::Permissions::from_mode(0o000))
            .expect("make Work store uninspectable");

        let refusal = work_event_settlement_refusal(&fixture.repo);

        fs::set_permissions(&work_dir, fs::Permissions::from_mode(0o700))
            .expect("restore Work store permissions");
        assert!(
            refusal.is_some_and(|message| message.contains("could not be validated")),
            "an uninspectable Work event store must keep terminal settlement closed"
        );
    }

    #[test]
    fn work_event_settlement_reader_accepts_v1_v2_v3_and_refreshes_to_v4() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked();
        let legacy = WorkEventSettlementRecord {
            schema_version: WORK_EVENT_SETTLEMENT_LEGACY_SCHEMA_VERSION,
            session_id: "session-legacy".to_string(),
            execution_binding: None,
            pending_delivery: None,
            obligation_open: false,
            status: fixture.settled_status(),
            updated_at: UtcTimestamp::now(),
        };
        persist_work_event_settlement_record(&fixture.repo, &legacy)
            .expect("seed v1 settlement receipt");

        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .expect("load v1 receipt")
                .expect("v1 receipt exists"),
            legacy
        );
        let mut pre_generation = legacy.clone();
        pre_generation.schema_version = WORK_EVENT_SETTLEMENT_PRE_GENERATION_SCHEMA_VERSION;
        persist_work_event_settlement_record(&fixture.repo, &pre_generation)
            .expect("seed v2 settlement receipt");
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .expect("load v2 receipt")
                .expect("v2 receipt exists"),
            pre_generation
        );
        let mut generation_scoped = legacy.clone();
        generation_scoped.schema_version = WORK_EVENT_SETTLEMENT_GENERATION_SCHEMA_VERSION;
        persist_work_event_settlement_record(&fixture.repo, &generation_scoped)
            .expect("seed v3 settlement receipt");
        assert_eq!(
            load_work_event_settlement_record(&fixture.repo)
                .expect("load v3 receipt")
                .expect("v3 receipt exists"),
            generation_scoped
        );
        let refreshed = save_work_event_settlement_record(&fixture.repo, "session-legacy", false)
            .expect("refresh v3 receipt");
        assert_eq!(
            refreshed.schema_version,
            WORK_EVENT_SETTLEMENT_SCHEMA_VERSION
        );
        assert_eq!(refreshed.status, fixture.settled_status());
    }

    #[test]
    fn work_event_settlement_reader_accepts_early_v4_pending_delivery_shape() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedGwtHome::set(home.path());
        let fixture = WorkEventGitFixture::tracked_shards();
        let updated_at = UtcTimestamp::now();
        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Done,
            "work-early-v4",
            updated_at,
        );
        event.agent_session_id = Some("session-early-v4".to_string());
        let journal = gwt_core::workspace_projection::WorkspaceJournalEntry {
            id: "journal-early-v4".to_string(),
            project_root: fixture.repo.clone(),
            title: None,
            status_category: Some(gwt_core::workspace_projection::WorkspaceStatusCategory::Done),
            status_text: None,
            owner: None,
            next_action: None,
            summary: None,
            progress_summary: None,
            agent_session_id: Some("session-early-v4".to_string()),
            agent_current_focus: None,
            agent_title_summary: None,
            updated_at,
        };
        let prepared = prepare_work_event_settlement_record(
            &fixture.repo,
            "session-early-v4",
            &event,
            &journal,
        )
        .expect("prepare v4 receipt");
        let mut value = serde_json::to_value(&prepared).expect("serialize v4 receipt");
        let pending = value
            .get_mut("pending_delivery")
            .and_then(serde_json::Value::as_object_mut)
            .expect("pending delivery object");
        pending.remove("journal_entry_id");
        pending.remove("request_fingerprint");
        let trusted_dir = required_work_event_settlement_trusted_dir(&fixture.repo)
            .expect("trusted settlement dir");
        let early_v4_bytes = serde_json::to_vec_pretty(&value).expect("serialize early v4 fixture");
        let receipt_path = trusted_dir.join(WORK_EVENT_SETTLEMENT_RECORD_FILE);
        gwt_github::cache::write_atomic(&receipt_path, &early_v4_bytes)
            .expect("write early v4 fixture");

        let loaded = load_work_event_settlement_record(&fixture.repo)
            .expect("read early v4 receipt")
            .expect("early v4 receipt exists");

        assert_eq!(loaded.schema_version, WORK_EVENT_SETTLEMENT_SCHEMA_VERSION);
        let delivery = pending_delivery_for_record(&loaded).expect("recover pending delivery");
        assert_eq!(delivery.event_id, event.id);
        assert_eq!(delivery.journal_entry_id, journal.id);

        let mut exact_event = event.clone();
        let mut exact_journal = journal.clone();
        let retried = prepare_work_event_settlement_record_with_held_lease(
            &trusted_dir,
            &fixture.repo,
            "session-early-v4",
            &mut exact_event,
            &mut exact_journal,
        )
        .expect("early v4 may retry only with every durable id unchanged");
        assert_eq!(retried, loaded);
        assert_eq!(exact_event.id, event.id);
        assert_eq!(exact_journal.id, journal.id);
        assert_eq!(
            fs::read(&receipt_path).expect("read receipt after exact early v4 retry"),
            early_v4_bytes,
            "an exact early v4 retry must not rewrite its receipt"
        );

        let mut same_event = event.clone();
        let mut regenerated_journal = journal.clone();
        regenerated_journal.id = "journal-early-v4-regenerated".to_string();
        let error = prepare_work_event_settlement_record_with_held_lease(
            &trusted_dir,
            &fixture.repo,
            "session-early-v4",
            &mut same_event,
            &mut regenerated_journal,
        )
        .expect_err("early v4 cannot prove a retry with a regenerated journal id");
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(regenerated_journal.id, "journal-early-v4-regenerated");

        let mut divergent_event = event.clone();
        divergent_event.id = "event-early-v4-divergent".to_string();
        divergent_event.summary = Some("divergent terminal request".to_string());
        let mut divergent_journal = journal.clone();
        divergent_journal.id = "journal-early-v4-divergent".to_string();
        divergent_journal.summary = Some("divergent terminal request".to_string());
        let error = prepare_work_event_settlement_record_with_held_lease(
            &trusted_dir,
            &fixture.repo,
            "session-early-v4",
            &mut divergent_event,
            &mut divergent_journal,
        )
        .expect_err("early v4 cannot prove a semantically different request");
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read(&receipt_path).expect("read receipt after rejected early v4 retries"),
            early_v4_bytes,
            "rejected early v4 retries must leave the receipt byte-exact"
        );
    }

    #[test]
    fn work_event_settlement_record_refuses_worktree_mirror_fallback() {
        let repo = tempfile::tempdir().expect("repository without trusted-store identity");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .output()
            .expect("initialize repository without origin");
        assert!(init.status.success());

        let error = save_work_event_settlement_record(repo.path(), "session-a", true)
            .expect_err("mirrorless state must not claim persistence without a trusted store");
        assert_eq!(error.kind(), ErrorKind::NotFound);
        assert!(
            !repo.path().join(".gwt/skill-state").exists(),
            "the mirrorless API must not fall back to worktree state"
        );
    }

    #[test]
    fn work_event_settlement_persistence_fails_closed_if_trusted_dir_disappears() {
        let repo = tempfile::tempdir().expect("repository without trusted-store identity");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .output()
            .expect("initialize repository without origin");
        assert!(init.status.success());
        assert!(
            crate::cli::trusted_store::trusted_dir_for_worktree(repo.path()).is_none(),
            "fixture must model identity disappearing after the outer guard"
        );
        let record = WorkEventSettlementRecord {
            schema_version: WORK_EVENT_SETTLEMENT_SCHEMA_VERSION,
            session_id: "session-required-trusted-write".to_string(),
            execution_binding: None,
            pending_delivery: None,
            obligation_open: true,
            status: WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::GitStatusError),
            updated_at: UtcTimestamp::now(),
        };

        let error = persist_work_event_settlement_record(repo.path(), &record)
            .expect_err("settlement persistence must never silently no-op");
        assert_eq!(error.kind(), ErrorKind::NotFound);
        assert!(
            !repo.path().join(".gwt/skill-state").exists(),
            "required settlement persistence must not create a mirror fallback"
        );
    }

    #[test]
    fn work_event_settlement_fails_closed_when_trusted_dir_changes_after_lease() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let _home = ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().expect("repository");
        crate::cli::trusted_store::init_git_repo_with_origin(repo.path());

        let trusted_a = crate::cli::trusted_store::trusted_dir_for_worktree(repo.path())
            .expect("initial trusted directory");
        let initial_record = WorkEventSettlementRecord {
            schema_version: WORK_EVENT_SETTLEMENT_SCHEMA_VERSION,
            session_id: "session-from-leased-directory".to_string(),
            execution_binding: None,
            pending_delivery: None,
            obligation_open: false,
            status: WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::GitStatusError),
            updated_at: UtcTimestamp::now(),
        };
        let initial_bytes =
            serde_json::to_vec_pretty(&initial_record).expect("serialize initial settlement");
        gwt_github::cache::write_atomic(
            &trusted_a.join(WORK_EVENT_SETTLEMENT_RECORD_FILE),
            &initial_bytes,
        )
        .expect("seed settlement beneath the directory that will be leased");
        let repo_for_hook = repo.path().to_path_buf();
        crate::cli::trusted_store::set_write_lease_acquired_hook(move || {
            let output = gwt_core::process::hidden_command("git")
                .args([
                    "remote",
                    "set-url",
                    "origin",
                    "https://example.com/t/changed-trusted-store.git",
                ])
                .current_dir(&repo_for_hook)
                .output()
                .expect("change repository identity after lease acquisition");
            assert!(output.status.success());
        });

        let error =
            save_work_event_settlement_record(repo.path(), "session-stable-trusted-dir", false)
                .expect_err("trusted-store identity drift must fail closed");

        let trusted_b = crate::cli::trusted_store::trusted_dir_for_worktree(repo.path())
            .expect("changed trusted directory");
        assert_ne!(
            trusted_a, trusted_b,
            "fixture must change the resolved trusted directory"
        );
        let persisted_a = fs::read_to_string(trusted_a.join(WORK_EVENT_SETTLEMENT_RECORD_FILE))
            .expect("read settlement from leased directory");
        assert_eq!(
            persisted_a,
            String::from_utf8(initial_bytes).expect("initial settlement UTF-8"),
            "fail-closed drift handling must leave the leased directory byte-equivalent"
        );
        assert!(
            error.to_string().contains("trusted store identity changed"),
            "drift rejection must be actionable: {error}"
        );
        assert!(
            !trusted_b.join(WORK_EVENT_SETTLEMENT_RECORD_FILE).exists(),
            "a resolver change must not redirect persistence to an unlocked directory"
        );
    }

    #[test]
    fn work_event_settlement_fails_closed_when_trusted_dir_disappears_after_lease() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("home");
        let _home = ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().expect("repository");
        crate::cli::trusted_store::init_git_repo_with_origin(repo.path());

        let trusted = crate::cli::trusted_store::trusted_dir_for_worktree(repo.path())
            .expect("initial trusted directory");
        let initial_record = WorkEventSettlementRecord {
            schema_version: WORK_EVENT_SETTLEMENT_SCHEMA_VERSION,
            session_id: "session-before-identity-loss".to_string(),
            execution_binding: None,
            pending_delivery: None,
            obligation_open: false,
            status: WorkEventSettlementStatus::Blocked(WorkEventSettlementBlocker::GitStatusError),
            updated_at: UtcTimestamp::now(),
        };
        let initial_bytes =
            serde_json::to_vec_pretty(&initial_record).expect("serialize initial settlement");
        gwt_github::cache::write_atomic(
            &trusted.join(WORK_EVENT_SETTLEMENT_RECORD_FILE),
            &initial_bytes,
        )
        .expect("seed settlement beneath the directory that will be leased");
        let repo_for_hook = repo.path().to_path_buf();
        crate::cli::trusted_store::set_write_lease_acquired_hook(move || {
            let output = gwt_core::process::hidden_command("git")
                .args(["remote", "remove", "origin"])
                .current_dir(&repo_for_hook)
                .output()
                .expect("remove repository identity after lease acquisition");
            assert!(output.status.success());
        });

        let error =
            save_work_event_settlement_record(repo.path(), "session-after-identity-loss", false)
                .expect_err("trusted-store identity loss must fail closed");

        assert!(
            crate::cli::trusted_store::trusted_dir_for_worktree(repo.path()).is_none(),
            "fixture must remove the trusted-store identity"
        );
        assert!(
            error.to_string().contains("trusted store identity changed"),
            "identity-loss rejection must be actionable: {error}"
        );
        assert_eq!(
            fs::read(trusted.join(WORK_EVENT_SETTLEMENT_RECORD_FILE))
                .expect("read unchanged settlement"),
            initial_bytes,
            "identity loss must leave the leased directory byte-equivalent"
        );
    }

    // Issue #4349 (AC-1/AC-2/AC-4): a planned `cargo test` command is covered
    // by a run whose `-p` package set is a superset with otherwise identical
    // arguments — the measured pair from Issue #4339 included.
    #[test]
    fn plan_coverage_accepts_cargo_test_package_superset() {
        let planned = "cargo test -p gwt --all-features";
        let ran = "cargo test -p gwt-core -p gwt --all-features";
        assert!(command_covers_planned(ran, planned));
        assert!(command_covers_planned(planned, planned));
        // Package order and the long flag spelling do not matter.
        assert!(command_covers_planned(
            "cargo test --package gwt --package gwt-core --all-features",
            planned
        ));
        assert!(command_covers_planned(
            "cargo test --package=gwt --all-features",
            planned
        ));
        // A subset never covers the planned superset.
        assert!(!command_covers_planned(planned, ran));
        // Any other argument difference is still a mismatch.
        assert!(!command_covers_planned(
            "cargo test -p gwt-core -p gwt",
            planned
        ));
        assert!(!command_covers_planned(
            "cargo test -p gwt-core -p gwt --all-features -- --test-threads=1",
            planned
        ));
        assert!(!command_covers_planned(
            "cargo test -p gwt-core -p gwt --lib --all-features",
            planned
        ));
        // A planned command without `-p` (workspace default) is not covered
        // by a package selection, and non-`cargo test` commands stay exact.
        assert!(!command_covers_planned(
            "cargo test -p gwt --all-features",
            "cargo test --all-features"
        ));
        assert!(!command_covers_planned(
            "cargo clippy -p gwt-core -p gwt --all-targets",
            "cargo clippy -p gwt --all-targets"
        ));
        assert!(command_covers_planned("git --version", "git --version"));

        assert_eq!(
            planned_commands_missing(
                &[
                    "cargo fmt --all -- --check".to_string(),
                    planned.to_string(),
                    "cargo test -p gwt-skills --all-features".to_string(),
                ],
                &[
                    "cargo fmt --all -- --check".to_string(),
                    ran.to_string(),
                    "cargo test -p gwt-skills --all-features".to_string(),
                ],
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            planned_commands_missing(
                &[planned.to_string()],
                &["cargo test -p gwt-core --all-features".to_string()]
            ),
            vec![planned.to_string()]
        );
    }

    // Issue #4349 (AC-1): the run record itself binds the superset run to the
    // registered (derived) plan, so the completion gate never sees
    // plan_not_covered / plan_changed for it. The missing packages fail fast
    // here — coverage is independent of exit codes, with a resolved target.
    #[test]
    fn verify_run_covers_derived_plan_with_package_superset() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let original_home = dirs::home_dir().unwrap();
        let _cargo_home = ScopedEnvOverride::set(
            "CARGO_HOME",
            std::env::var_os("CARGO_HOME")
                .unwrap_or_else(|| original_home.join(".cargo").into_os_string()),
        );
        let _rustup_home = ScopedEnvOverride::set(
            "RUSTUP_HOME",
            std::env::var_os("RUSTUP_HOME")
                .unwrap_or_else(|| original_home.join(".rustup").into_os_string()),
        );
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedEnvOverride::set("HOME", home.path());
        let _userprofile = ScopedEnvOverride::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(dir.path());
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname='superset-target-fixture'\nversion='0.0.0'\n[lib]\npath='lib.rs'\n",
        )
        .unwrap();
        fs::write(dir.path().join("lib.rs"), "").unwrap();
        fs::write(dir.path().join(".gitignore"), "/target\nCargo.lock\n").unwrap();
        let planned = "cargo test -p gwt --all-features".to_string();
        let ran = "cargo test -p gwt-core -p gwt --all-features".to_string();
        save_plan(
            dir.path(),
            &VerificationPlanRecord::from(VerificationPlanData {
                format_version: Some(1),
                session_id: "sess-4349".to_string(),
                owner_number: None,
                execution_binding: None,
                commands: vec![planned.clone()],
                derived: true,
                worktree_fingerprint: worktree_fingerprint_excluding(dir.path(), &[]).unwrap(),
                surfaces: vec!["rust(gwt)".to_string()],
                generated_outputs: Vec::new(),
                quarantines: Vec::new(),
                created_at: UtcTimestamp::now(),
                content_hash: String::new(),
            }),
        )
        .unwrap();

        let (record, transcript) =
            run_verification(dir.path(), "sess-4349", std::slice::from_ref(&ran)).unwrap();
        assert!(record.plan_covered, "{transcript}");
        assert!(record.planned_missing.is_empty(), "{transcript}");
        assert!(record.plan_derived, "{transcript}");
        assert!(
            !transcript.contains("does not cover a registered verification plan"),
            "{transcript}"
        );
    }

    // Issue #4349 (AC-3): registering an explicit plan reports the derived
    // commands it leaves uncovered — at registration time, not after a run.
    #[test]
    fn derived_coverage_note_lists_uncovered_derived_commands() {
        let derived = crate::cli::verify_derivation::DerivedPlan {
            commands: vec![
                "cargo fmt --all -- --check".to_string(),
                "cargo test -p gwt --all-features".to_string(),
                "cargo test -p gwt-skills --all-features".to_string(),
            ],
            surfaces: vec!["rust(gwt)".to_string(), "skills".to_string()],
            trivial_reason: None,
        };
        let covering = vec![
            "cargo fmt --all -- --check".to_string(),
            "cargo test -p gwt-core -p gwt --all-features".to_string(),
            "cargo test -p gwt-skills --all-features".to_string(),
        ];
        assert_eq!(derived_coverage_note(&covering, &derived), None);

        let partial = vec![
            "cargo fmt --all -- --check".to_string(),
            "cargo test -p gwt-core --all-features".to_string(),
        ];
        let note = derived_coverage_note(&partial, &derived).expect("uncovered derived commands");
        assert!(
            note.contains("does not cover 2 derived command(s)"),
            "{note}"
        );
        assert!(
            note.contains("  - cargo test -p gwt --all-features\n"),
            "{note}"
        );
        assert!(
            note.contains("  - cargo test -p gwt-skills --all-features\n"),
            "{note}"
        );
        assert!(!note.contains("cargo fmt"), "{note}");
        assert!(note.contains("rust(gwt), skills"), "{note}");

        let trivial = crate::cli::verify_derivation::DerivedPlan {
            commands: Vec::new(),
            surfaces: vec!["trivial(ledger_only)".to_string()],
            trivial_reason: Some(crate::cli::verify_derivation::TrivialReason::LedgerOnly),
        };
        assert_eq!(derived_coverage_note(&partial, &trivial), None);
    }

    // Issue #4349 (AC-3): the note travels with the `verify.plan` output.
    #[test]
    fn explicit_verify_plan_reports_derived_commands_it_does_not_cover() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().expect("isolated gwt home");
        let _home = ScopedEnvOverride::set("HOME", home.path());
        let _userprofile = ScopedEnvOverride::set("USERPROFILE", home.path());
        let dir = tempfile::tempdir().expect("explicit plan diff repository");
        crate::cli::trusted_store::init_cargo_repo_with_origin(dir.path());
        let git = |args: &[&str]| {
            let status = gwt_core::process::hidden_command("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["update-ref", "refs/remotes/origin/develop", "HEAD"]);
        git(&["checkout", "-q", "-b", "work/issue-4349"]);
        let src = dir.path().join("crates/gwt-core/src/lib.rs");
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::write(&src, "pub fn x() {}").unwrap();
        let owner = generation_scoped_owner();
        let session_id = "session-explicit-plan-diff";
        crate::cli::execution_state::materialize_at_launch(
            dir.path(),
            owner.kind,
            owner.number,
            session_id,
            "gwt-execute",
            false,
        )
        .expect("materialize execution");

        let (code, out) = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Plan {
                commands: vec!["git --version".to_string()],
                derive: false,
            },
        )
        .expect("explicit verify.plan registers");
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("plan registered"), "{out}");
        assert!(out.contains("does not cover"), "{out}");
        assert!(out.contains("cargo test -p gwt-core"), "{out}");
        // The plan itself is unchanged by the note: the registered commands win.
        let plan = load_plan(dir.path()).unwrap().unwrap();
        assert_eq!(plan.commands, vec!["git --version".to_string()]);
        assert!(!plan.derived);

        // Registering exactly the derived matrix leaves nothing to report.
        let derived = crate::cli::verify_derivation::derive(dir.path()).unwrap();
        assert!(!derived.commands.is_empty());
        let (code, out) = run_verify_cli_as(
            dir.path(),
            session_id,
            VerifyCommand::Plan {
                commands: derived.commands.clone(),
                derive: false,
            },
        )
        .expect("explicit derived-equivalent verify.plan registers");
        assert_eq!(code, 0, "{out}");
        assert!(!out.contains("does not cover"), "{out}");
    }
}
