//! Pull Request status tracking via GitHub CLI

use std::collections::BTreeMap;
use std::path::Path;

use gwt_core::github_budget::{self, BudgetLedger, ThrottlePolicy};
use gwt_core::github_quota::{GitHubQuota, RATE_LIMITED_ERROR_CODE};
use gwt_core::timestamp::UtcTimestamp;
use gwt_core::{GwtError, Result};
use pulldown_cmark::{Event, Parser, Tag};
use serde::{Deserialize, Serialize};

/// Pull Request state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrState {
    Open,
    Closed,
    Merged,
}

impl std::fmt::Display for PrState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open => write!(f, "OPEN"),
            Self::Closed => write!(f, "CLOSED"),
            Self::Merged => write!(f, "MERGED"),
        }
    }
}

use crate::merge_conflict::PrConflictReport;

/// Status of a Pull Request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrStatus {
    pub number: u64,
    #[serde(default)]
    pub head_ref_name: String,
    pub title: String,
    pub state: PrState,
    pub url: String,
    pub created_at: Option<UtcTimestamp>,
    /// Overall CI status: "SUCCESS", "FAILURE", "PENDING", or "UNKNOWN".
    pub ci_status: String,
    /// Raw `mergeable` field from GitHub: "MERGEABLE", "CONFLICTING", "UNKNOWN".
    pub mergeable: String,
    /// Raw `mergeStateStatus` field from GitHub: "CLEAN", "BEHIND", "UNKNOWN", etc.
    pub merge_state_status: String,
    /// Review verdict: "APPROVED", "CHANGES_REQUESTED", "REVIEW_REQUIRED", or "UNKNOWN".
    pub review_status: String,
    /// SPEC #3835 AC-3: per-state check counts behind `ci_status`. `None` when
    /// the read carried no `statusCheckRollup` — unknown, not all green.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_counts: Option<PrCheckCounts>,
}

impl PrStatus {
    /// Return the merge state label that CLI summaries should display.
    pub fn effective_merge_status(&self) -> &str {
        effective_merge_status_label(&self.mergeable, &self.merge_state_status)
    }

    pub fn requires_update_branch(&self) -> bool {
        self.merge_state_status == "BEHIND"
    }
}

/// Hours without an `updatedAt` bump after which an open PR is stale for the
/// PM inventory (Issue #3781 AC-2). Overridable per call through
/// [`PrInventoryOptions::stale_after_hours`] (Issue #3868 AC-5).
pub const PR_STALE_AFTER_HOURS: i64 = 72;

/// Consecutive unchanged `pr.list` observations needed for cycle escalation.
/// Counted from the second observation. Reads may be only minutes apart, so
/// reaching this count also requires at least one hour of dwell. PENDING CI
/// gets the full stale window because check transitions do not bump GitHub's
/// PR `updatedAt` (Issue #4553).
pub const PR_ESCALATE_AFTER_UNCHANGED_CYCLES: u32 = 3;

/// The PM fallback attached to rows whose `default_action` cannot be executed
/// through Issues (Issue #3868 AC-2). The order is fixed: triage
/// first, rerun a flake, fresh-launch a regression, escalate when neither
/// is possible.
pub const PR_FALLBACK_WHEN_NOT_EXECUTABLE: &str = "PM triages the failure (#3790) → flake: \
arrange a rerun → regression: arrange a fresh launch → neither possible: escalate to a human now";

/// The evidence-bundle line that records who looked at the change, and what
/// they concluded (SPEC-1935 FR-133).
pub const USER_VERIFICATION_RESULT_LABEL: &str = "User Verification Result:";

/// Legacy autonomous result accepted during the #4326 migration. New
/// autonomous runs record `n/a (autonomous)` and deliver through CI auto-merge.
pub const DEFERRED_USER_VERIFICATION_RESULT: &str = "deferred (autonomous execution)";

/// Read the first recorded result, including Markdown forms used in PR bodies.
#[must_use]
pub fn user_verification_result(body: &str) -> Option<String> {
    user_verification_results(body)
        .next()
        .map(|value| value.trim_matches(['*', '`', ' ']).to_ascii_lowercase())
}

/// Autonomous verification is no longer waiting on a human (#4326).
/// Other deferred results retain their existing inventory meaning.
#[must_use]
pub fn body_defers_user_verification(body: &str) -> bool {
    user_verification_results(body).any(|value| {
        let value = value.trim_matches(['*', '`', ' ']).to_ascii_lowercase();
        value.starts_with("deferred") && !value.starts_with(DEFERRED_USER_VERIFICATION_RESULT)
    })
}

/// Recorded verification values, excluding prose that merely mentions the label.
pub fn user_verification_results(body: &str) -> impl Iterator<Item = &str> {
    body.lines().filter_map(|line| {
        line.trim_start()
            .trim_start_matches(['-', '*', '#', '>', ' '])
            .strip_prefix(USER_VERIFICATION_RESULT_LABEL)
            .map(str::trim)
    })
}

/// The evidence-bundle line recording the agent's own headed browser check
/// (AGENTS.md "Ready PR Gate").
pub const AGENT_VISUAL_CHECK_LABEL: &str = "Agent Visual Check:";

/// What a PR body says about the agent's own visual check (SPEC #3835 AC-12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentVisualCheck {
    /// `pass` — the agent's headed E2E ran and passed.
    Pass,
    /// `n/a (no UI surface)` — there was nothing to look at.
    NotApplicable,
    /// `fail(<reason>)` — a UI change is known-unverified. Never promote it.
    Fail,
    /// The body records no verdict, so nothing is known.
    Absent,
}

impl AgentVisualCheck {
    /// Whether this verdict permits promoting the PR to Ready.
    ///
    /// `Absent` does not: an unread body is unknown, and an unknown UI state is
    /// exactly what the Draft gate exists to hold.
    pub fn permits_promotion(self) -> bool {
        matches!(self, Self::Pass | Self::NotApplicable)
    }
}

/// Read the `Agent Visual Check` verdict out of a PR body.
#[must_use]
pub fn agent_visual_check(body: &str) -> AgentVisualCheck {
    let verdict = body.lines().find_map(|line| {
        line.trim_start()
            .trim_start_matches(['-', '*', '#', '>', ' '])
            .strip_prefix(AGENT_VISUAL_CHECK_LABEL)
            .map(|value| {
                value
                    .trim()
                    .trim_start_matches(['*', '`', ' '])
                    .to_ascii_lowercase()
            })
    });
    match verdict.as_deref() {
        None => AgentVisualCheck::Absent,
        Some(value) if value.starts_with("pass") => AgentVisualCheck::Pass,
        Some(value) if value.starts_with("n/a") => AgentVisualCheck::NotApplicable,
        Some(value) if value.starts_with("fail") => AgentVisualCheck::Fail,
        Some(_) => AgentVisualCheck::Absent,
    }
}

/// Thresholds that shape the PM inventory (Issue #3868 AC-5 / AC-6) and the
/// budget behaviour of the read itself (Issue #3891).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrInventoryOptions {
    /// Hours without an `updated_at` bump before a row is `stale`.
    pub stale_after_hours: i64,
    /// Unchanged observations needed for escalation, subject to the dwell gate:
    /// one hour normally, or `stale_after_hours` (at least one) for PENDING CI.
    pub escalate_after_cycles: u32,
    /// Bypass the TTL cache: the caller needs the live state for a decision.
    /// Default `false` (periodic, non-essential read). SPEC #4093 FR-008: a
    /// refresh still honors the GitHub budget (refusal window, reserve, burst)
    /// and answers from the stale cache when throttled.
    pub refresh: bool,
    /// Heavy per-PR fields to hydrate on top of the light list query.
    pub include: PrInventoryInclude,
    /// One-step override of the reserve / burst throttle, with the reason the
    /// decision cannot wait. Never bypasses an open refusal window.
    pub force_reason: Option<String>,
    /// Snapshot reuse interval, independent of checks polling.
    pub cache_ttl_secs: u64,
    /// Poll running checks at most once per interval on unchanged PRs.
    pub checks_refresh_secs: u64,
}

impl Default for PrInventoryOptions {
    fn default() -> Self {
        Self {
            stale_after_hours: PR_STALE_AFTER_HOURS,
            escalate_after_cycles: PR_ESCALATE_AFTER_UNCHANGED_CYCLES,
            refresh: false,
            include: PrInventoryInclude::default(),
            force_reason: None,
            cache_ttl_secs: PR_INVENTORY_CACHE_TTL_SECS as u64,
            checks_refresh_secs: 600,
        }
    }
}

/// Heavy fields `pr.list` fetches per PR instead of in the bulk list query
/// (Issue #3891 AC-2). The list query itself never carries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrInventoryInclude {
    /// `statusCheckRollup` — the input of CI-RED / MERGE-CANDIDATE. Costs
    /// ~100 GraphQL points in a 100-row list, ~2 per single `pr view`.
    pub checks: bool,
    /// The PR body — the "superseded" heuristic, the deferred-verification
    /// sweep (Issue #4217) and the `Agent Visual Check` half of
    /// `READY_TO_PROMOTE` (SPEC #3835 AC-12) all read it.
    pub body: bool,
}

impl Default for PrInventoryInclude {
    fn default() -> Self {
        Self {
            checks: true,
            // The body is not part of the periodic read: on a cycle where no
            // PR's checks are due it would be a `gh pr view` of its own per
            // row, turning #3891's zero-call steady state into 30 calls.
            // `READY_TO_PROMOTE` gets the bodies it needs from the bounded
            // candidate probe instead (SPEC #3835 AC-10).
            body: false,
        }
    }
}

impl PrInventoryInclude {
    /// Whether data hydrated with `self` satisfies a caller wanting `wanted`.
    fn covers(self, wanted: Self) -> bool {
        (!wanted.checks || self.checks) && (!wanted.body || self.body)
    }

    fn is_empty(self) -> bool {
        !self.checks && !self.body
    }

    /// `gh pr view --json` field list for the hydration call.
    fn view_json_fields(self) -> String {
        let mut fields = Vec::new();
        if self.checks {
            fields.push("statusCheckRollup");
        }
        if self.body {
            fields.push("body");
        }
        fields.join(",")
    }
}

/// Lifecycle class the PM uses to pick a default action (Issue #3781 AC-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrLifecycleClass {
    /// SPEC #3835 AC-6 / AC-12: a Draft PR whose promotion conditions are all
    /// machine-checkable and all met, so the PM marks it Ready without waiting
    /// for the owning agent to come back.
    ReadyToPromote,
    MergeCandidate,
    /// Issue #4836: mergeable, green and `CLEAN` with auto-merge armed, yet
    /// still open after more than one PM cycle. The flag is only an intent —
    /// the `Auto Merge PR` workflow performs the merge — so this is what a
    /// stuck workflow run looks like from the inventory.
    AutoMergeStalled,
    Conflicted,
    Behind,
    CiRed,
    Superseded,
    InProgress,
    /// GitHub has not computed mergeability (`UNKNOWN`), so no definite class
    /// can be claimed. `pr.list` holds the previous class when the PR's real
    /// data has not changed (Issue #3868 lifecycle stability).
    Undetermined,
}

impl PrLifecycleClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadyToPromote => "READY_TO_PROMOTE",
            Self::MergeCandidate => "MERGE-CANDIDATE",
            Self::AutoMergeStalled => "AUTO-MERGE-STALLED",
            Self::Conflicted => "CONFLICTED",
            Self::Behind => "BEHIND",
            Self::CiRed => "CI-RED",
            Self::Superseded => "SUPERSEDED",
            Self::InProgress => "IN-PROGRESS",
            Self::Undetermined => "UNDETERMINED",
        }
    }

    fn parse(label: &str) -> Option<Self> {
        [
            Self::ReadyToPromote,
            Self::MergeCandidate,
            Self::AutoMergeStalled,
            Self::Conflicted,
            Self::Behind,
            Self::CiRed,
            Self::Superseded,
            Self::InProgress,
            Self::Undetermined,
        ]
        .into_iter()
        .find(|class| class.as_str() == label)
    }

    /// Whether the default action relaunches the owner Issue.
    fn relaunches_owner(self) -> bool {
        matches!(self, Self::Conflicted | Self::CiRed)
    }
}

/// Closing Issue referenced by an open PR, when `gh pr list` exposes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrClosingIssue {
    pub number: u64,
    pub state: Option<String>,
}

/// What GitHub's merge queue is doing with one PR (Issue #4872 AC-4).
///
/// On a base that lands through a merge queue, `BEHIND` stops meaning "sync
/// the branch and run CI again": the queue re-tests the PR on the latest base
/// itself, and pushing to a queued PR removes it from the queue. The inventory
/// carries this so a `BEHIND` row says which of the two it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrMergeQueueState {
    /// Whether the PR's base branch lands through a merge queue.
    pub enabled: bool,
    /// Position in the queue. `None` when the PR is not queued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
    /// GitHub's `MergeQueueEntryState` for a queued PR, verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// Fields needed to classify one open PR without the derived lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrInventoryFields {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub is_draft: bool,
    /// PR head branch (`headRefName`). A head sitting on the owner's launch
    /// ref (`work/issue-<owner>`) is exactly what Issues refuses
    /// to fresh-launch over (unique commits), so it decides executability.
    pub head_ref_name: String,
    /// Measured head identity; missing fields remain unknown on older reads.
    pub head_sha: Option<String>,
    pub is_cross_repository: Option<bool>,
    /// PR base branch (`baseRefName`). The ref a conflict or a behind-count is
    /// measured against (SPEC #3835 AC-4).
    pub base_ref_name: String,
    pub updated_at: Option<UtcTimestamp>,
    /// When the PR was opened. Unlike `updated_at`, no bookkeeping action moves
    /// it, so it is the only sound basis for "how long has this been waiting"
    /// (Issue #4836).
    pub created_at: Option<UtcTimestamp>,
    pub mergeable: String,
    pub merge_state_status: String,
    pub ci_status: String,
    /// SPEC #3835 AC-3: per-state check counts behind `ci_status`.
    pub check_counts: Option<PrCheckCounts>,
    pub review_status: String,
    pub body: String,
    pub closing_issues: Vec<PrClosingIssue>,
    /// SPEC #3835 AC-4: what the conflict actually is, measured from local git
    /// and only for a `CONFLICTING` PR.
    pub conflict: Option<PrConflictReport>,
    /// Unresolved review threads on the PR. `None` means the read did not look,
    /// which is never the same as zero (SPEC #3835 AC-12).
    pub unresolved_review_threads: Option<u32>,
    /// Whether CodeRabbit has finished reviewing the current head. `None` means
    /// unknown (SPEC #3835 AC-6).
    pub coderabbit_review_complete: Option<bool>,
    /// SPEC #3835 FR-006: whether someone turned this PR back into a Draft and
    /// has not marked it Ready since. That is how a merge is held, so the PM
    /// leaves it alone. `None` means the read did not look, which is never the
    /// same as "not held".
    pub held_as_draft: Option<bool>,
    pub fallback_owner_closed: bool,
    /// Whether GitHub's native auto-merge is armed on this PR
    /// (`autoMergeRequest`). Issue #4836: the flag alone never lands anything —
    /// the `Auto Merge PR` workflow does — so an armed PR that stays mergeable
    /// across cycles is the shape the PM must be able to see.
    pub auto_merge_enabled: bool,
    /// Issue #4872 AC-4: the merge queue's view of this PR. `None` means the
    /// read did not ask — only rows that are or may be held as `BEHIND` are
    /// probed — or GitHub did not answer, and is never the same as "no merge
    /// queue".
    pub merge_queue: Option<PrMergeQueueState>,
    /// Issue #5169 AC-3: whether base protection requires up-to-date checks.
    /// `None` means the probe did not establish the policy.
    pub required_status_checks_strict: Option<bool>,
}

/// Result of classifying one open PR for the PM inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrLifecycleDecision {
    pub class: PrLifecycleClass,
    pub stale: bool,
    pub owner_issue_closed: bool,
    /// The Issue the PM would relaunch or triage for: the first closing
    /// Issue, else the Issue named by the launch ref the head sits on.
    pub owner_issue: Option<u64>,
    /// SPEC #3835 AC-2: where `owner_issue` came from — `closing_issue` (the
    /// PR declares it) or `head_branch` (guessed from `work/issue-<n>`). A
    /// guess the PM cannot tell from a declaration is how a relaunch reaches
    /// the wrong Issue.
    pub owner_issue_source: Option<&'static str>,
    pub default_action: String,
    /// Hours since `updated_at` (Issue #3868 AC-4); `None` without a timestamp.
    pub dwell_hours: Option<i64>,
    /// Hours since the PR was opened (Issue #4836). `dwell_hours` resets on
    /// every `updated_at` bump, so a PR the PM re-bases each cycle reports a
    /// dwell of 0 however long it has waited; this one does not move.
    pub age_hours: Option<i64>,
    /// Whether the PM can execute `default_action` through JSON operations.
    pub default_action_executable: bool,
    /// SPEC #3835 AC-17: the JSON operation that performs `default_action`,
    /// when the action needs one. `None` means the action is advisory (a
    /// digest line, a hold, "leave in progress") or runs through the owner
    /// relaunch path, whose executability `blocker` already governs.
    ///
    /// An action that needs an operation and has none must never be reported
    /// executable — that is exactly how `update-branch` spent 21 of 25 open
    /// PRs recommending a step no surface could take.
    pub default_action_operation: Option<&'static str>,
    /// Why the owner cannot be relaunched, when known (Issue #3868 AC-1).
    pub blocker: Option<String>,
    /// The fallback order to apply when `default_action` is not executable.
    pub fallback: Option<String>,
}

/// One open-PR inventory row returned by `pr.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrInventoryItem {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub is_draft: bool,
    #[serde(default)]
    pub head_ref_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_cross_repository: Option<bool>,
    #[serde(default)]
    pub base_ref_name: String,
    pub updated_at: Option<UtcTimestamp>,
    #[serde(default)]
    pub created_at: Option<UtcTimestamp>,
    pub mergeable: String,
    pub merge_state_status: String,
    pub ci_status: String,
    /// SPEC #3835 AC-3: per-state check counts behind `ci_status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_counts: Option<PrCheckCounts>,
    pub review_status: String,
    pub body: String,
    pub closing_issues: Vec<PrClosingIssue>,
    /// SPEC #3835 AC-4: conflicting paths and drift, measured from local git
    /// for `CONFLICTED` rows only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<PrConflictReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved_review_threads: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coderabbit_review_complete: Option<bool>,
    /// SPEC #3835 FR-006: whether someone turned this PR back into a Draft and
    /// has not marked it Ready since. That is how a merge is held, so the PM
    /// leaves it alone. `None` means the read did not look, which is never the
    /// same as "not held".
    pub held_as_draft: Option<bool>,
    /// SPEC #3835 AC-6: why this Draft PR is not `READY_TO_PROMOTE`, or `None`
    /// when it is (or when it is not a Draft candidate at all).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_to_promote_blocker: Option<String>,
    pub lifecycle: String,
    /// `observed` (classified from this read), `held` (previous class kept
    /// while mergeability is `UNKNOWN` and the real data is unchanged),
    /// `undetermined` (unknown mergeability with no usable history), or
    /// `stale-cache` (the snapshot could not be refreshed).
    #[serde(default = "lifecycle_source_observed")]
    pub lifecycle_source: String,
    /// The PR exceeded its dwell threshold, or its inventory snapshot is stale.
    pub stale: bool,
    pub owner_issue_closed: bool,
    #[serde(default)]
    pub owner_issue: Option<u64>,
    /// SPEC #3835 AC-2: whether the owner is explicit (`closing_issue`) or
    /// inferred from the head branch (`head_branch`).
    #[serde(default)]
    pub owner_issue_source: Option<String>,
    pub default_action: String,
    #[serde(default)]
    pub dwell_hours: Option<i64>,
    /// Hours since the PR was opened. `dwell_hours` counts from `updated_at`,
    /// which every branch update, label change and check write bumps, so a PR
    /// the PM touches each cycle reports a dwell of 0 no matter how long it has
    /// been waiting to land. This one answers "how long has this been open"
    /// (Issue #4836); staleness keeps its own `updated_at` basis.
    #[serde(default)]
    pub age_hours: Option<i64>,
    /// Whether GitHub's native auto-merge is armed (Issue #4836). The flag is
    /// an intent, not a merge: `AUTO-MERGE-STALLED` is what it looks like when
    /// the workflow that performs the merge is not running.
    #[serde(default)]
    pub auto_merge_enabled: bool,
    /// Issue #4872 AC-4: the merge queue's view of this PR, present only when
    /// it was probed. An absent key is "unknown", never "no merge queue".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_queue: Option<PrMergeQueueState>,
    /// Issue #5169 AC-3: measured base-branch strict status-check policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_status_checks_strict: Option<bool>,
    #[serde(default = "default_stale_after_hours")]
    pub stale_after_hours: i64,
    #[serde(default = "default_true")]
    pub default_action_executable: bool,
    /// SPEC #3835 AC-17: the JSON operation that performs `default_action`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_action_operation: Option<String>,
    #[serde(default)]
    pub blocker: Option<String>,
    #[serde(default)]
    pub fallback: Option<String>,
    /// Consecutive `pr.list` observations whose real data did not change.
    #[serde(default)]
    pub unchanged_cycles: u32,
    #[serde(default = "default_escalate_after_cycles")]
    pub escalate_after_cycles: u32,
    /// Stale, or enough unchanged observations after the dwell gate (one hour,
    /// extended to the stale window for PENDING CI): the row needs attention.
    #[serde(default)]
    pub escalation_due: bool,
    /// Issue #4217 FR-005: whether this PR's body postpones the owner's visual
    /// verification, which is the list the owner sweeps later.
    ///
    /// `None` means the read did not hydrate bodies (`include: ["body"]`), so
    /// the answer is unknown rather than negative — an absent body must never
    /// read as "nothing is waiting for you".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_user_verification: Option<bool>,
}

fn lifecycle_source_observed() -> String {
    "observed".to_string()
}

fn default_stale_after_hours() -> i64 {
    PR_STALE_AFTER_HOURS
}

fn default_escalate_after_cycles() -> u32 {
    PR_ESCALATE_AFTER_UNCHANGED_CYCLES
}

fn default_true() -> bool {
    true
}

/// Per-PR memory between `pr.list` calls (Issue #3868 AC-6 and lifecycle
/// stability). Lives in the machine-local project dir, never in the repo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrInventoryHistory {
    #[serde(default)]
    pub entries: BTreeMap<u64, PrInventoryHistoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrInventoryHistoryEntry {
    pub updated_at: Option<UtcTimestamp>,
    pub lifecycle: String,
    pub default_action: String,
    pub unchanged_cycles: u32,
    pub last_seen_at: UtcTimestamp,
}

impl PrInventoryHistory {
    /// Read the history; a missing or corrupt file is an empty history so an
    /// inventory read never fails because of its own bookkeeping.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let rendered = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, rendered)?;
        std::fs::rename(&tmp, path)
    }

    /// Fold this read into the history: hold a previous class while GitHub
    /// reports `UNKNOWN` mergeability for unchanged real data, count
    /// unchanged cycles, and forget PRs that left the inventory.
    pub fn observe(
        &mut self,
        items: &mut [PrInventoryItem],
        now: UtcTimestamp,
        options: &PrInventoryOptions,
    ) {
        let mut next: BTreeMap<u64, PrInventoryHistoryEntry> = BTreeMap::new();
        for item in items.iter_mut() {
            let previous = self.entries.get(&item.number);
            let same_real_data = previous.is_some_and(|entry| entry.updated_at == item.updated_at);
            if item.lifecycle_source == "undetermined" && same_real_data {
                if let Some(entry) = previous {
                    if let Some(class) = PrLifecycleClass::parse(&entry.lifecycle) {
                        if class != PrLifecycleClass::Undetermined {
                            item.apply_held_class(class);
                        }
                    }
                }
            }
            item.unchanged_cycles = if same_real_data {
                previous.map_or(0, |entry| entry.unchanged_cycles.saturating_add(1))
            } else {
                0
            };
            item.escalate_after_cycles = options.escalate_after_cycles;
            let minimum_dwell_hours = if item.ci_status.eq_ignore_ascii_case("PENDING") {
                options.stale_after_hours.max(1)
            } else {
                1
            };
            // Issue #4836 AC-2: a non-draft PR that is mergeable, green and
            // `CLEAN` with auto-merge armed has nothing left to do, so staying
            // open across a second observation means the merge is not being
            // performed. The native flag only records the intent; the
            // `Auto Merge PR` workflow does the merge, and a queued or failed
            // run of it leaves the PR exactly here. Judged from
            // `unchanged_cycles` rather than a wall clock because the PM reads
            // the inventory once per cycle, and `updated_at` would reset the
            // moment anything touched the PR.
            if item.auto_merge_enabled
                && !item.is_draft
                && item.unchanged_cycles >= AUTO_MERGE_STALLED_AFTER_CYCLES
                && PrLifecycleClass::parse(&item.lifecycle)
                    == Some(PrLifecycleClass::MergeCandidate)
            {
                item.apply_derived_class(PrLifecycleClass::AutoMergeStalled);
            }
            item.escalation_due = item.stale
                || item.lifecycle == PrLifecycleClass::AutoMergeStalled.as_str()
                || (item.unchanged_cycles >= options.escalate_after_cycles
                    && item
                        .dwell_hours
                        .is_some_and(|hours| hours >= minimum_dwell_hours));
            next.insert(
                item.number,
                PrInventoryHistoryEntry {
                    updated_at: item.updated_at,
                    lifecycle: item.lifecycle.clone(),
                    default_action: item.default_action.clone(),
                    unchanged_cycles: item.unchanged_cycles,
                    last_seen_at: now,
                },
            );
        }
        self.entries = next;
    }
}

impl PrInventoryItem {
    /// #5034: completion applies the Ready predicate to either an open Draft
    /// or an already Ready PR, without changing the PM inventory taxonomy.
    pub fn completion_blocker(&self) -> Option<&'static str> {
        if !self.ci_status.eq_ignore_ascii_case("SUCCESS") {
            return Some("checks_not_green");
        }
        if self.review_status.eq_ignore_ascii_case("CHANGES_REQUESTED") {
            return Some("changes_requested");
        }
        let mut fields = self.fields();
        fields.is_draft = true;
        // Holding the merge says nothing about whether the work is finished.
        fields.held_as_draft = Some(false);
        if fields.merge_state_status.eq_ignore_ascii_case("BEHIND")
            && fields.required_status_checks_strict == Some(false)
        {
            fields.merge_state_status = "CLEAN".to_string();
        }
        ready_to_promote_blocker(&fields)
    }

    fn fields(&self) -> PrInventoryFields {
        PrInventoryFields {
            number: self.number,
            title: self.title.clone(),
            url: self.url.clone(),
            is_draft: self.is_draft,
            head_ref_name: self.head_ref_name.clone(),
            head_sha: self.head_sha.clone(),
            is_cross_repository: self.is_cross_repository,
            base_ref_name: self.base_ref_name.clone(),
            updated_at: self.updated_at,
            created_at: self.created_at,
            mergeable: self.mergeable.clone(),
            merge_state_status: self.merge_state_status.clone(),
            ci_status: self.ci_status.clone(),
            check_counts: self.check_counts,
            review_status: self.review_status.clone(),
            body: self.body.clone(),
            closing_issues: self.closing_issues.clone(),
            conflict: self.conflict.clone(),
            unresolved_review_threads: self.unresolved_review_threads,
            coderabbit_review_complete: self.coderabbit_review_complete,
            held_as_draft: self.held_as_draft,
            fallback_owner_closed: self.owner_issue_closed,
            auto_merge_enabled: self.auto_merge_enabled,
            merge_queue: self.merge_queue.clone(),
            required_status_checks_strict: self.required_status_checks_strict,
        }
    }

    fn apply_held_class(&mut self, class: PrLifecycleClass) {
        if class == PrLifecycleClass::Behind
            && self.required_status_checks_strict == Some(false)
            && self.ci_status.eq_ignore_ascii_case("FAILURE")
        {
            self.apply_derived_class(PrLifecycleClass::CiRed);
            return;
        }
        self.apply_class_with_source(class, "held");
    }

    /// Issue #4836 AC-2: re-decide a class the history pass derived rather than
    /// held through an `UNKNOWN` answer. `lifecycle_source` must not read
    /// `held` for it — that word means "GitHub did not answer, so the previous
    /// class stands", and a reader who sees it stops trusting the class.
    fn apply_derived_class(&mut self, class: PrLifecycleClass) {
        self.apply_class_with_source(class, "derived");
    }

    fn apply_class_with_source(&mut self, class: PrLifecycleClass, source: &str) {
        let decision = decide_for_class(&self.fields(), class);
        self.lifecycle = class.as_str().to_string();
        self.lifecycle_source = source.to_string();
        self.owner_issue_source = decision.owner_issue_source.map(str::to_string);
        self.default_action = decision.default_action;
        self.default_action_executable = decision.default_action_executable;
        self.default_action_operation = decision.default_action_operation.map(str::to_string);
        self.blocker = decision.blocker;
        self.fallback = decision.fallback;
    }
}

fn looks_superseded(title: &str, body: &str) -> bool {
    let title = title.trim().to_ascii_lowercase();
    let title_suffix = title
        .strip_suffix(')')
        .and_then(|title| title.rsplit_once(" ("))
        .map(|(_, suffix)| suffix);

    names_superseding_pr(&title)
        || title_suffix.is_some_and(names_superseding_pr)
        || body_declares_supersession(body)
}

fn body_declares_supersession(body: &str) -> bool {
    let is_declaration = |text: &str| {
        let text = text.trim().trim_end_matches('.').to_ascii_lowercase();
        let declaration = text
            .strip_prefix("this pr is ")
            .or_else(|| text.strip_prefix("this pr was "));
        declaration == Some("superseded") || names_superseding_pr(declaration.unwrap_or(&text))
    };
    if !body.lines().any(is_declaration) {
        return false;
    }

    // Check top-level paragraphs so examples in code blocks and quotes do not
    // count as statements about this PR.
    let mut depth = 0;
    Parser::new(body)
        .into_offset_iter()
        .any(|(event, range)| match event {
            Event::Start(tag) => {
                let matches = depth == 0 && tag == Tag::Paragraph && is_declaration(&body[range]);
                depth += 1;
                matches
            }
            Event::End(_) => {
                depth -= 1;
                false
            }
            _ => false,
        })
}

fn names_superseding_pr(declaration: &str) -> bool {
    declaration
        .strip_prefix("superseded by #")
        .is_some_and(|number| {
            number.bytes().all(|byte| byte.is_ascii_digit())
                && number.parse::<u64>().is_ok_and(|number| number > 0)
        })
}

fn owner_issue_is_closed(issues: &[PrClosingIssue]) -> bool {
    if issues.is_empty() {
        return false;
    }
    issues.iter().all(|issue| {
        issue
            .state
            .as_deref()
            .is_some_and(|state| state.eq_ignore_ascii_case("CLOSED"))
    })
}

/// Whole hours between `since` and `now`, floored at zero. Used for both
/// `dwell_hours` (from `updated_at`) and `age_hours` (from `created_at`).
fn pr_dwell_hours(since: Option<UtcTimestamp>, now: UtcTimestamp) -> Option<i64> {
    since.map(|instant| now.signed_duration_since(instant).whole_hours().max(0))
}

fn mergeability_unknown(fields: &PrInventoryFields) -> bool {
    fields.mergeable.eq_ignore_ascii_case("UNKNOWN")
        || fields.merge_state_status.eq_ignore_ascii_case("UNKNOWN")
}

/// Issue number encoded in a gwt launch ref (`work/issue-<n>` or `issue-<n>`).
fn launch_ref_issue(head_ref_name: &str) -> Option<u64> {
    let tail = head_ref_name
        .strip_prefix("work/issue-")
        .or_else(|| head_ref_name.strip_prefix("issue-"))?;
    (!tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())).then(|| tail.parse().ok())?
}

/// The Issue the PM would relaunch, and where that answer came from: the first
/// closing Issue the PR declares, else the Issue named by the launch ref the
/// head sits on (SPEC #3835 AC-2).
fn owner_issue_with_source(fields: &PrInventoryFields) -> (Option<u64>, Option<&'static str>) {
    if let Some(issue) = fields.closing_issues.first() {
        return (Some(issue.number), Some("closing_issues"));
    }
    match launch_ref_issue(&fields.head_ref_name) {
        Some(number) => (Some(number), Some("head_branch")),
        None => (None, None),
    }
}

/// Why a Draft PR is not `READY_TO_PROMOTE`, or `None` when it is.
///
/// SPEC #3835 AC-6 / AC-12 as one pure predicate over already-read fields: the
/// PM never re-derives it, and every condition is machine-checkable, so no
/// human judgement hides inside a `lifecycle` value. Every unknown input
/// refuses promotion — an unread review-thread count is not zero, and an
/// unread body is not "no UI surface".
///
/// SPEC #3835 AC-13: `User Verification Result: deferred (autonomous
/// execution)` is deliberately *not* consulted. Deferral records that nobody
/// looked yet, not that the PR may never ship; the UI question it leaves open
/// is answered by `Agent Visual Check`, which is consulted.
pub fn ready_to_promote_blocker(fields: &PrInventoryFields) -> Option<&'static str> {
    if !fields.is_draft {
        return Some("not_draft");
    }
    match fields.check_counts {
        None => return Some("checks_unknown"),
        Some(counts) if counts.failure > 0 => return Some("checks_failing"),
        Some(counts) if counts.in_progress > 0 => return Some("checks_in_progress"),
        Some(_) => {}
    }
    if !fields.mergeable.eq_ignore_ascii_case("MERGEABLE") {
        return Some("not_mergeable");
    }
    if fields.merge_state_status.eq_ignore_ascii_case("BEHIND") {
        return Some("behind_base");
    }
    match fields.unresolved_review_threads {
        None => return Some("review_threads_unknown"),
        Some(0) => {}
        Some(_) => return Some("unresolved_review_threads"),
    }
    match fields.held_as_draft {
        None => return Some("draft_hold_unknown"),
        Some(true) => return Some("held_as_draft"),
        Some(false) => {}
    }
    // Issue #7810 AC-1b (owner ruling 2026-11-23): a CodeRabbit review is
    // not a merge condition. Branch-protection checks and the independent
    // review verdict decide; `coderabbit_review_complete` is informational.
    match agent_visual_check(&fields.body) {
        AgentVisualCheck::Fail => return Some("agent_visual_check_failed"),
        AgentVisualCheck::Absent => return Some("agent_visual_check_unknown"),
        AgentVisualCheck::Pass | AgentVisualCheck::NotApplicable => {}
    }
    None
}

/// Classify one open PR into the PM inventory taxonomy with default thresholds.
pub fn classify_pr_lifecycle(fields: &PrInventoryFields, now: UtcTimestamp) -> PrLifecycleDecision {
    classify_pr_lifecycle_with(fields, now, &PrInventoryOptions::default())
}

/// Classify one open PR into the PM inventory taxonomy.
pub fn classify_pr_lifecycle_with(
    fields: &PrInventoryFields,
    now: UtcTimestamp,
    options: &PrInventoryOptions,
) -> PrLifecycleDecision {
    let owner_issue_closed = owner_issue_is_closed(&fields.closing_issues)
        || (fields.closing_issues.is_empty() && fields.fallback_owner_closed);
    let class = if looks_superseded(&fields.title, &fields.body) || owner_issue_closed {
        PrLifecycleClass::Superseded
    } else if mergeability_unknown(fields) {
        PrLifecycleClass::Undetermined
    } else if fields.mergeable.eq_ignore_ascii_case("CONFLICTING")
        || fields.merge_state_status.eq_ignore_ascii_case("DIRTY")
    {
        PrLifecycleClass::Conflicted
    } else if fields.merge_state_status.eq_ignore_ascii_case("BEHIND")
        && !(fields.required_status_checks_strict == Some(false)
            && fields.ci_status.eq_ignore_ascii_case("FAILURE"))
    {
        PrLifecycleClass::Behind
    } else if fields.ci_status.eq_ignore_ascii_case("FAILURE") {
        PrLifecycleClass::CiRed
    } else if ready_to_promote_blocker(fields).is_none() {
        PrLifecycleClass::ReadyToPromote
    } else if fields.mergeable.eq_ignore_ascii_case("MERGEABLE")
        && fields.ci_status.eq_ignore_ascii_case("SUCCESS")
        && (fields.merge_state_status.eq_ignore_ascii_case("CLEAN")
            || fields.merge_state_status.is_empty())
    {
        PrLifecycleClass::MergeCandidate
    } else {
        PrLifecycleClass::InProgress
    };
    let mut decision = decide_for_class(fields, class);
    decision.dwell_hours = pr_dwell_hours(fields.updated_at, now);
    decision.age_hours = pr_dwell_hours(fields.created_at, now);
    decision.stale = decision
        .dwell_hours
        .is_some_and(|hours| hours >= options.stale_after_hours);
    if class == PrLifecycleClass::InProgress && decision.stale {
        decision.default_action = format!("escalate: no update for {}h", options.stale_after_hours);
    }
    decision
}

/// Default action and executability for an already-decided class. `stale`
/// and `dwell_hours` are filled by the caller, which owns the clock.
fn decide_for_class(fields: &PrInventoryFields, class: PrLifecycleClass) -> PrLifecycleDecision {
    let owner_issue_closed = owner_issue_is_closed(&fields.closing_issues)
        || (fields.closing_issues.is_empty() && fields.fallback_owner_closed);
    let queue_owns_base_sync =
        class == PrLifecycleClass::Behind && merge_queue_owns_base_sync(fields);
    let base_sync_not_required =
        class == PrLifecycleClass::Behind && fields.required_status_checks_strict == Some(false);
    let external_merge_route_required = (class == PrLifecycleClass::MergeCandidate
        || (base_sync_not_required && fields.ci_status.eq_ignore_ascii_case("SUCCESS")))
        && !fields.is_draft
        && fields.is_cross_repository == Some(true)
        && !fields.auto_merge_enabled;
    let default_action = match (class, fields.is_draft) {
        (PrLifecycleClass::ReadyToPromote, _) => "mark ready".to_string(),
        // A promotable Draft is `READY_TO_PROMOTE`; this one has a blocker left.
        (PrLifecycleClass::MergeCandidate, true) => format!(
            "leave as Draft: {}",
            ready_to_promote_blocker(fields).unwrap_or("not promotable")
        ),
        (_, _) if external_merge_route_required =>
            "human merge required unless the owner delegates this reviewed external fork PR and exact SHA; repository automation may exclude external forks".to_string(),
        (PrLifecycleClass::MergeCandidate, false) => "propose merge".to_string(),
        (PrLifecycleClass::AutoMergeStalled, _) => {
            "rerun the Auto Merge PR workflow run for this head branch".to_string()
        }
        (PrLifecycleClass::Conflicted, _) => "relaunch owner to resolve conflict".to_string(),
        (PrLifecycleClass::Behind, _) if queue_owns_base_sync => merge_queue_action(fields),
        (PrLifecycleClass::Behind, _) if base_sync_not_required => {
            "leave: base protection does not require up-to-date status checks".to_string()
        }
        (PrLifecycleClass::Behind, _) => "update-branch".to_string(),
        (PrLifecycleClass::CiRed, _) => "relaunch owner to fix CI".to_string(),
        (PrLifecycleClass::Superseded, _) => {
            "propose close in digest (never auto-close)".to_string()
        }
        (PrLifecycleClass::InProgress, _) => "leave in progress".to_string(),
        (PrLifecycleClass::Undetermined, _) => {
            "hold: mergeability not computed yet, re-read next cycle".to_string()
        }
    };
    let (owner, owner_issue_source) = owner_issue_with_source(fields);
    // Issue #4074 AC-2: a head sitting on the owner's own launch ref used to be
    // a blocker because the fresh-launch guard refused any ref with unique
    // commits. The guard now inherits that ref, so the relaunch is executable
    // and only a missing or closed owner still blocks it.
    let blocker = if external_merge_route_required {
        Some("external_fork_merge_route_required")
    } else if owner_issue_closed {
        Some("owner_issue_closed")
    } else if class.relaunches_owner() && owner.is_none() {
        Some("owner_unknown")
    } else {
        None
    };
    // A queue-managed or non-strict base needs no branch-update operation.
    let default_action_operation = if queue_owns_base_sync || base_sync_not_required {
        None
    } else {
        default_action_operation(class)
    };
    let default_action_executable =
        !external_merge_route_required && !(class.relaunches_owner() && blocker.is_some());
    let fallback = if external_merge_route_required {
        Some("After owner delegation and review, use pr.auto_merge.enable with number and reviewed_head_sha (no approval id needed); otherwise human merge required. Report once and wait for delegation or changed PR state.".to_string())
    } else {
        (!default_action_executable).then(|| PR_FALLBACK_WHEN_NOT_EXECUTABLE.to_string())
    };
    PrLifecycleDecision {
        class,
        stale: false,
        owner_issue_closed,
        owner_issue: owner,
        owner_issue_source,
        default_action,
        dwell_hours: None,
        age_hours: None,
        default_action_executable,
        default_action_operation,
        blocker: blocker.map(str::to_string),
        fallback,
    }
}

/// Issue #4872 AC-4: whether a `BEHIND` PR is the merge queue's to bring up to
/// date rather than the PM's.
///
/// Only a probed, enabled queue answers yes. An unprobed row keeps the
/// update-branch action it always had, so a host whose GitHub cannot answer
/// the probe behaves exactly as before. A Draft is excluded because it cannot
/// enter the queue at all.
fn merge_queue_owns_base_sync(fields: &PrInventoryFields) -> bool {
    !fields.is_draft
        && fields
            .merge_queue
            .as_ref()
            .is_some_and(|queue| queue.enabled)
}

/// The advisory action for a `BEHIND` PR the merge queue owns.
fn merge_queue_action(fields: &PrInventoryFields) -> String {
    match fields.merge_queue.as_ref().and_then(|queue| queue.position) {
        Some(position) => format!(
            "leave: in the merge queue at position {position}, which re-tests on the latest base"
        ),
        None => "leave: the merge queue re-tests on the latest base, no update-branch".to_string(),
    }
}

/// The JSON operation that performs the class's default action, when the
/// action is one a surface executes rather than advice the PM acts on
/// (SPEC #3835 AC-17).
///
/// Every name returned here must be an operation the envelope parser accepts;
/// `crates/gwt` fixes that with a test, because this crate cannot see the
/// operation table.
fn default_action_operation(class: PrLifecycleClass) -> Option<&'static str> {
    match class {
        // "mark ready"
        PrLifecycleClass::ReadyToPromote => Some("pr.ready"),
        // "update-branch"
        PrLifecycleClass::Behind => Some("pr.update_branch"),
        // "propose merge" is a proposal, and merging is `auto-merge.yml`'s job.
        // Conflict and CI-red relaunch the owner; superseded, in-progress and
        // undetermined are digest lines and holds.
        _ => None,
    }
}

fn inventory_item_from_fields(
    fields: PrInventoryFields,
    now: UtcTimestamp,
    options: &PrInventoryOptions,
) -> PrInventoryItem {
    let decision = classify_pr_lifecycle_with(&fields, now, options);
    let lifecycle_source = if decision.class == PrLifecycleClass::Undetermined {
        "undetermined"
    } else {
        "observed"
    };
    let deferred_user_verification = options
        .include
        .body
        .then(|| body_defers_user_verification(&fields.body));
    // Only a Draft PR is a promotion candidate; for everything else the
    // blocker would just restate the class.
    let ready_blocker = fields
        .is_draft
        .then(|| ready_to_promote_blocker(&fields))
        .flatten();
    PrInventoryItem {
        number: fields.number,
        title: fields.title,
        url: fields.url,
        is_draft: fields.is_draft,
        head_ref_name: fields.head_ref_name,
        head_sha: fields.head_sha,
        is_cross_repository: fields.is_cross_repository,
        base_ref_name: fields.base_ref_name,
        updated_at: fields.updated_at,
        created_at: fields.created_at,
        mergeable: fields.mergeable,
        merge_state_status: fields.merge_state_status,
        ci_status: fields.ci_status,
        check_counts: fields.check_counts,
        review_status: fields.review_status,
        body: fields.body,
        closing_issues: fields.closing_issues,
        conflict: fields.conflict,
        unresolved_review_threads: fields.unresolved_review_threads,
        coderabbit_review_complete: fields.coderabbit_review_complete,
        held_as_draft: fields.held_as_draft,
        ready_to_promote_blocker: ready_blocker.map(str::to_string),
        lifecycle: decision.class.as_str().to_string(),
        lifecycle_source: lifecycle_source.to_string(),
        stale: decision.stale,
        owner_issue_closed: decision.owner_issue_closed,
        owner_issue: decision.owner_issue,
        owner_issue_source: decision.owner_issue_source.map(str::to_string),
        default_action: decision.default_action,
        dwell_hours: decision.dwell_hours,
        age_hours: decision.age_hours,
        auto_merge_enabled: fields.auto_merge_enabled,
        merge_queue: fields.merge_queue,
        required_status_checks_strict: fields.required_status_checks_strict,
        stale_after_hours: options.stale_after_hours,
        default_action_executable: decision.default_action_executable,
        default_action_operation: decision.default_action_operation.map(str::to_string),
        blocker: decision.blocker,
        fallback: decision.fallback,
        unchanged_cycles: 0,
        escalate_after_cycles: options.escalate_after_cycles,
        escalation_due: decision.stale,
        deferred_user_verification,
    }
}

fn parse_closing_issues(value: &serde_json::Value) -> Vec<PrClosingIssue> {
    let nodes = match value {
        serde_json::Value::Array(items) => items.as_slice(),
        serde_json::Value::Object(map) => match map.get("nodes").and_then(|nodes| nodes.as_array())
        {
            Some(items) => items.as_slice(),
            None => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    nodes
        .iter()
        .filter_map(|node| {
            let number = node.get("number").and_then(serde_json::Value::as_u64)?;
            let state = node
                .get("state")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            Some(PrClosingIssue { number, state })
        })
        .collect()
}

fn inventory_item_from_value(
    value: &serde_json::Value,
    now: UtcTimestamp,
    options: &PrInventoryOptions,
) -> Result<PrInventoryItem> {
    let single_json = serde_json::to_string(value).map_err(|e| GwtError::Other(e.to_string()))?;
    let status = parse_pr_status_json(&single_json)?;
    let review_state: Option<PrReviewState> = value
        .get(GWT_REVIEW_STATE_KEY)
        .and_then(|state| serde_json::from_value(state.clone()).ok());
    let fields = PrInventoryFields {
        number: status.number,
        title: status.title,
        url: status.url,
        is_draft: value
            .get("isDraft")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        head_ref_name: status.head_ref_name,
        head_sha: value
            .get("headRefOid")
            .and_then(serde_json::Value::as_str)
            .filter(|sha| !sha.is_empty())
            .map(str::to_owned),
        is_cross_repository: value
            .get("isCrossRepository")
            .and_then(serde_json::Value::as_bool),
        base_ref_name: value
            .get("baseRefName")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        updated_at: parse_github_timestamp(
            value.get("updatedAt").and_then(serde_json::Value::as_str),
        )
        .or(status.created_at),
        created_at: parse_github_timestamp(
            value.get("createdAt").and_then(serde_json::Value::as_str),
        )
        .or(status.created_at),
        mergeable: status.mergeable,
        merge_state_status: status.merge_state_status,
        ci_status: status.ci_status,
        check_counts: status.check_counts,
        review_status: status.review_status,
        body: value
            .get("body")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        fallback_owner_closed: value
            .get("fallbackOwnerState")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|state| state.eq_ignore_ascii_case("CLOSED")),
        // `gh` returns `null` when auto-merge is off and an object when it is
        // armed, so presence is the signal; an older `gh` that omits the key
        // reads as off, which is the safe direction (no stalled claim).
        auto_merge_enabled: value
            .get("autoMergeRequest")
            .is_some_and(|request| !request.is_null()),
        merge_queue: value
            .get(GWT_MERGE_QUEUE_KEY)
            .and_then(|queue| serde_json::from_value(queue.clone()).ok()),
        required_status_checks_strict: value
            .get(GWT_STRICT_STATUS_CHECKS_KEY)
            .and_then(serde_json::Value::as_bool),
        closing_issues: value
            .get("closingIssuesReferences")
            .map(parse_closing_issues)
            .unwrap_or_default(),
        // The conflict is measured from local git after classification, and
        // only for a CONFLICTED row (AC-5).
        conflict: None,
        unresolved_review_threads: review_state.map(|state| state.unresolved_threads),
        coderabbit_review_complete: review_state.map(|state| state.coderabbit_review_complete),
        held_as_draft: review_state.and_then(|state| state.held_as_draft),
    };
    Ok(inventory_item_from_fields(fields, now, options))
}

/// Parse `gh pr list --json` output into classified inventory rows.
pub fn parse_pr_inventory_json(json: &str, now: UtcTimestamp) -> Result<Vec<PrInventoryItem>> {
    parse_pr_inventory_json_with(json, now, &PrInventoryOptions::default())
}

/// Parse `gh pr list --json` output with explicit thresholds.
pub fn parse_pr_inventory_json_with(
    json: &str,
    now: UtcTimestamp,
    options: &PrInventoryOptions,
) -> Result<Vec<PrInventoryItem>> {
    let arr: Vec<serde_json::Value> =
        serde_json::from_str(json).map_err(|e| GwtError::Other(format!("gh pr list JSON: {e}")))?;
    arr.iter()
        .map(|value| inventory_item_from_value(value, now, options))
        .collect()
}

fn inventory_row_is_open(row: &serde_json::Value) -> bool {
    // Older snapshots did not request state. Keep them readable, but never
    // classify an explicitly terminal PR as open.
    row.get("state")
        .and_then(serde_json::Value::as_str)
        .is_none_or(|state| state.eq_ignore_ascii_case("OPEN"))
}

/// The bulk list query (Issue #3891 AC-2): no `body`, no `statusCheckRollup`.
/// Both are hydrated per PR, and only when that PR needs it.
/// Issue #4836 AC-2: observations a promotable PR may stay open for before the
/// inventory calls its auto-merge stalled. One is the smallest value that still
/// proves the PM saw it twice: a PR that becomes promotable and lands during
/// the same cycle is never reported, and the wait is at most one cycle.
const AUTO_MERGE_STALLED_AFTER_CYCLES: u32 = 1;

const INVENTORY_LIGHT_JSON_FIELDS: &str = "number,title,url,state,isDraft,headRefName,headRefOid,isCrossRepository,baseRefName,createdAt,updatedAt,mergeable,mergeStateStatus,reviewDecision,autoMergeRequest,closingIssuesReferences";
const INVENTORY_LIGHT_JSON_FIELDS_WITHOUT_CLOSING: &str =
    "number,title,url,state,isDraft,headRefName,headRefOid,isCrossRepository,baseRefName,createdAt,updatedAt,mergeable,mergeStateStatus,reviewDecision,autoMergeRequest";

/// File under the machine-local project dir that remembers the previous
/// `pr.list` observation per PR (Issue #3868 AC-6).
pub const PR_INVENTORY_HISTORY_FILE: &str = "pr-inventory-history.json";

/// File under the machine-local project dir that holds the last `pr.list`
/// snapshot (Issue #3891 AC-1). Shared by every worktree and session of the
/// repository on this machine, so N readers cost one fetch per TTL.
pub const PR_INVENTORY_CACHE_FILE: &str = "pr-inventory-cache.json";

/// Default time a snapshot answers `pr.list` without touching GitHub. One PM
/// cycle: repeated reads inside a cycle are free, and a cycle never sees data
/// older than the previous cycle.
pub const PR_INVENTORY_CACHE_TTL_SECS: i64 = 300;

/// Per-PR hydration calls allowed in one read. Bounds the spawn burst on a
/// cold cache; the rest hydrate on the next read.
const PR_INVENTORY_HYDRATION_CAP: usize = 30;
const PR_INVENTORY_HYDRATION_CONCURRENCY: usize = 5;

/// Review-state probes allowed in one read (SPEC #3835 AC-10).
///
/// The probe runs only for a PR that is already a promotion candidate on every
/// other condition — a Draft, all checks green, mergeable and not behind — so
/// a healthy inventory issues none and a busy one issues a handful. Without
/// this cap a fleet that finishes twenty PRs at once would spend twenty extra
/// calls in one cycle; the rest simply probe on the next.
const PR_READY_PROBE_CAP: usize = 5;

/// Key under which a probed [`PrReviewState`] rides along a cached row. Not a
/// GitHub field: the `gwt_` prefix keeps it from ever colliding with one.
const GWT_REVIEW_STATE_KEY: &str = "gwtReviewState";

/// Key under which a probed [`PrMergeQueueState`] rides along a cached row.
const GWT_MERGE_QUEUE_KEY: &str = "gwtMergeQueue";

/// Key under which the probed base-branch strict-check policy is cached.
const GWT_STRICT_STATUS_CHECKS_KEY: &str = "gwtRequiresStrictStatusChecks";

/// Heavy fields of one PR, keyed by the `updated_at` they were fetched for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrInventoryHeavy {
    pub updated_at: Option<UtcTimestamp>,
    #[serde(default)]
    pub head_ref_oid: Option<String>,
    pub status_check_rollup: Option<serde_json::Value>,
    pub body: Option<String>,
    pub hydrated_at: UtcTimestamp,
    /// SPEC #3835 AC-6: review state, probed only for a promotion candidate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_state: Option<PrReviewState>,
}

impl PrInventoryHeavy {
    fn knows_draft_hold(&self) -> bool {
        self.review_state
            .is_some_and(|state| state.held_as_draft.is_some())
    }
}

/// The review half of `READY_TO_PROMOTE` (SPEC #3835 AC-6 / AC-12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrReviewState {
    pub unresolved_threads: u32,
    pub coderabbit_review_complete: bool,
    /// `None` in a snapshot saved before this was read; it is probed again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_as_draft: Option<bool>,
}

/// The persisted `pr.list` snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrInventoryCache {
    pub fetched_at: Option<UtcTimestamp>,
    #[serde(default)]
    pub include: PrInventoryInclude,
    #[serde(default)]
    pub rows: Vec<serde_json::Value>,
    #[serde(default)]
    pub heavy: BTreeMap<u64, PrInventoryHeavy>,
}

impl PrInventoryCache {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let rendered = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        gwt_core::atomic_file::write_atomic(path, rendered.as_bytes())
    }

    fn age_secs(&self, now: UtcTimestamp) -> Option<i64> {
        self.fetched_at
            .map(|fetched_at| now.whole_seconds_since(fetched_at))
    }

    /// Classified rows from the snapshot, exposing only the heavy fields the
    /// caller asked for.
    fn items(
        &self,
        now: UtcTimestamp,
        options: &PrInventoryOptions,
    ) -> Result<Vec<PrInventoryItem>> {
        self.rows
            .iter()
            .filter(|row| inventory_row_is_open(row))
            .map(|row| {
                let mut row = row.clone();
                let number = row.get("number").and_then(serde_json::Value::as_u64);
                if let Some(heavy) = number.and_then(|number| self.heavy.get(&number)) {
                    if let Some(map) = row.as_object_mut() {
                        if options.include.checks {
                            if let Some(rollup) = &heavy.status_check_rollup {
                                map.insert("statusCheckRollup".to_string(), rollup.clone());
                            }
                        }
                        // Injected whenever it is held, not only when the
                        // caller asked: the candidate probe fetches bodies of
                        // its own, and they must reach the classifier.
                        if let Some(body) = &heavy.body {
                            map.insert("body".to_string(), serde_json::Value::String(body.clone()));
                        }
                        if let Some(review) = heavy.review_state {
                            map.insert(
                                GWT_REVIEW_STATE_KEY.to_string(),
                                serde_json::to_value(review).unwrap_or_default(),
                            );
                        }
                    }
                }
                inventory_item_from_value(&row, now, options)
            })
            .collect()
    }
}

/// Result of one `pr.list` read: the rows plus where they came from and what
/// the read cost (Issue #3891 AC-1 / AC-4 observability).
#[derive(Debug, Clone)]
pub struct PrInventoryRead {
    pub items: Vec<PrInventoryItem>,
    /// `github` (fetched now), `cache` (inside the TTL), or `stale-cache`
    /// (served because the budget throttled the fetch).
    pub source: &'static str,
    pub fetched_at: Option<UtcTimestamp>,
    pub cache_age_secs: Option<i64>,
    /// Why the live fetch was skipped, when it was.
    pub throttled: Option<String>,
    /// Budget-spending `gh` calls this read made (the free probe excluded).
    pub github_calls: u32,
    /// PRs whose heavy fields were successfully fetched during this read.
    pub hydrated: usize,
    /// PRs skipped as unchanged after a live bulk comparison; zero on cache reads.
    pub skipped_unchanged: usize,
    /// Issue #4074 FR-005 / #5053: delivery branches with commits and no open PR
    /// to land them. Not observed when the open PR set is stale.
    pub unlanded_branches: Vec<UnlandedBranch>,
}

/// The preferred integration base for tracked delivery branches.
pub const UNLANDED_BRANCH_BASE_REF: &str = "origin/develop";

/// Remote refs included in the unlanded delivery inventory (Issue #5053).
const UNLANDED_DELIVERY_REFS: &[&str] = &[
    "refs/remotes/origin/work/",
    "refs/remotes/origin/pm/resident",
];

/// At most 1950 stdin bytes per merge/diff batch with SHA256 OID pairs.
const UNLANDED_BATCH_SIZE: usize = 15;

/// One remote delivery branch carrying commits the base does not have
/// (Issue #4074 FR-005), before the open-PR filter is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnlandedBranchProbe {
    pub branch: String,
    pub ahead: usize,
    pub last_commit_at: Option<UtcTimestamp>,
    /// Whether a projected merge changes files outside `.gwt`. `None` means
    /// the local probe could not reach a safe conclusion.
    pub has_non_gwt_changes: Option<bool>,
}

/// A branch whose commits have nowhere to land: unique work against
/// `origin/develop` and no open PR carrying it (Issue #4074 FR-005 / AC-4).
///
/// `has_open_pr` is part of the row rather than implied by the collection so a
/// single row stays self-describing; the inventory itself only lists branches
/// where it is false, which is the set a PM must triage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlandedBranch {
    pub branch: String,
    /// Issue named by the launch ref, when the branch is one.
    pub owner_issue: Option<u64>,
    pub ahead: usize,
    pub last_commit_at: Option<UtcTimestamp>,
    pub has_open_pr: bool,
    /// `false` identifies residue confined to gwt's bookkeeping. Unknown
    /// results stay visible to avoid hiding potentially unlanded source.
    #[serde(default)]
    pub has_non_gwt_changes: Option<bool>,
}

/// Keep the branches a PM must triage, oldest residue first.
///
/// Pure so the stocktake rule is testable without a repository: a branch is
/// unlanded when it has unique commits and no open PR head points at it.
pub fn classify_unlanded_branches(
    probes: Vec<UnlandedBranchProbe>,
    open_pr_head_refs: &[String],
) -> Vec<UnlandedBranch> {
    let mut rows: Vec<UnlandedBranch> = probes
        .into_iter()
        .filter(|probe| probe.ahead > 0)
        .filter(|probe| {
            !open_pr_head_refs
                .iter()
                .any(|head| head.as_str() == probe.branch)
        })
        .map(|probe| UnlandedBranch {
            owner_issue: launch_ref_issue(&probe.branch),
            branch: probe.branch,
            ahead: probe.ahead,
            last_commit_at: probe.last_commit_at,
            has_open_pr: false,
            has_non_gwt_changes: probe.has_non_gwt_changes,
        })
        .collect();
    rows.sort_by(|left, right| {
        left.last_commit_at
            .cmp(&right.last_commit_at)
            .then_with(|| left.branch.cmp(&right.branch))
    });
    rows
}

/// Return whether merging `branch_ref` into `base_ref` changes anything
/// outside gwt's `.gwt` bookkeeping directory.
///
/// The merge is projected with `merge-tree`, so neither the index nor the
/// working tree is changed. Conflicts outside `.gwt` are conservatively
/// treated as potential source changes; an unparseable conflicted projection
/// is an error rather than a bookkeeping-only result.
pub fn branch_has_non_gwt_changes(
    repo_path: &Path,
    base_ref: &str,
    branch_ref: &str,
) -> std::result::Result<bool, String> {
    let merge = gwt_core::process::run_git_logged(
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            base_ref,
            branch_ref,
        ],
        Some(repo_path),
    )
    .map_err(|error| error.to_string())?;
    let exit_code = merge.status.code();
    if !matches!(exit_code, Some(0 | 1)) {
        let detail = String::from_utf8_lossy(&merge.stderr).trim().to_string();
        return Err(if detail.is_empty() {
            format!("git merge-tree failed with status {}", merge.status)
        } else {
            detail
        });
    }

    let mut fields = merge.stdout.split(|byte| *byte == 0);
    let projected_tree = fields
        .next()
        .and_then(|tree| std::str::from_utf8(tree).ok())
        .filter(|tree| {
            matches!(tree.len(), 40 | 64) && tree.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .ok_or_else(|| "git merge-tree did not return a valid projected tree".to_string())?;

    if exit_code == Some(1) {
        let conflict_paths: Vec<&[u8]> = fields
            .by_ref()
            .take_while(|path| !path.is_empty())
            .collect();
        if conflict_paths.is_empty() {
            return Err("git merge-tree reported conflicts without conflict paths".to_string());
        }
        if conflict_paths
            .iter()
            .any(|path| *path != b".gwt" && !path.starts_with(b".gwt/"))
        {
            return Ok(true);
        }
    }

    let diff = gwt_core::process::run_git_logged(
        &[
            "diff",
            "--quiet",
            base_ref,
            projected_tree,
            "--",
            ":(top,glob)**",
            ":(top,exclude,glob).gwt/**",
        ],
        Some(repo_path),
    )
    .map_err(|error| error.to_string())?;
    match diff.status.code() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => {
            let detail = String::from_utf8_lossy(&diff.stderr).trim().to_string();
            Err(if detail.is_empty() {
                format!("git diff failed with status {}", diff.status)
            } else {
                detail
            })
        }
    }
}

/// Parse `git for-each-ref --format=%(refname:short)%09%(committerdate:iso-strict)`
/// output into branch names stripped of their `origin/` prefix.
pub fn parse_unlanded_branch_refs(stdout: &str) -> Vec<(String, Option<UtcTimestamp>)> {
    stdout
        .lines()
        .filter_map(|line| {
            let (reference, date) = line.split_once('\t')?;
            let branch = reference.trim().strip_prefix("origin/")?;
            (!branch.is_empty())
                .then(|| (branch.to_string(), UtcTimestamp::parse_rfc3339(date.trim())))
        })
        .collect()
}

/// Read tracked remote delivery branches that are not merged into `base_ref`
/// and count how far each is ahead.
///
/// Read the ref snapshot once, then share history walks and merge projections
/// across small batches. A warm PR cache must not restart three Git processes
/// for every residual branch (Issue #5390).
pub fn collect_unlanded_work_branches(
    repo_path: &Path,
    base_ref: &str,
) -> std::result::Result<Vec<UnlandedBranchProbe>, String> {
    let mut base: Vec<String> = Vec::new();
    for object_type in ["commit", "tree"] {
        // Resolve the tree from the captured commit OID, never re-read a
        // moving integration ref between the history and source comparisons.
        let reference = base.first().map(String::as_str).unwrap_or(base_ref);
        let revision = format!("{reference}^{{{object_type}}}");
        let output = gwt_core::process::run_git_logged(
            &["rev-parse", "--verify", &revision],
            Some(repo_path),
        )
        .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        let oid = String::from_utf8(output.stdout).map_err(|error| error.to_string())?;
        let oid = oid.trim();
        if !inventory_git_oid(oid) {
            return Err("invalid PR stocktake base snapshot".to_string());
        }
        base.push(oid.to_string());
    }
    let mut args = vec![
        "for-each-ref",
        "--format=%(refname)%09%(committerdate:iso-strict)%09%(objectname)",
        "--no-merged",
        &base[0],
    ];
    args.extend_from_slice(UNLANDED_DELIVERY_REFS);
    let output = gwt_core::process::run_git_logged(&args, Some(repo_path))
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let mut probes = Vec::new();
    let mut heads = Vec::new();
    let refs = String::from_utf8(output.stdout).map_err(|error| error.to_string())?;
    for line in refs.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        if fields.len() != 3 || !inventory_git_oid(fields[2]) {
            return Err("invalid PR stocktake ref snapshot".to_string());
        }
        // Plain Git ref patterns also include descendants; only entries ending
        // in '/' declare a prefix in our delivery inventory.
        let remote_ref = fields[0];
        if !UNLANDED_DELIVERY_REFS.iter().any(|reference| {
            remote_ref == *reference
                || (reference.ends_with('/') && remote_ref.starts_with(reference))
        }) {
            continue;
        }
        let branch = remote_ref
            .strip_prefix("refs/remotes/origin/")
            .ok_or_else(|| "invalid PR stocktake remote ref".to_string())?;
        heads.push(fields[2].to_string());
        probes.push(UnlandedBranchProbe {
            has_non_gwt_changes: None,
            branch: branch.to_string(),
            ahead: 0,
            last_commit_at: UtcTimestamp::parse_rfc3339(fields[1]),
        });
    }
    // At most 1950 bytes of stdin even with SHA256 OID pairs. The existing
    // process helper writes stdin before draining stdout, so keep it below the
    // Windows pipe buffer even when Git produces a large conflict/diff report.
    for (heads, probes) in heads
        .chunks(UNLANDED_BATCH_SIZE)
        .zip(probes.chunks_mut(UNLANDED_BATCH_SIZE))
    {
        let ahead = unlanded_ahead_batch(repo_path, &base[0], heads)?;
        let source = unlanded_source_batch(repo_path, &base[0], &base[1], heads);
        for (probe, (ahead, source)) in probes.iter_mut().zip(ahead.into_iter().zip(source)) {
            probe.ahead = ahead;
            probe.has_non_gwt_changes = source;
        }
    }
    Ok(probes)
}

fn inventory_git_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn unlanded_ahead_batch(
    repo: &Path,
    base: &str,
    heads: &[String],
) -> std::result::Result<Vec<usize>, String> {
    let input = format!("^{base}\n{}\n", heads.join("\n"));
    let output = gwt_core::process::run_git_logged_with_stdin(
        &["rev-list", "--parents", "--stdin"],
        Some(repo),
        input.as_bytes(),
    )
    .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let graph = String::from_utf8(output.stdout).map_err(|error| error.to_string())?;
    let mut parents = std::collections::HashMap::new();
    for line in graph.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.is_empty() || !fields.iter().all(|oid| inventory_git_oid(oid)) {
            return Err("invalid PR stocktake history graph".to_string());
        }
        if parents.insert(fields[0], fields[1..].to_vec()).is_some() {
            return Err("duplicate PR stocktake history node".to_string());
        }
    }
    heads
        .iter()
        .map(|head| {
            if !parents.contains_key(head.as_str()) {
                return Err("PR stocktake history omitted a candidate head".to_string());
            }
            let mut seen = std::collections::HashSet::new();
            let mut pending = vec![head.as_str()];
            while let Some(oid) = pending.pop() {
                if let Some(ancestors) = parents.get(oid) {
                    if seen.insert(oid) {
                        pending.extend(ancestors.iter().copied());
                    }
                }
            }
            Ok(seen.len())
        })
        .collect()
}

fn unlanded_source_batch(
    repo: &Path,
    base: &str,
    base_tree: &str,
    heads: &[String],
) -> Vec<Option<bool>> {
    let unknown = || vec![None; heads.len()];
    let input: String = heads
        .iter()
        .map(|head| format!("{base} {head}\n"))
        .collect();
    let Ok(merge) = gwt_core::process::run_git_logged_with_stdin(
        &[
            "merge-tree",
            "--write-tree",
            "--stdin",
            "--name-only",
            "--no-messages",
            "-z",
        ],
        Some(repo),
        input.as_bytes(),
    ) else {
        return unknown();
    };
    // --write-tree predates --stdin by one Git release. Keep the established
    // singleton contract on Git 2.38 without hiding ordinary projection errors.
    let stderr = String::from_utf8_lossy(&merge.stderr);
    // A fatal head aborts the whole batch. Preserve the singleton's per-head
    // isolation so healthy neighbors keep their source classification.
    // parse-options translates unsupported-option prose, but retains stdin.
    if merge.status.code() == Some(128)
        || (merge.status.code() == Some(129) && stderr.contains("stdin"))
    {
        return heads
            .iter()
            .map(|head| branch_has_non_gwt_changes(repo, base, head).ok())
            .collect();
    }
    if !merge.status.success() {
        return unknown();
    }
    let Some(projections) = parse_inventory_merge_batch(&merge.stdout, heads.len()) else {
        return unknown();
    };
    let input: String = projections
        .iter()
        .map(|(tree, _)| format!("{base_tree} {tree}\n"))
        .collect();
    let mut values: Vec<_> = projections
        .iter()
        .map(|(_, conflict)| conflict.then_some(true))
        .collect();
    let Ok(diff) = gwt_core::process::run_git_logged_with_stdin(
        &[
            "diff-tree",
            "--stdin",
            "-r",
            "--raw",
            "-z",
            "--no-renames",
            "--",
            ":(top,glob)**",
            ":(top,exclude,glob).gwt/**",
        ],
        Some(repo),
        input.as_bytes(),
    ) else {
        return values;
    };
    if diff.status.success() {
        if let Some(changed) = parse_inventory_diff_batch(&diff.stdout, base_tree, &projections) {
            for (value, changed) in values.iter_mut().zip(changed) {
                *value = Some(value.unwrap_or(false) || changed);
            }
        }
    }
    values
}

fn parse_inventory_merge_batch(raw: &[u8], count: usize) -> Option<Vec<(String, bool)>> {
    let mut fields = raw.split(|byte| *byte == 0);
    let mut projections = Vec::with_capacity(count);
    for _ in 0..count {
        // The stdin record status is 0=conflicted, 1=clean, independently of
        // the process exit status, which is zero for either completed result.
        let conflicted = match fields.next()? {
            b"0" => true,
            b"1" => false,
            _ => return None,
        };
        let tree = std::str::from_utf8(fields.next()?).ok()?;
        if !inventory_git_oid(tree) {
            return None;
        }
        let mut paths = 0;
        let mut source_conflict = false;
        loop {
            let path = fields.next()?;
            if path.is_empty() {
                break;
            }
            if !conflicted {
                return None;
            }
            paths += 1;
            source_conflict |= path != b".gwt" && !path.starts_with(b".gwt/");
        }
        if conflicted && paths == 0 {
            return None;
        }
        projections.push((tree.to_string(), source_conflict));
    }
    (fields.next() == Some(b"".as_slice()) && fields.next().is_none()).then_some(projections)
}

fn parse_inventory_diff_batch(
    mut raw: &[u8],
    base_tree: &str,
    projections: &[(String, bool)],
) -> Option<Vec<bool>> {
    let mut changed = Vec::with_capacity(projections.len());
    for (tree, _) in projections {
        let header = format!("{base_tree} {tree}\n");
        raw = raw.strip_prefix(header.as_bytes())?;
        let mut has_source = false;
        while raw.starts_with(b":") {
            // --raw -z --no-renames produces one metadata field and one path.
            // Consume paths as bytes so filenames cannot impersonate headers.
            let end = raw.iter().position(|byte| *byte == 0)?;
            let metadata = std::str::from_utf8(&raw[..end]).ok()?;
            let fields: Vec<_> = metadata.split(' ').collect();
            let mode = |value: &str| {
                value.len() == 6 && value.bytes().all(|byte| (b'0'..=b'7').contains(&byte))
            };
            if fields.len() != 5
                || !mode(fields[0].strip_prefix(':')?)
                || !mode(fields[1])
                || !inventory_git_oid(fields[2])
                || !inventory_git_oid(fields[3])
                || !matches!(fields[4], "A" | "B" | "D" | "M" | "T" | "U" | "X")
            {
                return None;
            }
            raw = &raw[end + 1..];
            let end = raw.iter().position(|byte| *byte == 0)?;
            if end == 0 {
                return None;
            }
            raw = &raw[end + 1..];
            has_source = true;
        }
        changed.push(has_source);
    }
    raw.is_empty().then_some(changed)
}

/// Budget/TTL-aware refresh of the cache file, without advancing the resident
/// PM's history. Its caller reads the cache itself, so no inventory row is
/// built and no conflict is measured: that costs `git` processes for every
/// conflicting PR on each call, even inside the TTL.
pub fn refresh_pr_inventory_cache(
    repo_path: &Path,
    cache_path: &Path,
    options: &PrInventoryOptions,
) -> Result<()> {
    fetch_pr_inventory_cached_rows_with(
        repo_path,
        cache_path,
        &BudgetLedger::global(),
        UtcTimestamp::now(),
        options,
        false,
        run_gh_command,
    )
    .map(|_| ())
}

/// Fetch open PRs, classify them, and fold the read into the per-project
/// history so `unchanged_cycles`, `escalation_due`, and held classes are
/// meaningful across resident PM cycles. Cache-first and budget-aware
/// (Issue #3891): see [`PrInventoryOptions::refresh`].
pub fn fetch_pr_inventory_tracked(
    repo_path: &Path,
    history_path: &Path,
    cache_path: &Path,
    options: &PrInventoryOptions,
) -> Result<PrInventoryRead> {
    let now = UtcTimestamp::now();
    let mut read = fetch_pr_inventory_cached_with(
        repo_path,
        cache_path,
        &BudgetLedger::global(),
        now,
        options,
        run_gh_command,
    )?;
    track_pr_inventory(&mut read, repo_path, history_path, now, options)?;
    Ok(read)
}

fn unlanded_branch_base(repo_path: &Path) -> Result<String> {
    if let Some(branch) = crate::chosen_base_branch(repo_path) {
        return Ok(format!("origin/{branch}"));
    }
    let worktrees = crate::WorktreeManager::new(repo_path);
    if worktrees.remote_branch_exists(UNLANDED_BRANCH_BASE_REF)? {
        return Ok(UNLANDED_BRANCH_BASE_REF.to_string());
    }
    let default = gwt_core::process::run_git_logged(
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
        Some(repo_path),
    )?;
    match default.status.code() {
        Some(0) => {
            let reference = String::from_utf8_lossy(&default.stdout).trim().to_string();
            if worktrees.remote_branch_exists(&reference)? {
                return Ok(reference);
            }
            return Err(GwtError::Git(format!(
                "PR inventory default tracking ref is unavailable: {reference}"
            )));
        }
        Some(1) => {}
        _ => {
            return Err(GwtError::Git(format!(
                "symbolic-ref origin/HEAD: {}",
                String::from_utf8_lossy(&default.stderr).trim()
            )))
        }
    }
    for reference in ["origin/main", "origin/master"] {
        if worktrees.remote_branch_exists(reference)? {
            return Ok(reference.to_string());
        }
    }
    Err(GwtError::Git(
        "PR inventory has no available remote integration base".to_string(),
    ))
}

fn track_pr_inventory(
    read: &mut PrInventoryRead,
    repo_path: &Path,
    history_path: &Path,
    now: UtcTimestamp,
    options: &PrInventoryOptions,
) -> Result<()> {
    // Issue #5735: neither lifecycle progress nor absence of an open PR can
    // be inferred from a snapshot GitHub would not let us refresh.
    if read.source == "stale-cache" {
        return Ok(());
    }
    // Issue #4074 FR-005: the stocktake is local git, so it costs no GitHub
    // budget. Required reads must succeed before reporting a complete stocktake
    // or advancing history; a local failure is not an observed empty inventory.
    let open_pr_head_refs: Vec<String> = read
        .items
        .iter()
        .map(|item| item.head_ref_name.clone())
        .collect();
    let base_ref = unlanded_branch_base(repo_path)?;
    let probes = collect_unlanded_work_branches(repo_path, &base_ref).map_err(GwtError::Git)?;
    read.unlanded_branches = classify_unlanded_branches(probes, &open_pr_head_refs);
    let mut history = PrInventoryHistory::load(history_path);
    history.observe(&mut read.items, now, options);
    if let Err(error) = history.save(history_path) {
        // Bookkeeping never fails the read; the next call simply starts the
        // counters over. gwt-git has no tracing sink, so stderr is the
        // channel envelope callers already collect.
        eprintln!(
            "warning: pr inventory history at {} could not be saved: {error}",
            history_path.display()
        );
    }
    Ok(())
}

/// The cache-first, budget-aware read behind `pr.list`.
///
/// 1. Inside the TTL (and the cached hydration covers the request) the
///    snapshot answers without any GitHub call.
/// 2. Otherwise, unless `refresh` is set, the shared budget ledger decides
///    whether this non-essential read may spend: below the reserve, in an
///    active refusal window, or during a local burst, the last snapshot is
///    served and the skip is reported; with no snapshot the inventory is
///    unobservable, not empty.
/// 3. A live read is the light list query plus per-PR hydration of the
///    requested heavy fields, only for changed PRs, missing fields, or
///    running checks whose independent refresh interval has elapsed.
fn fetch_pr_inventory_cached_with<F>(
    repo_path: &Path,
    cache_path: &Path,
    ledger: &BudgetLedger,
    now: UtcTimestamp,
    options: &PrInventoryOptions,
    run_gh: F,
) -> Result<PrInventoryRead>
where
    F: Fn(&Path, &[&str]) -> Result<GhCliOutput> + Sync,
{
    fetch_pr_inventory_cached_rows_with(repo_path, cache_path, ledger, now, options, true, run_gh)
}

/// [`fetch_pr_inventory_cached_with`]; `rows: false` only refreshes the cache
/// and answers with no items.
fn fetch_pr_inventory_cached_rows_with<F>(
    repo_path: &Path,
    cache_path: &Path,
    ledger: &BudgetLedger,
    now: UtcTimestamp,
    options: &PrInventoryOptions,
    rows: bool,
    mut run_gh: F,
) -> Result<PrInventoryRead>
where
    F: Fn(&Path, &[&str]) -> Result<GhCliOutput> + Sync,
{
    let items = |cache: &PrInventoryCache| -> Result<Vec<PrInventoryItem>> {
        if rows {
            Ok(conflict_measured(repo_path, cache.items(now, options)?))
        } else {
            Ok(Vec::new())
        }
    };
    let mut cache = PrInventoryCache::load(cache_path);
    let cache_age = cache.age_secs(now);
    if !options.refresh {
        if let Some(age) = cache_age {
            if age >= 0
                && (age as u64) < options.cache_ttl_secs
                && cache.include.covers(options.include)
            {
                return Ok(PrInventoryRead {
                    items: items(&cache)?,
                    source: "cache",
                    fetched_at: cache.fetched_at,
                    cache_age_secs: Some(age),
                    throttled: None,
                    github_calls: 0,
                    hydrated: 0,
                    skipped_unchanged: 0,
                    unlanded_branches: Vec::new(),
                });
            }
        }
    }
    // SPEC #4093 FR-008 / AC-10: an explicit refresh skips the TTL cache but
    // still honors the budget. An open refusal window is never bypassed; the
    // reserve / burst guards yield to a one-step override that names its reason.
    let throttle = periodic_read_throttle(repo_path, ledger, now, &mut run_gh).filter(|reason| {
        options.force_reason.is_none() || reason.starts_with(RATE_LIMITED_ERROR_CODE)
    });
    if let Some(reason) = throttle {
        if cache.fetched_at.is_some() {
            let mut items = if rows {
                cache.items(now, options)?
            } else {
                Vec::new()
            };
            for item in &mut items {
                item.stale = true;
                item.lifecycle = PrLifecycleClass::Undetermined.as_str().to_string();
                item.lifecycle_source = "stale-cache".to_string();
                item.default_action = "wait for a fresh PR inventory before acting".to_string();
                item.default_action_executable = false;
                item.default_action_operation = None;
                item.blocker = Some("stale_pr_inventory".to_string());
                item.fallback = Some(
                    "retry pr.list with refresh:true after the GitHub budget recovers".to_string(),
                );
                item.escalation_due = false;
            }
            return Ok(PrInventoryRead {
                items,
                source: "stale-cache",
                fetched_at: cache.fetched_at,
                cache_age_secs: cache_age,
                throttled: Some(reason),
                github_calls: 0,
                hydrated: 0,
                skipped_unchanged: 0,
                unlanded_branches: Vec::new(),
            });
        }
        return Err(GwtError::Git(format!(
            "pr inventory unobservable: the GitHub budget throttled this read and no \
             cached snapshot exists ({reason}); a refresh honors the reserve too — pass \
             force_reason:<why> to override it outside a refusal window"
        )));
    }

    let (mut rows, mut github_calls) = fetch_light_inventory_rows_with(repo_path, &mut run_gh)?;
    let owner_calls = hydrate_fallback_owners(repo_path, &mut rows, ledger, now, &mut run_gh)?;
    github_calls += owner_calls as u32;
    let queue_calls = probe_merge_queue(repo_path, &mut rows, ledger, now, &mut run_gh);
    github_calls += queue_calls as u32;
    let mut heavy = BTreeMap::new();
    // The fallback owner-state batch is a hydration too: it spends one of the
    // shared PR_INVENTORY_HYDRATION_CAP slots instead of adding a new burst
    // allowance (#4141 AC-6 over the #3891 budget ledger). The merge-queue
    // probe (#4872) spends another on the same terms, but is not reported as
    // a hydration: it may have failed, and it fetches no heavy field.
    let batch_calls = owner_calls + queue_calls;
    let mut hydrated = owner_calls;
    let mut skipped_unchanged = 0usize;
    let mut pending = Vec::new();
    for row in &rows {
        let Some(number) = row.get("number").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let updated_at =
            parse_github_timestamp(row.get("updatedAt").and_then(serde_json::Value::as_str));
        let head_ref_oid = row.get("headRefOid").and_then(serde_json::Value::as_str);
        let previous = cache.heavy.remove(&number);
        if let Some(fields) =
            hydration_needed(previous.as_ref(), updated_at, head_ref_oid, options, now)
        {
            if pending.len() + batch_calls < PR_INVENTORY_HYDRATION_CAP {
                pending.push((number, updated_at, head_ref_oid, fields));
            }
        } else if previous.is_some() && !options.include.is_empty() {
            skipped_unchanged += 1;
        }
        if let Some(entry) = previous {
            heavy.insert(number, entry);
        }
    }
    github_calls += pending.len() as u32;
    for batch in pending.chunks(PR_INVENTORY_HYDRATION_CONCURRENCY) {
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .iter()
                .map(|(number, _, _, fields)| {
                    let run_gh = &run_gh;
                    scope.spawn(move || hydrate_pr(repo_path, *number, *fields, run_gh))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("PR hydration worker panicked"))
                .collect::<Vec<_>>()
        });
        for ((number, updated_at, head_ref_oid, _), result) in batch.iter().zip(results) {
            if let Ok((rollup, body)) = result {
                // Only retain omitted fields from the same revision. A changed
                // head must not bless checks fetched for an earlier commit.
                let previous = heavy.get(number).filter(|p| {
                    p.updated_at == *updated_at && p.head_ref_oid.as_deref() == *head_ref_oid
                });
                let entry = PrInventoryHeavy {
                    updated_at: *updated_at,
                    head_ref_oid: head_ref_oid.map(str::to_string),
                    status_check_rollup: rollup
                        .or_else(|| previous.and_then(|p| p.status_check_rollup.clone())),
                    body: body.or_else(|| previous.and_then(|p| p.body.clone())),
                    hydrated_at: now,
                    // SPEC #3835 AC-6: a probed review state survives a
                    // re-hydration of the same revision, and is dropped with
                    // the rest when the head moved.
                    review_state: previous.and_then(|p| p.review_state),
                };
                heavy.insert(*number, entry);
                hydrated += 1;
            }
        }
    }
    // SPEC #3835 AC-6 / AC-10: probe the review state of the rows that are
    // already promotion candidates on every other condition, and only those.
    github_calls += probe_ready_candidates(repo_path, &rows, &mut heavy, now, options, &run_gh);
    cache = PrInventoryCache {
        fetched_at: Some(now),
        include: options.include,
        rows,
        heavy,
    };
    if let Err(error) = cache.save(cache_path) {
        eprintln!(
            "warning: pr inventory cache at {} could not be saved: {error}",
            cache_path.display()
        );
    }
    Ok(PrInventoryRead {
        items: items(&cache)?,
        source: "github",
        fetched_at: Some(now),
        cache_age_secs: Some(0),
        throttled: None,
        github_calls,
        hydrated,
        skipped_unchanged,
        unlanded_branches: Vec::new(),
    })
}

/// SPEC #3835 AC-6 / AC-10: probe the review state of the PRs that are already
/// promotion candidates on every other condition, and only those.
///
/// Classifying a row first and probing second is what keeps the cost bounded:
/// a `BEHIND`, failing or non-Draft PR can never be `READY_TO_PROMOTE`, so its
/// review state would change nothing. Returns the GitHub calls spent.
fn probe_ready_candidates<F>(
    repo_path: &Path,
    rows: &[serde_json::Value],
    heavy: &mut BTreeMap<u64, PrInventoryHeavy>,
    now: UtcTimestamp,
    options: &PrInventoryOptions,
    run_gh: &F,
) -> u32
where
    F: Fn(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let mut spent = 0u32;
    let mut probed = 0usize;
    for row in rows {
        if probed >= PR_READY_PROBE_CAP {
            break;
        }
        let Some(number) = row.get("number").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let Some(entry) = heavy.get(&number) else {
            continue;
        };
        // Nothing left to learn about this PR: both probes already ran for
        // this revision, so a missing verdict is the agent's, not the read's.
        if entry.knows_draft_hold() && entry.body.is_some() {
            continue;
        }
        let mut probe_row = row.clone();
        if let (Some(map), Some(rollup)) = (probe_row.as_object_mut(), &entry.status_check_rollup) {
            map.insert("statusCheckRollup".to_string(), rollup.clone());
        }
        if let (Some(map), Some(body)) = (probe_row.as_object_mut(), &entry.body) {
            map.insert("body".to_string(), serde_json::Value::String(body.clone()));
        }
        let Ok(item) = inventory_item_from_value(&probe_row, now, options) else {
            continue;
        };
        // Every condition a probe cannot change must already be satisfied: a
        // failing, running, behind or non-Draft PR is not a candidate however
        // its review threads read.
        if !matches!(
            item.ready_to_promote_blocker.as_deref(),
            Some("review_threads_unknown")
                | Some("draft_hold_unknown")
                | Some("agent_visual_check_unknown")
        ) {
            continue;
        }
        probed += 1;
        if entry.body.is_none() {
            spent += 1;
            if let Ok((_, Some(body))) = hydrate_pr(
                repo_path,
                number,
                PrInventoryInclude {
                    checks: false,
                    body: true,
                },
                run_gh,
            ) {
                if let Some(entry) = heavy.get_mut(&number) {
                    entry.body = Some(body);
                }
            }
        }
        if heavy.get(&number).is_some_and(|e| !e.knows_draft_hold()) {
            spent += 1;
            if let Some(state) = probe_review_state(repo_path, &item.url, number, run_gh) {
                if let Some(entry) = heavy.get_mut(&number) {
                    entry.review_state = Some(state);
                }
            }
        }
    }
    spent
}

/// Apply [`measure_conflicts`] to a freshly built row set.
fn conflict_measured(repo_path: &Path, mut items: Vec<PrInventoryItem>) -> Vec<PrInventoryItem> {
    measure_conflicts(repo_path, &mut items);
    items
}

/// SPEC #3835 AC-4 / AC-5: measure what a `CONFLICTED` row actually conflicts
/// on, from local refs only. Free of GitHub budget, so it runs on cached rows
/// too, and never on a row GitHub did not call conflicting.
fn measure_conflicts(repo_path: &Path, items: &mut [PrInventoryItem]) {
    for item in items {
        if item.lifecycle != PrLifecycleClass::Conflicted.as_str() || item.head_ref_name.is_empty()
        {
            continue;
        }
        #[cfg(test)]
        tests::observe_conflict_measurement();
        let base = if item.base_ref_name.is_empty() {
            DEFAULT_PR_BASE_BRANCH.to_string()
        } else {
            item.base_ref_name.clone()
        };
        item.conflict = Some(crate::merge_conflict::measure_pr_conflict(
            repo_path,
            &crate::merge_conflict::remote_tracking_ref(&base),
            &crate::merge_conflict::remote_tracking_ref(&item.head_ref_name),
        ));
    }
}

/// Resolve head-derived owners once per inventory TTL, independently of PR
/// updatedAt. The batch consumes one of the existing hydration call slots.
fn hydrate_fallback_owners<F>(
    repo_path: &Path,
    rows: &mut [serde_json::Value],
    ledger: &BudgetLedger,
    now: UtcTimestamp,
    run_gh: &mut F,
) -> Result<usize>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let owners: std::collections::BTreeSet<_> = rows
        .iter()
        .filter_map(|row| {
            if row
                .get("closingIssuesReferences")
                .map(parse_closing_issues)
                .is_some_and(|v| !v.is_empty())
            {
                return None;
            }
            row.get("headRefName")
                .and_then(serde_json::Value::as_str)
                .and_then(launch_ref_issue)
        })
        .collect();
    if owners.is_empty() {
        return Ok(0);
    }
    let fields = owners
        .iter()
        .map(|n| format!("owner_{n}:issue(number:{n}){{state}}"))
        .collect::<Vec<_>>()
        .join(" ");
    let rate_limit = github_budget::GRAPHQL_RATE_LIMIT_SELECTION;
    let query = format!("query=query($owner:String!,$repo:String!){{{rate_limit} repository(owner:$owner,name:$repo){{{fields}}}}}");
    let output = run_gh(
        repo_path,
        &[
            "api",
            "graphql",
            "-F",
            "owner={owner}",
            "-F",
            "repo={repo}",
            "-f",
            &query,
        ],
    )?;
    let value: serde_json::Value = serde_json::from_str(&output.stdout)
        .map_err(|e| GwtError::Other(format!("owner issue states JSON: {e}")))?;
    if let Some(rate_limit) = github_budget::parse_graphql_rate_limit(&value) {
        ledger.record_graphql_response(
            &github_budget::spawn_source(&["api", "graphql"]),
            &rate_limit,
            now,
        );
    }
    // gh exits nonzero for partial GraphQL responses too. Only a NOT_FOUND
    // attached to a requested issue alias is a recoverable per-owner failure.
    let mut missing = std::collections::BTreeSet::new();
    for error in value["errors"].as_array().into_iter().flatten() {
        let path = error["path"].as_array();
        let owner = path
            .filter(|p| p.len() == 2 && p[0] == "repository")
            .and_then(|p| p[1].as_str())
            .and_then(|alias| alias.strip_prefix("owner_"))
            .and_then(|n| n.parse::<u64>().ok())
            .filter(|n| owners.contains(n));
        if error["type"] != "NOT_FOUND" || owner.is_none() {
            return Err(GwtError::Git(format!("owner issue states: {error}")));
        }
        missing.insert(owner.expect("validated owner alias"));
    }
    if !output.success && missing.is_empty() {
        return Err(GwtError::Git(format!(
            "gh owner issue states: {}",
            output.stderr
        )));
    }
    for row in rows {
        let Some(owner) = row["headRefName"]
            .as_str()
            .and_then(launch_ref_issue)
            .filter(|n| owners.contains(n))
        else {
            continue;
        };
        let state = &value["data"]["repository"][format!("owner_{owner}")]["state"];
        if missing.contains(&owner) {
            row["fallbackOwnerState"] = serde_json::json!("UNKNOWN");
            continue;
        }
        if !state.as_str().is_some_and(|s| s == "OPEN" || s == "CLOSED") {
            return Err(GwtError::Git(format!(
                "owner issue #{owner} state unavailable"
            )));
        }
        row["fallbackOwnerState"] = state.clone();
    }
    if !missing.is_empty() {
        eprintln!("warning: owner issue state unavailable (NOT_FOUND): {missing:?}");
    }
    Ok(1)
}

/// Issues #4872 AC-4 / #5169 AC-3: read merge-queue state and base-branch
/// strict-check protection for rows that are, or may be held as, `BEHIND`.
///
/// Probing only those rows keeps the cost bounded the same way the
/// conflict measurement and the review probe do: an inventory with no such row
/// spends nothing, and one with any spends a single call however many there
/// are. Drafts need the protection policy but cannot enter a merge queue.
///
/// A failed probe is not a failed read. The rows stay unannotated, which
/// classifies them exactly as before the probe existed; a GitHub that does not
/// know the merge-queue fields therefore costs a warning, not the inventory.
/// Returns the number of calls spent.
fn probe_merge_queue<F>(
    repo_path: &Path,
    rows: &mut [serde_json::Value],
    ledger: &BudgetLedger,
    now: UtcTimestamp,
    run_gh: &mut F,
) -> usize
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    // A row GitHub has not computed yet is included: the history may hold it as
    // `BEHIND`, and that happens right after every landing.
    let field_is = |row: &serde_json::Value, key: &str, expected: &str| {
        row.get(key)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| value.eq_ignore_ascii_case(expected))
    };
    let behind: Vec<(u64, bool)> = rows
        .iter()
        .filter(|row| {
            field_is(row, "mergeStateStatus", "BEHIND")
                || field_is(row, "mergeStateStatus", "UNKNOWN")
                || field_is(row, "mergeable", "UNKNOWN")
        })
        .filter_map(|row| {
            row.get("number")
                .and_then(serde_json::Value::as_u64)
                .map(|number| {
                    (
                        number,
                        row.get("isDraft").and_then(serde_json::Value::as_bool) == Some(true),
                    )
                })
        })
        .collect();
    if behind.is_empty() {
        return 0;
    }
    let fields = behind
        .iter()
        .map(|(n, is_draft)| {
            let queue_fields = if *is_draft {
                ""
            } else {
                "isMergeQueueEnabled mergeQueueEntry{position state}"
            };
            format!(
                "pr_{n}:pullRequest(number:{n}){{baseRef{{branchProtectionRule{{requiresStrictStatusChecks}}}} {queue_fields}}}"
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let rate_limit = github_budget::GRAPHQL_RATE_LIMIT_SELECTION;
    let query = format!("query=query($owner:String!,$repo:String!){{{rate_limit} repository(owner:$owner,name:$repo){{{fields}}}}}");
    let output = match run_gh(
        repo_path,
        &[
            "api",
            "graphql",
            "-F",
            "owner={owner}",
            "-F",
            "repo={repo}",
            "-f",
            &query,
        ],
    ) {
        Ok(output) => output,
        Err(error) => {
            eprintln!("warning: merge queue state unavailable: {error}");
            return 1;
        }
    };
    let value: serde_json::Value = serde_json::from_str(&output.stdout).unwrap_or_default();
    if let Some(rate_limit) = github_budget::parse_graphql_rate_limit(&value) {
        ledger.record_graphql_response(
            &github_budget::spawn_source(&["api", "graphql"]),
            &rate_limit,
            now,
        );
    }
    if !output.success {
        eprintln!(
            "warning: merge queue state unavailable: {}",
            output.stderr.trim()
        );
        return 1;
    }
    for row in rows {
        let Some(number) = row.get("number").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let answer = &value["data"]["repository"][format!("pr_{number}")];
        if let Some(strict) =
            answer["baseRef"]["branchProtectionRule"]["requiresStrictStatusChecks"].as_bool()
        {
            row[GWT_STRICT_STATUS_CHECKS_KEY] = serde_json::json!(strict);
        }
        let Some(enabled) = answer["isMergeQueueEnabled"].as_bool() else {
            continue;
        };
        let entry = &answer["mergeQueueEntry"];
        let state = PrMergeQueueState {
            enabled,
            position: entry["position"]
                .as_u64()
                .and_then(|position| u32::try_from(position).ok()),
            state: entry["state"].as_str().map(str::to_string),
        };
        row[GWT_MERGE_QUEUE_KEY] = serde_json::to_value(state).unwrap_or_default();
    }
    1
}

/// Issue #3891 AC-4: the reason a periodic read must not spend right now.
/// Refreshes the shared probe first when it is stale — `gh api rate_limit`
/// is free — so the decision rests on a current primary window.
fn periodic_read_throttle<F>(
    repo_path: &Path,
    ledger: &BudgetLedger,
    now: UtcTimestamp,
    run_gh: &mut F,
) -> Option<String>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let policy = ThrottlePolicy::current();
    let mut snapshot = ledger.snapshot(now);
    if github_budget::probe_is_stale(&snapshot, &policy) {
        if let Ok(output) = run_gh(repo_path, &["api", "rate_limit"]) {
            if output.success {
                if let Some(probe) = github_budget::parse_rate_limit_probe_all(&output.stdout, now)
                {
                    ledger.record_probe(&probe);
                    snapshot = ledger.snapshot(now);
                }
            }
        }
    }
    github_budget::throttle_reason(&snapshot, GitHubQuota::GraphQl, &policy, now)
}

/// Which heavy fields PR `number` must (re-)fetch, or `None` when the cached
/// entry still answers: unchanged data, no running checks due, body already held.
fn hydration_needed(
    previous: Option<&PrInventoryHeavy>,
    updated_at: Option<UtcTimestamp>,
    head_ref_oid: Option<&str>,
    options: &PrInventoryOptions,
    now: UtcTimestamp,
) -> Option<PrInventoryInclude> {
    let wanted = options.include;
    if wanted.is_empty() {
        return None;
    }
    let Some(previous) = previous else {
        return Some(wanted);
    };
    if previous.updated_at != updated_at || previous.head_ref_oid.as_deref() != head_ref_oid {
        return Some(wanted);
    }
    let checks = wanted.checks
        && match &previous.status_check_rollup {
            None => true,
            Some(rollup) => match ci_status_from_rollup(Some(rollup)).as_str() {
                "PENDING" => {
                    now.whole_seconds_since(previous.hydrated_at).max(0) as u64
                        >= options.checks_refresh_secs
                }
                // Re-running a failed job moves neither `updatedAt` nor HEAD,
                // so a caller who asks for a refresh gets the answer re-read.
                "FAILURE" => options.refresh,
                _ => false,
            },
        };
    let body = wanted.body && previous.body.is_none();
    let needed = PrInventoryInclude { checks, body };
    (!needed.is_empty()).then_some(needed)
}

/// Owner and repository parsed out of a PR's html URL, which every inventory
/// row already carries. Saves the `gh repo view` a GraphQL probe would
/// otherwise need (SPEC #3835 AC-10).
fn owner_repo_from_pr_url(url: &str) -> Option<(String, String)> {
    let tail = url.split("github.com/").nth(1)?;
    let mut parts = tail.split('/');
    let owner = parts.next().filter(|part| !part.is_empty())?;
    let repo = parts.next().filter(|part| !part.is_empty())?;
    Some((owner.to_string(), repo.to_string()))
}

const REVIEW_STATE_QUERY: &str = r#"
query($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 100) { pageInfo { hasNextPage } nodes { isResolved } }
      latestReviews(first: 20) { nodes { submittedAt author { login } } }
      commits(last: 1) { nodes { commit { committedDate } } }
      timelineItems(last: 1, itemTypes: [CONVERT_TO_DRAFT_EVENT, READY_FOR_REVIEW_EVENT]) { nodes { __typename } }
    }
  }
}
"#;

/// Read the unresolved-thread count and CodeRabbit's verdict for one PR.
///
/// CodeRabbit counts as finished only when its newest review is at least as
/// recent as the PR's newest commit: a review of an older head says nothing
/// about the code that would actually merge.
pub fn parse_review_state(json: &str) -> Option<PrReviewState> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let pr = value.get("data")?.get("repository")?.get("pullRequest")?;
    if pr
        .pointer("/reviewThreads/pageInfo/hasNextPage")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        // Threads beyond the page are unread, and unread is not resolved.
        return None;
    }
    let unresolved_threads = pr
        .get("reviewThreads")
        .and_then(|threads| threads.get("nodes"))
        .and_then(serde_json::Value::as_array)
        .map(|nodes| {
            nodes
                .iter()
                .filter(|node| {
                    node.get("isResolved").and_then(serde_json::Value::as_bool) != Some(true)
                })
                .count() as u32
        })?;
    let head_committed_at = pr
        .get("commits")
        .and_then(|commits| commits.get("nodes"))
        .and_then(serde_json::Value::as_array)
        .and_then(|nodes| nodes.first())
        .and_then(|node| node.get("commit"))
        .and_then(|commit| commit.get("committedDate"))
        .and_then(serde_json::Value::as_str)
        .and_then(|value| parse_github_timestamp(Some(value)));
    let coderabbit_review_complete = pr
        .get("latestReviews")
        .and_then(|reviews| reviews.get("nodes"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|nodes| {
            nodes.iter().any(|node| {
                let is_coderabbit = node
                    .get("author")
                    .and_then(|author| author.get("login"))
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|login| login.to_ascii_lowercase().contains("coderabbit"));
                if !is_coderabbit {
                    return false;
                }
                let submitted_at = node
                    .get("submittedAt")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|value| parse_github_timestamp(Some(value)));
                match (submitted_at, head_committed_at) {
                    (Some(submitted), Some(committed)) => submitted >= committed,
                    // No head timestamp to compare against: a review that
                    // exists at all is the most we can machine-check.
                    (Some(_), None) => true,
                    _ => false,
                }
            })
        });
    // The newest Draft/Ready switch. None at all means the PR was opened as it
    // is now, which nobody did to hold it.
    let held_as_draft = pr
        .pointer("/timelineItems/nodes")
        .and_then(serde_json::Value::as_array)
        .map(|nodes| {
            nodes.last().is_some_and(|node| {
                node.get("__typename").and_then(serde_json::Value::as_str)
                    == Some("ConvertToDraftEvent")
            })
        });
    Some(PrReviewState {
        unresolved_threads,
        coderabbit_review_complete,
        held_as_draft,
    })
}

fn probe_review_state<F>(
    repo_path: &Path,
    url: &str,
    number: u64,
    run_gh: &F,
) -> Option<PrReviewState>
where
    F: Fn(&Path, &[&str]) -> Result<GhCliOutput>,
{
    parse_review_state(&read_review_state_json(
        repo_path,
        url,
        number,
        REVIEW_STATE_QUERY,
        run_gh,
    )?)
}

// Completion cannot interpret a partial thread list as "all reviews resolved".
// Keep the Monitor's existing query and parser unchanged.
const COMPLETION_REVIEW_STATE_QUERY: &str = r#"
query($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 100) { pageInfo { hasNextPage } nodes { isResolved } }
      latestReviews(first: 20) { nodes { submittedAt author { login } } }
      commits(last: 1) { nodes { commit { committedDate } } }
    }
  }
}
"#;

fn probe_completion_review_state<F>(
    repo_path: &Path,
    url: &str,
    number: u64,
    run_gh: &F,
) -> Option<PrReviewState>
where
    F: Fn(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let json = read_review_state_json(
        repo_path,
        url,
        number,
        COMPLETION_REVIEW_STATE_QUERY,
        run_gh,
    )?;
    let value: serde_json::Value = serde_json::from_str(&json).ok()?;
    if value
        .pointer("/data/repository/pullRequest/reviewThreads/pageInfo/hasNextPage")?
        .as_bool()
        != Some(false)
    {
        return None;
    }
    parse_review_state(&json)
}

fn read_review_state_json<F>(
    repo_path: &Path,
    url: &str,
    number: u64,
    query: &str,
    run_gh: &F,
) -> Option<String>
where
    F: Fn(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let (owner, repo) = owner_repo_from_pr_url(url)?;
    let output = run_gh(
        repo_path,
        &[
            "api",
            "graphql",
            "-f",
            &format!("query={query}"),
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("repo={repo}"),
            "-F",
            &format!("number={number}"),
        ],
    )
    .ok()?;
    output.success.then_some(output.stdout)
}

/// One `gh pr view <n> --json <fields>` for the heavy fields.
fn hydrate_pr<F>(
    repo_path: &Path,
    number: u64,
    fields: PrInventoryInclude,
    run_gh: &F,
) -> Result<(Option<serde_json::Value>, Option<String>)>
where
    F: Fn(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    let json_fields = fields.view_json_fields();
    let output = run_gh(repo_path, &["pr", "view", &number, "--json", &json_fields])?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr view {number} {json_fields}: {}",
            output.stderr.trim()
        )));
    }
    let value: serde_json::Value = serde_json::from_str(&output.stdout)
        .map_err(|error| GwtError::Other(format!("gh pr view {number} JSON: {error}")))?;
    Ok((
        // Preserve "fetched, no checks" across Option<Value> serialization:
        // Some(Null) would otherwise reload as None and trigger another fetch.
        value.get("statusCheckRollup").map(|rollup| {
            if rollup.is_null() {
                serde_json::json!([])
            } else {
                rollup.clone()
            }
        }),
        value
            .get("body")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
    ))
}

/// `gh` reads 100 PRs per request and stops when there are no more, so a
/// higher cap costs an ordinary repository nothing. At 100 a busier one lost
/// PRs without a word, and their branches passed for branches without a PR.
const OPEN_PR_LIST_LIMIT: &str = "1000";

/// The light bulk query, with the pre-#3891 fallback for a `gh` that does not
/// know `closingIssuesReferences`. Returns the raw rows and the number of
/// budget-spending calls made.
fn fetch_light_inventory_rows_with<F>(
    repo_path: &Path,
    run_gh: &mut F,
) -> Result<(Vec<serde_json::Value>, u32)>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let primary = run_gh(
        repo_path,
        &[
            "pr",
            "list",
            "--state",
            "open",
            "--limit",
            OPEN_PR_LIST_LIMIT,
            "--json",
            INVENTORY_LIGHT_JSON_FIELDS,
        ],
    )?;
    if primary.success {
        return Ok((parse_inventory_rows(&primary.stdout)?, 1));
    }
    let fallback = run_gh(
        repo_path,
        &[
            "pr",
            "list",
            "--state",
            "open",
            "--limit",
            OPEN_PR_LIST_LIMIT,
            "--json",
            INVENTORY_LIGHT_JSON_FIELDS_WITHOUT_CLOSING,
        ],
    )?;
    if !fallback.success {
        return Err(GwtError::Git(format!(
            "gh pr list inventory: {}",
            fallback.stderr.trim()
        )));
    }
    Ok((parse_inventory_rows(&fallback.stdout)?, 2))
}

fn parse_inventory_rows(json: &str) -> Result<Vec<serde_json::Value>> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| GwtError::Other(format!("gh pr list JSON: {e}")))?;
    match value {
        serde_json::Value::Array(rows) => {
            Ok(rows.into_iter().filter(inventory_row_is_open).collect())
        }
        _ => Err(GwtError::Other(
            "gh pr list JSON: expected an array".to_string(),
        )),
    }
}

/// Uncached light read: list rows classified without any heavy hydration.
#[cfg(test)]
fn fetch_pr_inventory_with<F>(
    repo_path: &Path,
    now: UtcTimestamp,
    options: &PrInventoryOptions,
    mut run_gh: F,
) -> Result<Vec<PrInventoryItem>>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let (rows, _) = fetch_light_inventory_rows_with(repo_path, &mut run_gh)?;
    rows.iter()
        .map(|row| inventory_item_from_value(row, now, options))
        .collect()
}

/// Fetch the status of a PR by number using `gh pr view --json`.
///
/// The `repo_slug` should be in "owner/repo" format.
/// `gh pr view --json` fields behind [`PrStatus`]. SPEC #3835 AC-1 adds
/// `headRefName`; it travels in the same call, so the read costs no more.
pub const PR_VIEW_JSON_FIELDS: &str = "number,title,state,url,createdAt,headRefName,mergeable,mergeStateStatus,statusCheckRollup,reviewDecision";

pub fn fetch_pr_status(repo_slug: &str, number: u64) -> Result<PrStatus> {
    let hub = gwt_core::process_console::global();
    let args = [
        "pr",
        "view",
        &number.to_string(),
        "--repo",
        repo_slug,
        "--json",
        PR_VIEW_JSON_FIELDS,
    ];
    let label = format!("gh pr view {}", number);
    let output = gwt_core::process_console::spawn_logged_blocking(
        &hub,
        gwt_core::process_console::ProcessKind::Gh,
        "gh",
        &args,
        gwt_core::process_console::SpawnOptions::new(label),
    )
    .map_err(|e| GwtError::Git(format!("gh pr view: {e}")))?;

    if !output.success() {
        return Err(GwtError::Git(format!("gh pr view: {}", output.stderr)));
    }

    parse_pr_status_json(&output.stdout)
}

/// Parse `gh pr view --json` output.
pub fn parse_pr_status_json(json: &str) -> Result<PrStatus> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| GwtError::Other(e.to_string()))?;

    let number = v["number"].as_u64().unwrap_or(0);
    let title = v["title"].as_str().unwrap_or("").to_string();
    let state_str = v["state"].as_str().unwrap_or("OPEN");
    let state = match state_str {
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ => PrState::Open,
    };
    let url = v["url"].as_str().unwrap_or("").to_string();
    let created_at = parse_github_timestamp(v.get("createdAt").and_then(|value| value.as_str()));
    let mergeable = v["mergeable"].as_str().unwrap_or("UNKNOWN").to_string();
    let merge_state_status = v["mergeStateStatus"]
        .as_str()
        .unwrap_or("UNKNOWN")
        .to_string();

    let check_counts = check_counts_from_rollup(v.get("statusCheckRollup"));
    let ci_status = ci_status_from_rollup(v.get("statusCheckRollup"));

    let review_status = v["reviewDecision"]
        .as_str()
        .unwrap_or("UNKNOWN")
        .to_string();

    Ok(PrStatus {
        number,
        head_ref_name: v["headRefName"].as_str().unwrap_or_default().to_string(),
        title,
        state,
        url,
        created_at,
        ci_status,
        mergeable,
        merge_state_status,
        review_status,
        check_counts,
    })
}

/// Determine CI status from a `statusCheckRollup` array.
///
/// The summary is always derived from [`check_counts_from_rollup`], so the
/// headline and the per-state counts can never disagree (Issue #4248).
fn ci_status_from_rollup(rollup: Option<&serde_json::Value>) -> String {
    check_counts_from_rollup(rollup)
        .map(|counts| counts.summary().to_string())
        .unwrap_or_else(|| "UNKNOWN".to_string())
}

/// The same verdict as [`ci_status_from_rollup`], typed for `pr.checks`.
/// Both read the per-state counts, so the two surfaces cannot disagree
/// (Issue #4141 / #4248).
fn ci_from_rollup(rollup: Option<&serde_json::Value>) -> CiStatus {
    match check_counts_from_rollup(rollup) {
        None => CiStatus::Unknown,
        Some(counts) if counts.failure > 0 => CiStatus::Failing,
        Some(counts) if counts.in_progress > 0 => CiStatus::Pending,
        Some(_) => CiStatus::Passing,
    }
}

/// Outcome of one `statusCheckRollup` entry, normalised across the two node
/// shapes GitHub returns: a `CheckRun` (`status` + `conclusion`) and a
/// `StatusContext` (`state` only, and never a `conclusion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckOutcome {
    Success,
    Skipped,
    Failure,
    InProgress,
}

/// Classify one rollup entry.
///
/// A `StatusContext` carries no `conclusion` at all, so the pre-#4141 rule
/// "`conclusion` is null means pending" pinned every PR with a status context
/// at `PENDING` forever — that is what held #3896 at `CI-RED` through two
/// successful reruns. Read `status` first (it only exists on a check run),
/// then `conclusion`, then `state`.
fn check_outcome(node: &serde_json::Value) -> CheckOutcome {
    let upper = |value: Option<&str>| value.map(str::to_ascii_uppercase);
    if let Some(status) = upper(node.get("status").and_then(serde_json::Value::as_str)) {
        match status.as_str() {
            "QUEUED" | "IN_PROGRESS" | "WAITING" | "PENDING" | "REQUESTED" => {
                return CheckOutcome::InProgress
            }
            _ => {}
        }
    }
    let verdict = upper(node.get("conclusion").and_then(serde_json::Value::as_str))
        .or_else(|| upper(node.get("state").and_then(serde_json::Value::as_str)));
    match verdict.as_deref() {
        Some("SUCCESS" | "NEUTRAL") => CheckOutcome::Success,
        Some("SKIPPED") => CheckOutcome::Skipped,
        Some(
            "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
            | "STALE",
        ) => CheckOutcome::Failure,
        // A completed run with no verdict, or a status context still pending,
        // `EXPECTED` included: a required status nobody has reported yet.
        _ => CheckOutcome::InProgress,
    }
}

/// SPEC #3835 AC-3: individual check states, counted.
///
/// `ci_status` alone cannot tell "every check passed, two were skipped" from
/// "a check is still running" — both used to read `PENDING`, and the PM spent
/// cycles chasing CI that was already green.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrCheckCounts {
    pub success: u32,
    pub failure: u32,
    pub skipped: u32,
    pub in_progress: u32,
    pub total: u32,
}

impl PrCheckCounts {
    /// The headline `ci_status` these counts add up to.
    pub fn summary(&self) -> &'static str {
        if self.total == 0 {
            "UNKNOWN"
        } else if self.failure > 0 {
            "FAILURE"
        } else if self.in_progress > 0 {
            "PENDING"
        } else {
            "SUCCESS"
        }
    }

    /// Whether every check has a final verdict and none of them failed. This
    /// is the CI half of `READY_TO_PROMOTE` (SPEC #3835 AC-12).
    pub fn all_green(&self) -> bool {
        self.total > 0 && self.failure == 0 && self.in_progress == 0
    }
}

/// Count the individual states of a `statusCheckRollup` array. `None` when the
/// rollup is absent or empty: unknown is not the same as all green. A cancelled
/// run that a newer run of the same check replaced is not counted.
pub fn check_counts_from_rollup(rollup: Option<&serde_json::Value>) -> Option<PrCheckCounts> {
    let mut rollup = rollup?.clone();
    remove_superseded_cancellations(&mut rollup);
    let checks = rollup.as_array()?;
    if checks.is_empty() {
        return None;
    }
    let mut counts = PrCheckCounts {
        total: checks.len() as u32,
        ..PrCheckCounts::default()
    };
    for node in checks {
        match check_outcome(node) {
            CheckOutcome::Success => counts.success += 1,
            CheckOutcome::Skipped => counts.skipped += 1,
            CheckOutcome::Failure => counts.failure += 1,
            CheckOutcome::InProgress => counts.in_progress += 1,
        }
    }
    Some(counts)
}

fn parse_github_timestamp(value: Option<&str>) -> Option<UtcTimestamp> {
    value.and_then(UtcTimestamp::parse_rfc3339)
}

pub fn latest_pr_by_created_at(prs: impl IntoIterator<Item = PrStatus>) -> Option<PrStatus> {
    prs.into_iter().max_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.number.cmp(&right.number))
    })
}

fn effective_merge_status_label<'a>(mergeable: &'a str, merge_state_status: &'a str) -> &'a str {
    match merge_state_status {
        _ if mergeable == "CONFLICTING" => "CONFLICTING",
        "BEHIND" => "BEHIND",
        "" | "UNKNOWN" => {
            if mergeable.is_empty() {
                "UNKNOWN"
            } else {
                mergeable
            }
        }
        _ if mergeable.is_empty() || mergeable == "UNKNOWN" => merge_state_status,
        _ => mergeable,
    }
}

/// Fetch a list of PRs for the repository at `repo_path`.
///
/// Uses the GitHub CLI's `pr list --json` surface as the primary path and
/// falls back to the REST pulls endpoint when that surface is unavailable.
pub fn fetch_pr_list(repo_path: &Path) -> Result<Vec<PrStatus>> {
    fetch_pr_list_with(repo_path, run_gh_command)
}

/// Parse `gh pr list --json` output (a JSON array) into a `Vec<PrStatus>`.
pub fn parse_pr_list_json(json: &str) -> Result<Vec<PrStatus>> {
    let arr: Vec<serde_json::Value> =
        serde_json::from_str(json).map_err(|e| GwtError::Other(format!("gh pr list JSON: {e}")))?;

    let mut results = Vec::with_capacity(arr.len());
    for v in &arr {
        // Reuse the single-PR parser by serializing back to string
        let single_json = serde_json::to_string(v).map_err(|e| GwtError::Other(e.to_string()))?;
        results.push(parse_pr_status_json(&single_json)?);
    }
    Ok(results)
}

/// SPEC-3075: map each branch (PR head ref) to its PR title, fetched in ONE
/// `gh pr list` call (the GitHub API may paginate). A PR title is the
/// human-written purpose of the work, so it is the top-priority "what work was
/// running" summary for the Workspace rail. Returns an empty map offline / when
/// `gh` is unavailable. When a branch has several PRs the most recent (highest
/// number) wins.
pub fn fetch_pr_titles_by_branch(
    repo_path: &Path,
) -> Result<std::collections::HashMap<String, String>> {
    fetch_pr_titles_by_branch_with(repo_path, run_gh_command)
}

fn fetch_pr_titles_by_branch_with<F>(
    repo_path: &Path,
    mut run_gh: F,
) -> Result<std::collections::HashMap<String, String>>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let output = run_gh(
        repo_path,
        &[
            "pr",
            "list",
            "--json",
            "number,title,headRefName,state",
            "--state",
            "all",
            "--limit",
            "999",
        ],
    )?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr list titles: {}",
            output.stderr.trim()
        )));
    }
    parse_pr_titles_by_branch(&output.stdout)
}

/// Parse `gh pr list --json number,title,headRefName,...` into a
/// `branch -> PR title` map. The highest PR number per branch wins.
pub fn parse_pr_titles_by_branch(json: &str) -> Result<std::collections::HashMap<String, String>> {
    let arr: Vec<serde_json::Value> =
        serde_json::from_str(json).map_err(|e| GwtError::Other(format!("gh pr list JSON: {e}")))?;
    let mut best: std::collections::HashMap<String, (u64, String)> =
        std::collections::HashMap::new();
    for value in &arr {
        let branch = value
            .get("headRefName")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let title = value
            .get("title")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty());
        let number = value
            .get("number")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let (Some(branch), Some(title)) = (branch, title) else {
            continue;
        };
        match best.get(branch) {
            Some((seen, _)) if *seen >= number => {}
            _ => {
                best.insert(branch.to_string(), (number, title.to_string()));
            }
        }
    }
    Ok(best
        .into_iter()
        .map(|(branch, (_, title))| (branch, title))
        .collect())
}

/// The base assumed for a PR row that does not name one.
const DEFAULT_PR_BASE_BRANCH: &str = "develop";

/// One merged pull request for a head branch (Issue #3917). The merge SHA
/// and base branch are optional because `gh` may omit them for old or
/// unusual merges; the PR number is what identifies the delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPrDelivery {
    pub number: u64,
    pub merge_sha: Option<String>,
    /// The commit the PR's branch had when it was merged.
    pub head_sha: Option<String>,
    pub base_ref: Option<String>,
    pub merged_at: Option<String>,
}

/// Merged head branches plus, for every branch whose merged PR carried a
/// number, the most recent delivery. `branches` is a superset of the
/// delivery keys so existing branch-only reconciliation keeps its inputs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergedPrDeliveries {
    pub branches: std::collections::BTreeSet<String>,
    pub deliveries: std::collections::BTreeMap<String, MergedPrDelivery>,
}

/// Merged PRs with their delivery identity (`number`, merge SHA, `mergedAt`,
/// base), accumulated by the differential REST sync of
/// [`crate::merged_pr_sync`] (SPEC #4093 FR-003). One scan costs a bounded
/// number of REST requests and no GraphQL, whatever the merged-PR count.
pub fn fetch_merged_pr_deliveries(repo_path: &Path) -> Result<MergedPrDeliveries> {
    crate::merged_pr_sync::sync_merged_pr_deliveries(repo_path)
}

/// Bounded-staleness inventory for Monitor maintenance, never branch deletion.
pub fn fetch_merged_pr_deliveries_for_monitor(repo_path: &Path) -> Result<MergedPrDeliveries> {
    crate::merged_pr_sync::sync_merged_pr_deliveries_for_monitor(repo_path)
}

/// The same after a pull request turned out to be merged since the kept list.
pub fn reread_merged_pr_deliveries_for_monitor(repo_path: &Path) -> Result<MergedPrDeliveries> {
    crate::merged_pr_sync::resync_merged_pr_deliveries_for_monitor(repo_path)
}

/// One merged head branch as a delivery source: the branch plus, when the
/// row carried a PR number, its delivery identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergedPrRow {
    pub(crate) head_ref: String,
    pub(crate) delivery: Option<MergedPrDelivery>,
}

impl MergedPrDeliveries {
    /// Fold merged rows into branches plus the latest delivery per branch into
    /// `integration_base` (Issue #3917): `develop`, whose later merges into
    /// `main` are release integration and deliver nothing, or the default
    /// branch of a repository without `develop` (workspace-initialization
    /// FR-060). Rows without a PR number still count as merged branches but
    /// cannot be settled.
    pub(crate) fn from_rows(
        rows: impl IntoIterator<Item = MergedPrRow>,
        integration_base: &str,
    ) -> Self {
        let mut merged = Self::default();
        for row in rows {
            merged.branches.insert(row.head_ref.clone());
            let Some(delivery) = row.delivery else {
                continue;
            };
            // Issue #3917: only a merge into the integration branch delivers the
            // work. A later merge of the same head branch into `main` (release) or
            // any other base must not become the branch's settlement delivery.
            if delivery.base_ref.as_deref() != Some(integration_base) {
                continue;
            }
            let newer = match merged.deliveries.get(&row.head_ref) {
                None => true,
                Some(current) => match (&delivery.merged_at, &current.merged_at) {
                    (Some(candidate), Some(existing)) if candidate != existing => {
                        candidate > existing
                    }
                    _ => delivery.number > current.number,
                },
            };
            if newer {
                merged.deliveries.insert(row.head_ref, delivery);
            }
        }
        merged
    }
}

/// Parse `gh pr list --json headRefName,state,number,mergeCommit,mergedAt,baseRefName`
/// into merged branches and the latest delivery per branch. Rows without a
/// PR number still count as merged branches but cannot be settled.
pub fn parse_merged_pr_deliveries(json: &str) -> Result<MergedPrDeliveries> {
    let arr: Vec<serde_json::Value> =
        serde_json::from_str(json).map_err(|e| GwtError::Other(format!("gh pr list JSON: {e}")))?;
    let text = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(String::from)
    };
    let rows = arr.iter().filter_map(|value| {
        let is_merged = value
            .get("state")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|state| state.eq_ignore_ascii_case("merged"));
        if !is_merged {
            return None;
        }
        let head_ref = text(value, "headRefName")?;
        let delivery = value
            .get("number")
            .and_then(serde_json::Value::as_u64)
            .map(|number| MergedPrDelivery {
                number,
                merge_sha: value
                    .get("mergeCommit")
                    .and_then(|commit| text(commit, "oid")),
                head_sha: text(value, "headRefOid"),
                base_ref: text(value, "baseRefName"),
                merged_at: text(value, "mergedAt"),
            });
        Some(MergedPrRow { head_ref, delivery })
    });
    Ok(MergedPrDeliveries::from_rows(rows, DEFAULT_PR_BASE_BRANCH))
}

/// Read one PR body for delegation evidence (Issue #3917 AC-2).
pub fn try_fetch_pr_body(repo_path: &Path, number: u64) -> Result<Option<String>> {
    try_fetch_pr_body_with(repo_path, number, run_gh_command)
}

fn try_fetch_pr_body_with<F>(repo_path: &Path, number: u64, mut run_gh: F) -> Result<Option<String>>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    let output = run_gh(repo_path, &["pr", "view", &number, "--json", "body"])?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr view body: {}",
            output.stderr.trim()
        )));
    }
    let value: serde_json::Value = serde_json::from_str(&output.stdout)
        .map_err(|error| GwtError::Other(format!("gh pr view body JSON: {error}")))?;
    Ok(value
        .get("body")
        .and_then(serde_json::Value::as_str)
        .map(String::from))
}

/// Parse `gh pr list --json headRefName,state` into the set of branches whose
/// PR state is `MERGED`.
pub fn parse_merged_pr_branches(json: &str) -> Result<std::collections::BTreeSet<String>> {
    let arr: Vec<serde_json::Value> =
        serde_json::from_str(json).map_err(|e| GwtError::Other(format!("gh pr list JSON: {e}")))?;
    let mut branches = std::collections::BTreeSet::new();
    for value in &arr {
        let merged = value
            .get("state")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|state| state.eq_ignore_ascii_case("merged"));
        if !merged {
            continue;
        }
        if let Some(branch) = value
            .get("headRefName")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            branches.insert(branch.to_string());
        }
    }
    Ok(branches)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GhCliOutput {
    pub(crate) success: bool,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

/// Authoritative remote state used to reconcile an auto-merge effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrAutoMergeRemoteState {
    Open {
        head_sha: String,
        auto_merge_requested: bool,
    },
    Merged {
        head_sha: String,
    },
    Closed {
        head_sha: String,
    },
}

/// Result of a single auto-merge mutation attempt.
///
/// `RemoteOutcomeUnknown` is deliberately distinct from `PreSubmit`: callers
/// must read the remote PR state before retrying an attempt whose process may
/// have submitted the mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoMergeMutationOutcome {
    Confirmed,
    AlreadyTargetState,
    PreSubmit(String),
    RemoteOutcomeUnknown(String),
    HeadChanged { expected: String, actual: String },
    AuthorityMismatch(String),
}

impl AutoMergeMutationOutcome {
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Confirmed | Self::AlreadyTargetState)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AutoMergeCommandError {
    PreSubmit(String),
    RemoteOutcomeUnknown(String),
}

fn fetch_pr_list_with<F>(repo_path: &Path, mut run_gh: F) -> Result<Vec<PrStatus>>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let primary = run_gh(
        repo_path,
        &[
            "pr",
            "list",
            "--json",
            "number,title,state,url,headRefName,createdAt,statusCheckRollup,mergeable,mergeStateStatus,reviewDecision",
            "--state",
            "all",
            "--limit",
            "20",
        ],
    );

    if let Ok(output) = primary {
        if output.success {
            if let Ok(prs) = parse_pr_list_json(&output.stdout) {
                return Ok(prs);
            }
        }
    }

    let rest = run_gh(
        repo_path,
        &["api", "repos/{owner}/{repo}/pulls?state=all&per_page=20"],
    )?;
    if !rest.success {
        return Err(GwtError::Git(format!(
            "gh api pulls: {}",
            rest.stderr.trim()
        )));
    }
    parse_rest_pr_list_json(&rest.stdout)
}

pub(crate) fn run_gh_command(repo_path: &Path, args: &[&str]) -> Result<GhCliOutput> {
    run_gh_command_with(repo_path, args, spawn_gh_command)
}

/// Reuse only Monitor list reads; callers of per-PR evidence stay live.
pub(crate) fn run_cached_list_command(repo_path: &Path, args: &[&str]) -> Result<GhCliOutput> {
    run_cached_list_command_with_observed_at(repo_path, args).map(|(_, output)| output)
}

/// Keep the original acquisition time when a Monitor list page is reused.
pub(crate) fn run_cached_list_command_with_observed_at(
    repo_path: &Path,
    args: &[&str],
) -> Result<(UtcTimestamp, GhCliOutput)> {
    let ttl_secs = crate::gh_rest::monitor_list_cache_ttl_secs();
    run_list_command_kept_for(repo_path, args, ttl_secs)
}

/// Ask GitHub again whatever is kept, and keep the answer for the others.
pub(crate) fn reread_list_command_with_observed_at(
    repo_path: &Path,
    args: &[&str],
) -> Result<(UtcTimestamp, GhCliOutput)> {
    run_list_command_kept_for(repo_path, args, 0)
}

fn run_list_command_kept_for(
    repo_path: &Path,
    args: &[&str],
    ttl_secs: i64,
) -> Result<(UtcTimestamp, GhCliOutput)> {
    let cache_dir = monitor_list_cache_dir(repo_path);
    let (observed_at, stdout) = crate::gh_rest::cached_list_response_at_with(
        &cache_dir,
        &args.join(" "),
        UtcTimestamp::now(),
        ttl_secs,
        || {
            let output = run_list_command(repo_path, args).map_err(|error| error.to_string())?;
            if output.success {
                Ok(output.stdout)
            } else {
                Err(output.stderr.trim().to_string())
            }
        },
    )
    .map_err(GwtError::Git)?;
    Ok((
        observed_at,
        GhCliOutput {
            success: true,
            stdout,
            stderr: String::new(),
        },
    ))
}

/// Read one list. A REST page that did not change since the last read is
/// answered without a charge (SPEC #4093 FR-003).
pub(crate) fn run_list_command(repo_path: &Path, args: &[&str]) -> Result<GhCliOutput> {
    let ["api", path] = args else {
        return run_gh_command(repo_path, args);
    };
    let reply = gwt_core::github_conditional::read_if_changed(
        &gwt_core::github_conditional::store_dir(),
        &repo_path.to_string_lossy(),
        path,
        |args| {
            run_gh_command(repo_path, args).map(|output| gwt_core::github_conditional::GhReply {
                success: output.success,
                stdout: output.stdout,
                stderr: output.stderr,
            })
        },
    )?;
    Ok(GhCliOutput {
        success: reply.success,
        stdout: gwt_core::github_conditional::response_body(&reply.stdout).to_string(),
        stderr: reply.stderr,
    })
}

fn run_gh_command_with<F>(repo_path: &Path, args: &[&str], mut spawn_gh: F) -> Result<GhCliOutput>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let command_root =
        crate::worktree::main_worktree_root(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
    spawn_gh(&command_root, args)
}

/// `owner/repo` of the project's own `origin` on github.com.
pub fn origin_github_repository(repo_path: &Path) -> Option<String> {
    let url = gwt_core::repo_hash::configured_origin_url(repo_path)?;
    let normalized = gwt_core::repo_hash::normalize_origin_url(&url);
    let slug = normalized.strip_prefix("github.com/")?;
    let (owner, repo) = slug.split_once('/')?;
    (!owner.is_empty() && !repo.is_empty() && !repo.contains('/')).then(|| slug.to_string())
}

/// Options for a `gh` call about the project at `repo_path`.
///
/// Left to itself `gh` picks a repository from the remotes and prefers one
/// named `upstream`, so in a fork a PR number would address the parent
/// project's PR. The project is its `origin`: say so on every call.
pub fn project_gh_options(
    label: impl Into<String>,
    repo_path: &Path,
) -> gwt_core::process_console::SpawnOptions {
    let options = gwt_core::process_console::SpawnOptions::new(label).current_dir(repo_path);
    match origin_github_repository(repo_path) {
        Some(repository) => options.env("GH_REPO", repository),
        None => options,
    }
}

fn spawn_gh_command(repo_path: &Path, args: &[&str]) -> Result<GhCliOutput> {
    let hub = gwt_core::process_console::global();
    let label = format!("gh {}", args.join(" "));
    let mut options = project_gh_options(label.clone(), repo_path);
    if let ["api", path, ..] = args {
        if path.contains("/pulls?") {
            options = options.github_caller(if path.contains("state=closed") {
                "pr-status.closed-pulls"
            } else if path.contains("state=open") {
                "pr-status.open-pulls"
            } else {
                "pr-status.pulls"
            });
        }
    }
    let output = gwt_core::process_console::spawn_logged_blocking(
        &hub,
        gwt_core::process_console::ProcessKind::Gh,
        "gh",
        args,
        options,
    )
    .map_err(|e| GwtError::Git(format!("{label}: {e}")))?;

    Ok(GhCliOutput {
        success: output.success(),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

fn parse_rest_pr_list_json(json: &str) -> Result<Vec<PrStatus>> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(json)
        .map_err(|e| GwtError::Other(format!("gh api pulls JSON: {e}")))?;

    Ok(arr
        .into_iter()
        .map(|v| {
            let state = if v
                .get("merged_at")
                .and_then(|value| value.as_str())
                .is_some_and(|value| !value.trim().is_empty())
            {
                PrState::Merged
            } else {
                match v.get("state").and_then(|s| s.as_str()).unwrap_or("open") {
                    "closed" => PrState::Closed,
                    "merged" => PrState::Merged,
                    _ => PrState::Open,
                }
            };
            PrStatus {
                head_ref_name: v["head"]["ref"].as_str().unwrap_or_default().to_string(),
                number: v
                    .get("number")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                title: v
                    .get("title")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .to_string(),
                state,
                url: v
                    .get("html_url")
                    .or_else(|| v.get("url"))
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_string(),
                created_at: parse_github_timestamp(
                    v.get("created_at").and_then(|value| value.as_str()),
                ),
                ci_status: "UNKNOWN".to_string(),
                mergeable: "UNKNOWN".to_string(),
                merge_state_status: "UNKNOWN".to_string(),
                review_status: "UNKNOWN".to_string(),
                check_counts: None,
            }
        })
        .collect())
}

// ── Extended PR check report ──

/// PR status check states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CiStatus {
    Passing,
    Failing,
    Pending,
    Unknown,
}

/// Merge readiness states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeStatus {
    Ready,
    Behind,
    Blocked,
    Conflicts,
    Unknown,
}

/// Review states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewStatus {
    Approved,
    ChangesRequested,
    Pending,
    Unknown,
}

/// Extended PR status report.
#[derive(Debug, Clone)]
pub struct PrCheckReport {
    pub ci: CiStatus,
    pub merge: MergeStatus,
    pub review: ReviewStatus,
    pub summary: String,
}

/// Generate an extended PR status report by inspecting the repository.
///
/// Runs `gh pr view` to gather CI, merge, and review states. Falls back
/// to `Unknown` states when `gh` is unavailable or the repo has no open PR.
pub fn pr_check_report(repo_path: &Path) -> Result<PrCheckReport> {
    let hub = gwt_core::process_console::global();
    let output = gwt_core::process_console::spawn_logged_blocking(
        &hub,
        gwt_core::process_console::ProcessKind::Gh,
        "gh",
        &[
            "pr",
            "view",
            "--json",
            "statusCheckRollup,mergeable,mergeStateStatus,reviewDecision,state,title",
        ],
        project_gh_options("gh pr view --json", repo_path),
    )
    .map_err(|e| GwtError::Git(format!("gh pr view: {e}")))?;

    if !output.success() {
        return Ok(PrCheckReport {
            ci: CiStatus::Unknown,
            merge: MergeStatus::Unknown,
            review: ReviewStatus::Unknown,
            summary: format!("No open PR or gh error: {}", output.stderr.trim()),
        });
    }

    parse_pr_check_report_json(&output.stdout)
}

/// Parse `gh pr view --json` output into an extended PR check report.
pub fn parse_pr_check_report_json(json: &str) -> Result<PrCheckReport> {
    let json: serde_json::Value =
        serde_json::from_str(json).map_err(|e| GwtError::Other(format!("gh pr view JSON: {e}")))?;

    let ci = ci_from_rollup(json.get("statusCheckRollup"));

    let mergeable = json
        .get("mergeable")
        .and_then(|v| v.as_str())
        .unwrap_or("UNKNOWN");
    let merge_state_status = json
        .get("mergeStateStatus")
        .and_then(|v| v.as_str())
        .unwrap_or("UNKNOWN");
    let merge = match effective_merge_status_label(mergeable, merge_state_status) {
        "MERGEABLE" => MergeStatus::Ready,
        "BEHIND" => MergeStatus::Behind,
        "CONFLICTING" | "DIRTY" => MergeStatus::Conflicts,
        "UNKNOWN" => MergeStatus::Unknown,
        _ => MergeStatus::Blocked,
    };

    let review = match json.get("reviewDecision").and_then(|v| v.as_str()) {
        Some("APPROVED") => ReviewStatus::Approved,
        Some("CHANGES_REQUESTED") => ReviewStatus::ChangesRequested,
        Some("REVIEW_REQUIRED") => ReviewStatus::Pending,
        _ => ReviewStatus::Unknown,
    };

    let title = json
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("(untitled)");

    let summary = format!("PR: {title} | CI: {ci:?} | Merge: {merge:?} | Review: {review:?}");

    Ok(PrCheckReport {
        ci,
        merge,
        review,
        summary,
    })
}

// ---------------------------------------------------------------------------
// SPEC #3200 — gate-input adapters for the autonomous strong gate.
//
// These feed the PURE gate functions (classify_ci_rollup / build_review_prompt /
// evaluate_autonomous_gate). They are FAIL-CLOSED: a missing PR, a gh failure,
// or unparseable output yields `None`/empty so the gate treats the input as
// unavailable rather than as a pass.
// ---------------------------------------------------------------------------

/// Parse `gh pr list --head <branch> --json number` into the open PR number for
/// that work branch. Returns the highest number when several exist (the most
/// recent reopen). `None` when the array is empty or unparseable.
pub fn parse_open_pr_number(json: &str) -> Option<u64> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
    arr.iter()
        .filter_map(|value| value.get("number").and_then(serde_json::Value::as_u64))
        .max()
}

/// Parse `gh pr view <n> --json headRefOid` into the PR head SHA. `None` when
/// absent/empty/unparseable.
pub fn parse_pr_head_sha(json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    value
        .get("headRefOid")
        .and_then(serde_json::Value::as_str)
        .filter(|sha| !sha.trim().is_empty())
        .map(str::to_string)
}

/// Extract the `statusCheckRollup` array (as a JSON string) from a
/// `gh pr view <n> --json statusCheckRollup` body, ready to hand to
/// `classify_ci_rollup`. A missing/null rollup becomes `"[]"` (which the
/// classifier treats as no checks → vacuous → fail-closed). Superseded
/// cancelled runs are left out, as in [`check_counts_from_rollup`].
pub fn extract_status_check_rollup(json: &str) -> String {
    let mut parsed: Option<serde_json::Value> = serde_json::from_str(json).ok();
    match parsed
        .as_mut()
        .and_then(|value| value.get_mut("statusCheckRollup"))
    {
        Some(rollup) if rollup.is_array() => {
            remove_superseded_cancellations(rollup);
            rollup.to_string()
        }
        _ => "[]".to_string(),
    }
}

/// Find the open PR number for a work `branch` (fail-closed `Option`).
pub fn fetch_open_pr_number_for_branch(repo_path: &Path, branch: &str) -> Option<u64> {
    try_fetch_open_pr_number_for_branch(repo_path, branch)
        .ok()
        .flatten()
}

/// Checked variant used by scan transactions that must preserve transport and
/// deadline failures instead of conflating them with "no open PR".
pub fn try_fetch_open_pr_number_for_branch(repo_path: &Path, branch: &str) -> Result<Option<u64>> {
    try_fetch_open_pr_number_for_branch_with(repo_path, branch, run_gh_command)
}

fn try_fetch_open_pr_number_for_branch_with<F>(
    repo_path: &Path,
    branch: &str,
    mut run_gh: F,
) -> Result<Option<u64>>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let output = run_gh(
        repo_path,
        &[
            "pr", "list", "--head", branch, "--state", "open", "--json", "number",
        ],
    )?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr list open branch: {}",
            output.stderr.trim()
        )));
    }
    let _: Vec<serde_json::Value> = serde_json::from_str(&output.stdout)
        .map_err(|error| GwtError::Other(format!("gh pr list open branch JSON: {error}")))?;
    Ok(parse_open_pr_number(&output.stdout))
}

/// Issue #3963 AC-2: every open PR's number keyed by its head branch, read in
/// ONE `gh pr list` call so the open-PR readback costs the same for one
/// in-flight candidate as for a queue-scale set. When a branch has several open
/// PRs the highest number wins (the most recent reopen), matching
/// [`parse_open_pr_number`]. Checked like the per-branch readback: a runner
/// failure, a failed `gh` exit, or unparseable output is an error, never
/// "no open PRs".
pub fn try_fetch_open_pr_numbers_by_branch(
    repo_path: &Path,
) -> Result<std::collections::HashMap<String, u64>> {
    try_fetch_open_pr_numbers_by_branch_with(repo_path, run_gh_command)
}

/// Monitor discovery may lag one cache TTL; deletion guards use the live entry.
pub fn try_fetch_open_pr_numbers_by_branch_for_monitor(
    repo_path: &Path,
) -> Result<std::collections::HashMap<String, u64>> {
    try_fetch_open_pr_numbers_by_branch_with(repo_path, run_cached_list_command)
}

fn try_fetch_open_pr_numbers_by_branch_with<F>(
    repo_path: &Path,
    run_gh: F,
) -> Result<std::collections::HashMap<String, u64>>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    Ok(open_pr_numbers_by_branch(&try_fetch_open_pr_rows_with(
        repo_path, run_gh,
    )?))
}

/// Issue #7697: the open-PR inventory with the auto-merge state of each row.
///
/// `auto_merge_requested` holds the numbers whose REST row carries a non-null
/// `auto_merge`, so a scan can tell that something armed a PR without a
/// request per candidate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenPrInventory {
    pub numbers_by_branch: std::collections::HashMap<String, u64>,
    pub auto_merge_requested: std::collections::BTreeSet<u64>,
    /// Issue #8041: every open PR's head, for the review check published on it.
    pub heads: Vec<OpenPrHead>,
}

/// One open PR's head as the inventory read reported it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenPrHead {
    pub number: u64,
    pub head_ref: String,
    pub head_sha: String,
    /// `owner/repo` the head branch is in. Empty when GitHub named none, as
    /// for a deleted fork.
    pub head_repo: String,
    pub base_ref: String,
    /// The Issues of this repository that the body says it closes. A claim of
    /// whoever wrote the body, never a proof of whose pull request this is.
    pub closes: Vec<u64>,
}

fn open_pr_heads(rows: &[serde_json::Value]) -> Vec<OpenPrHead> {
    rows.iter()
        .filter_map(|row| {
            let text = |key: &str| {
                row["head"][key]
                    .as_str()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            };
            let named = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
            Some(OpenPrHead {
                number: row["number"].as_u64()?,
                head_ref: text("ref")?,
                head_sha: text("sha")?,
                head_repo: named(&row["head"]["repo"]["full_name"]),
                base_ref: named(&row["base"]["ref"]),
                closes: crate::release_status::closing_issue_numbers(
                    row["body"].as_str().unwrap_or_default(),
                    row["base"]["repo"]["full_name"].as_str().unwrap_or_default(),
                ),
            })
        })
        .collect()
}

const OPEN_PULLS_ENDPOINT: &str = "repos/{owner}/{repo}/pulls?state=open";

/// gwt opened a pull request itself. A scan keeps the list of open ones for up
/// to ten minutes, and the review of the new one would wait for its end.
pub fn forget_open_pr_list(repo_path: &Path) {
    let page = crate::gh_rest::page_endpoint(OPEN_PULLS_ENDPOINT, 1);
    crate::gh_rest::forget_list_response(
        &monitor_list_cache_dir(repo_path),
        &["api", &page, "--include"].join(" "),
    );
}

fn monitor_list_cache_dir(repo_path: &Path) -> std::path::PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(repo_path).join("rest-list-pages")
}

/// [`try_fetch_open_pr_numbers_by_branch_for_monitor`] plus the auto-merge
/// state, from the same single read.
pub fn try_fetch_open_pr_inventory_for_monitor(repo_path: &Path) -> Result<OpenPrInventory> {
    try_fetch_open_pr_inventory_with(repo_path, run_cached_list_command)
}

/// The same after a pull request turned out to have left the kept list.
pub fn reread_open_pr_inventory_for_monitor(repo_path: &Path) -> Result<OpenPrInventory> {
    try_fetch_open_pr_inventory_with(repo_path, |repo_path, args| {
        reread_list_command_with_observed_at(repo_path, args).map(|(_, output)| output)
    })
}

fn try_fetch_open_pr_inventory_with<F>(repo_path: &Path, run_gh: F) -> Result<OpenPrInventory>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let rows = try_fetch_open_pr_rows_with(repo_path, run_gh)?;
    Ok(OpenPrInventory {
        numbers_by_branch: open_pr_numbers_by_branch(&rows),
        heads: open_pr_heads(&rows),
        auto_merge_requested: rows
            .iter()
            .filter(|row| row.get("auto_merge").is_some_and(|value| !value.is_null()))
            .filter_map(|row| row.get("number").and_then(serde_json::Value::as_u64))
            .collect(),
    })
}

fn try_fetch_open_pr_rows_with<F>(repo_path: &Path, mut run_gh: F) -> Result<Vec<serde_json::Value>>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    // SPEC #4093 FR-002: the inventory is a paged REST read (`core` budget,
    // one request per 100 rows), never `gh pr list` (GraphQL).
    let pages = crate::gh_rest::read_pages_with(OPEN_PULLS_ENDPOINT, |path| {
        let output =
            run_gh(repo_path, &["api", path, "--include"]).map_err(|error| error.to_string())?;
        if output.success {
            Ok(output.stdout)
        } else {
            Err(output.stderr.trim().to_string())
        }
    })
    .map_err(|error| GwtError::Git(format!("gh api pulls open inventory: {error}")))?;
    Ok(pages.rows)
}

fn open_pr_numbers_by_branch(rows: &[serde_json::Value]) -> std::collections::HashMap<String, u64> {
    let mut index = std::collections::HashMap::new();
    for value in rows {
        let Some(branch) = value
            .get("head")
            .and_then(|head| head.get("ref"))
            .or_else(|| value.get("headRefName"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let Some(number) = value.get("number").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let best = index.entry(branch.to_string()).or_insert(number);
        if *best < number {
            *best = number;
        }
    }
    index
}

#[cfg(test)]
fn fetch_open_pr_number_for_branch_with<F>(repo_path: &Path, branch: &str, run_gh: F) -> Option<u64>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    try_fetch_open_pr_number_for_branch_with(repo_path, branch, run_gh)
        .ok()
        .flatten()
}

/// Fetch a PR's head SHA — the SHA the gate binds the review/merge to
/// (fail-closed `Option`).
pub fn fetch_pr_head_sha(repo_path: &Path, number: u64) -> Option<String> {
    try_fetch_pr_head_sha(repo_path, number).ok().flatten()
}

/// Checked variant used by deadline-integral scans.
pub fn try_fetch_pr_head_sha(repo_path: &Path, number: u64) -> Result<Option<String>> {
    try_fetch_pr_head_sha_with(repo_path, number, run_gh_command)
}

/// Discovery for a held review reuses the same open-pulls pages as the
/// Monitor inventory. Explicit scans stay live. Actual review dispatch must
/// still use [`try_fetch_pr_head_sha`] rather than this bounded discovery.
pub fn try_fetch_pr_head_sha_for_monitor(repo_path: &Path, number: u64) -> Result<Option<String>> {
    if crate::gh_rest::monitor_read_max_age_secs().is_none() {
        return try_fetch_pr_head_sha(repo_path, number);
    }
    let rows = try_fetch_open_pr_rows_with(repo_path, run_cached_list_command)?;
    Ok(rows
        .iter()
        .find(|row| row.get("number").and_then(serde_json::Value::as_u64) == Some(number))
        .and_then(|row| row.pointer("/head/sha"))
        .and_then(serde_json::Value::as_str)
        .filter(|sha| !sha.trim().is_empty())
        .map(str::to_string))
}

/// Fresh lifecycle evidence for Issues' launch decision, without
/// the completion gate's review-thread and body hydration.
pub fn try_fetch_pr_lifecycle_for_monitor(
    repo_path: &Path,
    number: u64,
) -> Result<(PrState, PrInventoryItem)> {
    try_fetch_pr_lifecycle_for_monitor_with(repo_path, number, run_gh_command)
}

fn try_fetch_pr_lifecycle_for_monitor_with<F>(
    repo_path: &Path,
    number: u64,
    mut run_gh: F,
) -> Result<(PrState, PrInventoryItem)>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number_arg = number.to_string();
    let fields = "number,title,url,state,isDraft,headRefName,baseRefName,mergeable,mergeStateStatus,statusCheckRollup,autoMergeRequest";
    let output = run_gh(repo_path, &["pr", "view", &number_arg, "--json", fields])?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr view {number}: {}",
            output.stderr.trim()
        )));
    }
    let mut value: serde_json::Value = serde_json::from_str(&output.stdout)
        .map_err(|error| GwtError::Other(format!("gh pr view {number} JSON: {error}")))?;
    let state = match value.get("state").and_then(serde_json::Value::as_str) {
        Some("OPEN") => PrState::Open,
        Some("CLOSED") => PrState::Closed,
        Some("MERGED") => PrState::Merged,
        _ => return Err(GwtError::Other("PR state is unknown".into())),
    };
    if value.get("number").and_then(serde_json::Value::as_u64) != Some(number)
        || value
            .get("isDraft")
            .and_then(serde_json::Value::as_bool)
            .is_none()
        || [
            "headRefName",
            "baseRefName",
            "mergeable",
            "mergeStateStatus",
        ]
        .iter()
        .any(|field| {
            value
                .get(field)
                .and_then(serde_json::Value::as_str)
                .is_none_or(str::is_empty)
        })
        || (state == PrState::Open
            && value
                .get("statusCheckRollup")
                .and_then(serde_json::Value::as_array)
                .is_none())
    {
        return Err(GwtError::Other(
            "PR identity, Draft status or checks are unknown".into(),
        ));
    }
    let now = UtcTimestamp::now();
    let options = PrInventoryOptions::default();
    let mut inventory = inventory_item_from_value(&value, now, &options)?;
    // A non-strict base makes failed CI actionable even while BEHIND. Other
    // classes do not need another read for the monitor's launch decision.
    if state == PrState::Open
        && inventory.lifecycle == PrLifecycleClass::Behind.as_str()
        && inventory.ci_status.eq_ignore_ascii_case("FAILURE")
    {
        probe_merge_queue(
            repo_path,
            std::slice::from_mut(&mut value),
            &BudgetLedger::global(),
            now,
            &mut run_gh,
        );
        inventory = inventory_item_from_value(&value, now, &options)?;
    }
    Ok((state, inventory))
}

/// Fresh, targeted completion evidence. This never reads the PM inventory
/// cache: a completion decision must describe the current PR head and gates.
#[derive(Debug, Clone)]
pub struct PrCompletionSnapshot {
    pub state: PrState,
    pub head_sha: String,
    pub inventory: PrInventoryItem,
}

/// Delivery facts for a future active-launch watch (SPEC #3431 T235).
/// These observations never authorize completion, cleanup or a retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrDeliveryStatus {
    Merged,
    ClosedUnmerged,
    /// No observed recovery reason; includes running CI, not Ready approval.
    Waiting,
    RecoveryRequired(&'static str),
    Unknown(&'static str),
}

impl PrCompletionSnapshot {
    /// Classify fresh facts without applying completion/promotion predicates.
    /// Known blockers outrank incomplete or pending observations. Callers must
    /// still bind this snapshot to their exact launch and lifecycle authority.
    pub fn delivery_status(&self) -> PrDeliveryStatus {
        use PrDeliveryStatus::{RecoveryRequired, Unknown, Waiting};
        match self.state {
            PrState::Merged => return PrDeliveryStatus::Merged,
            PrState::Closed => return PrDeliveryStatus::ClosedUnmerged,
            PrState::Open => {}
        }
        let item = &self.inventory;
        if item.check_counts.is_some_and(|counts| counts.failure > 0) {
            return RecoveryRequired("checks_failing");
        }
        if item.review_status.eq_ignore_ascii_case("CHANGES_REQUESTED") {
            return RecoveryRequired("changes_requested");
        }
        if item
            .unresolved_review_threads
            .is_some_and(|count| count > 0)
        {
            return RecoveryRequired("unresolved_review_threads");
        }
        if item.mergeable.eq_ignore_ascii_case("CONFLICTING")
            || item.merge_state_status.eq_ignore_ascii_case("DIRTY")
        {
            return RecoveryRequired("merge_conflict");
        }
        if item.merge_state_status.eq_ignore_ascii_case("BEHIND")
            && item.required_status_checks_strict != Some(false)
            && !merge_queue_owns_base_sync(&item.fields())
        {
            return RecoveryRequired("behind_base");
        }
        if item.check_counts.is_none_or(|counts| counts.total == 0) {
            return Unknown("checks_unknown");
        }
        if item.unresolved_review_threads.is_none() {
            return Unknown("review_threads_unknown");
        }
        if !item.mergeable.eq_ignore_ascii_case("MERGEABLE")
            || item.merge_state_status.is_empty()
            || item.merge_state_status.eq_ignore_ascii_case("UNKNOWN")
        {
            return Unknown("mergeability_unknown");
        }
        Waiting
    }
}

pub fn fetch_pr_completion_snapshot(repo_path: &Path, number: u64) -> Result<PrCompletionSnapshot> {
    fetch_pr_completion_snapshot_with(None, repo_path, number, run_gh_command)
}

/// Fresh evidence for a fully qualified `github.com/owner/repo`, independent
/// of gh's default remote and ambient repository/host environment overrides.
pub fn fetch_pr_completion_snapshot_in_repository(
    repo_path: &Path,
    repository: &str,
    number: u64,
) -> Result<PrCompletionSnapshot> {
    fetch_pr_completion_snapshot_with(Some(repository), repo_path, number, run_gh_command)
}

fn pinned_pr_command_args(repository: Option<&str>, args: &[&str]) -> Vec<String> {
    let is_api = args.first() == Some(&"api");
    let mut args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    if let Some(repository) = repository {
        if is_api {
            let mut parts = repository.split('/');
            let _host = parts.next();
            let owner = parts.next().unwrap_or_default();
            let repo = parts.next().unwrap_or_default();
            // gh substitutes these exact fields from its default repository,
            // even with --hostname set. Pin only the named field arguments.
            for arg in &mut args {
                if arg == "owner={owner}" {
                    *arg = format!("owner={owner}");
                } else if arg == "repo={repo}" {
                    *arg = format!("repo={repo}");
                }
            }
            args.extend(["--hostname".into(), "github.com".into()]);
        } else {
            args.extend(["--repo".into(), repository.into()]);
        }
    }
    args
}

/// GitHub can return concurrent workflow attempts together for the same head.
fn remove_superseded_cancellations(rollup: &mut serde_json::Value) {
    fn check_run(node: &serde_json::Value) -> Option<((&str, &str), UtcTimestamp)> {
        if node.get("__typename")?.as_str()? != "CheckRun" {
            return None;
        }
        let workflow = node.get("workflowName")?.as_str()?;
        let name = node.get("name")?.as_str()?;
        let started_at = parse_github_timestamp(node.get("startedAt")?.as_str())?;
        (!workflow.is_empty() && !name.is_empty()).then_some(((workflow, name), started_at))
    }

    let Some(checks) = rollup.as_array_mut() else {
        return;
    };
    let mut latest = BTreeMap::<_, UtcTimestamp>::new();
    for (key, started_at) in checks.iter().filter_map(check_run) {
        latest
            .entry(key)
            .and_modify(|previous| *previous = (*previous).max(started_at))
            .or_insert(started_at);
    }
    let mut keep = checks
        .iter()
        .map(|node| {
            node.get("conclusion").and_then(serde_json::Value::as_str) != Some("CANCELLED")
                || check_run(node).is_none_or(|(key, started_at)| latest[&key] == started_at)
        })
        .collect::<Vec<_>>()
        .into_iter();
    checks.retain(|_| keep.next().unwrap_or(true));
}

fn fetch_pr_completion_snapshot_with<F>(
    repository: Option<&str>,
    repo_path: &Path,
    number: u64,
    run_gh: F,
) -> Result<PrCompletionSnapshot>
where
    F: Fn(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let run_gh = |path: &Path, args: &[&str]| {
        let args = pinned_pr_command_args(repository, args);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        run_gh(path, &args)
    };
    let number_arg = number.to_string();
    let fields = "number,title,url,state,isDraft,headRefName,headRefOid,isCrossRepository,baseRefName,createdAt,updatedAt,mergeable,mergeStateStatus,statusCheckRollup,reviewDecision,autoMergeRequest,body";
    let output = run_gh(repo_path, &["pr", "view", &number_arg, "--json", fields])?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr view {number}: {}",
            output.stderr.trim()
        )));
    }
    let mut value: serde_json::Value = serde_json::from_str(&output.stdout)
        .map_err(|error| GwtError::Other(format!("gh pr view {number} JSON: {error}")))?;
    let head_sha = value
        .get("headRefOid")
        .and_then(serde_json::Value::as_str)
        .filter(|head| !head.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| GwtError::Other("PR head SHA is unknown".into()))?;
    if value.get("number").and_then(serde_json::Value::as_u64) != Some(number)
        || value
            .get("isDraft")
            .and_then(serde_json::Value::as_bool)
            .is_none()
        || !matches!(
            value.get("state").and_then(serde_json::Value::as_str),
            Some("OPEN" | "CLOSED" | "MERGED")
        )
        || value
            .get("headRefName")
            .and_then(serde_json::Value::as_str)
            .is_none_or(str::is_empty)
    {
        return Err(GwtError::Other(
            "PR identity, state or Draft status is unknown".into(),
        ));
    }
    let state = parse_pr_status_json(&output.stdout)?.state;
    let now = UtcTimestamp::now();
    if state == PrState::Open {
        if let Some(rollup) = value.get_mut("statusCheckRollup") {
            remove_superseded_cancellations(rollup);
        }
        let url = value
            .get("url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if let Some(review) = probe_completion_review_state(repo_path, url, number, &run_gh) {
            value[GWT_REVIEW_STATE_KEY] =
                serde_json::to_value(review).map_err(|error| GwtError::Other(error.to_string()))?;
        }
        probe_merge_queue(
            repo_path,
            std::slice::from_mut(&mut value),
            &BudgetLedger::global(),
            now,
            &mut |path, args| run_gh(path, args),
        );
    }
    Ok(PrCompletionSnapshot {
        state,
        head_sha,
        inventory: inventory_item_from_value(&value, now, &PrInventoryOptions::default())?,
    })
}

fn try_fetch_pr_head_sha_with<F>(
    repo_path: &Path,
    number: u64,
    mut run_gh: F,
) -> Result<Option<String>>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    let output = run_gh(repo_path, &["pr", "view", &number, "--json", "headRefOid"])?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr view headRefOid: {}",
            output.stderr.trim()
        )));
    }
    let _: serde_json::Value = serde_json::from_str(&output.stdout)
        .map_err(|error| GwtError::Other(format!("gh pr view headRefOid JSON: {error}")))?;
    Ok(parse_pr_head_sha(&output.stdout))
}

/// Fetch a PR's `statusCheckRollup` array JSON (fail-closed: `"[]"` on any
/// failure so the gate treats CI as vacuous, never a pass).
pub fn fetch_pr_status_check_rollup(repo_path: &Path, number: u64) -> String {
    try_fetch_pr_status_check_rollup(repo_path, number).unwrap_or_else(|_| "[]".to_string())
}

/// Checked variant used by deadline-integral scans.
pub fn try_fetch_pr_status_check_rollup(repo_path: &Path, number: u64) -> Result<String> {
    try_fetch_pr_status_check_rollup_with(repo_path, number, run_gh_command)
}

fn try_fetch_pr_status_check_rollup_with<F>(
    repo_path: &Path,
    number: u64,
    mut run_gh: F,
) -> Result<String>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    let output = run_gh(
        repo_path,
        &["pr", "view", &number, "--json", "statusCheckRollup"],
    )?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr view statusCheckRollup: {}",
            output.stderr.trim()
        )));
    }
    let _: serde_json::Value = serde_json::from_str(&output.stdout)
        .map_err(|error| GwtError::Other(format!("gh pr view statusCheckRollup JSON: {error}")))?;
    Ok(extract_status_check_rollup(&output.stdout))
}

#[cfg(test)]
fn fetch_pr_status_check_rollup_with<F>(repo_path: &Path, number: u64, run_gh: F) -> String
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    try_fetch_pr_status_check_rollup_with(repo_path, number, run_gh)
        .unwrap_or_else(|_| "[]".to_string())
}

/// Checked variant used by deadline-integral scans.
pub fn try_fetch_pr_diff(
    repo_path: &Path,
    number: u64,
    max_bytes: usize,
) -> Result<Option<String>> {
    try_fetch_pr_diff_with(repo_path, number, max_bytes, run_gh_command)
}

pub fn try_fetch_pr_diff_in_repository(
    repo_path: &Path,
    repository: &str,
    number: u64,
    max_bytes: usize,
) -> Result<Option<String>> {
    try_fetch_pr_diff_with(repo_path, number, max_bytes, |path, args| {
        let args = pinned_pr_command_args(Some(repository), args);
        run_gh_command(path, &args.iter().map(String::as_str).collect::<Vec<_>>())
    })
}

fn try_fetch_pr_diff_with<F>(
    repo_path: &Path,
    number: u64,
    max_bytes: usize,
    mut run_gh: F,
) -> Result<Option<String>>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    let output = run_gh(repo_path, &["pr", "diff", &number])?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr diff: {}",
            output.stderr.trim()
        )));
    }
    Ok(Some(truncate_diff(&output.stdout, max_bytes)))
}

#[cfg(test)]
fn fetch_pr_diff_with<F>(
    repo_path: &Path,
    number: u64,
    max_bytes: usize,
    run_gh: F,
) -> Option<String>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    try_fetch_pr_diff_with(repo_path, number, max_bytes, run_gh)
        .ok()
        .flatten()
}

/// Issue #7300: `gh pr diff` answers HTTP 406 for a pull request that changes
/// more than 300 files. That is a property of the head, not an outage, so a
/// retry of the same call can never succeed.
pub fn pr_diff_exceeds_github_limit(detail: &str) -> bool {
    detail.contains("HTTP 406")
        && (detail.contains("maximum number of files") || detail.contains("too_large"))
}

/// Issue #7300: the diff of a pull request too large for `gh pr diff`, rebuilt
/// from the paged pull-request files API (`core` budget, 100 files a request).
/// The read stops at the shared page cap and says so in the text, so a reader
/// never mistakes a capped listing for the whole change.
pub fn try_fetch_pr_files_diff(repo_path: &Path, number: u64, max_bytes: usize) -> Result<String> {
    try_fetch_pr_files_diff_with(repo_path, number, max_bytes, run_gh_command)
}

fn try_fetch_pr_files_diff_with<F>(
    repo_path: &Path,
    number: u64,
    max_bytes: usize,
    mut run_gh: F,
) -> Result<String>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let endpoint = format!("repos/{{owner}}/{{repo}}/pulls/{number}/files");
    let pages = crate::gh_rest::read_pages_with(&endpoint, |path| {
        let output =
            run_gh(repo_path, &["api", path, "--include"]).map_err(|error| error.to_string())?;
        if output.success {
            Ok(output.stdout)
        } else {
            Err(output.stderr.trim().to_string())
        }
    })
    .map_err(|error| GwtError::Git(format!("gh api pulls files: {error}")))?;
    let text = |file: &serde_json::Value, key: &str| {
        file.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let mut diff = String::new();
    for file in &pages.rows {
        let name = text(file, "filename");
        let previous = match text(file, "previous_filename") {
            previous if previous.is_empty() => name.clone(),
            previous => previous,
        };
        diff.push_str(&format!(
            "diff --git a/{previous} b/{name}\n# status: {}\n",
            text(file, "status")
        ));
        match text(file, "patch") {
            patch if patch.is_empty() => diff.push_str("# patch not provided by GitHub\n"),
            patch => {
                diff.push_str(&patch);
                diff.push('\n');
            }
        }
    }
    if pages.capped {
        diff.push_str(&format!(
            "... [file list capped at {} files] ...\n",
            pages.rows.len()
        ));
    }
    Ok(truncate_diff(&diff, max_bytes))
}

fn truncate_diff(diff: &str, max_bytes: usize) -> String {
    if diff.len() <= max_bytes {
        return diff.to_string();
    }
    // Truncate on a char boundary to keep valid UTF-8.
    let mut end = max_bytes;
    while end > 0 && !diff.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n... [diff truncated at {max_bytes} bytes] ...",
        &diff[..end]
    )
}

/// SPEC #3200: arm auto-merge for an autonomous PR. This is the IRREVERSIBLE
/// action — callers MUST have run the strong gate first. Uses GitHub's native
/// `--auto` so the merge only proceeds once branch-protection's required checks
/// pass (a second, GitHub-enforced layer behind our gate). Returns `false` on
/// any gh failure (fail-closed: never report a merge armed when it was not).
///
/// `reviewed_head_sha` binds the arm to the exact head the gate reviewed via
/// `--match-head-commit`: if the PR head advances between review and merge,
/// GitHub REFUSES to merge the unreviewed commit. This is prevention at the
/// merge boundary (vs the post-merge layer-4 detection), closing the
/// review→merge TOCTOU window.
pub fn merge_pr_auto(repo_path: &Path, number: u64, reviewed_head_sha: &str) -> bool {
    merge_pr_auto_with(repo_path, number, reviewed_head_sha, run_gh_command)
}

/// Fetch the fields needed to reconcile an auto-merge effect after an
/// ambiguous attempt or daemon restart.
pub fn fetch_pr_auto_merge_remote_state(
    repo_path: &Path,
    number: u64,
) -> Option<PrAutoMergeRemoteState> {
    fetch_pr_auto_merge_remote_state_with(None, repo_path, number, run_gh_command)
}

/// Read reconciliation state from the same explicit repository as the grant.
pub fn fetch_pr_auto_merge_remote_state_in_repository(
    repo_path: &Path,
    repository: &str,
    number: u64,
) -> Option<PrAutoMergeRemoteState> {
    fetch_pr_auto_merge_remote_state_with(Some(repository), repo_path, number, run_gh_command)
}

fn fetch_pr_auto_merge_remote_state_with<F>(
    repository: Option<&str>,
    repo_path: &Path,
    number: u64,
    mut run_gh: F,
) -> Option<PrAutoMergeRemoteState>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    let args = pinned_pr_command_args(
        repository,
        &[
            "pr",
            "view",
            &number,
            "--json",
            "state,headRefOid,autoMergeRequest,mergeCommit",
        ],
    );
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run_gh(repo_path, &args).ok()?;
    if !output.success {
        return None;
    }
    parse_pr_auto_merge_remote_state(&output.stdout)
}

/// Parse an authoritative `gh pr view` response for auto-merge reconciliation.
pub fn parse_pr_auto_merge_remote_state(json: &str) -> Option<PrAutoMergeRemoteState> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let head_sha = value
        .get("headRefOid")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|sha| !sha.is_empty())?
        .to_string();
    let state = value.get("state").and_then(serde_json::Value::as_str)?;

    if state.eq_ignore_ascii_case("open") {
        Some(PrAutoMergeRemoteState::Open {
            head_sha,
            auto_merge_requested: value
                .get("autoMergeRequest")
                .is_some_and(|request| !request.is_null()),
        })
    } else if state.eq_ignore_ascii_case("merged") {
        Some(PrAutoMergeRemoteState::Merged { head_sha })
    } else if state.eq_ignore_ascii_case("closed") {
        Some(PrAutoMergeRemoteState::Closed { head_sha })
    } else {
        None
    }
}

/// Arm auto-merge only when the current remote HEAD still matches the SHA that
/// passed review. The caller supplies a fresh remote readback so retries can
/// first distinguish an already-applied target state.
pub fn arm_pr_auto_merge(
    repo_path: &Path,
    number: u64,
    reviewed_head_sha: &str,
    remote: &PrAutoMergeRemoteState,
) -> AutoMergeMutationOutcome {
    arm_pr_auto_merge_with(
        None,
        repo_path,
        number,
        reviewed_head_sha,
        remote,
        run_auto_merge_command,
    )
}

/// Arm the reviewed head in a fully qualified `github.com/owner/repo`.
pub fn arm_pr_auto_merge_in_repository(
    repo_path: &Path,
    repository: &str,
    number: u64,
    reviewed_head_sha: &str,
    remote: &PrAutoMergeRemoteState,
) -> AutoMergeMutationOutcome {
    arm_pr_auto_merge_with(
        Some(repository),
        repo_path,
        number,
        reviewed_head_sha,
        remote,
        run_auto_merge_command,
    )
}

fn arm_pr_auto_merge_with<F>(
    repository: Option<&str>,
    repo_path: &Path,
    number: u64,
    reviewed_head_sha: &str,
    remote: &PrAutoMergeRemoteState,
    mut run_gh: F,
) -> AutoMergeMutationOutcome
where
    F: FnMut(&Path, &[&str]) -> std::result::Result<GhCliOutput, AutoMergeCommandError>,
{
    let (head_sha, auto_merge_requested) = match remote {
        PrAutoMergeRemoteState::Open {
            head_sha,
            auto_merge_requested,
        } => (head_sha, *auto_merge_requested),
        PrAutoMergeRemoteState::Merged { head_sha } => {
            if head_sha != reviewed_head_sha {
                return AutoMergeMutationOutcome::HeadChanged {
                    expected: reviewed_head_sha.to_string(),
                    actual: head_sha.clone(),
                };
            }
            return AutoMergeMutationOutcome::AlreadyTargetState;
        }
        PrAutoMergeRemoteState::Closed { .. } => {
            return AutoMergeMutationOutcome::AuthorityMismatch(
                "pull request is closed".to_string(),
            );
        }
    };
    if head_sha != reviewed_head_sha {
        return AutoMergeMutationOutcome::HeadChanged {
            expected: reviewed_head_sha.to_string(),
            actual: head_sha.clone(),
        };
    }
    if auto_merge_requested {
        return AutoMergeMutationOutcome::AlreadyTargetState;
    }

    let method = permitted_auto_merge_method(repository, repo_path, &mut run_gh);
    let number = number.to_string();
    let args = pinned_pr_command_args(
        repository,
        &[
            "pr",
            "merge",
            &number,
            "--auto",
            method,
            "--match-head-commit",
            reviewed_head_sha,
        ],
    );
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    classify_auto_merge_command(run_gh(repo_path, &args))
}

/// Issue #7697: the merge method flag for an auto-merge arm.
///
/// A repository that forbids squash merges rejects `--squash`, so the arm
/// reads which methods the repository allows and takes the first of squash,
/// merge commit, rebase. An unreadable setting keeps the squash default; the
/// read is not a mutation, so its failure never becomes the arm's outcome.
fn permitted_auto_merge_method<F>(
    repository: Option<&str>,
    repo_path: &Path,
    run_gh: &mut F,
) -> &'static str
where
    F: FnMut(&Path, &[&str]) -> std::result::Result<GhCliOutput, AutoMergeCommandError>,
{
    let pinned = repository.and_then(|repository| repository.split_once('/'));
    let path = pinned.map_or_else(
        || "repos/{owner}/{repo}".to_string(),
        |(_host, slug)| format!("repos/{slug}"),
    );
    let mut args = vec!["api", path.as_str()];
    if pinned.is_some() {
        args.extend(["--hostname", "github.com"]);
    }
    let settings = run_gh(repo_path, &args)
        .ok()
        .filter(|output| output.success)
        .and_then(|output| serde_json::from_str::<serde_json::Value>(&output.stdout).ok());
    [
        ("allow_squash_merge", "--squash"),
        ("allow_merge_commit", "--merge"),
        ("allow_rebase_merge", "--rebase"),
    ]
    .into_iter()
    .find(|(setting, _)| {
        settings
            .as_ref()
            .and_then(|settings| settings.get(setting))
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    })
    .map_or("--squash", |(_, flag)| flag)
}

fn merge_pr_auto_with<F>(
    repo_path: &Path,
    number: u64,
    reviewed_head_sha: &str,
    mut run_gh: F,
) -> bool
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    matches!(
        run_gh(
            repo_path,
            &[
                "pr",
                "merge",
                &number,
                "--auto",
                "--squash",
                "--match-head-commit",
                reviewed_head_sha,
            ],
        ),
        Ok(output) if output.success
    )
}

/// Disarm auto-merge idempotently from a fresh remote state readback.
pub fn disarm_pr_auto_merge(
    repo_path: &Path,
    number: u64,
    remote: &PrAutoMergeRemoteState,
) -> AutoMergeMutationOutcome {
    disarm_pr_auto_merge_with(repo_path, number, remote, run_auto_merge_command, || {
        fetch_pr_auto_merge_remote_state(repo_path, number)
    })
}

/// Issue #7697 AC-6: a disarm is `Confirmed` only once a fresh readback shows
/// GitHub no longer has auto-merge requested. `gh` exiting zero is not that
/// proof, and a `gh` that ran and left the request in place is a definite
/// failure the caller must hand to a human before required CI merges the PR.
fn disarm_pr_auto_merge_with<F, R>(
    repo_path: &Path,
    number: u64,
    remote: &PrAutoMergeRemoteState,
    mut run_gh: F,
    mut read_back: R,
) -> AutoMergeMutationOutcome
where
    F: FnMut(&Path, &[&str]) -> std::result::Result<GhCliOutput, AutoMergeCommandError>,
    R: FnMut() -> Option<PrAutoMergeRemoteState>,
{
    match remote {
        PrAutoMergeRemoteState::Open {
            auto_merge_requested: false,
            ..
        }
        | PrAutoMergeRemoteState::Closed { .. } => {
            return AutoMergeMutationOutcome::AlreadyTargetState;
        }
        PrAutoMergeRemoteState::Merged { .. } => {
            return AutoMergeMutationOutcome::AuthorityMismatch(
                "pull request merged before kill-switch disarm was confirmed".to_string(),
            );
        }
        PrAutoMergeRemoteState::Open {
            auto_merge_requested: true,
            ..
        } => {}
    }

    let number = number.to_string();
    let command = run_gh(repo_path, &["pr", "merge", &number, "--disable-auto"]);
    let failure = match command {
        Err(AutoMergeCommandError::PreSubmit(message)) => {
            return AutoMergeMutationOutcome::PreSubmit(message);
        }
        Err(AutoMergeCommandError::RemoteOutcomeUnknown(message)) => {
            return AutoMergeMutationOutcome::RemoteOutcomeUnknown(message);
        }
        Ok(output) if output.success => None,
        Ok(output) => Some(output.stderr.trim().to_string()),
    };
    match read_back() {
        Some(
            PrAutoMergeRemoteState::Open {
                auto_merge_requested: false,
                ..
            }
            | PrAutoMergeRemoteState::Closed { .. },
        ) => AutoMergeMutationOutcome::Confirmed,
        Some(PrAutoMergeRemoteState::Merged { .. }) => AutoMergeMutationOutcome::AuthorityMismatch(
            "pull request merged before kill-switch disarm was confirmed".to_string(),
        ),
        Some(PrAutoMergeRemoteState::Open {
            auto_merge_requested: true,
            ..
        }) => AutoMergeMutationOutcome::AuthorityMismatch(match failure {
            Some(stderr) => {
                format!("auto-merge is still requested on GitHub; the disarm failed: {stderr}")
            }
            None => "auto-merge is still requested on GitHub after the disarm reported success"
                .to_string(),
        }),
        None => AutoMergeMutationOutcome::RemoteOutcomeUnknown(
            "auto-merge readback unavailable after the disarm".to_string(),
        ),
    }
}

fn classify_auto_merge_command(
    result: std::result::Result<GhCliOutput, AutoMergeCommandError>,
) -> AutoMergeMutationOutcome {
    match result {
        Ok(output) if output.success => AutoMergeMutationOutcome::Confirmed,
        Ok(output) => AutoMergeMutationOutcome::RemoteOutcomeUnknown(output.stderr),
        Err(AutoMergeCommandError::PreSubmit(message)) => {
            AutoMergeMutationOutcome::PreSubmit(message)
        }
        Err(AutoMergeCommandError::RemoteOutcomeUnknown(message)) => {
            AutoMergeMutationOutcome::RemoteOutcomeUnknown(message)
        }
    }
}

/// Issue #7697 AC-6: run from the same directory as every other `gh` call.
///
/// A workspace home is not a Git repository (the bare repository is its
/// child), so `gh pr merge` started there exited before reaching GitHub and
/// no arm or disarm ever applied.
fn run_auto_merge_command(
    repo_path: &Path,
    args: &[&str],
) -> std::result::Result<GhCliOutput, AutoMergeCommandError> {
    run_auto_merge_command_with(repo_path, args, spawn_auto_merge_command)
}

fn run_auto_merge_command_with<F>(
    repo_path: &Path,
    args: &[&str],
    mut spawn_gh: F,
) -> std::result::Result<GhCliOutput, AutoMergeCommandError>
where
    F: FnMut(&Path, &[&str]) -> std::result::Result<GhCliOutput, AutoMergeCommandError>,
{
    let command_root =
        crate::worktree::main_worktree_root(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
    spawn_gh(&command_root, args)
}

fn spawn_auto_merge_command(
    repo_path: &Path,
    args: &[&str],
) -> std::result::Result<GhCliOutput, AutoMergeCommandError> {
    let hub = gwt_core::process_console::global();
    let label = format!("gh {}", args.join(" "));
    let options = project_gh_options(label.clone(), repo_path);
    let output = gwt_core::process_console::spawn_logged_blocking(
        &hub,
        gwt_core::process_console::ProcessKind::Gh,
        "gh",
        args,
        options,
    )
    .map_err(|error| {
        let message = format!("{label}: {error}");
        match error.kind() {
            std::io::ErrorKind::NotFound
            | std::io::ErrorKind::PermissionDenied
            | std::io::ErrorKind::InvalidInput => AutoMergeCommandError::PreSubmit(message),
            _ => AutoMergeCommandError::RemoteOutcomeUnknown(message),
        }
    })?;

    Ok(GhCliOutput {
        success: output.success(),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

#[cfg(test)]
fn disable_pr_auto_merge_with<F>(repo_path: &Path, number: u64, mut run_gh: F) -> bool
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    matches!(
        run_gh(repo_path, &["pr", "merge", &number, "--disable-auto"]),
        Ok(output) if output.success
    )
}

/// Parse `gh pr view <n> --json mergeCommit` into the merge commit SHA. Used for
/// the SPEC #3200 layer-4 check (merged SHA must equal the reviewed SHA). `None`
/// until the PR has actually merged.
pub fn parse_pr_merge_commit_sha(json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    value
        .get("mergeCommit")
        .and_then(|mc| mc.get("oid"))
        .and_then(serde_json::Value::as_str)
        .filter(|sha| !sha.trim().is_empty())
        .map(str::to_string)
}

/// Checked variant used by deadline-integral scans.
pub fn try_fetch_pr_merge_commit_sha(repo_path: &Path, number: u64) -> Result<Option<String>> {
    try_fetch_pr_merge_commit_sha_with(repo_path, number, run_gh_command)
}

fn try_fetch_pr_merge_commit_sha_with<F>(
    repo_path: &Path,
    number: u64,
    mut run_gh: F,
) -> Result<Option<String>>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    let output = run_gh(repo_path, &["pr", "view", &number, "--json", "mergeCommit"])?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr view mergeCommit: {}",
            output.stderr.trim()
        )));
    }
    let _: serde_json::Value = serde_json::from_str(&output.stdout)
        .map_err(|error| GwtError::Other(format!("gh pr view mergeCommit JSON: {error}")))?;
    Ok(parse_pr_merge_commit_sha(&output.stdout))
}

/// Issue #4726: whether GitHub can actually merge a PR as it stands. Only the
/// two states that no auto-merge can get past on its own are distinguished;
/// `BLOCKED` / `UNSTABLE` / `UNKNOWN` resolve themselves (checks finish,
/// GitHub finishes computing) and read as [`PrMergeability::Mergeable`] or
/// [`PrMergeability::Unknown`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PrMergeability {
    Mergeable,
    /// `mergeable == CONFLICTING` or `mergeStateStatus == DIRTY`.
    Conflicting,
    /// `mergeStateStatus == BEHIND`: the base moved and the branch must be
    /// updated before a strict branch protection lets it merge.
    Behind,
    #[default]
    Unknown,
}

impl PrMergeability {
    /// Classify GitHub's raw `mergeable` / `mergeStateStatus` pair.
    pub fn classify(mergeable: &str, merge_state_status: &str) -> Self {
        let mergeable = mergeable.trim().to_ascii_uppercase();
        let merge_state_status = merge_state_status.trim().to_ascii_uppercase();
        if mergeable == "CONFLICTING" || merge_state_status == "DIRTY" {
            Self::Conflicting
        } else if merge_state_status == "BEHIND" {
            Self::Behind
        } else if mergeable == "MERGEABLE" {
            Self::Mergeable
        } else {
            Self::Unknown
        }
    }
}

/// Issue #4726: the PR lifecycle state (`OPEN` / `CLOSED` / `MERGED`) together
/// with its mergeability, read in one `gh pr view`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrMergeReadback {
    /// Upper-cased `state`; empty when GitHub did not report one.
    pub state: String,
    pub mergeability: PrMergeability,
    /// `reviewDecision == CHANGES_REQUESTED`: a reviewer returned the PR and
    /// has neither approved it nor withdrawn the review since. GitHub itself
    /// holds the merge only where the base branch requires reviews.
    pub changes_requested: bool,
    /// `reviewDecision == REVIEW_REQUIRED`: the base branch asks for an
    /// approval that nobody has given yet, and GitHub merges nothing before.
    pub approval_required: bool,
    /// `autoMergeRequest` is set: GitHub merges the PR once it may. The gate
    /// readback does not ask for it and leaves it false.
    pub auto_merge_enabled: bool,
}

impl PrMergeReadback {
    /// Closed without being merged: nothing will ever merge it.
    pub fn closed_unmerged(&self) -> bool {
        self.state == "CLOSED"
    }

    /// GitHub merges the PR by itself as soon as somebody approves it.
    pub fn waits_for_approval(&self) -> bool {
        self.state == "OPEN"
            && self.approval_required
            && self.auto_merge_enabled
            && matches!(
                self.mergeability,
                PrMergeability::Mergeable | PrMergeability::Unknown
            )
    }
}

/// Parse `gh pr view --json
/// state,mergeable,mergeStateStatus,reviewDecision,autoMergeRequest`.
pub fn parse_pr_merge_readback(json: &str) -> Option<PrMergeReadback> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let field = |name: &str| {
        value
            .get(name)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    Some(PrMergeReadback {
        state: field("state").trim().to_ascii_uppercase(),
        mergeability: PrMergeability::classify(&field("mergeable"), &field("mergeStateStatus")),
        changes_requested: field("reviewDecision")
            .trim()
            .eq_ignore_ascii_case("CHANGES_REQUESTED"),
        approval_required: field("reviewDecision")
            .trim()
            .eq_ignore_ascii_case("REVIEW_REQUIRED"),
        auto_merge_enabled: value
            .get("autoMergeRequest")
            .is_some_and(|request| !request.is_null()),
    })
}

/// Checked readback of [`PrMergeReadback`] used by Issues'
/// deadline-integral scans (Issue #4726).
pub fn try_fetch_pr_merge_readback(repo_path: &Path, number: u64) -> Result<PrMergeReadback> {
    try_fetch_pr_merge_readback_with(repo_path, number, run_gh_command)
}

fn try_fetch_pr_merge_readback_with<F>(
    repo_path: &Path,
    number: u64,
    mut run_gh: F,
) -> Result<PrMergeReadback>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    let output = run_gh(
        repo_path,
        &[
            "pr",
            "view",
            &number,
            "--json",
            "state,mergeable,mergeStateStatus,reviewDecision,autoMergeRequest",
        ],
    )?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr view mergeable: {}",
            output.stderr.trim()
        )));
    }
    parse_pr_merge_readback(&output.stdout)
        .ok_or_else(|| GwtError::Other("gh pr view mergeable JSON: unparseable".to_string()))
}

/// The Reviewing gate's PR evidence — CI rollup, head SHA and mergeability —
/// read in one `gh pr view` (Issue #6877 AC-2: one spawn per scan, not three).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrGateReadback {
    /// `statusCheckRollup` array JSON (`"[]"` when absent, fail-closed).
    pub status_check_rollup: String,
    pub head_sha: Option<String>,
    pub merge: PrMergeReadback,
    /// Issue #7810: the PR's base branch, whose protection the gate applies.
    pub base_ref: Option<String>,
}

pub fn try_fetch_pr_gate_readback(repo_path: &Path, number: u64) -> Result<PrGateReadback> {
    try_fetch_pr_gate_readback_with(repo_path, number, run_gh_command)
}

fn try_fetch_pr_gate_readback_with<F>(
    repo_path: &Path,
    number: u64,
    mut run_gh: F,
) -> Result<PrGateReadback>
where
    F: FnMut(&Path, &[&str]) -> Result<GhCliOutput>,
{
    let number = number.to_string();
    let output = run_gh(
        repo_path,
        &[
            "pr",
            "view",
            &number,
            "--json",
            "statusCheckRollup,headRefOid,state,mergeable,mergeStateStatus,baseRefName,reviewDecision",
        ],
    )?;
    if !output.success {
        return Err(GwtError::Git(format!(
            "gh pr view gate readback: {}",
            output.stderr.trim()
        )));
    }
    let merge = parse_pr_merge_readback(&output.stdout)
        .ok_or_else(|| GwtError::Other("gh pr view gate readback JSON: unparseable".to_string()))?;
    Ok(PrGateReadback {
        status_check_rollup: extract_status_check_rollup(&output.stdout),
        head_sha: parse_pr_head_sha(&output.stdout),
        merge,
        base_ref: serde_json::from_str::<serde_json::Value>(&output.stdout)
            .ok()
            .and_then(|value| {
                value
                    .get("baseRefName")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|base| !base.is_empty())
                    .map(str::to_string)
            }),
    })
}

#[cfg(test)]
mod tests {
    use crate::shift_test_timestamp;
    use time::Duration;

    use super::*;

    #[test]
    fn gate_readback_reads_rollup_head_and_mergeability_in_one_call() {
        let mut calls = 0;
        let readback = try_fetch_pr_gate_readback_with(Path::new("/repo"), 7, |_, args| {
            calls += 1;
            assert_eq!(
                args,
                [
                    "pr",
                    "view",
                    "7",
                    "--json",
                    "statusCheckRollup,headRefOid,state,mergeable,mergeStateStatus,baseRefName,reviewDecision"
                ]
            );
            Ok(GhCliOutput {
                success: true,
                stdout: r#"{"statusCheckRollup":[{"name":"build","status":"IN_PROGRESS"}],"headRefOid":"abc","state":"open","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","baseRefName":"develop"}"#.to_string(),
                stderr: String::new(),
            })
        })
        .expect("gate readback");
        assert_eq!(calls, 1);
        assert!(readback.status_check_rollup.contains("\"build\""));
        assert_eq!(readback.head_sha.as_deref(), Some("abc"));
        // Issue #7810: the gate reads the protection of the PR's own base.
        assert_eq!(readback.base_ref.as_deref(), Some("develop"));
        assert_eq!(readback.merge.state, "OPEN");
        assert!(
            try_fetch_pr_gate_readback_with(Path::new("/repo"), 7, |_, _| Ok(GhCliOutput {
                success: false,
                stdout: String::new(),
                stderr: "boom".to_string(),
            }))
            .is_err()
        );
    }

    /// Issue #4726 AC-1: the two states an armed auto-merge cannot get past on
    /// its own are told apart from the ones that resolve themselves.
    #[test]
    fn merge_readback_distinguishes_conflicting_and_behind() {
        let read = |json: &str| {
            try_fetch_pr_merge_readback_with(Path::new("/repo"), 7, |_, args| {
                assert!(args
                    .contains(&"state,mergeable,mergeStateStatus,reviewDecision,autoMergeRequest"));
                Ok(GhCliOutput {
                    success: true,
                    stdout: json.to_string(),
                    stderr: String::new(),
                })
            })
            .expect("readback")
        };
        let conflicting =
            read(r#"{"state":"OPEN","mergeable":"CONFLICTING","mergeStateStatus":"DIRTY"}"#);
        assert_eq!(conflicting.mergeability, PrMergeability::Conflicting);
        assert!(!conflicting.closed_unmerged());
        assert_eq!(
            read(r#"{"state":"OPEN","mergeable":"MERGEABLE","mergeStateStatus":"BEHIND"}"#)
                .mergeability,
            PrMergeability::Behind
        );
        assert_eq!(
            read(r#"{"state":"OPEN","mergeable":"MERGEABLE","mergeStateStatus":"BLOCKED"}"#)
                .mergeability,
            PrMergeability::Mergeable
        );
        assert_eq!(
            read(r#"{"state":"OPEN","mergeable":"UNKNOWN","mergeStateStatus":"UNKNOWN"}"#)
                .mergeability,
            PrMergeability::Unknown
        );
        assert!(read(r#"{"state":"CLOSED","mergeable":"UNKNOWN"}"#).closed_unmerged());
        for (decision, returned) in [
            ("CHANGES_REQUESTED", true),
            ("REVIEW_REQUIRED", false),
            ("APPROVED", false),
            ("", false),
        ] {
            let json = format!(
                r#"{{"state":"OPEN","mergeable":"MERGEABLE","reviewDecision":"{decision}"}}"#
            );
            assert_eq!(read(&json).changes_requested, returned, "{decision}");
        }
        assert!(!read(r#"{"state":"OPEN","mergeable":"MERGEABLE"}"#).changes_requested);
        let waits = |state: &str, mergeable: &str, decision: &str, auto: &str| {
            read(&format!(
                r#"{{"state":"{state}","mergeable":"{mergeable}","mergeStateStatus":"BLOCKED","reviewDecision":"{decision}","autoMergeRequest":{auto}}}"#
            ))
            .waits_for_approval()
        };
        assert!(waits("OPEN", "MERGEABLE", "REVIEW_REQUIRED", "{}"));
        assert!(waits("OPEN", "UNKNOWN", "REVIEW_REQUIRED", "{}"));
        for (state, mergeable, decision, auto) in [
            ("OPEN", "MERGEABLE", "REVIEW_REQUIRED", "null"),
            ("OPEN", "MERGEABLE", "APPROVED", "{}"),
            ("OPEN", "MERGEABLE", "CHANGES_REQUESTED", "{}"),
            ("OPEN", "CONFLICTING", "REVIEW_REQUIRED", "{}"),
            ("CLOSED", "MERGEABLE", "REVIEW_REQUIRED", "{}"),
        ] {
            assert!(
                !waits(state, mergeable, decision, auto),
                "{state} {mergeable} {decision} {auto}"
            );
        }
        assert!(
            try_fetch_pr_merge_readback_with(Path::new("/repo"), 7, |_, _| Ok(GhCliOutput {
                success: false,
                stdout: String::new(),
                stderr: "rate limited".to_string(),
            }))
            .is_err(),
            "a failed readback is an error, never a mergeable PR"
        );
    }

    /// Issue #3963 AC-2: the scan reads every open PR in one inventory read
    /// and resolves each candidate branch from that index, so the number of
    /// GitHub calls no longer grows with the queue. SPEC #4093 AC-3: that read
    /// is the paged REST endpoint, never `gh pr list` (GraphQL).
    #[test]
    fn open_pr_numbers_by_branch_are_read_in_one_call_and_keep_the_highest_number() {
        let mut calls: Vec<Vec<String>> = Vec::new();
        let index = try_fetch_open_pr_numbers_by_branch_with(Path::new("/repo"), |_, args| {
            calls.push(args.iter().map(|arg| arg.to_string()).collect());
            Ok(GhCliOutput {
                success: true,
                stdout: "HTTP/2.0 200 OK\n\r\n".to_owned() + r#"[{"number":7,"head":{"ref":"work/issue-43"}},{"number":9,"head":{"ref":"work/issue-43"}},{"number":8,"head":{"ref":"work/issue-44"}},{"number":10,"head":{"ref":""}}]"#,
                stderr: String::new(),
            })
        })
        .expect("open PR inventory");

        assert_eq!(calls.len(), 1, "one call regardless of candidate count");
        assert_eq!(
            calls[0],
            [
                "api",
                "repos/{owner}/{repo}/pulls?state=open&per_page=100&page=1",
                "--include"
            ]
        );
        assert_eq!(
            index.get("work/issue-43"),
            Some(&9),
            "most recent reopen wins"
        );
        assert_eq!(index.get("work/issue-44"), Some(&8));
        assert_eq!(index.get(""), None, "rows without a head ref are dropped");
        assert_eq!(
            index.get("work/issue-45"),
            None,
            "no open PR is an absent key"
        );
    }

    /// Issue #3963 AC-3: the inventory is a checked readback. A runner failure,
    /// a failed `gh` exit, or unparseable output must surface as an error so the
    /// scan degrades that readback instead of mistaking it for "no open PRs".
    #[test]
    fn open_pr_inventory_preserves_runner_failures_and_rejects_bad_output() {
        let failure = try_fetch_open_pr_numbers_by_branch_with(Path::new("/repo"), |_, _| {
            Err(GwtError::Git("operation deadline expired".to_string()))
        })
        .expect_err("inventory must preserve the runner failure");
        assert!(failure.to_string().contains("deadline"), "{failure}");

        let failure = try_fetch_open_pr_numbers_by_branch_with(Path::new("/repo"), |_, _| {
            Ok(GhCliOutput {
                success: false,
                stdout: String::new(),
                stderr: "gh exploded".to_string(),
            })
        })
        .expect_err("a failed gh exit is not an empty inventory");
        assert!(failure.to_string().contains("gh exploded"), "{failure}");

        assert!(
            try_fetch_open_pr_numbers_by_branch_with(Path::new("/repo"), |_, _| Ok(GhCliOutput {
                success: true,
                stdout: "not json".to_string(),
                stderr: String::new(),
            }))
            .is_err(),
            "unparseable output is a failure, not an empty inventory"
        );
    }

    #[test]
    fn checked_pr_readbacks_preserve_runner_failures() {
        let failure = || Err(GwtError::Git("operation deadline expired".to_string()));

        assert!(try_fetch_open_pr_number_for_branch_with(
            Path::new("/repo"),
            "work/issue-42",
            |_, _| failure(),
        )
        .expect_err("open PR readback must preserve failure")
        .to_string()
        .contains("deadline"));
        assert!(
            try_fetch_pr_head_sha_with(Path::new("/repo"), 42, |_, _| failure())
                .expect_err("head SHA readback must preserve failure")
                .to_string()
                .contains("deadline")
        );
        assert!(
            try_fetch_pr_status_check_rollup_with(Path::new("/repo"), 42, |_, _| failure(),)
                .expect_err("rollup readback must preserve failure")
                .to_string()
                .contains("deadline")
        );
        assert!(
            try_fetch_pr_diff_with(Path::new("/repo"), 42, 1024, |_, _| failure())
                .expect_err("diff readback must preserve failure")
                .to_string()
                .contains("deadline")
        );
        assert!(
            try_fetch_pr_merge_commit_sha_with(Path::new("/repo"), 42, |_, _| failure())
                .expect_err("merge readback must preserve failure")
                .to_string()
                .contains("deadline")
        );
    }

    #[test]
    fn parse_pr_titles_by_branch_maps_head_ref_to_title_and_prefers_latest() {
        let json = r#"[
            {"number": 10, "title": "feat: old work on A", "headRefName": "work/a", "state": "CLOSED"},
            {"number": 42, "title": "feat: latest work on A", "headRefName": "work/a", "state": "MERGED"},
            {"number": 7,  "title": "fix: work on B", "headRefName": "work/b", "state": "OPEN"},
            {"number": 8,  "title": "", "headRefName": "work/c", "state": "OPEN"}
        ]"#;
        let map = parse_pr_titles_by_branch(json).unwrap();
        // Highest PR number wins for a branch with several PRs.
        assert_eq!(
            map.get("work/a").map(String::as_str),
            Some("feat: latest work on A")
        );
        assert_eq!(
            map.get("work/b").map(String::as_str),
            Some("fix: work on B")
        );
        // Empty titles are skipped.
        assert!(!map.contains_key("work/c"));
    }

    #[test]
    fn parse_merged_pr_deliveries_keeps_latest_delivery_per_branch() {
        // Issue #3917 AC-1: the close comment needs the PR number and merge
        // SHA, so the merged query carries delivery fields and keeps the most
        // recent merged PR per head branch (a reopened Issue relaunches on the
        // same branch and merges a second PR).
        let json = r#"[
            {"headRefName":"work/issue-42","state":"MERGED","number":7,"mergeCommit":{"oid":"aaa"},"mergedAt":"2026-09-01T00:00:00Z","baseRefName":"develop"},
            {"headRefName":"work/issue-42","state":"MERGED","number":9,"mergeCommit":{"oid":"bbb"},"mergedAt":"2026-09-02T00:00:00Z","baseRefName":"develop"},
            {"headRefName":"work/issue-43","state":"CLOSED","number":8,"mergeCommit":null,"mergedAt":null,"baseRefName":"develop"},
            {"headRefName":"work/issue-44","state":"MERGED"}
        ]"#;
        let parsed = parse_merged_pr_deliveries(json).unwrap();
        assert_eq!(
            parsed.branches,
            ["work/issue-42", "work/issue-44"]
                .into_iter()
                .map(String::from)
                .collect::<std::collections::BTreeSet<_>>()
        );
        let delivery = parsed.deliveries.get("work/issue-42").expect("delivery");
        assert_eq!(delivery.number, 9);
        assert_eq!(delivery.merge_sha.as_deref(), Some("bbb"));
        assert_eq!(delivery.base_ref.as_deref(), Some("develop"));
        assert_eq!(delivery.merged_at.as_deref(), Some("2026-09-02T00:00:00Z"));
        assert!(
            !parsed.deliveries.contains_key("work/issue-44"),
            "a merged row without a PR number is merged but not a delivery"
        );
        assert!(!parsed.deliveries.contains_key("work/issue-43"));
    }

    #[test]
    fn parse_merged_pr_deliveries_ignores_merges_into_other_bases() {
        // Issue #3917: only a merge into `develop` delivers the work. A newer
        // merge of the same head branch into another base must neither replace
        // the develop delivery nor become one on its own.
        let json = r#"[
            {"headRefName":"work/issue-42","state":"MERGED","number":7,"mergeCommit":{"oid":"aaa"},"mergedAt":"2026-09-01T00:00:00Z","baseRefName":"develop"},
            {"headRefName":"work/issue-42","state":"MERGED","number":9,"mergeCommit":{"oid":"bbb"},"mergedAt":"2026-09-02T00:00:00Z","baseRefName":"release/9.90"},
            {"headRefName":"work/issue-50","state":"MERGED","number":11,"mergeCommit":{"oid":"ccc"},"mergedAt":"2026-09-02T00:00:00Z","baseRefName":"main"},
            {"headRefName":"work/issue-51","state":"MERGED","number":12,"mergeCommit":{"oid":"ddd"},"mergedAt":"2026-09-02T00:00:00Z"}
        ]"#;
        let parsed = parse_merged_pr_deliveries(json).unwrap();
        let delivery = parsed.deliveries.get("work/issue-42").expect("delivery");
        assert_eq!(
            delivery.number, 7,
            "the develop merge stays the delivery even though a later merge exists"
        );
        assert_eq!(delivery.merge_sha.as_deref(), Some("aaa"));
        assert!(
            !parsed.deliveries.contains_key("work/issue-50"),
            "a merge into main is release integration, not delivery"
        );
        assert!(
            !parsed.deliveries.contains_key("work/issue-51"),
            "an unknown base fails closed"
        );
        assert!(
            parsed.branches.contains("work/issue-50") && parsed.branches.contains("work/issue-51"),
            "branch-only reconciliation keeps every merged head branch"
        );
    }

    #[test]
    fn try_fetch_pr_body_reads_the_body_field() {
        let body = try_fetch_pr_body_with(Path::new("/repo"), 12, |_, args| {
            assert_eq!(args, ["pr", "view", "12", "--json", "body"]);
            Ok(GhCliOutput {
                success: true,
                stdout: r#"{"body":"残 AC は別 Issue に委譲 (#99)"}"#.to_string(),
                stderr: String::new(),
            })
        })
        .unwrap();
        assert_eq!(body.as_deref(), Some("残 AC は別 Issue に委譲 (#99)"));
        let failure = try_fetch_pr_body_with(Path::new("/repo"), 12, |_, _| {
            Ok(GhCliOutput {
                success: false,
                stdout: String::new(),
                stderr: "boom".to_string(),
            })
        });
        assert!(
            failure.is_err(),
            "a failed readback is an error, not an empty body"
        );
    }

    #[test]
    fn parse_merged_pr_branches_collects_only_merged_head_refs() {
        let json = r#"[
            {"headRefName": "work/a", "state": "MERGED"},
            {"headRefName": "work/b", "state": "OPEN"},
            {"headRefName": "work/c", "state": "merged"},
            {"headRefName": "", "state": "MERGED"}
        ]"#;
        let branches = parse_merged_pr_branches(json).unwrap();
        assert!(branches.contains("work/a"));
        assert!(
            branches.contains("work/c"),
            "state match is case-insensitive"
        );
        assert!(!branches.contains("work/b"), "open PRs are excluded");
        assert_eq!(branches.len(), 2, "empty head refs are skipped");
    }

    /// `gh` prefers a remote named `upstream`; the project is its `origin`.
    #[test]
    fn a_fork_addresses_its_own_repository_not_the_upstream() {
        let git = |cwd: &std::path::Path, args: &[&str]| {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(cwd)
                .status()
                .expect("git")
                .success());
        };
        for bare in [false, true] {
            let tmp = tempfile::tempdir().expect("tempdir");
            let repo = tmp.path().join("repo.git");
            std::fs::create_dir_all(&repo).unwrap();
            git(&repo, if bare { &["init", "--bare"] } else { &["init"] });
            let remote = |name: &str, url: &str| git(&repo, &["remote", "add", name, url]);
            remote("upstream", "https://github.com/parent/project.git");
            assert_eq!(origin_github_repository(&repo), None);
            remote("origin", "git@github.com:someone/project.git");
            assert_eq!(
                origin_github_repository(&repo).as_deref(),
                Some("someone/project"),
                "bare: {bare}"
            );
            git(
                &repo,
                &["remote", "set-url", "origin", "https://example.com/a/b.git"],
            );
            assert_eq!(
                origin_github_repository(&repo),
                None,
                "another host is not addressed as github.com"
            );
        }
    }

    #[test]
    fn run_gh_command_uses_child_bare_repo_cwd_for_workspace_home() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bare_repo = tmp.path().join("repo.git");
        let init = gwt_core::process::hidden_command("git")
            .args([
                "init",
                "--bare",
                bare_repo.to_str().expect("bare repo path"),
            ])
            .output()
            .expect("git init --bare");
        assert!(
            init.status.success(),
            "git init --bare failed: {}",
            String::from_utf8_lossy(&init.stderr)
        );
        // `main_worktree_root` canonicalizes and then strips the Windows
        // verbatim (`\\?\`) prefix, because a child process cannot always
        // consume a verbatim path. Assert against that same contract so the
        // expectation holds on Windows as well as on unix.
        let expected = gwt_core::paths::normalize_windows_child_process_path(
            &std::fs::canonicalize(&bare_repo).expect("canonical bare repo"),
        );
        let mut observed_cwd = None;

        let output = run_gh_command_with(tmp.path(), &["pr", "list"], |cwd, args| {
            observed_cwd = Some(cwd.to_path_buf());
            assert_eq!(args, ["pr", "list"]);
            Ok(GhCliOutput {
                success: true,
                stdout: "[]".to_string(),
                stderr: String::new(),
            })
        })
        .expect("run fake gh command");

        assert!(output.success);
        assert_eq!(observed_cwd.as_deref(), Some(expected.as_path()));
    }

    #[test]
    fn completed_success_and_skipped_checks_are_not_false_failure_or_pending() {
        // PM observations: #4144 had 13 SUCCESS + 2 SKIPPED; #4246 had
        // 17 SUCCESS + 2 SKIPPED and was incorrectly treated as CI pending.
        for (number, successes) in [(4144, 13), (4246, 17)] {
            let mut checks = vec![
                serde_json::json!({
                    "status":"COMPLETED", "conclusion":"SUCCESS"
                });
                successes
            ];
            for name in ["Enable auto-merge", "Test (e5 e2e, optional)"] {
                checks.push(serde_json::json!({"name":name,
                    "status":"COMPLETED","conclusion":"SKIPPED"}));
            }
            let json = serde_json::json!({"number":number,"isDraft":true,
                "statusCheckRollup":checks});
            let inventory = parse_pr_inventory_json(
                &serde_json::json!([json]).to_string(),
                UtcTimestamp::now(),
            )
            .unwrap();
            assert_eq!(inventory[0].ci_status, "SUCCESS", "PR #{number}");
            assert_eq!(
                parse_pr_check_report_json(&json.to_string()).unwrap().ci,
                CiStatus::Passing
            );
        }
    }

    #[test]
    fn mixed_rollup_is_consistent_across_inventory_and_check_report() {
        let mut checks = serde_json::json!([
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"},
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SKIPPED"},
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"NEUTRAL"},
            {"__typename":"StatusContext","context":"CodeRabbit","state":"SUCCESS"}
        ]);
        let assert_ci = |checks: &serde_json::Value, label, ci| {
            let json = serde_json::json!({"statusCheckRollup":checks}).to_string();
            assert_eq!(parse_pr_status_json(&json).unwrap().ci_status, label);
            assert_eq!(parse_pr_check_report_json(&json).unwrap().ci, ci);
        };
        assert_ci(&checks, "SUCCESS", CiStatus::Passing);
        checks
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"status":"QUEUED","conclusion":null}));
        assert_ci(&checks, "PENDING", CiStatus::Pending);
        checks
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"state":"FAILURE"}));
        assert_ci(&checks, "FAILURE", CiStatus::Failing);
        assert_ci(&serde_json::json!([]), "UNKNOWN", CiStatus::Unknown);
    }

    /// The list, the detail view and the merge gate must agree with the
    /// completion check about a cancelled run that a newer run replaced.
    #[test]
    fn a_superseded_cancelled_check_does_not_make_ci_red() {
        let check = |workflow, started_at, conclusion| {
            serde_json::json!({
                "__typename": "CheckRun", "name": "verify", "workflowName": workflow,
                "startedAt": started_at, "status": "COMPLETED", "conclusion": conclusion
            })
        };
        let old = check("CI", "2026-10-09T00:01:00Z", "CANCELLED");
        let new = check("CI", "2026-10-09T00:02:00Z", "SUCCESS");
        let read = |checks: Vec<serde_json::Value>| {
            let json = serde_json::json!({"statusCheckRollup": checks}).to_string();
            let gate: Vec<serde_json::Value> =
                serde_json::from_str(&extract_status_check_rollup(&json)).unwrap();
            (parse_pr_status_json(&json).unwrap().ci_status, gate.len())
        };
        assert_eq!(
            read(vec![old.clone(), new.clone()]),
            ("SUCCESS".to_string(), 1)
        );
        assert_eq!(
            read(vec![new.clone(), old.clone()]),
            ("SUCCESS".to_string(), 1)
        );
        // The newest run, or a run of another workflow, still counts.
        let failure = "FAILURE".to_string();
        assert_eq!(
            read(vec![new, check("CI", "2026-10-09T00:03:00Z", "CANCELLED")]),
            (failure.clone(), 2)
        );
        assert_eq!(
            read(vec![
                old,
                check("Other CI", "2026-10-09T00:02:00Z", "SUCCESS")
            ]),
            (failure, 2)
        );
    }

    #[test]
    fn parse_pr_status_open() {
        let json = r#"{
            "number": 123,
            "title": "Add feature",
            "headRefName": "work/issue-3835",
            "state": "OPEN",
            "url": "https://github.com/owner/repo/pull/123",
            "mergeable": "MERGEABLE",
            "mergeStateStatus": "CLEAN",
            "statusCheckRollup": [
                {"name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"}
            ],
            "reviewDecision": "APPROVED"
        }"#;

        let pr = parse_pr_status_json(json).unwrap();
        assert_eq!(pr.number, 123);
        assert_eq!(pr.title, "Add feature");
        assert_eq!(
            serde_json::to_value(&pr).unwrap()["head_ref_name"],
            "work/issue-3835"
        );
        assert_eq!(pr.state, PrState::Open);
        assert_eq!(pr.ci_status, "SUCCESS");
        assert_eq!(pr.mergeable, "MERGEABLE");
        assert_eq!(pr.merge_state_status, "CLEAN");
        assert_eq!(pr.effective_merge_status(), "MERGEABLE");
        assert_eq!(pr.review_status, "APPROVED");
    }

    #[test]
    fn inventory_owner_source_distinguishes_closing_issue_branch_and_unknown() {
        let mut fields = sample_inventory_fields();
        fields.head_ref_name = "work/issue-3835".to_string();
        fields.closing_issues = vec![PrClosingIssue {
            number: 10,
            state: Some("OPEN".to_string()),
        }];
        for (owner, source) in [
            (Some(10), Some("closing_issues")),
            (Some(3835), Some("head_branch")),
            (None, None),
        ] {
            let row = inventory_item_from_fields(
                fields.clone(),
                now_3868(),
                &PrInventoryOptions::default(),
            );
            assert_eq!(row.owner_issue, owner);
            assert_eq!(
                serde_json::to_value(row).unwrap()["owner_issue_source"],
                serde_json::json!(source)
            );
            if fields.closing_issues.is_empty() {
                fields.head_ref_name = "feature/no-owner".to_string();
            }
            fields.closing_issues.clear();
        }
    }

    #[test]
    fn parse_pr_status_merged() {
        let json = r#"{
            "number": 456,
            "title": "Fix bug",
            "state": "MERGED",
            "url": "https://github.com/owner/repo/pull/456",
            "mergeable": "UNKNOWN",
            "mergeStateStatus": "UNKNOWN",
            "statusCheckRollup": [],
            "reviewDecision": "APPROVED"
        }"#;

        let pr = parse_pr_status_json(json).unwrap();
        assert_eq!(pr.state, PrState::Merged);
        assert_eq!(pr.ci_status, "UNKNOWN");
    }

    #[test]
    fn parse_pr_status_ci_failure() {
        let json = r#"{
            "number": 789,
            "title": "Broken PR",
            "state": "OPEN",
            "url": "",
            "mergeable": "CONFLICTING",
            "mergeStateStatus": "DIRTY",
            "statusCheckRollup": [
                {"name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"},
                {"name": "lint", "status": "COMPLETED", "conclusion": "FAILURE"}
            ],
            "reviewDecision": "CHANGES_REQUESTED"
        }"#;

        let pr = parse_pr_status_json(json).unwrap();
        assert_eq!(pr.ci_status, "FAILURE");
        assert_eq!(pr.mergeable, "CONFLICTING");
        assert_eq!(pr.review_status, "CHANGES_REQUESTED");
    }

    #[test]
    fn parse_pr_status_branch_behind_prefers_merge_state_status_for_cli() {
        let json = r#"{
            "number": 102,
            "title": "Update branch required",
            "state": "OPEN",
            "url": "",
            "mergeable": "MERGEABLE",
            "mergeStateStatus": "BEHIND",
            "statusCheckRollup": [],
            "reviewDecision": "REVIEW_REQUIRED"
        }"#;

        let pr = parse_pr_status_json(json).unwrap();
        assert_eq!(pr.mergeable, "MERGEABLE");
        assert_eq!(pr.merge_state_status, "BEHIND");
        assert_eq!(pr.effective_merge_status(), "BEHIND");
        assert!(pr.requires_update_branch());

        // pr-lifecycle-monitoring AC-018: a base that accepts a behind branch
        // does not accept its conflict.
        let conflicted = json.replace("\"MERGEABLE\"", "\"CONFLICTING\"");
        let pr = parse_pr_status_json(&conflicted).unwrap();
        assert_eq!(pr.effective_merge_status(), "CONFLICTING");
    }

    #[test]
    fn parse_pr_status_ci_pending() {
        let json = r#"{
            "number": 101,
            "title": "WIP",
            "state": "OPEN",
            "url": "",
            "mergeable": "UNKNOWN",
            "mergeStateStatus": "UNKNOWN",
            "statusCheckRollup": [
                {"name": "ci", "status": "IN_PROGRESS", "conclusion": null}
            ],
            "reviewDecision": ""
        }"#;

        let pr = parse_pr_status_json(json).unwrap();
        assert_eq!(pr.ci_status, "PENDING");
    }

    #[test]
    fn parse_pr_status_invalid_json() {
        let result = parse_pr_status_json("not json");
        assert!(result.is_err());
    }

    #[test]
    fn parse_pr_check_report_structured_statuses() {
        let json = r#"{
            "title": "Add feature",
            "mergeable": "MERGEABLE",
            "mergeStateStatus": "CLEAN",
            "reviewDecision": "APPROVED",
            "statusCheckRollup": [
                {"name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS"},
                {"name": "lint", "status": "COMPLETED", "conclusion": "NEUTRAL"}
            ]
        }"#;

        let report = parse_pr_check_report_json(json).unwrap();

        assert_eq!(report.ci, CiStatus::Passing);
        assert_eq!(report.merge, MergeStatus::Ready);
        assert_eq!(report.review, ReviewStatus::Approved);
        assert_eq!(
            report.summary,
            "PR: Add feature | CI: Passing | Merge: Ready | Review: Approved"
        );
    }

    #[test]
    fn parse_pr_check_report_branch_behind_uses_merge_state_status() {
        let json = r#"{
            "title": "Update branch required",
            "mergeable": "MERGEABLE",
            "mergeStateStatus": "BEHIND",
            "reviewDecision": "REVIEW_REQUIRED",
            "statusCheckRollup": []
        }"#;

        let report = parse_pr_check_report_json(json).unwrap();

        assert_eq!(report.ci, CiStatus::Unknown);
        assert_eq!(report.merge, MergeStatus::Behind);
        assert_eq!(report.review, ReviewStatus::Pending);
        assert_eq!(
            report.summary,
            "PR: Update branch required | CI: Unknown | Merge: Behind | Review: Pending"
        );
    }

    #[test]
    fn parse_pr_check_report_empty_checks() {
        let json = r#"{
            "title": "Waiting on CI",
            "mergeable": "CONFLICTING",
            "mergeStateStatus": "DIRTY",
            "reviewDecision": "REVIEW_REQUIRED",
            "statusCheckRollup": []
        }"#;

        let report = parse_pr_check_report_json(json).unwrap();

        assert_eq!(report.ci, CiStatus::Unknown);
        assert_eq!(report.merge, MergeStatus::Conflicts);
        assert_eq!(report.review, ReviewStatus::Pending);
        assert_eq!(
            report.summary,
            "PR: Waiting on CI | CI: Unknown | Merge: Conflicts | Review: Pending"
        );
    }

    #[test]
    fn parse_pr_list_empty() {
        let prs = parse_pr_list_json("[]").unwrap();
        assert!(prs.is_empty());
    }

    #[test]
    fn parse_pr_list_multiple() {
        let json = r#"[
            {
                "number": 1,
                "title": "First PR",
                "state": "OPEN",
                "url": "https://github.com/o/r/pull/1",
                "mergeable": "MERGEABLE",
                "mergeStateStatus": "CLEAN",
                "statusCheckRollup": [],
                "reviewDecision": "APPROVED"
            },
            {
                "number": 2,
                "title": "Second PR",
                "state": "OPEN",
                "url": "https://github.com/o/r/pull/2",
                "mergeable": "CONFLICTING",
                "mergeStateStatus": "DIRTY",
                "statusCheckRollup": [
                    {"name": "ci", "status": "COMPLETED", "conclusion": "FAILURE"}
                ],
                "reviewDecision": "CHANGES_REQUESTED"
            }
        ]"#;

        let prs = parse_pr_list_json(json).unwrap();
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].number, 1);
        assert_eq!(prs[0].title, "First PR");
        assert_eq!(prs[1].number, 2);
        assert_eq!(prs[1].ci_status, "FAILURE");
        assert_eq!(prs[0].merge_state_status, "CLEAN");
        assert_eq!(prs[1].merge_state_status, "DIRTY");
    }

    #[test]
    fn parse_pr_status_records_created_at() {
        let json = r#"{
            "number": 2538,
            "title": "Active Work title",
            "state": "OPEN",
            "url": "https://github.com/akiojin/gwt/pull/2538",
            "createdAt": "2026-05-07T08:12:00Z",
            "mergeable": "MERGEABLE",
            "mergeStateStatus": "CLEAN",
            "statusCheckRollup": [],
            "reviewDecision": "APPROVED"
        }"#;

        let pr = parse_pr_status_json(json).expect("parse pr");

        assert_eq!(
            pr.created_at.expect("created_at").to_rfc3339(),
            "2026-05-07T08:12:00+00:00"
        );
    }

    #[test]
    fn latest_pr_by_created_at_prefers_newest_pr() {
        let older = PrStatus {
            head_ref_name: String::new(),
            number: 2537,
            title: "Older PR".to_string(),
            state: PrState::Closed,
            url: "https://github.com/akiojin/gwt/pull/2537".to_string(),
            created_at: Some("2026-05-07T08:05:00Z".parse().expect("older time")),
            ci_status: "SUCCESS".to_string(),
            mergeable: "MERGEABLE".to_string(),
            merge_state_status: "CLEAN".to_string(),
            review_status: "APPROVED".to_string(),
            check_counts: None,
        };
        let newer = PrStatus {
            head_ref_name: String::new(),
            number: 2538,
            title: "Newer PR".to_string(),
            state: PrState::Open,
            url: "https://github.com/akiojin/gwt/pull/2538".to_string(),
            created_at: Some("2026-05-07T08:20:00Z".parse().expect("newer time")),
            ci_status: "PENDING".to_string(),
            mergeable: "UNKNOWN".to_string(),
            merge_state_status: "UNKNOWN".to_string(),
            review_status: "REVIEW_REQUIRED".to_string(),
            check_counts: None,
        };

        let latest = latest_pr_by_created_at(vec![older, newer]).expect("latest pr");

        assert_eq!(latest.number, 2538);
        assert_eq!(latest.title, "Newer PR");
    }

    #[test]
    fn parse_pr_list_invalid_json() {
        assert!(parse_pr_list_json("not json").is_err());
    }

    #[test]
    fn parse_rest_pr_list_json_sets_missing_ci_merge_review_fields_to_unknown() {
        let json = r#"[
            {
                "number": 11,
                "title": "REST fallback PR",
                "head": { "ref": "work/issue-3835" },
                "state": "open",
                "html_url": "https://github.com/o/r/pull/11"
            }
        ]"#;

        let prs = parse_rest_pr_list_json(json).unwrap();
        assert_eq!(prs.len(), 1);
        assert_eq!(prs[0].number, 11);
        assert_eq!(prs[0].title, "REST fallback PR");
        assert_eq!(
            serde_json::to_value(&prs[0]).unwrap()["head_ref_name"],
            "work/issue-3835"
        );
        assert_eq!(prs[0].state, PrState::Open);
        assert_eq!(prs[0].url, "https://github.com/o/r/pull/11");
        assert_eq!(prs[0].ci_status, "UNKNOWN");
        assert_eq!(prs[0].mergeable, "UNKNOWN");
        assert_eq!(prs[0].merge_state_status, "UNKNOWN");
        assert_eq!(prs[0].review_status, "UNKNOWN");
    }

    #[test]
    fn fetch_pr_list_with_uses_primary_pr_list_when_available() {
        let repo_path = Path::new("/tmp/repo");
        let mut calls = Vec::new();

        let prs = fetch_pr_list_with(repo_path, |path, args| {
            assert_eq!(path, repo_path);
            assert!(args.windows(2).any(|pair| pair[0] == "--json"
                && pair[1].split(',').any(|field| field == "headRefName")));
            calls.push(args[..2].join(" "));
            match args {
                ["pr", "list", ..] => Ok(GhCliOutput {
                    success: true,
                    stdout: r#"[
                        {
                            "number": 7,
                            "title": "Primary transport",
                            "state": "OPEN",
                            "url": "https://github.com/o/r/pull/7",
                            "mergeable": "MERGEABLE",
                            "mergeStateStatus": "CLEAN",
                            "statusCheckRollup": [],
                            "reviewDecision": "APPROVED"
                        }
                    ]"#
                    .to_string(),
                    stderr: String::new(),
                }),
                other => panic!("unexpected gh invocation: {other:?}"),
            }
        })
        .unwrap();

        assert_eq!(calls, vec!["pr list"]);
        assert_eq!(prs.len(), 1);
        assert_eq!(prs[0].number, 7);
        assert_eq!(prs[0].review_status, "APPROVED");
    }

    #[test]
    fn fetch_pr_list_with_falls_back_to_rest_when_pr_list_call_fails() {
        let repo_path = Path::new("/tmp/repo");
        let mut calls = Vec::new();

        let prs = fetch_pr_list_with(repo_path, |path, args| {
            assert_eq!(path, repo_path);
            calls.push(args[..2].join(" "));
            match args {
                ["pr", "list", ..] => Ok(GhCliOutput {
                    success: false,
                    stdout: String::new(),
                    stderr: "pr list unavailable".to_string(),
                }),
                ["api", "repos/{owner}/{repo}/pulls?state=all&per_page=20"] => Ok(GhCliOutput {
                    success: true,
                    stdout: r#"[
                        {
                            "number": 21,
                            "title": "REST fallback",
                            "state": "open",
                            "html_url": "https://github.com/o/r/pull/21"
                        }
                    ]"#
                    .to_string(),
                    stderr: String::new(),
                }),
                other => panic!("unexpected gh invocation: {other:?}"),
            }
        })
        .unwrap();

        assert_eq!(
            calls,
            vec![
                "pr list",
                "api repos/{owner}/{repo}/pulls?state=all&per_page=20"
            ]
        );
        assert_eq!(prs.len(), 1);
        assert_eq!(prs[0].number, 21);
        assert_eq!(prs[0].ci_status, "UNKNOWN");
    }

    #[test]
    fn pr_state_display() {
        assert_eq!(PrState::Open.to_string(), "OPEN");
        assert_eq!(PrState::Closed.to_string(), "CLOSED");
        assert_eq!(PrState::Merged.to_string(), "MERGED");
    }

    // --- SPEC #3200 gate-input adapters ---

    #[test]
    fn parse_open_pr_number_returns_highest_and_handles_empty() {
        assert_eq!(
            parse_open_pr_number(r#"[{"number":12},{"number":34}]"#),
            Some(34),
            "most recent (highest) open PR",
        );
        assert_eq!(parse_open_pr_number("[]"), None, "no open PR");
        assert_eq!(parse_open_pr_number("not json"), None, "unparseable → none");
    }

    #[test]
    fn parse_pr_head_sha_extracts_or_fails_closed() {
        assert_eq!(
            parse_pr_head_sha(r#"{"headRefOid":"abc123"}"#),
            Some("abc123".to_string()),
        );
        assert_eq!(parse_pr_head_sha(r#"{"headRefOid":""}"#), None, "empty SHA");
        assert_eq!(parse_pr_head_sha("{}"), None, "missing field");
        assert_eq!(parse_pr_head_sha("nope"), None, "unparseable");
    }

    #[test]
    fn extract_status_check_rollup_returns_array_or_empty() {
        let body = r#"{"statusCheckRollup":[{"name":"build","status":"COMPLETED","conclusion":"SUCCESS"}]}"#;
        let rollup = extract_status_check_rollup(body);
        assert!(rollup.contains("\"build\""));
        assert!(rollup.starts_with('['));
        // null / missing / unparseable → "[]" (fail-closed → vacuous).
        assert_eq!(
            extract_status_check_rollup(r#"{"statusCheckRollup":null}"#),
            "[]"
        );
        assert_eq!(extract_status_check_rollup("{}"), "[]");
        assert_eq!(extract_status_check_rollup("nope"), "[]");
    }

    #[test]
    fn fetch_open_pr_number_for_branch_with_parses_and_fails_closed() {
        let repo = Path::new("/tmp/repo");
        let found = fetch_open_pr_number_for_branch_with(repo, "work/issue-42", |_p, args| {
            assert_eq!(args[0], "pr");
            assert!(args.contains(&"work/issue-42"));
            Ok(GhCliOutput {
                success: true,
                stdout: r#"[{"number":7}]"#.to_string(),
                stderr: String::new(),
            })
        });
        assert_eq!(found, Some(7));

        let failed = fetch_open_pr_number_for_branch_with(repo, "b", |_p, _args| {
            Ok(GhCliOutput {
                success: false,
                stdout: String::new(),
                stderr: "boom".to_string(),
            })
        });
        assert_eq!(failed, None, "gh failure → fail-closed None");
    }

    #[test]
    fn fetch_pr_status_check_rollup_with_fails_closed_to_empty_array() {
        let repo = Path::new("/tmp/repo");
        let ok = fetch_pr_status_check_rollup_with(repo, 7, |_p, _args| {
            Ok(GhCliOutput {
                success: true,
                stdout: r#"{"statusCheckRollup":[{"name":"ci","state":"SUCCESS"}]}"#.to_string(),
                stderr: String::new(),
            })
        });
        assert!(ok.contains("\"ci\""));
        let failed = fetch_pr_status_check_rollup_with(repo, 7, |_p, _args| {
            Err(GwtError::Git("nope".to_string()))
        });
        assert_eq!(failed, "[]", "any failure → vacuous, never a pass");
    }

    #[test]
    fn merge_pr_auto_with_arms_bound_to_head_sha_and_fails_closed() {
        let repo = Path::new("/tmp/repo");
        let armed = merge_pr_auto_with(repo, 7, "abc123", |_p, args| {
            // The arm MUST bind to the reviewed head SHA via --match-head-commit
            // so a head that advanced past review cannot merge unreviewed.
            assert_eq!(
                args,
                [
                    "pr",
                    "merge",
                    "7",
                    "--auto",
                    "--squash",
                    "--match-head-commit",
                    "abc123",
                ]
            );
            Ok(GhCliOutput {
                success: true,
                stdout: String::new(),
                stderr: String::new(),
            })
        });
        assert!(armed);
        let failed = merge_pr_auto_with(repo, 7, "abc123", |_p, _a| {
            Ok(GhCliOutput {
                success: false,
                stdout: String::new(),
                stderr: "nope".to_string(),
            })
        });
        assert!(!failed, "gh failure ⇒ not armed (fail-closed)");
        let errored = merge_pr_auto_with(repo, 7, "abc123", |_p, _a| {
            Err(GwtError::Git("x".to_string()))
        });
        assert!(!errored);
    }

    #[test]
    fn disable_pr_auto_merge_with_disarms() {
        let repo = Path::new("/tmp/repo");
        let ok = disable_pr_auto_merge_with(repo, 7, |_p, args| {
            assert_eq!(args, ["pr", "merge", "7", "--disable-auto"]);
            Ok(GhCliOutput {
                success: true,
                stdout: String::new(),
                stderr: String::new(),
            })
        });
        assert!(ok);
    }

    // SPEC #3200 Phase 7 / T-143: remote auto-merge state must be observable
    // independently from the mutation command so an ambiguous result can be
    // reconciled after a daemon restart instead of being collapsed to `false`.
    #[test]
    fn parse_pr_auto_merge_remote_state_distinguishes_open_armed_merged_and_closed() {
        assert_eq!(
            parse_pr_auto_merge_remote_state(
                r#"{"state":"OPEN","headRefOid":"abc123","autoMergeRequest":{"enabledAt":"2026-07-27T00:00:00Z"},"mergeCommit":null}"#,
            ),
            Some(PrAutoMergeRemoteState::Open {
                head_sha: "abc123".to_string(),
                auto_merge_requested: true,
            })
        );
        assert_eq!(
            parse_pr_auto_merge_remote_state(
                r#"{"state":"OPEN","headRefOid":"abc123","autoMergeRequest":null,"mergeCommit":null}"#,
            ),
            Some(PrAutoMergeRemoteState::Open {
                head_sha: "abc123".to_string(),
                auto_merge_requested: false,
            })
        );
        assert_eq!(
            parse_pr_auto_merge_remote_state(
                r#"{"state":"MERGED","headRefOid":"abc123","autoMergeRequest":null,"mergeCommit":{"oid":"merge456"}}"#,
            ),
            Some(PrAutoMergeRemoteState::Merged {
                head_sha: "abc123".to_string(),
            })
        );
        assert_eq!(
            parse_pr_auto_merge_remote_state(
                r#"{"state":"CLOSED","headRefOid":"abc123","autoMergeRequest":null,"mergeCommit":null}"#,
            ),
            Some(PrAutoMergeRemoteState::Closed {
                head_sha: "abc123".to_string(),
            })
        );
        assert_eq!(parse_pr_auto_merge_remote_state("not json"), None);
        assert_eq!(
            parse_pr_auto_merge_remote_state(r#"{"state":"OPEN","headRefOid":""}"#),
            None,
            "missing HEAD is not an authoritative readback"
        );
    }

    #[test]
    fn auto_merge_remote_read_pins_the_authorized_repository() {
        let state = fetch_pr_auto_merge_remote_state_with(
            Some("github.com/o/r"),
            Path::new("/repo"),
            7,
            |_, args| {
                assert_eq!(
                    args,
                    [
                        "pr",
                        "view",
                        "7",
                        "--json",
                        "state,headRefOid,autoMergeRequest,mergeCommit",
                        "--repo",
                        "github.com/o/r"
                    ]
                );
                Ok(GhCliOutput {
                    success: true,
                    stdout: r#"{"state":"OPEN","headRefOid":"abc123","autoMergeRequest":null}"#
                        .into(),
                    stderr: String::new(),
                })
            },
        )
        .unwrap();
        assert_eq!(
            state,
            PrAutoMergeRemoteState::Open {
                head_sha: "abc123".into(),
                auto_merge_requested: false
            }
        );
    }

    #[test]
    fn arm_pr_auto_merge_preserves_confirmed_already_target_and_head_changed_outcomes() {
        let repo = Path::new("/tmp/repo");
        let mut calls = 0;
        let already_armed = arm_pr_auto_merge_with(
            None,
            repo,
            7,
            "abc123",
            &PrAutoMergeRemoteState::Open {
                head_sha: "abc123".to_string(),
                auto_merge_requested: true,
            },
            |_p, _args| {
                calls += 1;
                Ok(GhCliOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            },
        );
        assert_eq!(already_armed, AutoMergeMutationOutcome::AlreadyTargetState);
        assert!(already_armed.is_success());
        assert_eq!(calls, 0, "already-armed readback must not re-submit");

        let already_merged = arm_pr_auto_merge_with(
            None,
            repo,
            7,
            "abc123",
            &PrAutoMergeRemoteState::Merged {
                head_sha: "abc123".to_string(),
            },
            |_p, _args| {
                calls += 1;
                unreachable!("already-merged readback must not re-submit")
            },
        );
        assert_eq!(already_merged, AutoMergeMutationOutcome::AlreadyTargetState);
        assert!(already_merged.is_success());
        assert_eq!(
            calls, 0,
            "same-head merged readback is already the target state"
        );

        let merged_head_changed = arm_pr_auto_merge_with(
            None,
            repo,
            7,
            "abc123",
            &PrAutoMergeRemoteState::Merged {
                head_sha: "def456".to_string(),
            },
            |_p, _args| {
                calls += 1;
                unreachable!("changed merged HEAD must reject before mutation")
            },
        );
        assert_eq!(
            merged_head_changed,
            AutoMergeMutationOutcome::HeadChanged {
                expected: "abc123".to_string(),
                actual: "def456".to_string(),
            }
        );
        assert!(!merged_head_changed.is_success());
        assert_eq!(calls, 0, "changed merged HEAD must not re-submit");

        let head_changed = arm_pr_auto_merge_with(
            None,
            repo,
            7,
            "abc123",
            &PrAutoMergeRemoteState::Open {
                head_sha: "def456".to_string(),
                auto_merge_requested: false,
            },
            |_p, _args| {
                calls += 1;
                Ok(GhCliOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            },
        );
        assert_eq!(
            head_changed,
            AutoMergeMutationOutcome::HeadChanged {
                expected: "abc123".to_string(),
                actual: "def456".to_string(),
            }
        );
        assert!(!head_changed.is_success());
        assert_eq!(calls, 0, "changed HEAD must reject before mutation");

        let confirmed = arm_pr_auto_merge_with(
            Some("github.com/o/r"),
            repo,
            7,
            "abc123",
            &PrAutoMergeRemoteState::Open {
                head_sha: "abc123".to_string(),
                auto_merge_requested: false,
            },
            |_p, args| {
                if args.first() == Some(&"api") {
                    // Issue #7697: the settings read is pinned like the arm.
                    assert_eq!(args, ["api", "repos/o/r", "--hostname", "github.com"]);
                    return Ok(GhCliOutput {
                        success: true,
                        stdout: r#"{"allow_squash_merge":false,"allow_merge_commit":true,"allow_rebase_merge":true}"#.to_string(),
                        stderr: String::new(),
                    });
                }
                calls += 1;
                assert_eq!(
                    args,
                    [
                        "pr",
                        "merge",
                        "7",
                        "--auto",
                        "--merge",
                        "--match-head-commit",
                        "abc123",
                        "--repo",
                        "github.com/o/r",
                    ]
                );
                Ok(GhCliOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            },
        );
        assert_eq!(confirmed, AutoMergeMutationOutcome::Confirmed);
        assert!(confirmed.is_success());
        assert_eq!(calls, 1);
    }

    /// Issue #7697: squash stays the method wherever it is allowed or the
    /// setting cannot be read; otherwise the first allowed method is used.
    #[test]
    fn arm_pr_auto_merge_uses_a_merge_method_the_repository_allows() {
        let remote = PrAutoMergeRemoteState::Open {
            head_sha: "abc123".to_string(),
            auto_merge_requested: false,
        };
        let method_for = |settings: Option<&str>| {
            let mut method = String::new();
            let outcome = arm_pr_auto_merge_with(
                None,
                Path::new("/tmp/repo"),
                7,
                "abc123",
                &remote,
                |_p, args| {
                    if args.first() == Some(&"api") {
                        assert_eq!(args, ["api", "repos/{owner}/{repo}"]);
                        return Ok(GhCliOutput {
                            success: settings.is_some(),
                            stdout: settings.unwrap_or_default().to_string(),
                            stderr: String::new(),
                        });
                    }
                    method = args[4].to_string();
                    Ok(GhCliOutput {
                        success: true,
                        stdout: String::new(),
                        stderr: String::new(),
                    })
                },
            );
            assert_eq!(outcome, AutoMergeMutationOutcome::Confirmed);
            method
        };
        assert_eq!(
            method_for(Some(
                r#"{"allow_squash_merge":true,"allow_merge_commit":true}"#
            )),
            "--squash"
        );
        assert_eq!(
            method_for(Some(
                r#"{"allow_squash_merge":false,"allow_merge_commit":false,"allow_rebase_merge":true}"#
            )),
            "--rebase"
        );
        assert_eq!(method_for(Some("{}")), "--squash", "settings not exposed");
        assert_eq!(method_for(None), "--squash", "settings read failed");
    }

    /// Issue #7697: the inventory names the open PRs that have auto-merge
    /// requested, from the same single read as the branch index.
    #[test]
    fn open_pr_inventory_reports_which_prs_have_auto_merge_requested() {
        let mut calls = 0;
        let inventory = try_fetch_open_pr_inventory_with(Path::new("/repo"), |_, _| {
            calls += 1;
            Ok(GhCliOutput {
                success: true,
                stdout: "HTTP/2.0 200 OK\n\r\n".to_owned()
                    + r#"[{"number":7,"head":{"ref":"work/issue-43","sha":"aaa111"},"auto_merge":{"merge_method":"merge"}},{"number":8,"head":{"ref":"work/issue-44"},"auto_merge":null},{"number":9,"head":{"ref":"work/issue-45"}}]"#,
                stderr: String::new(),
            })
        })
        .expect("open PR inventory");
        assert_eq!(calls, 1);
        assert_eq!(inventory.numbers_by_branch.get("work/issue-44"), Some(&8));
        assert_eq!(
            inventory
                .auto_merge_requested
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [7]
        );
        // Issue #8041: a head is listed only when both its ref and SHA are known.
        assert_eq!(
            inventory.heads,
            [OpenPrHead {
                number: 7,
                head_ref: "work/issue-43".to_string(),
                head_sha: "aaa111".to_string(),
                ..Default::default()
            }]
        );
    }

    /// Issue #9997: where an open PR comes from, where it goes, and which
    /// Issues of this repository its body says it closes.
    #[test]
    fn open_pr_inventory_says_where_a_pull_request_comes_from_and_what_it_closes() {
        let row = serde_json::json!([{
            "number": 9,
            "head": {"ref": "claude/fix", "sha": "aaa111", "repo": {"full_name": "owner/repo"}},
            "base": {"ref": "develop", "repo": {"full_name": "owner/repo"}},
            "body": "Closes #42, fixes: Owner/Repo#43\nResolves https://github.com/owner/repo/issues/44\nCloses other/repo#45\nCloses https://github.com/other/repo/issues/46\nRefs #47\ncloses #42",
        }]);
        let inventory = try_fetch_open_pr_inventory_with(Path::new("/repo"), |_, _| {
            Ok(GhCliOutput {
                success: true,
                stdout: format!("HTTP/2.0 200 OK\n\r\n{row}"),
                stderr: String::new(),
            })
        })
        .expect("open PR inventory");
        assert_eq!(
            inventory.heads,
            [OpenPrHead {
                number: 9,
                head_ref: "claude/fix".to_string(),
                head_sha: "aaa111".to_string(),
                head_repo: "owner/repo".to_string(),
                base_ref: "develop".to_string(),
                closes: vec![42, 43, 44],
            }]
        );
    }

    #[test]
    fn arm_pr_auto_merge_preserves_pre_submit_and_remote_unknown_failures() {
        let repo = Path::new("/tmp/repo");
        let remote = PrAutoMergeRemoteState::Open {
            head_sha: "abc123".to_string(),
            auto_merge_requested: false,
        };

        let pre_submit = arm_pr_auto_merge_with(None, repo, 7, "abc123", &remote, |_p, _args| {
            Err(AutoMergeCommandError::PreSubmit(
                "gh executable unavailable".to_string(),
            ))
        });
        assert_eq!(
            pre_submit,
            AutoMergeMutationOutcome::PreSubmit("gh executable unavailable".to_string())
        );

        let ambiguous = arm_pr_auto_merge_with(None, repo, 7, "abc123", &remote, |_p, _args| {
            Err(AutoMergeCommandError::RemoteOutcomeUnknown(
                "deadline expired after process start".to_string(),
            ))
        });
        assert_eq!(
            ambiguous,
            AutoMergeMutationOutcome::RemoteOutcomeUnknown(
                "deadline expired after process start".to_string()
            )
        );
    }

    #[test]
    fn disarm_pr_auto_merge_treats_already_disarmed_as_success_and_preserves_failures() {
        let repo = Path::new("/tmp/repo");
        let mut calls = 0;
        let already_disarmed = disarm_pr_auto_merge_with(
            repo,
            7,
            &PrAutoMergeRemoteState::Open {
                head_sha: "abc123".to_string(),
                auto_merge_requested: false,
            },
            |_p, _args| {
                calls += 1;
                Ok(GhCliOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            },
            || unreachable!("no disarm was submitted, so nothing is read back"),
        );
        assert_eq!(
            already_disarmed,
            AutoMergeMutationOutcome::AlreadyTargetState
        );
        assert!(already_disarmed.is_success());
        assert_eq!(calls, 0, "already-disarmed PR must not be mutated again");

        let closed = disarm_pr_auto_merge_with(
            repo,
            7,
            &PrAutoMergeRemoteState::Closed {
                head_sha: "abc123".to_string(),
            },
            |_p, _args| {
                calls += 1;
                Ok(GhCliOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            },
            || unreachable!("no disarm was submitted, so nothing is read back"),
        );
        assert_eq!(closed, AutoMergeMutationOutcome::AlreadyTargetState);
        assert!(closed.is_success());
        assert_eq!(calls, 0);

        let merged = disarm_pr_auto_merge_with(
            repo,
            7,
            &PrAutoMergeRemoteState::Merged {
                head_sha: "abc123".to_string(),
            },
            |_p, _args| {
                calls += 1;
                Ok(GhCliOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            },
            || unreachable!("no disarm was submitted, so nothing is read back"),
        );
        assert_eq!(
            merged,
            AutoMergeMutationOutcome::AuthorityMismatch(
                "pull request merged before kill-switch disarm was confirmed".to_string()
            )
        );
        assert!(!merged.is_success());
        assert_eq!(calls, 0, "a merged PR cannot be disarmed after the fact");

        let armed = PrAutoMergeRemoteState::Open {
            head_sha: "abc123".to_string(),
            auto_merge_requested: true,
        };
        let disarmed = || {
            Some(PrAutoMergeRemoteState::Open {
                head_sha: "abc123".to_string(),
                auto_merge_requested: false,
            })
        };
        let gh_exit = |success: bool, stderr: &str| {
            Ok(GhCliOutput {
                success,
                stdout: String::new(),
                stderr: stderr.to_string(),
            })
        };
        let confirmed = disarm_pr_auto_merge_with(
            repo,
            7,
            &armed,
            |_p, args| {
                calls += 1;
                assert_eq!(args, ["pr", "merge", "7", "--disable-auto"]);
                gh_exit(true, "")
            },
            disarmed,
        );
        assert_eq!(confirmed, AutoMergeMutationOutcome::Confirmed);
        assert_eq!(calls, 1);

        let pre_submit = disarm_pr_auto_merge_with(
            repo,
            7,
            &armed,
            |_p, _args| Err(AutoMergeCommandError::PreSubmit("not started".to_string())),
            || unreachable!("gh never started, so nothing is read back"),
        );
        assert_eq!(
            pre_submit,
            AutoMergeMutationOutcome::PreSubmit("not started".to_string())
        );

        let ambiguous = disarm_pr_auto_merge_with(
            repo,
            7,
            &armed,
            |_p, _args| {
                Err(AutoMergeCommandError::RemoteOutcomeUnknown(
                    "response lost".to_string(),
                ))
            },
            || unreachable!("the next attempt starts from its own readback"),
        );
        assert_eq!(
            ambiguous,
            AutoMergeMutationOutcome::RemoteOutcomeUnknown("response lost".to_string())
        );
    }

    /// Issue #7697 AC-6: `gh` exiting zero does not prove the disarm. Only a
    /// readback showing auto-merge no longer requested does, and a `gh` that
    /// ran and left it requested is a failure a human has to resolve.
    #[test]
    fn issue_7697_disarm_is_confirmed_only_by_a_github_readback() {
        let repo = Path::new("/tmp/repo");
        let armed = PrAutoMergeRemoteState::Open {
            head_sha: "abc123".to_string(),
            auto_merge_requested: true,
        };
        let gh_exit = |success: bool, stderr: &str| {
            Ok(GhCliOutput {
                success,
                stdout: String::new(),
                stderr: stderr.to_string(),
            })
        };
        let disarm =
            |success: bool, stderr: &'static str, after: Option<PrAutoMergeRemoteState>| {
                disarm_pr_auto_merge_with(
                    repo,
                    7,
                    &armed,
                    |_p, _args| gh_exit(success, stderr),
                    || after.clone(),
                )
            };

        let still_armed = disarm(true, "", Some(armed.clone()));
        assert_eq!(
            still_armed,
            AutoMergeMutationOutcome::AuthorityMismatch(
                "auto-merge is still requested on GitHub after the disarm reported success"
                    .to_string()
            )
        );
        assert!(!still_armed.is_success());

        // The production failure: `gh` exited 1 without reaching GitHub.
        assert_eq!(
            disarm(false, "fatal: not a git repository\n", Some(armed.clone())),
            AutoMergeMutationOutcome::AuthorityMismatch(
                "auto-merge is still requested on GitHub; the disarm failed: fatal: not a git repository"
                    .to_string()
            )
        );

        // A non-zero exit whose mutation did apply is still a disarm.
        assert_eq!(
            disarm(
                false,
                "warning",
                Some(PrAutoMergeRemoteState::Closed {
                    head_sha: "abc123".to_string(),
                })
            ),
            AutoMergeMutationOutcome::Confirmed
        );

        assert_eq!(
            disarm(
                true,
                "",
                Some(PrAutoMergeRemoteState::Merged {
                    head_sha: "abc123".to_string(),
                })
            ),
            AutoMergeMutationOutcome::AuthorityMismatch(
                "pull request merged before kill-switch disarm was confirmed".to_string()
            )
        );

        assert_eq!(
            disarm(true, "", None),
            AutoMergeMutationOutcome::RemoteOutcomeUnknown(
                "auto-merge readback unavailable after the disarm".to_string()
            )
        );
    }

    /// Issue #7697 AC-6: a workspace home is not a Git repository, so an arm
    /// or disarm started there never reached GitHub.
    #[test]
    fn issue_7697_auto_merge_commands_run_from_the_child_bare_repository() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bare_repo = tmp.path().join("repo.git");
        let init = gwt_core::process::hidden_command("git")
            .args([
                "init",
                "--bare",
                bare_repo.to_str().expect("bare repo path"),
            ])
            .output()
            .expect("git init --bare");
        assert!(init.status.success());
        let expected = gwt_core::paths::normalize_windows_child_process_path(
            &std::fs::canonicalize(&bare_repo).expect("canonical bare repo"),
        );
        let mut observed_cwd = None;

        let output = run_auto_merge_command_with(
            tmp.path(),
            &["pr", "merge", "7", "--disable-auto"],
            |cwd, _args| {
                observed_cwd = Some(cwd.to_path_buf());
                Ok(GhCliOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            },
        )
        .expect("fake gh");

        assert!(output.success);
        assert_eq!(observed_cwd.as_deref(), Some(expected.as_path()));
    }

    #[test]
    fn parse_pr_merge_commit_sha_extracts_or_fails_closed() {
        assert_eq!(
            parse_pr_merge_commit_sha(r#"{"mergeCommit":{"oid":"deadbeef"}}"#),
            Some("deadbeef".to_string()),
        );
        assert_eq!(
            parse_pr_merge_commit_sha(r#"{"mergeCommit":null}"#),
            None,
            "not merged yet"
        );
        assert_eq!(parse_pr_merge_commit_sha("{}"), None);
        assert_eq!(parse_pr_merge_commit_sha("nope"), None);
    }

    #[test]
    fn fetch_pr_diff_with_truncates_and_fails_closed() {
        let repo = Path::new("/tmp/repo");
        let big = "x".repeat(5000);
        let diff = fetch_pr_diff_with(repo, 7, 100, {
            let big = big.clone();
            move |_p, args| {
                assert_eq!(args, ["pr", "diff", "7"]);
                Ok(GhCliOutput {
                    success: true,
                    stdout: big.clone(),
                    stderr: String::new(),
                })
            }
        })
        .expect("diff present");
        assert!(diff.contains("diff truncated"));
        assert!(diff.len() < 5000);

        let failed = fetch_pr_diff_with(repo, 7, 100, |_p, _a| {
            Ok(GhCliOutput {
                success: false,
                stdout: String::new(),
                stderr: "no pr".to_string(),
            })
        });
        assert_eq!(failed, None, "gh failure → None");
    }

    /// Issue #7300 AC-1: a pull request over GitHub's 300-file diff limit is
    /// read through the paged files API instead of failing forever.
    #[test]
    fn oversized_pr_diff_is_rebuilt_from_the_paged_files_api() {
        assert!(pr_diff_exceeds_github_limit(
            "gh pr diff: could not find pull request diff: HTTP 406: Sorry, the diff exceeded \
             the maximum number of files (300). Consider using 'List pull requests files' API"
        ));
        assert!(!pr_diff_exceeds_github_limit("gh pr diff: HTTP 502"));
        assert!(!pr_diff_exceeds_github_limit("gh pr diff: no pr"));

        let repo = Path::new("/tmp/repo");
        let mut paths = Vec::new();
        let diff = try_fetch_pr_files_diff_with(repo, 7, 200_000, |_p, args| {
            paths.push(args[1].to_string());
            let (link, body) = if args[1].ends_with("page=1") {
                (
                    "Link: <repos/o/r/pulls/7/files?per_page=100&page=2>; rel=\"next\"\r\n",
                    r#"[{"filename":"a.rs","status":"modified","patch":"@@ -1 +1 @@\n-old\n+new"}]"#,
                )
            } else {
                (
                    "",
                    r#"[{"filename":"b.rs","previous_filename":"z.rs","status":"renamed"}]"#,
                )
            };
            Ok(GhCliOutput {
                success: true,
                stdout: format!("HTTP/2.0 200 OK\r\n{link}\r\n{body}"),
                stderr: String::new(),
            })
        })
        .expect("files diff");
        assert_eq!(
            paths,
            [
                "repos/{owner}/{repo}/pulls/7/files?per_page=100&page=1",
                "repos/o/r/pulls/7/files?per_page=100&page=2",
            ]
        );
        assert_eq!(
            diff,
            "diff --git a/a.rs b/a.rs\n# status: modified\n@@ -1 +1 @@\n-old\n+new\n\
             diff --git a/z.rs b/b.rs\n# status: renamed\n# patch not provided by GitHub\n"
        );

        let failed = try_fetch_pr_files_diff_with(repo, 7, 200_000, |_p, _a| {
            Ok(GhCliOutput {
                success: false,
                stdout: String::new(),
                stderr: "HTTP 502".to_string(),
            })
        });
        assert!(failed.is_err(), "a failed page fails the whole read");
    }

    fn sample_inventory_fields() -> PrInventoryFields {
        PrInventoryFields {
            number: 1,
            title: "feat: example".to_string(),
            url: "https://github.com/o/r/pull/1".to_string(),
            is_draft: false,
            head_ref_name: "work/issue-10".to_string(),
            head_sha: None,
            is_cross_repository: None,
            base_ref_name: "develop".to_string(),
            updated_at: Some("2026-08-30T00:00:00Z".parse().expect("now")),
            created_at: Some("2026-08-30T00:00:00Z".parse().expect("created")),
            mergeable: "MERGEABLE".to_string(),
            merge_state_status: "CLEAN".to_string(),
            ci_status: "SUCCESS".to_string(),
            check_counts: None,
            review_status: "APPROVED".to_string(),
            body: "Closes #10".to_string(),
            fallback_owner_closed: false,
            auto_merge_enabled: false,
            merge_queue: None,
            required_status_checks_strict: None,
            closing_issues: vec![],
            conflict: None,
            unresolved_review_threads: None,
            coderabbit_review_complete: None,
            held_as_draft: None,
        }
    }

    #[test]
    fn external_fork_inventory_explains_delegation_or_human_merge_fallback() {
        let mut row = serde_json::json!({
            "number":17,"title":"External contribution","state":"OPEN","isDraft":false,
            "headRefName":"contribution","headRefOid":"a".repeat(40),
            "isCrossRepository":true,"mergeable":"MERGEABLE","mergeStateStatus":"CLEAN",
            "statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"}],
            "reviewDecision":"APPROVED","autoMergeRequest":null,
        });
        let read = |row: &serde_json::Value| {
            parse_pr_inventory_json(&serde_json::json!([row]).to_string(), UtcTimestamp::now())
                .unwrap()
                .remove(0)
        };
        let external = read(&row);
        assert_eq!(external.head_sha.as_deref(), row["headRefOid"].as_str());
        assert_eq!(external.is_cross_repository, Some(true));
        assert!(!external.default_action_executable);
        assert!(external.default_action.contains("human merge required"));
        assert!(external.default_action.contains("external fork"));
        assert!(external
            .fallback
            .as_deref()
            .unwrap()
            .contains("pr.auto_merge.enable"));
        row["autoMergeRequest"] = serde_json::json!({"enabledAt":"2026-10-21T00:00:00Z"});
        assert!(!read(&row).default_action.contains("human merge required"));
        row["isCrossRepository"] = false.into();
        row["autoMergeRequest"] = serde_json::Value::Null;
        assert_eq!(read(&row).default_action, "propose merge");
        row.as_object_mut().unwrap().remove("isCrossRepository");
        assert_eq!(
            read(&row).default_action,
            "propose merge",
            "unread metadata stays unknown"
        );
        row["isCrossRepository"] = true.into();
        row["mergeStateStatus"] = "BEHIND".into();
        row[GWT_STRICT_STATUS_CHECKS_KEY] = false.into();
        assert!(read(&row).default_action.contains("human merge required"));
    }

    /// A Draft PR whose promotion conditions are all met (SPEC #3835 AC-12).
    fn promotable_fields() -> PrInventoryFields {
        PrInventoryFields {
            is_draft: true,
            check_counts: Some(PrCheckCounts {
                success: 16,
                skipped: 2,
                total: 18,
                ..PrCheckCounts::default()
            }),
            unresolved_review_threads: Some(0),
            coderabbit_review_complete: Some(true),
            held_as_draft: Some(false),
            body: "User Verification Result: deferred (autonomous execution)\n\
                   Agent Visual Check: n/a (no UI surface)\n"
                .to_string(),
            ..sample_inventory_fields()
        }
    }

    fn monitor_lifecycle_payload() -> serde_json::Value {
        serde_json::json!({
            "number": 42, "title": "Fix issue", "url": "https://github.com/o/r/pull/42",
            "state": "OPEN", "isDraft": false, "headRefName": "work/issue-4157",
            "baseRefName": "develop", "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            "statusCheckRollup": [{"status": "COMPLETED", "conclusion": "SUCCESS"}]
        })
    }

    #[test]
    fn issue_4157_monitor_lifecycle_reads_pending_and_green_without_review_hydration() {
        for (checks, expected) in [
            (
                serde_json::json!([{"status": "IN_PROGRESS"}]),
                "IN-PROGRESS",
            ),
            (
                serde_json::json!([{"conclusion": "SUCCESS"}]),
                "MERGE-CANDIDATE",
            ),
        ] {
            let mut value = monitor_lifecycle_payload();
            value["statusCheckRollup"] = checks;
            value["autoMergeRequest"] = if expected == "MERGE-CANDIDATE" {
                serde_json::json!({"enabledAt": "2026-11-26T00:00:00Z"})
            } else {
                serde_json::Value::Null
            };
            let mut calls = 0;
            let (state, item) = try_fetch_pr_lifecycle_for_monitor_with(
                Path::new("/repo"), 42, |_, args| {
                    calls += 1;
                    assert_eq!(&args[..4], &["pr", "view", "42", "--json"]);
                    assert_eq!(args[4], "number,title,url,state,isDraft,headRefName,baseRefName,mergeable,mergeStateStatus,statusCheckRollup,autoMergeRequest");
                    Ok(GhCliOutput { success: true, stdout: value.to_string(), stderr: String::new() })
                },
            ).unwrap();
            assert_eq!(state, PrState::Open);
            assert_eq!(item.lifecycle, expected);
            assert_eq!(item.auto_merge_enabled, expected == "MERGE-CANDIDATE");
            assert_eq!(calls, 1);
            assert_eq!(item.unresolved_review_threads, None);
        }
    }

    #[test]
    fn issue_4157_monitor_lifecycle_preserves_repair_classes_and_behind_policy() {
        for (mergeable, merge_status, strict, expected) in [
            ("MERGEABLE", "CLEAN", None, "CI-RED"),
            ("CONFLICTING", "DIRTY", None, "CONFLICTED"),
            ("MERGEABLE", "BEHIND", Some(false), "CI-RED"),
            ("MERGEABLE", "BEHIND", Some(true), "BEHIND"),
        ] {
            let mut value = monitor_lifecycle_payload();
            value["mergeable"] = mergeable.into();
            value["mergeStateStatus"] = merge_status.into();
            value["statusCheckRollup"] = serde_json::json!([{"conclusion": "FAILURE"}]);
            let mut calls = 0;
            let (_, item) = try_fetch_pr_lifecycle_for_monitor_with(
                Path::new("/repo"), 42, |_, args| {
                    calls += 1;
                    let stdout = if args[0] == "pr" {
                        value.to_string()
                    } else {
                        assert_eq!(&args[..2], &["api", "graphql"]);
                        assert!(args.iter().any(|arg| arg.contains("requiresStrictStatusChecks")));
                        assert!(!args.iter().any(|arg| arg.contains("reviewThreads")));
                        serde_json::json!({"data":{"repository":{"pr_42":{
                            "baseRef":{"branchProtectionRule":{"requiresStrictStatusChecks":strict}},
                            "isMergeQueueEnabled":false
                        }}}}).to_string()
                    };
                    Ok(GhCliOutput { success: true, stdout, stderr: String::new() })
                },
            ).unwrap();
            assert_eq!(item.lifecycle, expected);
            assert_eq!(item.required_status_checks_strict, strict);
            assert_eq!(calls, if strict.is_some() { 2 } else { 1 });
        }
    }

    #[test]
    fn issue_4157_monitor_lifecycle_returns_terminal_state_without_checks() {
        for (remote, expected) in [("CLOSED", PrState::Closed), ("MERGED", PrState::Merged)] {
            let mut value = monitor_lifecycle_payload();
            value["state"] = remote.into();
            value.as_object_mut().unwrap().remove("statusCheckRollup");
            let (state, _) =
                try_fetch_pr_lifecycle_for_monitor_with(Path::new("/repo"), 42, |_, args| {
                    assert_eq!(args[0], "pr");
                    Ok(GhCliOutput {
                        success: true,
                        stdout: value.to_string(),
                        stderr: String::new(),
                    })
                })
                .unwrap();
            assert_eq!(state, expected);
        }
    }

    #[test]
    fn issue_4157_monitor_lifecycle_refuses_incomplete_or_failed_reads() {
        for field in [
            "number",
            "state",
            "isDraft",
            "headRefName",
            "statusCheckRollup",
        ] {
            let mut value = monitor_lifecycle_payload();
            value.as_object_mut().unwrap().remove(field);
            assert!(
                try_fetch_pr_lifecycle_for_monitor_with(Path::new("/repo"), 42, |_, _| Ok(
                    GhCliOutput {
                        success: true,
                        stdout: value.to_string(),
                        stderr: String::new(),
                    }
                ),)
                .is_err(),
                "missing {field} must not release the hold"
            );
        }
        assert!(
            try_fetch_pr_lifecycle_for_monitor_with(Path::new("/repo"), 42, |_, _| Ok(
                GhCliOutput {
                    success: false,
                    stdout: String::new(),
                    stderr: "read failed".into(),
                }
            ),)
            .is_err()
        );
        assert!(
            try_fetch_pr_lifecycle_for_monitor_with(Path::new("/repo"), 42, |_, _| Err(
                GwtError::Other("deadline".into())
            ),)
            .is_err()
        );
    }

    #[test]
    fn completion_snapshot_reads_current_pr_and_review_without_inventory_cache() {
        let calls = std::cell::RefCell::new(Vec::new());
        let snapshot = fetch_pr_completion_snapshot_with(Some("github.com/o/r"), Path::new("/repo"), 42, |_, args| {
            calls.borrow_mut().push(args.join(" "));
            let stdout = if args[0] == "pr" {
                serde_json::json!({"number":42,"state":"OPEN","isDraft":false,"headRefName":"work/issue-5034","headRefOid":"verified-head","url":"https://github.com/o/r/pull/42","mergeable":"MERGEABLE","mergeStateStatus":"BEHIND","statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"}],"body":"Agent Visual Check: n/a (no UI surface)"}).to_string()
            } else if args.iter().any(|arg| arg.contains("requiresStrictStatusChecks")) {
                assert!(args.contains(&"owner=o"), "strict policy must use the authorized repository: {args:?}");
                assert!(args.contains(&"repo=r"));
                serde_json::json!({"data":{"repository":{"pr_42":{
                    "baseRef":{"branchProtectionRule":{"requiresStrictStatusChecks":false}},
                    "isMergeQueueEnabled":false
                }}}}).to_string()
            } else {
                serde_json::json!({"data":{"repository":{"pullRequest":{
                    "reviewThreads":{"nodes":[],"pageInfo":{"hasNextPage":false}},
                    "commits":{"nodes":[{"commit":{"committedDate":"2026-10-09T00:00:00Z"}}]},
                    "latestReviews":{"nodes":[{"author":{"login":"coderabbitai"},"submittedAt":"2026-10-09T00:01:00Z"}]}
                }}}}).to_string()
            };
            Ok(GhCliOutput { success: true, stdout, stderr: String::new() })
        }).unwrap();
        assert_eq!(snapshot.head_sha, "verified-head");
        assert_eq!(snapshot.inventory.completion_blocker(), None);
        assert_eq!(calls.borrow().len(), 3);
        assert!(calls.borrow()[0].starts_with("pr view 42 --json"));
        assert!(calls.borrow()[1].starts_with("api graphql"));
        assert!(calls.borrow()[1].contains("pageInfo { hasNextPage }"));
        assert!(calls.borrow()[0].ends_with("--repo github.com/o/r"));
        assert!(calls.borrow()[1].ends_with("--hostname github.com"));
        assert!(calls.borrow()[2].ends_with("--hostname github.com"));
    }

    #[test]
    fn completion_snapshot_ignores_only_superseded_cancelled_checks() {
        let check = |workflow, started_at, conclusion| {
            serde_json::json!({
                "__typename": "CheckRun", "name": "verify", "workflowName": workflow,
                "startedAt": started_at, "status": "COMPLETED", "conclusion": conclusion
            })
        };
        let old = check("CI", "2026-10-09T00:01:00Z", "CANCELLED");
        let new = check("CI", "2026-10-09T00:02:00Z", "SUCCESS");
        let blocker = |checks: Vec<serde_json::Value>| {
            let payload = serde_json::json!({
                "number": 42, "state": "OPEN", "isDraft": false, "headRefName": "work/issue-7310",
                "headRefOid": "same-head", "url": "https://github.com/o/r/pull/42",
                "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "statusCheckRollup": checks,
                "body": "Agent Visual Check: n/a (no UI surface)"
            });
            fetch_pr_completion_snapshot_with(None, Path::new("/repo"), 42, |_, args| {
                let stdout = if args[0] == "pr" {
                    payload.to_string()
                } else {
                    serde_json::json!({"data":{"repository":{"pullRequest":{
                        "reviewThreads":{"nodes":[],"pageInfo":{"hasNextPage":false}}
                    }}}})
                    .to_string()
                };
                Ok(GhCliOutput {
                    success: true,
                    stdout,
                    stderr: String::new(),
                })
            })
            .unwrap()
            .inventory
            .completion_blocker()
        };
        assert_eq!(blocker(vec![new.clone(), old.clone()]), None);
        let red = Some("checks_not_green");
        assert_eq!(blocker(vec![old.clone()]), red);
        assert_eq!(
            blocker(vec![
                old.clone(),
                check("Other CI", "2026-10-09T00:02:00Z", "SUCCESS")
            ]),
            red
        );
        assert_eq!(
            blocker(vec![old, check("CI", "2026-10-09T00:02:00Z", "FAILURE")]),
            red
        );
        assert_eq!(
            blocker(vec![new, check("CI", "2026-10-09T00:03:00Z", "CANCELLED")]),
            red
        );
    }

    #[test]
    fn completion_snapshot_refuses_unknown_draft_and_unread_review() {
        let payload = serde_json::json!({"number":42,"state":"OPEN","headRefName":"work/issue-5034","headRefOid":"head","url":"https://github.com/o/r/pull/42","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"}],"body":"Agent Visual Check: n/a (no UI surface)"});
        let read = |value: serde_json::Value| {
            fetch_pr_completion_snapshot_with(None, Path::new("/repo"), 42, |_, args| {
                Ok(GhCliOutput {
                    success: args[0] == "pr",
                    stdout: value.to_string(),
                    stderr: "unread review".into(),
                })
            })
        };
        assert!(read(payload.clone()).is_err());
        let mut with_draft = payload;
        with_draft["isDraft"] = serde_json::json!(true);
        let snapshot = read(with_draft).unwrap();
        assert_eq!(
            snapshot.inventory.completion_blocker(),
            Some("review_threads_unknown")
        );
    }

    #[test]
    fn completion_snapshot_refuses_truncated_review_threads() {
        let snapshot = fetch_pr_completion_snapshot_with(None, Path::new("/repo"), 42, |_, args| {
            let stdout = if args[0] == "pr" {
                serde_json::json!({"number":42,"state":"OPEN","isDraft":true,"headRefName":"work/issue-5034","headRefOid":"head","url":"https://github.com/o/r/pull/42","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"}],"body":"Agent Visual Check: n/a (no UI surface)"})
            } else {
                serde_json::json!({"data":{"repository":{"pullRequest":{
                    "reviewThreads":{"nodes":[],"pageInfo":{"hasNextPage":true}},
                    "latestReviews":{"nodes":[{"author":{"login":"coderabbitai"},"submittedAt":"2026-10-09T00:01:00Z"}]}
                }}}})
            };
            Ok(GhCliOutput { success: true, stdout: stdout.to_string(), stderr: String::new() })
        }).unwrap();
        assert_eq!(
            snapshot.inventory.completion_blocker(),
            Some("review_threads_unknown")
        );
    }

    /// Issue #7810 AC-1b: a PR with no CodeRabbit review — unread, never
    /// posted, or skipped by a rate limit — is promotable and completable on
    /// its required checks alone.
    #[test]
    fn issue_7810_coderabbit_review_is_not_a_promotion_or_completion_condition() {
        for coderabbit in [None, Some(false), Some(true)] {
            let fields = PrInventoryFields {
                coderabbit_review_complete: coderabbit,
                ..promotable_fields()
            };
            assert_eq!(ready_to_promote_blocker(&fields), None, "{coderabbit:?}");
            let row = inventory_item_from_fields(
                fields,
                UtcTimestamp::now(),
                &PrInventoryOptions::default(),
            );
            assert_eq!(row.completion_blocker(), None, "{coderabbit:?}");
        }
    }

    #[test]
    fn completion_uses_non_strict_behind_policy_without_changing_promotion_taxonomy() {
        let mut fields = promotable_fields();
        fields.merge_state_status = "BEHIND".into();
        assert_eq!(ready_to_promote_blocker(&fields), Some("behind_base"));
        let row = |fields| {
            inventory_item_from_fields(fields, UtcTimestamp::now(), &PrInventoryOptions::default())
        };
        assert_eq!(
            row(fields.clone()).completion_blocker(),
            Some("behind_base")
        );
        fields.required_status_checks_strict = Some(false);
        assert_eq!(row(fields).completion_blocker(), None);
    }

    fn delivery_snapshot(fields: PrInventoryFields) -> PrCompletionSnapshot {
        PrCompletionSnapshot {
            state: PrState::Open,
            head_sha: "observed-head".into(),
            inventory: inventory_item_from_fields(
                fields,
                UtcTimestamp::now(),
                &PrInventoryOptions::default(),
            ),
        }
    }

    #[test]
    fn delivery_status_keeps_pending_and_unknown_distinct_from_known_failures() {
        use PrDeliveryStatus::{RecoveryRequired, Unknown, Waiting};
        let mut snapshot = delivery_snapshot(promotable_fields());
        snapshot.inventory.body.clear();
        snapshot.inventory.coderabbit_review_complete = None;
        snapshot.inventory.review_status = "UNKNOWN".into();
        snapshot.inventory.lifecycle = "held-obsolete-class".into();
        let before = serde_json::to_value(&snapshot.inventory).unwrap();
        assert_eq!(snapshot.delivery_status(), Waiting);
        assert_eq!(serde_json::to_value(&snapshot.inventory).unwrap(), before);
        assert_eq!(snapshot.head_sha, "observed-head");

        snapshot.inventory.check_counts = check_counts_from_rollup(Some(&serde_json::json!([
            {"status":"IN_PROGRESS"}
        ])));
        assert_eq!(snapshot.delivery_status(), Waiting);
        for conclusion in ["FAILURE", "CANCELLED", "TIMED_OUT"] {
            snapshot.inventory.check_counts = check_counts_from_rollup(Some(&serde_json::json!([
                {"status":"COMPLETED", "conclusion":conclusion}, {"status":"IN_PROGRESS"}
            ])));
            snapshot.inventory.unresolved_review_threads = None;
            assert_eq!(
                snapshot.delivery_status(),
                RecoveryRequired("checks_failing")
            );
        }
        snapshot.inventory.check_counts = None;
        snapshot.inventory.review_status = "CHANGES_REQUESTED".into();
        assert_eq!(
            snapshot.delivery_status(),
            RecoveryRequired("changes_requested")
        );
        snapshot.inventory.review_status = "UNKNOWN".into();
        snapshot.inventory.unresolved_review_threads = Some(1);
        assert_eq!(
            snapshot.delivery_status(),
            RecoveryRequired("unresolved_review_threads")
        );
        snapshot.inventory.unresolved_review_threads = None;
        snapshot.inventory.mergeable = "CONFLICTING".into();
        assert_eq!(
            snapshot.delivery_status(),
            RecoveryRequired("merge_conflict")
        );
        snapshot.inventory.mergeable = "MERGEABLE".into();
        assert_eq!(snapshot.delivery_status(), Unknown("checks_unknown"));
        snapshot.inventory.check_counts = promotable_fields().check_counts;
        assert_eq!(
            snapshot.delivery_status(),
            Unknown("review_threads_unknown")
        );
        snapshot.inventory.unresolved_review_threads = Some(0);
        snapshot.inventory.mergeable = "UNKNOWN".into();
        assert_eq!(snapshot.delivery_status(), Unknown("mergeability_unknown"));
        snapshot.inventory.mergeable = "MERGEABLE".into();
        snapshot.inventory.merge_state_status = "UNKNOWN".into();
        assert_eq!(snapshot.delivery_status(), Unknown("mergeability_unknown"));
        snapshot.state = PrState::Merged;
        assert_eq!(snapshot.delivery_status(), PrDeliveryStatus::Merged);
        snapshot.state = PrState::Closed;
        assert_eq!(snapshot.delivery_status(), PrDeliveryStatus::ClosedUnmerged);
    }

    #[test]
    fn delivery_status_preserves_non_strict_and_merge_queue_behind_policy() {
        use PrDeliveryStatus::{RecoveryRequired, Waiting};
        let mut fields = promotable_fields();
        fields.is_draft = false;
        fields.merge_state_status = "BEHIND".into();
        let mut snapshot = delivery_snapshot(fields);
        assert_eq!(snapshot.delivery_status(), RecoveryRequired("behind_base"));
        snapshot.inventory.required_status_checks_strict = Some(true);
        assert_eq!(snapshot.delivery_status(), RecoveryRequired("behind_base"));
        snapshot.inventory.required_status_checks_strict = Some(false);
        assert_eq!(snapshot.delivery_status(), Waiting);
        snapshot.inventory.required_status_checks_strict = None;
        snapshot.inventory.merge_queue = Some(PrMergeQueueState {
            enabled: true,
            position: None,
            state: None,
        });
        assert_eq!(snapshot.delivery_status(), Waiting);
        snapshot.inventory.is_draft = true;
        assert_eq!(snapshot.delivery_status(), RecoveryRequired("behind_base"));
        snapshot.inventory.is_draft = false;
        snapshot.inventory.merge_queue.as_mut().unwrap().enabled = false;
        assert_eq!(snapshot.delivery_status(), RecoveryRequired("behind_base"));
    }

    #[test]
    fn classifies_merge_candidate_when_clean_and_green() {
        let decision = classify_pr_lifecycle(
            &sample_inventory_fields(),
            "2026-08-30T00:00:00Z".parse().expect("now"),
        );
        assert_eq!(decision.class, PrLifecycleClass::MergeCandidate);
        assert!(!decision.stale);
        assert!(!decision.owner_issue_closed);
        assert_eq!(decision.default_action, "propose merge");
    }

    #[test]
    fn a_draft_merge_candidate_waits_for_what_blocks_its_promotion() {
        let mut fields = sample_inventory_fields();
        fields.is_draft = true;
        let decision = classify_pr_lifecycle(&fields, "2026-08-30T00:00:00Z".parse().expect("now"));
        assert_eq!(decision.class, PrLifecycleClass::MergeCandidate);
        assert_eq!(decision.default_action, "leave as Draft: checks_unknown");
        assert_eq!(decision.default_action_operation, None);
    }

    #[test]
    fn classifies_conflicted_ahead_of_ci_red() {
        let mut fields = sample_inventory_fields();
        fields.mergeable = "CONFLICTING".to_string();
        fields.ci_status = "FAILURE".to_string();
        let decision = classify_pr_lifecycle(&fields, "2026-08-30T00:00:00Z".parse().expect("now"));
        assert_eq!(decision.class, PrLifecycleClass::Conflicted);
        assert_eq!(
            decision.default_action,
            "relaunch owner to resolve conflict"
        );
    }

    #[test]
    fn classifies_behind_from_merge_state() {
        let mut fields = sample_inventory_fields();
        fields.merge_state_status = "BEHIND".to_string();
        let decision = classify_pr_lifecycle(&fields, "2026-08-30T00:00:00Z".parse().expect("now"));
        assert_eq!(decision.class, PrLifecycleClass::Behind);
        assert_eq!(decision.default_action, "update-branch");
    }

    #[test]
    fn classifies_ci_red() {
        let mut fields = sample_inventory_fields();
        fields.ci_status = "FAILURE".to_string();
        let decision = classify_pr_lifecycle(&fields, "2026-08-30T00:00:00Z".parse().expect("now"));
        assert_eq!(decision.class, PrLifecycleClass::CiRed);
        assert_eq!(decision.default_action, "relaunch owner to fix CI");
    }

    /// Issue #5169 AC-3: avoiding an unnecessary base sync must not hide failed CI.
    #[test]
    fn nonstrict_behind_ci_failure_relaunches_owner_instead_of_leaving() {
        let mut fields = sample_inventory_fields();
        fields.merge_state_status = "BEHIND".to_string();
        fields.ci_status = "FAILURE".to_string();
        fields.required_status_checks_strict = Some(false);
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.class, PrLifecycleClass::CiRed);
        assert_eq!(decision.default_action, "relaunch owner to fix CI");
        assert!(decision.default_action_executable);
        assert_eq!(decision.blocker, None);

        for strict in [Some(true), None] {
            fields.required_status_checks_strict = strict;
            let decision = classify_pr_lifecycle(&fields, now_3868());
            assert_eq!(decision.class, PrLifecycleClass::Behind);
            assert_eq!(decision.default_action, "update-branch");
        }
    }

    #[test]
    fn classifies_superseded_from_title_or_body_ahead_of_conflict() {
        let mut fields = sample_inventory_fields();
        fields.title = "feat: old path (superseded by #99)".to_string();
        fields.mergeable = "CONFLICTING".to_string();
        let decision = classify_pr_lifecycle(&fields, "2026-08-30T00:00:00Z".parse().expect("now"));
        assert_eq!(decision.class, PrLifecycleClass::Superseded);
        assert_eq!(
            decision.default_action,
            "propose close in digest (never auto-close)"
        );

        fields.title = "feat: example".to_string();
        fields.body = "This PR is superseded by #100".to_string();
        let decision = classify_pr_lifecycle(&fields, "2026-08-30T00:00:00Z".parse().expect("now"));
        assert_eq!(decision.class, PrLifecycleClass::Superseded);
    }

    #[test]
    fn superseded_checks_in_title_or_body_preserve_the_actual_lifecycle() {
        let mut fields = sample_inventory_fields();
        fields.title = "fix(build): ignore superseded cancelled checks in completion".to_string();
        fields.ci_status = "PENDING".to_string();
        let classify = |fields: &PrInventoryFields| classify_pr_lifecycle(fields, now_3868()).class;
        assert_eq!(classify(&fields), PrLifecycleClass::InProgress);

        fields.title = "fix(build): handle cancelled checks".to_string();
        fields.body =
            "Ignore superseded cancelled checks. A run can be superseded by #100.".to_string();
        fields.ci_status = "FAILURE".to_string();
        assert_eq!(classify(&fields), PrLifecycleClass::CiRed);

        fields.mergeable = "CONFLICTING".to_string();
        assert_eq!(classify(&fields), PrLifecycleClass::Conflicted);

        fields.body = "Example:\n\n```text\nThis PR is superseded by #100\n```".to_string();
        assert_eq!(classify(&fields), PrLifecycleClass::Conflicted);
    }

    #[test]
    fn classifies_owner_issue_closed_as_superseded_close_proposal() {
        let mut fields = sample_inventory_fields();
        fields.closing_issues = vec![PrClosingIssue {
            number: 10,
            state: Some("CLOSED".to_string()),
        }];
        let decision = classify_pr_lifecycle(&fields, "2026-08-30T00:00:00Z".parse().expect("now"));
        assert_eq!(decision.class, PrLifecycleClass::Superseded);
        assert!(decision.owner_issue_closed);
        assert_eq!(
            decision.default_action,
            "propose close in digest (never auto-close)"
        );
    }

    #[test]
    fn owner_issue_stays_open_when_any_closing_issue_is_open() {
        let mut fields = sample_inventory_fields();
        fields.closing_issues = vec![
            PrClosingIssue {
                number: 10,
                state: Some("CLOSED".to_string()),
            },
            PrClosingIssue {
                number: 11,
                state: Some("OPEN".to_string()),
            },
        ];
        let decision = classify_pr_lifecycle(&fields, "2026-08-30T00:00:00Z".parse().expect("now"));
        assert!(!decision.owner_issue_closed);
        assert_eq!(decision.class, PrLifecycleClass::MergeCandidate);
    }

    #[test]
    fn classifies_in_progress_for_pending_ci_or_unknown_merge() {
        let mut fields = sample_inventory_fields();
        fields.ci_status = "PENDING".to_string();
        let decision = classify_pr_lifecycle(&fields, "2026-08-30T00:00:00Z".parse().expect("now"));
        assert_eq!(decision.class, PrLifecycleClass::InProgress);
        assert_eq!(decision.default_action, "leave in progress");
    }

    #[test]
    fn marks_pr_stale_after_72_hours_without_update() {
        let mut fields = sample_inventory_fields();
        fields.updated_at = Some("2026-08-26T23:59:59Z".parse().expect("old"));
        fields.ci_status = "PENDING".to_string();
        let decision = classify_pr_lifecycle(&fields, "2026-08-30T00:00:00Z".parse().expect("now"));
        assert!(decision.stale);
        assert_eq!(decision.class, PrLifecycleClass::InProgress);
        assert_eq!(decision.default_action, "escalate: no update for 72h");
    }

    #[test]
    fn parse_pr_inventory_json_classifies_rows() {
        let json = r#"[
            {
                "number": 42,
                "title": "feat: ready",
                "url": "https://github.com/o/r/pull/42",
                "isDraft": false,
                "updatedAt": "2026-08-30T00:00:00Z",
                "mergeable": "MERGEABLE",
                "mergeStateStatus": "CLEAN",
                "statusCheckRollup": [{"conclusion": "SUCCESS", "status": "COMPLETED"}],
                "reviewDecision": "APPROVED",
                "body": "Closes #7",
                "closingIssuesReferences": [{"number": 7, "state": "OPEN"}]
            }
        ]"#;
        let items = parse_pr_inventory_json(json, "2026-08-30T00:00:00Z".parse().expect("now"))
            .expect("parse inventory");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].number, 42);
        assert_eq!(items[0].lifecycle, "MERGE-CANDIDATE");
        assert_eq!(items[0].default_action, "propose merge");
        assert!(!items[0].stale);
        assert_eq!(items[0].closing_issues[0].number, 7);
    }

    #[test]
    fn parse_pr_inventory_json_accepts_nested_closing_issue_nodes() {
        let json = r#"[
            {
                "number": 8,
                "title": "fix: leftover",
                "url": "https://github.com/o/r/pull/8",
                "isDraft": true,
                "updatedAt": "2026-08-01T00:00:00Z",
                "mergeable": "MERGEABLE",
                "mergeStateStatus": "CLEAN",
                "statusCheckRollup": [],
                "body": "superseded by #9",
                "closingIssuesReferences": {"nodes": [{"number": 3, "state": "CLOSED"}]}
            }
        ]"#;
        let items = parse_pr_inventory_json(json, "2026-08-30T00:00:00Z".parse().expect("now"))
            .expect("parse nested closing issues");
        assert_eq!(items[0].lifecycle, "SUPERSEDED");
        assert!(items[0].owner_issue_closed);
        assert!(items[0].stale);
        assert!(items[0].is_draft);
    }

    #[test]
    fn fetch_pr_inventory_with_lists_open_prs_and_classifies() {
        let repo_path = Path::new("/tmp/repo");
        let mut calls = Vec::new();
        let items = fetch_pr_inventory_with(
            repo_path,
            "2026-08-30T00:00:00Z".parse().expect("now"),
            &PrInventoryOptions::default(),
            |path, args| {
                assert_eq!(path, repo_path);
                calls.push(args.join(" "));
                match args {
                    ["pr", "list", ..] => {
                        assert!(args.contains(&"--state"));
                        assert!(args.contains(&"open"));
                        Ok(GhCliOutput {
                            success: true,
                            stdout: r#"[{
                                "number": 3,
                                "title": "feat: behind",
                                "url": "https://github.com/o/r/pull/3",
                                "isDraft": false,
                                "updatedAt": "2026-08-30T00:00:00Z",
                                "mergeable": "MERGEABLE",
                                "mergeStateStatus": "BEHIND",
                                "statusCheckRollup": [{"conclusion": "SUCCESS", "status": "COMPLETED"}],
                                "body": ""
                            }]"#
                            .to_string(),
                            stderr: String::new(),
                        })
                    }
                    other => panic!("unexpected gh invocation: {other:?}"),
                }
            },
        )
        .expect("inventory");
        assert!(calls[0].starts_with("pr list"));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].lifecycle, "BEHIND");
        assert_eq!(items[0].default_action, "update-branch");
    }

    // ---- Issue #3868: fallback detection, dwell time, no-progress counting ----

    fn now_3868() -> UtcTimestamp {
        "2026-09-01T12:00:00Z".parse().expect("now")
    }

    #[test]
    fn inventory_row_reports_dwell_hours_from_updated_at() {
        let mut fields = sample_inventory_fields();
        fields.updated_at = Some("2026-08-29T12:00:00Z".parse().expect("updated"));
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.dwell_hours, Some(72));
        assert!(decision.stale);

        fields.updated_at = None;
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.dwell_hours, None);
    }

    /// Issue #4836: `updated_at` moves on every branch update, label change and
    /// check write, so a PR the PM re-bases each cycle reports a dwell of zero
    /// however long it has been waiting to land. `age_hours` counts from the
    /// opening instant, which no bookkeeping action resets, so the two must not
    /// collapse into one another.
    #[test]
    fn age_hours_counts_from_opening_while_dwell_resets_on_every_update() {
        let mut fields = sample_inventory_fields();
        fields.created_at = Some("2026-08-29T12:00:00Z".parse().expect("created"));
        // A bookkeeping touch one minute ago — exactly what `pr.update_branch`
        // does to a BEHIND row on every supervision cycle.
        fields.updated_at = Some("2026-09-01T11:59:00Z".parse().expect("updated"));

        let decision = classify_pr_lifecycle(&fields, now_3868());

        assert_eq!(
            decision.dwell_hours,
            Some(0),
            "a fresh bookkeeping touch leaves no dwell, which is why dwell alone \
             cannot answer how long the PR has waited"
        );
        assert_eq!(
            decision.age_hours,
            Some(72),
            "the PR has been open for three days regardless of that touch"
        );
        assert!(
            !decision.stale,
            "staleness keeps its updated_at basis: something did just happen"
        );
    }

    #[test]
    fn age_hours_is_absent_without_an_opening_timestamp() {
        let mut fields = sample_inventory_fields();
        fields.created_at = None;
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.age_hours, None);
    }

    #[test]
    fn stale_threshold_is_configurable_with_a_default_of_72_hours() {
        let options = PrInventoryOptions::default();
        assert_eq!(options.stale_after_hours, PR_STALE_AFTER_HOURS);
        assert_eq!(
            options.escalate_after_cycles,
            PR_ESCALATE_AFTER_UNCHANGED_CYCLES
        );

        let mut fields = sample_inventory_fields();
        fields.ci_status = "PENDING".to_string();
        fields.updated_at = Some("2026-08-31T11:00:00Z".parse().expect("updated"));
        let default = classify_pr_lifecycle(&fields, now_3868());
        assert!(!default.stale, "25h is under the 72h default");

        let tight = PrInventoryOptions {
            stale_after_hours: 24,
            ..PrInventoryOptions::default()
        };
        let decision = classify_pr_lifecycle_with(&fields, now_3868(), &tight);
        assert!(decision.stale, "25h exceeds a 24h threshold");
        assert_eq!(decision.default_action, "escalate: no update for 24h");
    }

    /// SPEC #3835 AC-17: `update-branch` names the operation that performs it,
    /// so "the PM may do this" and "a surface can do this" stop disagreeing.
    #[test]
    fn a_behind_pr_names_the_operation_that_resolves_it() {
        let mut fields = sample_inventory_fields();
        fields.merge_state_status = "BEHIND".to_string();
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.class, PrLifecycleClass::Behind);
        assert_eq!(decision.default_action, "update-branch");
        assert_eq!(decision.default_action_operation, Some("pr.update_branch"));
        assert!(decision.default_action_executable);
    }

    /// Issue #4872 AC-4: on a base that lands through a merge queue, `BEHIND`
    /// is the queue's to resolve. The row must say so instead of recommending
    /// an update-branch that would restart CI — and, for a queued PR, eject it.
    #[test]
    fn a_behind_pr_on_a_merge_queue_base_is_left_to_the_queue() {
        let mut fields = sample_inventory_fields();
        fields.merge_state_status = "BEHIND".to_string();
        fields.merge_queue = Some(PrMergeQueueState {
            enabled: true,
            position: None,
            state: None,
        });
        let waiting = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(waiting.class, PrLifecycleClass::Behind);
        assert_eq!(
            waiting.default_action,
            "leave: the merge queue re-tests on the latest base, no update-branch"
        );
        assert_eq!(waiting.default_action_operation, None);

        fields.merge_queue = Some(PrMergeQueueState {
            enabled: true,
            position: Some(2),
            state: Some("AWAITING_CHECKS".to_string()),
        });
        let queued = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(
            queued.default_action,
            "leave: in the merge queue at position 2, which re-tests on the latest base"
        );
        assert_eq!(queued.default_action_operation, None);
    }

    /// Issue #4872 AC-4: GitHub answers `UNKNOWN` right after every base move,
    /// and the history then holds the previous class. A `BEHIND` held that way
    /// must still defer to the queue — that moment follows every landing, so
    /// it is exactly when an update-branch would eject a queued PR.
    #[test]
    fn a_behind_class_held_through_unknown_still_defers_to_the_merge_queue() {
        let options = PrInventoryOptions::default();
        let queue = Some(PrMergeQueueState {
            enabled: true,
            position: None,
            state: None,
        });
        let behind = PrInventoryFields {
            merge_state_status: "BEHIND".to_string(),
            merge_queue: queue.clone(),
            ..sample_inventory_fields()
        };
        let unknown = PrInventoryFields {
            merge_state_status: "UNKNOWN".to_string(),
            merge_queue: queue,
            ..sample_inventory_fields()
        };
        let mut history = PrInventoryHistory::default();
        let mut first = vec![inventory_item_from_fields(behind, now_3868(), &options)];
        history.observe(&mut first, now_3868(), &options);
        let mut second = vec![inventory_item_from_fields(unknown, now_3868(), &options)];
        history.observe(&mut second, now_3868(), &options);

        assert_eq!(second[0].lifecycle, "BEHIND");
        assert_eq!(second[0].lifecycle_source, "held");
        assert!(
            second[0].default_action.starts_with("leave:"),
            "{}",
            second[0].default_action
        );
        assert_eq!(second[0].default_action_operation, None);

        // A held BEHIND also keeps a measured non-strict policy without a queue.
        second[0].merge_queue = None;
        second[0].required_status_checks_strict = Some(false);
        second[0].apply_held_class(PrLifecycleClass::Behind);
        assert!(second[0].default_action.starts_with("leave:"));
        assert_eq!(second[0].default_action_operation, None);
    }

    /// Issue #5169 AC-3: freshly failed CI remains actionable during an UNKNOWN read.
    #[test]
    fn nonstrict_held_behind_ci_failure_is_derived_as_ci_red() {
        let options = PrInventoryOptions::default();
        let mut fields = sample_inventory_fields();
        fields.merge_state_status = "BEHIND".to_string();
        fields.required_status_checks_strict = Some(false);
        let mut history = PrInventoryHistory::default();
        let mut first = vec![inventory_item_from_fields(
            fields.clone(),
            now_3868(),
            &options,
        )];
        history.observe(&mut first, now_3868(), &options);

        fields.merge_state_status = "UNKNOWN".to_string();
        fields.ci_status = "FAILURE".to_string();
        let mut second = vec![inventory_item_from_fields(fields, now_3868(), &options)];
        history.observe(&mut second, now_3868(), &options);
        assert_eq!(second[0].lifecycle, "CI-RED");
        assert_eq!(second[0].lifecycle_source, "derived");
        assert_eq!(second[0].default_action, "relaunch owner to fix CI");
        assert!(second[0].default_action_executable);
    }

    /// Issue #4872 AC-4: only a probed, enabled queue takes the redo away. A
    /// queue that is off, a row nobody probed, and a Draft (which cannot enter
    /// a queue) all keep the update-branch they had before.
    #[test]
    fn a_behind_pr_without_an_enabled_merge_queue_still_needs_update_branch() {
        let disabled = PrMergeQueueState {
            enabled: false,
            position: None,
            state: None,
        };
        let enabled = PrMergeQueueState {
            enabled: true,
            ..disabled.clone()
        };
        for (merge_queue, is_draft) in [
            (None, false),
            (Some(disabled), false),
            (Some(enabled), true),
        ] {
            let mut fields = sample_inventory_fields();
            fields.merge_state_status = "BEHIND".to_string();
            fields.merge_queue = merge_queue;
            fields.is_draft = is_draft;
            let decision = classify_pr_lifecycle(&fields, now_3868());
            assert_eq!(decision.default_action, "update-branch");
            assert_eq!(decision.default_action_operation, Some("pr.update_branch"));
        }
    }

    /// SPEC #3835 AC-17: advisory actions name no operation. "leave in
    /// progress" and "propose close in digest" are things the PM decides, not
    /// calls it makes, so claiming an operation for them would be the same
    /// dishonesty in the other direction.
    #[test]
    fn advisory_default_actions_name_no_operation() {
        let mut fields = sample_inventory_fields();
        fields.ci_status = "PENDING".to_string();
        let in_progress = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(in_progress.class, PrLifecycleClass::InProgress);
        assert_eq!(in_progress.default_action_operation, None);

        let mut fields = sample_inventory_fields();
        fields.closing_issues = vec![PrClosingIssue {
            number: 10,
            state: Some("CLOSED".to_string()),
        }];
        let superseded = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(superseded.class, PrLifecycleClass::Superseded);
        assert_eq!(superseded.default_action_operation, None);
    }

    /// Issue #4074 AC-2: the launch guard now inherits a launch ref carrying
    /// unique commits instead of refusing it, so a relaunch of the owner on
    /// its own branch is an action the Monitor can actually take.
    #[test]
    fn relaunch_actions_on_the_owner_launch_ref_are_executable() {
        let mut fields = sample_inventory_fields();
        fields.mergeable = "CONFLICTING".to_string();
        fields.head_ref_name = "work/issue-10".to_string();
        fields.closing_issues = vec![PrClosingIssue {
            number: 10,
            state: Some("OPEN".to_string()),
        }];
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.class, PrLifecycleClass::Conflicted);
        assert!(decision.default_action_executable);
        assert_eq!(decision.blocker, None);
        assert_eq!(decision.fallback, None);

        fields.mergeable = "MERGEABLE".to_string();
        fields.ci_status = "FAILURE".to_string();
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.class, PrLifecycleClass::CiRed);
        assert!(decision.default_action_executable);
        assert_eq!(decision.blocker, None);
    }

    #[test]
    fn relaunch_actions_on_a_launch_ref_without_closing_issues_name_the_owner_from_the_head() {
        // #3726 / #3598 / #3593 in the wild: no `Closes #N`, head on
        // `work/issue-<n>`. The launch ref itself names the owner, and since
        // Issue #4074 the relaunch inherits that ref rather than being refused.
        let mut fields = sample_inventory_fields();
        fields.mergeable = "CONFLICTING".to_string();
        fields.head_ref_name = "work/issue-3712".to_string();
        fields.closing_issues = vec![];
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.owner_issue, Some(3712));
        assert!(decision.default_action_executable);
        assert_eq!(decision.blocker, None);
    }

    // ---- Issue #4074 FR-005 / AC-4: unlanded branch stocktake ----

    #[test]
    fn inventory_batch_parsers_require_complete_records() {
        let tree = "1".repeat(40);
        let clean = format!("1\0{tree}\0\0");
        assert_eq!(
            parse_inventory_merge_batch(clean.as_bytes(), 1),
            Some(vec![(tree.clone(), false)])
        );
        assert!(parse_inventory_merge_batch(&clean.as_bytes()[..clean.len() - 1], 1).is_none());
        assert!(parse_inventory_merge_batch(format!("{clean}\0").as_bytes(), 1).is_none());
        assert!(parse_inventory_merge_batch(format!("0\0{tree}\0\0").as_bytes(), 1).is_none());
        let conflicts = format!("0\0{tree}\0.gwt/state\0\00\0{tree}\0source.txt\0\0");
        assert_eq!(
            parse_inventory_merge_batch(conflicts.as_bytes(), 2),
            Some(vec![(tree.clone(), false), (tree.clone(), true)])
        );
        let projections = vec![(tree.clone(), false)];
        let header = format!("{tree} {tree}\n");
        assert_eq!(
            parse_inventory_diff_batch(header.as_bytes(), &tree, &projections),
            Some(vec![false])
        );
        assert!(parse_inventory_diff_batch(
            format!("{header}:truncated\0path").as_bytes(),
            &tree,
            &projections
        )
        .is_none());
        assert!(parse_inventory_diff_batch(
            format!("{header}:garbage\0source.txt\0").as_bytes(),
            &tree,
            &projections
        )
        .is_none());
        assert!(parse_inventory_diff_batch(
            format!("{header}extra").as_bytes(),
            &tree,
            &projections
        )
        .is_none());
    }

    fn unlanded_probe(branch: &str, ahead: usize, last_commit_at: &str) -> UnlandedBranchProbe {
        UnlandedBranchProbe {
            branch: branch.to_string(),
            ahead,
            last_commit_at: Some(last_commit_at.parse().expect("commit date")),
            has_non_gwt_changes: Some(true),
        }
    }

    fn git(repo: &Path, args: &[&str]) {
        let output = gwt_core::process::run_git_logged(args, Some(repo)).expect("spawn git");
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init_merge_projection_repo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("tempdir");
        git(tmp.path(), &["init", "-b", "develop"]);
        git(tmp.path(), &["config", "user.email", "tests@example.com"]);
        git(tmp.path(), &["config", "user.name", "Test User"]);
        std::fs::write(tmp.path().join("source.txt"), "initial\n").expect("write source");
        std::fs::create_dir_all(tmp.path().join(".gwt")).expect("create .gwt");
        std::fs::write(tmp.path().join(".gwt/state"), "initial\n").expect("write state");
        git(tmp.path(), &["add", "."]);
        git(tmp.path(), &["commit", "-m", "initial"]);
        tmp
    }

    #[test]
    fn tracked_inventory_selects_local_integration_base() {
        let tmp = init_merge_projection_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path().join("home"));
        git(
            tmp.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        std::fs::write(tmp.path().join("source.txt"), "feature\n").unwrap();
        git(tmp.path(), &["commit", "-am", "source work"]);
        git(
            tmp.path(),
            &["update-ref", "refs/remotes/origin/work/issue-5390", "HEAD"],
        );
        let cache_path = tmp.path().join(PR_INVENTORY_CACHE_FILE);
        PrInventoryCache {
            fetched_at: Some(UtcTimestamp::now()),
            ..Default::default()
        }
        .save(&cache_path)
        .unwrap();
        let history_path = tmp.path().join(PR_INVENTORY_HISTORY_FILE);
        let options = PrInventoryOptions {
            cache_ttl_secs: u64::MAX,
            ..Default::default()
        };
        let read = || fetch_pr_inventory_tracked(tmp.path(), &history_path, &cache_path, &options);

        let main = read().expect("main-only project remains observable without a default hint");
        assert_eq!(main.source, "cache");
        assert_eq!(main.github_calls, 0);
        assert_eq!(main.unlanded_branches.len(), 1);
        assert_eq!(main.unlanded_branches[0].ahead, 1);

        // The advertised default precedes main; develop precedes both.
        git(
            tmp.path(),
            &["update-ref", "refs/remotes/origin/stable", "HEAD~1"],
        );
        git(
            tmp.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        git(
            tmp.path(),
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/stable",
            ],
        );
        assert_eq!(
            read()
                .expect("local remote default")
                .unlanded_branches
                .len(),
            1
        );
        git(
            tmp.path(),
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        assert!(read()
            .expect("develop remains preferred")
            .unlanded_branches
            .is_empty());

        git(
            tmp.path(),
            &["update-ref", "-d", "refs/remotes/origin/develop"],
        );
        git(
            tmp.path(),
            &["update-ref", "-d", "refs/remotes/origin/stable"],
        );
        assert!(
            read().is_err(),
            "a dangling explicit default is not an empty stocktake"
        );
        git(
            tmp.path(),
            &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"],
        );
        git(
            tmp.path(),
            &["update-ref", "-d", "refs/remotes/origin/main"],
        );
        assert!(
            read().is_err(),
            "no remote base must not fall back to local HEAD"
        );
    }

    #[test]
    fn unlanded_inventory_collects_pm_resident_and_work_branches() {
        let tmp = init_merge_projection_repo();
        git(
            tmp.path(),
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        std::fs::write(tmp.path().join("source.txt"), "feature\n").expect("write feature");
        git(tmp.path(), &["commit", "-am", "source work"]);
        for reference in [
            "refs/remotes/origin/pm/resident",
            "refs/remotes/origin/work/issue-5053",
        ] {
            git(tmp.path(), &["update-ref", reference, "HEAD"]);
        }

        let probes = collect_unlanded_work_branches(tmp.path(), UNLANDED_BRANCH_BASE_REF)
            .expect("collect delivery branches");
        let rows = classify_unlanded_branches(probes, &[]);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].branch, "pm/resident");
        assert_eq!(rows[0].owner_issue, None);
        assert_eq!(rows[1].branch, "work/issue-5053");
        assert_eq!(rows[1].owner_issue, Some(5053));
        for row in rows {
            assert_eq!(row.ahead, 1);
            assert!(row.last_commit_at.is_some());
            assert!(!row.has_open_pr);
            assert_eq!(row.has_non_gwt_changes, Some(true));
        }

        // Git also treats a plain ref pattern as a slash-delimited prefix.
        git(
            tmp.path(),
            &["update-ref", "-d", "refs/remotes/origin/pm/resident"],
        );
        git(
            tmp.path(),
            &[
                "update-ref",
                "refs/remotes/origin/pm/resident/other",
                "HEAD",
            ],
        );
        let rows = collect_unlanded_work_branches(tmp.path(), UNLANDED_BRANCH_BASE_REF)
            .expect("collect exact PM ref and work prefix");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].branch, "work/issue-5053");
    }

    #[test]
    fn unlanded_inventory_collects_pm_bookkeeping_only_residue() {
        let tmp = init_merge_projection_repo();
        git(
            tmp.path(),
            &["update-ref", "refs/remotes/origin/develop", "HEAD"],
        );
        std::fs::write(tmp.path().join(".gwt/state"), "bookkeeping\n").expect("write state");
        git(tmp.path(), &["commit", "-am", "bookkeeping"]);
        git(
            tmp.path(),
            &["update-ref", "refs/remotes/origin/pm/resident", "HEAD"],
        );
        let rows = collect_unlanded_work_branches(tmp.path(), UNLANDED_BRANCH_BASE_REF)
            .expect("collect PM bookkeeping");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].branch, "pm/resident");
        assert_eq!(rows[0].ahead, 1);
        assert_eq!(rows[0].has_non_gwt_changes, Some(false));

        let unrelated = gwt_core::process::run_git_logged(
            &["commit-tree", "HEAD^{tree}", "-m", "unrelated root"],
            Some(tmp.path()),
        )
        .expect("create unrelated candidate");
        assert!(unrelated.status.success());
        let unrelated = String::from_utf8(unrelated.stdout).unwrap();
        git(
            tmp.path(),
            &[
                "update-ref",
                "refs/remotes/origin/work/issue-5390",
                unrelated.trim(),
            ],
        );

        let rows = collect_unlanded_work_branches(tmp.path(), UNLANDED_BRANCH_BASE_REF)
            .expect("isolate unrelated history from PM bookkeeping");
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].branch, "pm/resident");
        assert_eq!(rows[0].ahead, 1);
        assert_eq!(rows[0].has_non_gwt_changes, Some(false));
        assert_eq!(rows[1].branch, "work/issue-5390");
        assert_eq!(rows[1].ahead, 1);
        assert_eq!(rows[1].has_non_gwt_changes, None);
    }

    #[test]
    fn merge_projection_detects_source_changes() {
        let tmp = init_merge_projection_repo();
        git(tmp.path(), &["switch", "-c", "work/issue-4314"]);
        std::fs::write(tmp.path().join("source.txt"), "feature\n").expect("write feature");
        git(tmp.path(), &["add", "source.txt"]);
        git(tmp.path(), &["commit", "-m", "feature"]);

        assert_eq!(
            branch_has_non_gwt_changes(tmp.path(), "develop", "work/issue-4314"),
            Ok(true)
        );
        let nested = tmp.path().join("crates/example");
        std::fs::create_dir_all(&nested).expect("create nested cwd");
        assert_eq!(
            branch_has_non_gwt_changes(&nested, "develop", "work/issue-4314"),
            Ok(true),
            "the source comparison is anchored at the repository root"
        );
    }

    #[test]
    fn merge_projection_ignores_squash_equivalent_source_and_gwt_only_residue() {
        let tmp = init_merge_projection_repo();
        git(tmp.path(), &["switch", "-c", "work/issue-4314"]);
        std::fs::write(tmp.path().join("source.txt"), "landed\n").expect("write branch source");
        std::fs::write(tmp.path().join(".gwt/state"), "branch bookkeeping\n")
            .expect("write branch state");
        git(tmp.path(), &["add", "."]);
        git(tmp.path(), &["commit", "-m", "branch change"]);

        git(tmp.path(), &["switch", "develop"]);
        std::fs::write(tmp.path().join("source.txt"), "landed\n").expect("write landed source");
        git(tmp.path(), &["add", "source.txt"]);
        git(tmp.path(), &["commit", "-m", "squash landed source"]);

        assert_eq!(
            branch_has_non_gwt_changes(tmp.path(), "develop", "work/issue-4314"),
            Ok(false)
        );
    }

    #[test]
    fn merge_projection_ignores_conflicts_confined_to_gwt() {
        let tmp = init_merge_projection_repo();
        git(tmp.path(), &["switch", "-c", "work/issue-4314"]);
        std::fs::write(tmp.path().join(".gwt/state"), "branch\n").expect("write branch state");
        git(tmp.path(), &["add", ".gwt/state"]);
        git(tmp.path(), &["commit", "-m", "branch bookkeeping"]);

        git(tmp.path(), &["switch", "develop"]);
        std::fs::write(tmp.path().join(".gwt/state"), "base\n").expect("write base state");
        git(tmp.path(), &["add", ".gwt/state"]);
        git(tmp.path(), &["commit", "-m", "base bookkeeping"]);

        assert_eq!(
            branch_has_non_gwt_changes(tmp.path(), "develop", "work/issue-4314"),
            Ok(false)
        );
    }

    #[test]
    fn unlanded_inventory_keeps_branches_with_commits_and_no_open_pr() {
        // #3551 in the wild: commits pushed 2026-08-27, no PR, ten days idle.
        let probes = vec![
            unlanded_probe("work/issue-3551", 3, "2026-08-27T04:00:00Z"),
            unlanded_probe("work/issue-4090", 1, "2026-09-07T01:00:00Z"),
            unlanded_probe("work/issue-4100", 0, "2026-09-07T02:00:00Z"),
        ];
        let rows = classify_unlanded_branches(probes, &["work/issue-4090".to_string()]);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].branch, "work/issue-3551");
        assert_eq!(rows[0].owner_issue, Some(3551));
        assert_eq!(rows[0].ahead, 3);
        assert_eq!(
            rows[0].last_commit_at,
            Some("2026-08-27T04:00:00Z".parse().expect("commit date"))
        );
        assert!(!rows[0].has_open_pr);
    }

    #[test]
    fn unlanded_inventory_orders_the_longest_residue_first() {
        let rows = classify_unlanded_branches(
            vec![
                unlanded_probe("work/issue-4069", 1, "2026-09-06T00:00:00Z"),
                unlanded_probe("work/issue-3551", 2, "2026-08-27T04:00:00Z"),
            ],
            &[],
        );
        assert_eq!(
            rows.iter()
                .map(|row| row.branch.as_str())
                .collect::<Vec<_>>(),
            vec!["work/issue-3551", "work/issue-4069"]
        );
    }

    #[test]
    fn unlanded_inventory_keeps_unknown_source_status_visible() {
        let mut probe = unlanded_probe("work/issue-4314", 1, "2026-09-14T00:00:00Z");
        probe.has_non_gwt_changes = None;

        let rows = classify_unlanded_branches(vec![probe], &[]);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].has_non_gwt_changes, None);
    }

    #[test]
    fn unlanded_branch_refs_parse_into_branch_and_last_commit_date() {
        let stdout = "origin/work/issue-3551\t2026-08-27T13:00:00+09:00\n\
             origin/work/issue-4069\t2026-09-06T09:00:00+09:00\n\
             refs/tags/v1\t2026-09-06T09:00:00+09:00\n";
        assert_eq!(
            parse_unlanded_branch_refs(stdout),
            vec![
                (
                    "work/issue-3551".to_string(),
                    Some("2026-08-27T04:00:00Z".parse().expect("date"))
                ),
                (
                    "work/issue-4069".to_string(),
                    Some("2026-09-06T00:00:00Z".parse().expect("date"))
                ),
            ]
        );
    }

    #[test]
    fn relaunch_actions_without_a_known_owner_are_not_executable() {
        let mut fields = sample_inventory_fields();
        fields.ci_status = "FAILURE".to_string();
        fields.head_ref_name = "feature/manual".to_string();
        fields.closing_issues = vec![];
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.class, PrLifecycleClass::CiRed);
        assert_eq!(decision.owner_issue, None);
        assert!(!decision.default_action_executable);
        assert_eq!(decision.blocker.as_deref(), Some("owner_unknown"));
        assert!(decision.fallback.is_some());
    }

    #[test]
    fn relaunch_actions_stay_executable_off_the_owner_launch_ref() {
        let mut fields = sample_inventory_fields();
        fields.ci_status = "FAILURE".to_string();
        fields.head_ref_name = "feature/other-branch".to_string();
        fields.closing_issues = vec![PrClosingIssue {
            number: 10,
            state: Some("OPEN".to_string()),
        }];
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert!(decision.default_action_executable);
        assert_eq!(decision.blocker, None);
        assert_eq!(decision.fallback, None);
    }

    #[test]
    fn executable_actions_carry_no_blocker() {
        let decision = classify_pr_lifecycle(&sample_inventory_fields(), now_3868());
        assert!(decision.default_action_executable);
        assert_eq!(decision.blocker, None);
        assert_eq!(decision.fallback, None);

        let mut fields = sample_inventory_fields();
        fields.closing_issues = vec![PrClosingIssue {
            number: 10,
            state: Some("CLOSED".to_string()),
        }];
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.class, PrLifecycleClass::Superseded);
        assert!(
            decision.default_action_executable,
            "a close proposal is something the PM can do"
        );
        assert_eq!(decision.blocker.as_deref(), Some("owner_issue_closed"));
    }

    #[test]
    fn unknown_mergeability_is_undetermined_instead_of_a_fake_class() {
        let mut fields = sample_inventory_fields();
        fields.mergeable = "UNKNOWN".to_string();
        fields.ci_status = "FAILURE".to_string();
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.class, PrLifecycleClass::Undetermined);
        assert_eq!(decision.class.as_str(), "UNDETERMINED");
        assert_eq!(
            decision.default_action,
            "hold: mergeability not computed yet, re-read next cycle"
        );

        fields.mergeable = "MERGEABLE".to_string();
        fields.merge_state_status = "UNKNOWN".to_string();
        fields.ci_status = "SUCCESS".to_string();
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(decision.class, PrLifecycleClass::Undetermined);

        fields.title = "superseded by #99".to_string();
        let decision = classify_pr_lifecycle(&fields, now_3868());
        assert_eq!(
            decision.class,
            PrLifecycleClass::Superseded,
            "supersession does not depend on mergeability"
        );
    }

    /// Issue #4217 FR-003: the marker separates a *postponed* verification
    /// from one that was performed and from one that never applied. Only the
    /// recorded value counts, so neither prose about deferral nor a reason
    /// appended after `confirmed` can move a PR into or out of the sweep list.
    #[test]
    fn deferred_user_verification_is_read_from_the_recorded_value() {
        let deferring = "User Verification Result: Deferred — owner sweeps this later";
        assert!(
            body_defers_user_verification(&format!("## Verification\n{deferring}\n")),
            "must recognize the deferred value: {deferring}"
        );
        for settled in [
            "User Verification Result: deferred (autonomous execution)",
            "- User Verification Result: deferred (autonomous execution)",
            "**User Verification Result:** deferred (autonomous execution)",
            "User Verification Result: confirmed",
            "User Verification Result: n/a (autonomous)",
            "User Verification Result: n/a (no UI surface)",
            "User Verification Result: rejected(deferred rendering broke)",
            "We deferred the redesign, but User Verification Result: confirmed",
            "Agent Visual Check: pass",
        ] {
            assert!(
                !body_defers_user_verification(&format!("## Verification\n{settled}\n")),
                "must not treat this as deferred: {settled}"
            );
        }
    }

    /// FR-005: the sweep list is only trustworthy when an unhydrated body
    /// reads as unknown. Reporting `false` for a body nobody fetched would
    /// tell the owner nothing is waiting when something is.
    #[test]
    fn deferred_user_verification_is_unknown_until_bodies_are_hydrated() {
        let mut fields = sample_inventory_fields();
        fields.body = format!(
            "Closes #10\n{USER_VERIFICATION_RESULT_LABEL} {DEFERRED_USER_VERIFICATION_RESULT}\n"
        );

        let body_less = PrInventoryOptions {
            include: PrInventoryInclude {
                checks: true,
                body: false,
            },
            ..PrInventoryOptions::default()
        };
        let without_body = inventory_item_from_fields(fields.clone(), now_3868(), &body_less);
        assert_eq!(
            without_body.deferred_user_verification, None,
            "an un-hydrated body is unknown, never a negative answer"
        );

        let options = PrInventoryOptions {
            include: PrInventoryInclude {
                checks: true,
                body: true,
            },
            ..PrInventoryOptions::default()
        };
        let hydrated = inventory_item_from_fields(fields.clone(), now_3868(), &options);
        assert_eq!(hydrated.deferred_user_verification, Some(false));

        fields.body = "Closes #10\nUser Verification Result: confirmed\n".to_string();
        let confirmed = inventory_item_from_fields(fields, now_3868(), &options);
        assert_eq!(confirmed.deferred_user_verification, Some(false));
    }

    fn sample_item(number: u64, updated_at: &str, mergeable: &str, ci: &str) -> PrInventoryItem {
        let mut fields = sample_inventory_fields();
        fields.number = number;
        fields.updated_at = Some(updated_at.parse().expect("updated"));
        fields.mergeable = mergeable.to_string();
        fields.ci_status = ci.to_string();
        inventory_item_from_fields(fields, now_3868(), &PrInventoryOptions::default())
    }

    /// Issue #4836 AC-2: a promotable PR with auto-merge armed that is still
    /// open on the next observation is what a stuck `Auto Merge PR` workflow run
    /// looks like. PR #4863 sat exactly here for 25 minutes with 20/20 checks
    /// green and nothing in the API to read, and the PM reported it as an
    /// unexplained stall three times in one day.
    #[test]
    fn an_armed_auto_merge_that_does_not_land_is_reported_as_stalled() {
        let mut history = PrInventoryHistory::default();
        let options = PrInventoryOptions::default();
        let promotable = || {
            let mut fields = sample_inventory_fields();
            fields.auto_merge_enabled = true;
            // Nothing left to do: mergeable, green, CLEAN, not a draft.
            fields.is_draft = false;
            fields.mergeable = "MERGEABLE".to_string();
            fields.merge_state_status = "CLEAN".to_string();
            fields.ci_status = "SUCCESS".to_string();
            vec![inventory_item_from_fields(fields, now_3868(), &options)]
        };

        let mut first = promotable();
        history.observe(&mut first, now_3868(), &options);
        assert_eq!(
            first[0].lifecycle, "MERGE-CANDIDATE",
            "the first sighting is not yet evidence that nothing is landing it"
        );
        assert!(
            !first[0].escalation_due,
            "a PR that becomes promotable and lands in the same cycle is never reported"
        );

        let mut second = promotable();
        history.observe(&mut second, now_3868(), &options);
        assert_eq!(
            second[0].lifecycle, "AUTO-MERGE-STALLED",
            "AC-2: still open with nothing left to do means the merge is not being performed"
        );
        assert_eq!(
            second[0].default_action, "rerun the Auto Merge PR workflow run for this head branch",
            "AC-3: the action names the thing that actually performs the merge"
        );
        assert!(
            second[0].escalation_due,
            "so the cycle cannot end as a no-change cycle"
        );
        assert_eq!(
            second[0].lifecycle_source, "derived",
            "not `held`: GitHub answered, the history pass derived this"
        );
        assert!(second[0].auto_merge_enabled);
    }

    /// Issue #4836 AC-4: the detector must not become a way to claim a PR is
    /// ready to land. Every condition is load-bearing on its own.
    #[test]
    fn nothing_but_an_armed_promotable_pr_is_called_auto_merge_stalled() {
        let options = PrInventoryOptions::default();
        let base = || {
            let mut fields = sample_inventory_fields();
            fields.auto_merge_enabled = true;
            fields.is_draft = false;
            fields.mergeable = "MERGEABLE".to_string();
            fields.merge_state_status = "CLEAN".to_string();
            fields.ci_status = "SUCCESS".to_string();
            fields
        };
        let cases: Vec<(&str, PrInventoryFields)> = vec![
            (
                "auto-merge is not armed",
                PrInventoryFields {
                    auto_merge_enabled: false,
                    ..base()
                },
            ),
            (
                "it is a draft",
                PrInventoryFields {
                    is_draft: true,
                    ..base()
                },
            ),
            (
                "CI is red",
                PrInventoryFields {
                    ci_status: "FAILURE".to_string(),
                    ..base()
                },
            ),
            (
                "CI has not finished",
                PrInventoryFields {
                    ci_status: "PENDING".to_string(),
                    ..base()
                },
            ),
            (
                "it is behind its base",
                PrInventoryFields {
                    merge_state_status: "BEHIND".to_string(),
                    ..base()
                },
            ),
            (
                "it conflicts",
                PrInventoryFields {
                    mergeable: "CONFLICTING".to_string(),
                    ..base()
                },
            ),
            (
                "mergeability is unknown",
                PrInventoryFields {
                    mergeable: "UNKNOWN".to_string(),
                    ..base()
                },
            ),
        ];
        for (reason, fields) in cases {
            let mut history = PrInventoryHistory::default();
            for _ in 0..4 {
                let mut items = vec![inventory_item_from_fields(
                    fields.clone(),
                    now_3868(),
                    &options,
                )];
                history.observe(&mut items, now_3868(), &options);
                assert_ne!(
                    items[0].lifecycle, "AUTO-MERGE-STALLED",
                    "must not be called stalled when {reason}"
                );
            }
        }
    }

    #[test]
    fn history_holds_the_previous_lifecycle_while_mergeability_is_unknown() {
        let mut history = PrInventoryHistory::default();
        let options = PrInventoryOptions::default();

        let mut first = vec![sample_item(
            3726,
            "2026-08-21T04:01:24Z",
            "CONFLICTING",
            "FAILURE",
        )];
        history.observe(&mut first, now_3868(), &options);
        assert_eq!(first[0].lifecycle, "CONFLICTED");
        assert_eq!(first[0].lifecycle_source, "observed");

        let mut second = vec![sample_item(
            3726,
            "2026-08-21T04:01:24Z",
            "UNKNOWN",
            "FAILURE",
        )];
        assert_eq!(second[0].lifecycle, "UNDETERMINED");
        history.observe(&mut second, now_3868(), &options);
        assert_eq!(
            second[0].lifecycle, "CONFLICTED",
            "same real data → held class"
        );
        assert_eq!(second[0].lifecycle_source, "held");
        assert_eq!(
            second[0].default_action,
            "relaunch owner to resolve conflict"
        );

        let mut moved = vec![sample_item(
            3726,
            "2026-09-01T00:00:00Z",
            "UNKNOWN",
            "FAILURE",
        )];
        history.observe(&mut moved, now_3868(), &options);
        assert_eq!(
            moved[0].lifecycle, "UNDETERMINED",
            "real data changed → previous class is not reused"
        );
        assert_eq!(moved[0].lifecycle_source, "undetermined");
    }

    #[test]
    fn history_does_not_escalate_a_young_pr_from_cycles_alone() {
        let mut history = PrInventoryHistory::default();
        let options = PrInventoryOptions::default();
        let mut items = vec![sample_item(
            4552,
            "2026-09-01T11:56:00Z",
            "MERGEABLE",
            "SUCCESS",
        )];
        for _ in 0..10 {
            history.observe(&mut items, now_3868(), &options);
            assert!(!items[0].escalation_due);
        }
        assert!(items[0].unchanged_cycles >= options.escalate_after_cycles);
    }

    #[test]
    fn history_gives_pending_ci_more_time_than_completed_ci() {
        let mut history = PrInventoryHistory::default();
        let options = PrInventoryOptions::default();
        let mut items = vec![sample_item(
            4532,
            "2026-09-01T10:00:00Z",
            "MERGEABLE",
            "PENDING",
        )];
        for _ in 0..10 {
            history.observe(&mut items, now_3868(), &options);
            assert!(!items[0].escalation_due, "pending CI gets the stale window");
        }
        items[0].ci_status = "SUCCESS".to_string();
        history.observe(&mut items, now_3868(), &options);
        assert!(
            items[0].escalation_due,
            "completed CI with two hours of dwell"
        );
    }

    #[test]
    fn history_counts_unchanged_cycles_and_flags_escalation_at_the_threshold() {
        let mut history = PrInventoryHistory::default();
        let options = PrInventoryOptions {
            escalate_after_cycles: 2,
            ..PrInventoryOptions::default()
        };
        let mut items = vec![sample_item(
            3847,
            "2026-09-01T10:15:00Z",
            "MERGEABLE",
            "FAILURE",
        )];
        history.observe(&mut items, now_3868(), &options);
        assert_eq!(items[0].unchanged_cycles, 0);
        assert!(!items[0].escalation_due);
        assert_eq!(items[0].escalate_after_cycles, 2);

        let mut items = vec![sample_item(
            3847,
            "2026-09-01T10:15:00Z",
            "MERGEABLE",
            "FAILURE",
        )];
        history.observe(&mut items, now_3868(), &options);
        assert_eq!(items[0].unchanged_cycles, 1);
        assert!(!items[0].escalation_due);

        let mut items = vec![sample_item(
            3847,
            "2026-09-01T10:15:00Z",
            "MERGEABLE",
            "FAILURE",
        )];
        history.observe(&mut items, now_3868(), &options);
        assert_eq!(items[0].unchanged_cycles, 2);
        assert!(
            items[0].escalation_due,
            "cycle threshold and minimum dwell reached → escalation"
        );

        let mut items = vec![sample_item(
            3847,
            "2026-09-01T11:00:00Z",
            "MERGEABLE",
            "FAILURE",
        )];
        history.observe(&mut items, now_3868(), &options);
        assert_eq!(items[0].unchanged_cycles, 0, "an update resets the counter");
        assert!(!items[0].escalation_due);
    }

    #[test]
    fn stale_rows_are_escalation_due_regardless_of_the_cycle_counter() {
        let mut history = PrInventoryHistory::default();
        let mut items = vec![sample_item(
            3598,
            "2026-08-15T13:15:05Z",
            "CONFLICTING",
            "FAILURE",
        )];
        history.observe(&mut items, now_3868(), &PrInventoryOptions::default());
        assert!(items[0].stale);
        assert_eq!(items[0].unchanged_cycles, 0);
        assert!(items[0].escalation_due);
    }

    #[test]
    fn history_forgets_prs_that_left_the_inventory_and_round_trips_through_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("pr-inventory-history.json");
        let options = PrInventoryOptions::default();

        let mut history = PrInventoryHistory::load(&path);
        let mut items = vec![
            sample_item(1, "2026-09-01T00:00:00Z", "MERGEABLE", "SUCCESS"),
            sample_item(2, "2026-09-01T00:00:00Z", "MERGEABLE", "SUCCESS"),
        ];
        history.observe(&mut items, now_3868(), &options);
        history.save(&path).expect("save history");

        let mut reloaded = PrInventoryHistory::load(&path);
        let mut items = vec![sample_item(
            2,
            "2026-09-01T00:00:00Z",
            "MERGEABLE",
            "SUCCESS",
        )];
        reloaded.observe(&mut items, now_3868(), &options);
        assert_eq!(
            items[0].unchanged_cycles, 1,
            "counter survived the disk round trip"
        );
        assert!(
            !reloaded.entries.contains_key(&1),
            "a PR that left the inventory is forgotten"
        );

        std::fs::write(&path, "not json").expect("corrupt");
        let recovered = PrInventoryHistory::load(&path);
        assert!(
            recovered.entries.is_empty(),
            "corrupt history is treated as empty"
        );
    }

    #[test]
    fn parse_pr_inventory_json_reads_head_ref_and_dwell_fields() {
        let json = r#"[
            {
                "number": 3847,
                "title": "fix(pane): scope operations",
                "url": "https://github.com/o/r/pull/3847",
                "isDraft": true,
                "headRefName": "work/issue-3830",
                "updatedAt": "2026-09-01T10:15:00Z",
                "mergeable": "MERGEABLE",
                "mergeStateStatus": "BLOCKED",
                "statusCheckRollup": [{"conclusion": "FAILURE", "status": "COMPLETED"}],
                "body": "",
                "closingIssuesReferences": [{"number": 3830, "state": "OPEN"}]
            }
        ]"#;
        let items = parse_pr_inventory_json_with(json, now_3868(), &PrInventoryOptions::default())
            .expect("parse inventory");
        assert_eq!(items[0].head_ref_name, "work/issue-3830");
        assert_eq!(items[0].owner_issue, Some(3830));
        assert_eq!(items[0].lifecycle, "CI-RED");
        assert_eq!(items[0].dwell_hours, Some(1));
        assert_eq!(items[0].stale_after_hours, 72);
        assert!(items[0].default_action_executable);
        assert_eq!(items[0].blocker, None);
        assert_eq!(items[0].lifecycle_source, "observed");
        assert_eq!(items[0].unchanged_cycles, 0);
    }

    // ---- Issue #3891: TTL cache, light query, per-PR hydration, throttle ----

    use gwt_core::github_budget::{BudgetLedger, ProbeSnapshot, ResourceWindow};

    fn now_3891() -> UtcTimestamp {
        "2026-09-02T00:00:00Z".parse().expect("now")
    }

    fn healthy_probe_payload() -> String {
        let reset = shift_test_timestamp(now_3891(), Duration::hours(1)).timestamp();
        serde_json::json!({"resources": {
            "core": {"limit": 5000, "remaining": 4990, "reset": reset},
            "graphql": {"limit": 5000, "remaining": 4800, "reset": reset}
        }})
        .to_string()
    }

    fn light_row(number: u64, updated_at: &str, merge_state: &str) -> serde_json::Value {
        serde_json::json!({
            "number": number,
            "title": format!("feat: pr {number}"),
            "url": format!("https://github.com/o/r/pull/{number}"),
            "isDraft": false,
            "headRefName": format!("work/issue-{number}"),
            "closingIssuesReferences": [{"number":number,"state":"OPEN"}],
            "updatedAt": updated_at,
            "mergeable": "MERGEABLE",
            "mergeStateStatus": merge_state,
            "reviewDecision": "APPROVED"
        })
    }

    fn rollup(conclusion: &str) -> String {
        format!(
            r#"{{"statusCheckRollup":[{{"conclusion":"{conclusion}","status":"COMPLETED"}}],"body":""}}"#
        )
    }

    /// A scripted `gh` that records every argv and answers list / view /
    /// rate_limit from the given rows.
    struct FakeGh {
        rows: Vec<serde_json::Value>,
        views: BTreeMap<u64, String>,
        calls: Vec<String>,
        probe_remaining: u64,
        review_state: String,
    }

    impl FakeGh {
        fn new(rows: Vec<serde_json::Value>) -> Self {
            Self {
                rows,
                views: BTreeMap::new(),
                calls: Vec::new(),
                probe_remaining: 4800,
                review_state: REVIEW_STATE_PAYLOAD.to_string(),
            }
        }

        fn run(&mut self, args: &[&str]) -> Result<GhCliOutput> {
            self.calls.push(args.join(" "));
            let ok = |stdout: String| {
                Ok(GhCliOutput {
                    success: true,
                    stdout,
                    stderr: String::new(),
                })
            };
            match args {
                ["api", "rate_limit"] => ok(healthy_probe_payload().replace(
                    "\"remaining\":4800",
                    &format!("\"remaining\":{}", self.probe_remaining),
                )),
                ["pr", "list", ..] => {
                    let json_fields = args[args.len() - 1];
                    assert!(json_fields.contains("headRefOid"));
                    assert!(
                        !json_fields.contains("statusCheckRollup") && !json_fields.contains("body"),
                        "the list query must stay light (AC-2): {json_fields}"
                    );
                    ok(serde_json::Value::Array(self.rows.clone()).to_string())
                }
                ["pr", "view", number, "--json", _fields] => {
                    let number: u64 = number.parse().expect("number");
                    ok(self
                        .views
                        .get(&number)
                        .cloned()
                        .unwrap_or_else(|| rollup("SUCCESS")))
                }
                ["api", "graphql", ..] => ok(self.review_state.clone()),
                other => panic!("unexpected gh invocation: {other:?}"),
            }
        }
    }

    /// A PR with no unresolved thread and a CodeRabbit review newer than its
    /// head commit.
    const REVIEW_STATE_PAYLOAD: &str = r#"{"data":{"repository":{"pullRequest":{
      "reviewThreads":{"nodes":[{"isResolved":true}]},
      "latestReviews":{"nodes":[{"submittedAt":"2026-09-02T00:00:00Z","author":{"login":"coderabbitai[bot]"}}]},
      "commits":{"nodes":[{"commit":{"committedDate":"2026-09-01T00:00:00Z"}}]},
      "timelineItems":{"nodes":[]}
    }}}}"#;

    fn cached_read(
        tmp: &Path,
        ledger: &BudgetLedger,
        gh: &mut FakeGh,
        now: UtcTimestamp,
        options: &PrInventoryOptions,
    ) -> Result<PrInventoryRead> {
        let gh = std::sync::Mutex::new(gh);
        fetch_pr_inventory_cached_with(
            Path::new("/tmp/repo"),
            &tmp.join(PR_INVENTORY_CACHE_FILE),
            ledger,
            now,
            options,
            |_, args| gh.lock().unwrap().run(args),
        )
    }

    fn light_list_call() -> String {
        format!("pr list --state open --limit {OPEN_PR_LIST_LIMIT} --json {INVENTORY_LIGHT_JSON_FIELDS}")
    }

    thread_local! {
        static CONFLICT_MEASUREMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn observe_conflict_measurement() {
        CONFLICT_MEASUREMENTS.with(|count| count.set(count.get() + 1));
    }

    #[test]
    fn a_cache_refresh_saves_the_snapshot_without_rows_or_conflict_measurement() {
        // The PM Current card reads the cache file itself. Building rows for it
        // spawned `git` for every conflicting PR on each five-second reload.
        let measurements = || CONFLICT_MEASUREMENTS.with(std::cell::Cell::get);
        let conflicting = || {
            let mut row = light_row(1, "2026-09-01T00:00:00Z", "DIRTY");
            row["mergeable"] = serde_json::json!("CONFLICTING");
            row
        };
        let options = PrInventoryOptions::default();
        let refresh = |tmp: &Path, gh: &mut FakeGh, rows: bool| {
            let gh = std::sync::Mutex::new(gh);
            fetch_pr_inventory_cached_rows_with(
                Path::new("/tmp/repo"),
                &tmp.join(PR_INVENTORY_CACHE_FILE),
                &BudgetLedger::at(tmp),
                now_3891(),
                &options,
                rows,
                |_, args| gh.lock().unwrap().run(args),
            )
            .unwrap()
        };

        let tmp = tempfile::tempdir().unwrap();
        let mut gh = FakeGh::new(vec![conflicting()]);
        let before = measurements();
        let read = refresh(tmp.path(), &mut gh, false);
        assert!(read.items.is_empty());
        assert_eq!(read.source, "github");
        let cache = PrInventoryCache::load(&tmp.path().join(PR_INVENTORY_CACHE_FILE));
        assert_eq!(cache.fetched_at, Some(now_3891()));
        assert_eq!(cache.rows.len(), 1, "the snapshot is saved for its reader");
        let calls = gh.calls.len();
        let cached = refresh(tmp.path(), &mut gh, false);
        assert_eq!(cached.source, "cache");
        assert_eq!(gh.calls.len(), calls, "inside the TTL nothing is fetched");
        assert_eq!(measurements(), before, "a refresh measures no conflict");

        // The same snapshot read for its rows still measures the conflict.
        let rows = refresh(tmp.path(), &mut gh, true);
        assert_eq!(rows.items.len(), 1);
        assert_eq!(measurements(), before + 1);
    }

    #[test]
    fn missing_fallback_owner_does_not_hide_other_closed_owners() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = BudgetLedger::at(tmp.path());
        let mut rows = vec![
            serde_json::json!({"headRefName":"work/issue-3972"}),
            serde_json::json!({"headRefName":"work/issue-999999"}),
        ];
        hydrate_fallback_owners(Path::new("/tmp/repo"), &mut rows, &ledger, now_3891(), &mut |_, _| Ok(GhCliOutput {
            success: false, stderr: "Could not resolve to an Issue".into(),
            stdout: serde_json::json!({"data":{"repository":{"owner_3972":{"state":"CLOSED"},"owner_999999":null}},
                "errors":[{"type":"NOT_FOUND","path":["repository","owner_999999"]}]}).to_string()
        })).unwrap();
        assert_eq!(rows[0]["fallbackOwnerState"], "CLOSED");
        assert_eq!(rows[1]["fallbackOwnerState"], "UNKNOWN");
    }

    #[test]
    fn inventory_resolves_fallback_owner_state_within_call_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let mut rows: Vec<_> = (1..=35)
            .map(|n| light_row(n, "2026-09-01T00:00:00Z", "CLEAN"))
            .collect();
        for row in &mut rows {
            row["headRefName"] = serde_json::json!("work/issue-3972");
            row["closingIssuesReferences"] = serde_json::json!([]);
        }
        let mut gh = FakeGh::new(rows);
        let mut owner_closed = false;
        for offset in [0, PR_INVENTORY_CACHE_TTL_SECS + 1] {
            // The hydration loop fans out across threads, so `run_gh` is a
            // `Fn + Sync`: the call counter and the fake CLI need interior
            // mutability rather than a captured `&mut`.
            let owner_calls = std::sync::atomic::AtomicUsize::new(0);
            let calls_before = gh.calls.len();
            let now = shift_test_timestamp(now_3891(), Duration::seconds(offset));
            let read = {
                let gh = std::sync::Mutex::new(&mut gh);
                fetch_pr_inventory_cached_with(
                    Path::new("/tmp/repo"),
                    &tmp.path().join(PR_INVENTORY_CACHE_FILE),
                    &ledger,
                    now,
                    &PrInventoryOptions::default(),
                    |_, args| {
                        if args.starts_with(&["api", "graphql"]) {
                            owner_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            let query = args.join(" ");
                            assert_eq!(query.matches("issue(number:3972)").count(), 1);
                            assert!(query.contains(github_budget::GRAPHQL_RATE_LIMIT_SELECTION));
                            ledger.record_spawn_from(
                                GitHubQuota::GraphQl,
                                &github_budget::spawn_source(args),
                                now,
                            );
                            Ok(GhCliOutput {
                                success: true,
                                stderr: String::new(),
                                stdout: serde_json::json!({"data":{
                                    "rateLimit":{"cost":3,"remaining":4700,"resetAt":"2026-09-02T01:00:00Z","nodeCount":1},
                                    "repository":{"owner_3972":{"state":
                                    if owner_closed {"CLOSED"} else {"OPEN"}
                                }}}})
                                .to_string(),
                            })
                        } else {
                            gh.lock().unwrap().run(args)
                        }
                    },
                )
                .unwrap()
            };
            let owner_calls = owner_calls.into_inner();
            assert_eq!(owner_calls, 1);
            let budget = ledger.snapshot(now);
            assert_eq!(
                budget.local["graphql"].points_last_hour,
                if offset == 0 { 3 } else { 6 }
            );
            assert_eq!(budget.probe.unwrap().resources["graphql"].remaining, 4700);
            let actual_calls = owner_calls
                + gh.calls[calls_before..]
                    .iter()
                    .filter(|call| call.as_str() != "api rate_limit")
                    .count();
            assert_eq!(read.github_calls as usize, actual_calls);
            if offset == 0 {
                assert_eq!(actual_calls, 31);
                assert_eq!(
                    gh.calls[calls_before..]
                        .iter()
                        .filter(|call| call.starts_with("pr view "))
                        .count(),
                    29
                );
            }
            assert!(read.github_calls <= 31);
            assert!(read.items.iter().all(|item| item.owner_issue == Some(3972)
                && item.owner_issue_closed == owner_closed
                && item.closing_issues.is_empty()));
            owner_closed = true;
        }
        let cached = cached_read(
            tmp.path(),
            &ledger,
            &mut gh,
            shift_test_timestamp(
                now_3891(),
                Duration::seconds(PR_INVENTORY_CACHE_TTL_SECS + 2),
            ),
            &PrInventoryOptions::default(),
        )
        .unwrap();
        assert_eq!(cached.github_calls, 0);
        assert!(cached.items.iter().all(|item| item.owner_issue_closed));
    }

    /// A `gh` that answers the merge-queue probe with `answer` and everything
    /// else from `gh`, returning the probe queries it saw.
    fn read_with_merge_queue_answer(
        tmp: &Path,
        gh: &mut FakeGh,
        now: UtcTimestamp,
        answer: GhCliOutput,
    ) -> (PrInventoryRead, Vec<String>) {
        let ledger = BudgetLedger::at(&tmp.join("budget"));
        let probes = std::sync::Mutex::new(Vec::new());
        let gh = std::sync::Mutex::new(gh);
        let read = fetch_pr_inventory_cached_with(
            Path::new("/tmp/repo"),
            &tmp.join(PR_INVENTORY_CACHE_FILE),
            &ledger,
            now,
            &PrInventoryOptions::default(),
            |_, args| {
                if args.starts_with(&["api", "graphql"]) {
                    probes.lock().unwrap().push(args.join(" "));
                    Ok(GhCliOutput {
                        success: answer.success,
                        stdout: answer.stdout.clone(),
                        stderr: answer.stderr.clone(),
                    })
                } else {
                    gh.lock().unwrap().run(args)
                }
            },
        )
        .expect("inventory read");
        (read, probes.into_inner().unwrap())
    }

    /// Issue #4872 AC-4: one batched probe covers the `BEHIND` rows and only
    /// them, the answer reaches the row, and a read served from the snapshot
    /// keeps it without asking again.
    #[test]
    fn inventory_probes_the_merge_queue_once_for_possibly_behind_rows_only() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut gh = FakeGh::new(vec![
            light_row(7, "2026-09-01T00:00:00Z", "BEHIND"),
            light_row(8, "2026-09-01T00:00:00Z", "CLEAN"),
            light_row(9, "2026-09-01T00:00:00Z", "BEHIND"),
            light_row(10, "2026-09-01T00:00:00Z", "UNKNOWN"),
        ]);
        let answer = GhCliOutput {
            success: true,
            stderr: String::new(),
            stdout: serde_json::json!({"data":{"repository":{
                "pr_7":{"isMergeQueueEnabled":true,"mergeQueueEntry":{"position":1,"state":"AWAITING_CHECKS"}},
                "pr_9":{"isMergeQueueEnabled":true,"mergeQueueEntry":null},
                "pr_10":{"isMergeQueueEnabled":true,"mergeQueueEntry":null}
            }}})
            .to_string(),
        };

        let (read, probes) = read_with_merge_queue_answer(tmp.path(), &mut gh, now_3891(), answer);

        assert_eq!(probes.len(), 1, "one batched probe: {probes:?}");
        assert!(probes[0].contains("pr_7:pullRequest(number:7)"));
        assert!(probes[0].contains("pr_9:pullRequest(number:9)"));
        assert!(
            probes[0].contains("pr_10:pullRequest(number:10)"),
            "an UNKNOWN row may be held as BEHIND, so it is probed too: {}",
            probes[0]
        );
        assert!(
            !probes[0].contains("number:8"),
            "a PR that is not BEHIND is not probed: {}",
            probes[0]
        );
        let row = |number| {
            read.items
                .iter()
                .find(|item| item.number == number)
                .expect("row")
        };
        assert_eq!(row(7).lifecycle, "BEHIND");
        assert_eq!(
            row(7).merge_queue,
            Some(PrMergeQueueState {
                enabled: true,
                position: Some(1),
                state: Some("AWAITING_CHECKS".to_string()),
            })
        );
        assert_eq!(row(7).default_action_operation, None);
        assert_eq!(
            row(9).default_action,
            "leave: the merge queue re-tests on the latest base, no update-branch"
        );
        assert_eq!(row(8).merge_queue, None);
        assert!(row(10).merge_queue.is_some());

        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let cached = cached_read(
            tmp.path(),
            &ledger,
            &mut gh,
            shift_test_timestamp(now_3891(), Duration::seconds(1)),
            &PrInventoryOptions::default(),
        )
        .expect("cached read");
        assert_eq!(cached.source, "cache");
        assert_eq!(cached.github_calls, 0);
        assert_eq!(cached.items[0].merge_queue, row(7).merge_queue);
    }

    /// Issue #4872 AC-4: a GitHub that cannot answer the probe costs a warning,
    /// not the inventory. The row keeps the update-branch it always had.
    #[test]
    fn a_failed_merge_queue_probe_leaves_the_behind_row_as_it_was() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut gh = FakeGh::new(vec![light_row(7, "2026-09-01T00:00:00Z", "BEHIND")]);
        let answer = GhCliOutput {
            success: false,
            stderr: "Field 'isMergeQueueEnabled' doesn't exist on type 'PullRequest'".to_string(),
            stdout: r#"{"errors":[{"message":"Field 'isMergeQueueEnabled' doesn't exist"}]}"#
                .to_string(),
        };

        let (read, probes) = read_with_merge_queue_answer(tmp.path(), &mut gh, now_3891(), answer);

        assert_eq!(probes.len(), 1);
        assert_eq!(read.items[0].merge_queue, None);
        assert_eq!(read.items[0].default_action, "update-branch");
        assert_eq!(
            read.items[0].default_action_operation.as_deref(),
            Some("pr.update_branch")
        );
    }

    fn behind_inventory_with_strict_branch_protection(
        strict: bool,
        is_draft: bool,
    ) -> (PrInventoryItem, String) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut row = light_row(7, "2026-09-01T00:00:00Z", "BEHIND");
        row["isDraft"] = serde_json::json!(is_draft);
        let mut gh = FakeGh::new(vec![row]);
        let mut protection = serde_json::json!({
            "baseRef": {"branchProtectionRule": {"requiresStrictStatusChecks": strict}}
        });
        if !is_draft {
            protection["isMergeQueueEnabled"] = serde_json::json!(false);
            protection["mergeQueueEntry"] = serde_json::Value::Null;
        }
        let answer = GhCliOutput {
            success: true,
            stderr: String::new(),
            stdout: serde_json::json!({"data":{"repository":{"pr_7": protection}}}).to_string(),
        };
        let (mut read, mut probes) =
            read_with_merge_queue_answer(tmp.path(), &mut gh, now_3891(), answer);
        assert_eq!(
            probes.len(),
            1,
            "branch protection shares the batched probe"
        );
        assert!(!gh.calls.iter().any(|call| call.ends_with("--json body")));
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let cached = cached_read(
            tmp.path(),
            &ledger,
            &mut gh,
            now_3891(),
            &PrInventoryOptions::default(),
        )
        .expect("cached protection policy");
        assert_eq!(cached.source, "cache");
        assert_eq!(cached.github_calls, 0);
        assert_eq!(cached.items[0].required_status_checks_strict, Some(strict));
        assert_eq!(cached.items[0].default_action, read.items[0].default_action);
        (read.items.remove(0), probes.remove(0))
    }

    /// Issue #5169 AC-3: non-strict checks do not require base synchronization.
    #[test]
    fn inventory_non_strict_branch_protection_leaves_a_behind_pr_without_sync() {
        let (item, query) = behind_inventory_with_strict_branch_protection(false, false);
        assert!(
            item.default_action.starts_with("leave:"),
            "{}",
            item.default_action
        );
        assert_eq!(item.default_action_operation, None);
        assert_eq!(item.required_status_checks_strict, Some(false));
        assert!(query.contains("requiresStrictStatusChecks"), "{query}");
    }

    /// Issue #5169 AC-3: a strict base still requires the existing branch update.
    #[test]
    fn inventory_strict_branch_protection_keeps_a_behind_pr_update_action() {
        let (item, query) = behind_inventory_with_strict_branch_protection(true, false);
        assert_eq!(item.default_action, "update-branch");
        assert_eq!(
            item.default_action_operation.as_deref(),
            Some("pr.update_branch")
        );
        assert_eq!(item.required_status_checks_strict, Some(true));
        assert!(query.contains("requiresStrictStatusChecks"), "{query}");
    }

    #[test]
    fn inventory_default_query_is_light_and_hydrates_checks_per_pr() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let mut gh = FakeGh::new(vec![
            light_row(3, "2026-09-01T00:00:00Z", "CLEAN"),
            light_row(4, "2026-09-01T00:00:00Z", "CLEAN"),
        ]);
        gh.views.insert(4, rollup("FAILURE"));

        let read = cached_read(
            tmp.path(),
            &ledger,
            &mut gh,
            now_3891(),
            &PrInventoryOptions::default(),
        )
        .expect("read");

        // Hydration order is intentionally independent of inventory order.
        gh.calls[2..].sort();
        assert_eq!(
            gh.calls,
            vec![
                "api rate_limit".to_string(),
                light_list_call(),
                "pr view 3 --json statusCheckRollup".to_string(),
                "pr view 4 --json statusCheckRollup".to_string(),
            ]
        );
        assert_eq!(read.source, "github");
        assert_eq!(read.github_calls, 3, "the free probe is not a budget call");
        assert_eq!(read.hydrated, 2);
        assert_eq!(read.skipped_unchanged, 0);
        assert_eq!(read.throttled, None);
        assert_eq!(read.items[0].lifecycle, "MERGE-CANDIDATE");
        assert_eq!(read.items[1].lifecycle, "CI-RED");
    }

    #[test]
    fn inventory_include_body_requests_body_only_when_asked() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let mut gh = FakeGh::new(vec![light_row(5, "2026-09-01T00:00:00Z", "CLEAN")]);
        gh.views.insert(
            5,
            r#"{"statusCheckRollup":[],"body":"Superseded by #6"}"#.to_string(),
        );
        let options = PrInventoryOptions {
            include: PrInventoryInclude {
                checks: true,
                body: true,
            },
            ..PrInventoryOptions::default()
        };
        let read = cached_read(tmp.path(), &ledger, &mut gh, now_3891(), &options).expect("read");
        assert!(
            gh.calls
                .iter()
                .any(|call| call == "pr view 5 --json statusCheckRollup,body"),
            "{:?}",
            gh.calls
        );
        assert_eq!(read.items[0].lifecycle, "SUPERSEDED");
        assert_eq!(read.items[0].body, "Superseded by #6");
    }

    #[test]
    fn inventory_include_nothing_skips_hydration_entirely() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let mut gh = FakeGh::new(vec![light_row(5, "2026-09-01T00:00:00Z", "CLEAN")]);
        let options = PrInventoryOptions {
            include: PrInventoryInclude {
                checks: false,
                body: false,
            },
            ..PrInventoryOptions::default()
        };
        let read = cached_read(tmp.path(), &ledger, &mut gh, now_3891(), &options).expect("read");
        assert!(
            !gh.calls.iter().any(|call| call.starts_with("pr view")),
            "{:?}",
            gh.calls
        );
        assert_eq!(read.github_calls, 1);
        assert_eq!(read.items[0].ci_status, "UNKNOWN");
    }

    /// AC-1: a second read inside the TTL is served from the cache and spends
    /// no GitHub budget at all.
    #[test]
    fn inventory_read_within_ttl_makes_no_github_call() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let mut gh = FakeGh::new(vec![light_row(3, "2026-09-01T00:00:00Z", "CLEAN")]);
        let options = PrInventoryOptions::default();
        let first = cached_read(tmp.path(), &ledger, &mut gh, now_3891(), &options).expect("first");
        gh.calls.clear();

        let later = shift_test_timestamp(now_3891(), Duration::seconds(60));
        let second = cached_read(tmp.path(), &ledger, &mut gh, later, &options).expect("second");

        assert!(
            gh.calls.is_empty(),
            "cache hit must not spawn gh: {:?}",
            gh.calls
        );
        assert_eq!(second.source, "cache");
        assert_eq!(second.github_calls, 0);
        assert_eq!(
            second.skipped_unchanged, 0,
            "cache hits do not compare live revisions"
        );
        assert_eq!(second.cache_age_secs, Some(60));
        assert_eq!(second.items[0].lifecycle, first.items[0].lifecycle);
        assert_eq!(second.items[0].ci_status, "SUCCESS");
    }

    /// Issue #4308 AC-1/AC-3: an unchanged PM cycle costs one bulk read,
    /// even when every draft has no checks and the snapshot TTL has elapsed.
    #[test]
    fn inventory_unchanged_drafts_after_ttl_need_only_the_bulk_list() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let rows = (1..=30)
            .map(|number| {
                let mut row = light_row(number, "2026-09-01T00:00:00Z", "CLEAN");
                row["isDraft"] = serde_json::json!(true);
                row["headRefOid"] = serde_json::json!(format!("head-{number}"));
                row
            })
            .collect();
        let mut gh = FakeGh::new(rows);
        gh.views = (1..=30)
            .map(|number| (number, r#"{"statusCheckRollup":[]}"#.to_string()))
            .collect();
        gh.views
            .insert(30, r#"{"statusCheckRollup":null}"#.to_string());
        let options = PrInventoryOptions::default();
        cached_read(tmp.path(), &ledger, &mut gh, now_3891(), &options).expect("warm");
        gh.calls.clear();
        let later = shift_test_timestamp(
            now_3891(),
            Duration::seconds(PR_INVENTORY_CACHE_TTL_SECS + 1),
        );
        let read = cached_read(tmp.path(), &ledger, &mut gh, later, &options).expect("periodic");
        assert_eq!(gh.calls, vec![light_list_call()]);
        assert_eq!(read.github_calls, 1);
        assert_eq!(read.items.len(), 30);
        assert_eq!(read.hydrated, 0);
        assert_eq!(read.skipped_unchanged, 30);

        // A head change invalidates an empty rollup even without updatedAt changing.
        gh.calls.clear();
        gh.rows[0]["headRefOid"] = serde_json::json!("new-head");
        cached_read(
            tmp.path(),
            &ledger,
            &mut gh,
            shift_test_timestamp(later, Duration::seconds(PR_INVENTORY_CACHE_TTL_SECS + 1)),
            &options,
        )
        .expect("changed head");
        assert_eq!(
            gh.calls,
            vec![
                light_list_call(),
                "pr view 1 --json statusCheckRollup".to_string()
            ]
        );
    }

    /// AC-2: heavy fields are re-fetched only for PRs whose real data changed
    /// or whose CI is not final yet.
    #[test]
    fn inventory_hydrates_only_changed_or_pending_prs_after_ttl() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let mut gh = FakeGh::new(vec![
            light_row(3, "2026-09-01T00:00:00Z", "CLEAN"),
            light_row(4, "2026-09-01T00:00:00Z", "BLOCKED"),
        ]);
        gh.views.insert(
            4,
            r#"{"statusCheckRollup":[{"conclusion":null,"status":"IN_PROGRESS"}]}"#.to_string(),
        );
        let options = PrInventoryOptions::default();
        cached_read(tmp.path(), &ledger, &mut gh, now_3891(), &options).expect("first");
        gh.calls.clear();

        // The snapshot TTL elapsed, but the independent checks interval has not.
        let second_at = shift_test_timestamp(
            now_3891(),
            Duration::seconds(PR_INVENTORY_CACHE_TTL_SECS + 1),
        );
        cached_read(tmp.path(), &ledger, &mut gh, second_at, &options).expect("second");
        assert_eq!(
            gh.calls,
            vec![light_list_call()],
            "pending checks must not be refreshed at every snapshot expiry"
        );
        gh.calls.clear();

        let checks_at = shift_test_timestamp(now_3891(), Duration::seconds(602));
        cached_read(tmp.path(), &ledger, &mut gh, checks_at, &options).expect("checks due");
        assert_eq!(
            gh.calls,
            vec![
                light_list_call(),
                "pr view 4 --json statusCheckRollup".to_string()
            ]
        );
        gh.calls.clear();

        // PR 3 got a new commit: its updatedAt moved, so it is hydrated again.
        gh.rows[0] = light_row(3, "2026-09-02T00:30:00Z", "CLEAN");
        let third_at = shift_test_timestamp(
            checks_at,
            Duration::seconds(PR_INVENTORY_CACHE_TTL_SECS + 1),
        );
        let third = cached_read(tmp.path(), &ledger, &mut gh, third_at, &options).expect("third");
        assert!(
            gh.calls
                .contains(&"pr view 3 --json statusCheckRollup".to_string()),
            "{:?}",
            gh.calls
        );
        assert_eq!(third.items[0].lifecycle, "MERGE-CANDIDATE");
    }

    /// Re-running a failed job changes nothing the cheap list shows, so an
    /// explicit refresh reads the failed checks again, and only those.
    #[test]
    fn an_explicit_refresh_reads_failed_checks_again() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let mut gh = FakeGh::new(vec![
            light_row(3, "2026-09-01T00:00:00Z", "CLEAN"),
            light_row(4, "2026-09-01T00:00:00Z", "BLOCKED"),
        ]);
        let checks = |conclusion: &str| {
            format!(
                r#"{{"statusCheckRollup":[{{"conclusion":"{conclusion}","status":"COMPLETED"}}]}}"#
            )
        };
        gh.views.insert(3, checks("SUCCESS"));
        gh.views.insert(4, checks("FAILURE"));
        let options = PrInventoryOptions::default();
        cached_read(tmp.path(), &ledger, &mut gh, now_3891(), &options).expect("first");
        gh.views.insert(4, checks("SUCCESS"));
        gh.calls.clear();

        let expired_at = shift_test_timestamp(
            now_3891(),
            Duration::seconds(PR_INVENTORY_CACHE_TTL_SECS + 1),
        );
        cached_read(tmp.path(), &ledger, &mut gh, expired_at, &options).expect("ordinary read");
        assert_eq!(gh.calls, vec![light_list_call()], "nothing changed");
        gh.calls.clear();

        let refresh = PrInventoryOptions {
            refresh: true,
            ..options
        };
        let read =
            cached_read(tmp.path(), &ledger, &mut gh, expired_at, &refresh).expect("refresh");
        assert_eq!(
            gh.calls,
            vec![
                light_list_call(),
                "pr view 4 --json statusCheckRollup".to_string()
            ]
        );
        let row = read.items.iter().find(|item| item.number == 4).unwrap();
        assert_eq!(row.ci_status, "SUCCESS");
    }

    #[test]
    fn inventory_hydrates_five_changed_prs_concurrently() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Mutex,
        };
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let gh = FakeGh::new(
            (1..=35)
                .map(|number| light_row(number, "2026-09-01T00:00:00Z", "CLEAN"))
                .collect(),
        );
        let options = PrInventoryOptions::default();
        let gh = Mutex::new(gh);
        let running = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let read_at = |now| {
            fetch_pr_inventory_cached_with(
                Path::new("/tmp/repo"),
                &tmp.path().join(PR_INVENTORY_CACHE_FILE),
                &ledger,
                now,
                &options,
                |_, args| {
                    let output = gh.lock().unwrap().run(args);
                    if args.starts_with(&["pr", "view"]) {
                        let active = running.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(active, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        running.fetch_sub(1, Ordering::SeqCst);
                    }
                    output
                },
            )
        };
        let cold = read_at(now_3891()).expect("warm first 30");
        assert_eq!(cold.github_calls, 31, "the per-read cap remains 30");
        assert_eq!(
            peak.load(Ordering::SeqCst),
            5,
            "cold reads must be bounded too"
        );
        let later = shift_test_timestamp(
            now_3891(),
            Duration::seconds(PR_INVENTORY_CACHE_TTL_SECS + 1),
        );
        read_at(later).expect("warm remaining 5");
        {
            let mut gh = gh.lock().unwrap();
            for row in &mut gh.rows[..5] {
                row["updatedAt"] = serde_json::json!("2026-09-01T00:10:00Z");
            }
            gh.calls.clear();
        }
        peak.store(0, Ordering::SeqCst);
        let read = read_at(shift_test_timestamp(
            later,
            Duration::seconds(PR_INVENTORY_CACHE_TTL_SECS + 1),
        ))
        .expect("changed cycle");
        assert_eq!(read.github_calls, 6);
        assert_eq!(read.hydrated, 5);
        assert_eq!(read.skipped_unchanged, 30);
        let peak = peak.load(Ordering::SeqCst);
        assert_eq!(peak, 5, "the five changed PRs should hydrate together");
        assert_eq!(
            read.items
                .iter()
                .map(|item| item.number)
                .collect::<Vec<_>>(),
            (1..=35).collect::<Vec<_>>()
        );
    }

    /// AC-4 / AC-7: with the budget below the reserve, a periodic read is
    /// thinned out — the last snapshot is served, the skip and its reason are
    /// visible, and no GitHub budget is spent.
    #[test]
    fn inventory_below_reserve_serves_stale_cache_and_reports_the_throttle() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let mut gh = FakeGh::new(vec![light_row(3, "2026-09-01T00:00:00Z", "CLEAN")]);
        let options = PrInventoryOptions::default();
        cached_read(tmp.path(), &ledger, &mut gh, now_3891(), &options).expect("warm");
        gh.calls.clear();

        // The account's GraphQL budget is nearly gone in the warm probe's
        // same reset window (observed by any process).
        let exhausted_at = shift_test_timestamp(
            now_3891(),
            Duration::seconds(PR_INVENTORY_CACHE_TTL_SECS + 1),
        );
        let mut resources = BTreeMap::new();
        resources.insert(
            "graphql".to_string(),
            ResourceWindow {
                limit: 5000,
                remaining: 120,
                reset_at: shift_test_timestamp(now_3891(), Duration::hours(1)),
            },
        );
        ledger.record_probe(&ProbeSnapshot {
            probed_at: exhausted_at,
            resources,
        });

        let mut read =
            cached_read(tmp.path(), &ledger, &mut gh, exhausted_at, &options).expect("read");
        assert!(
            gh.calls.is_empty(),
            "throttled read must not spawn gh: {:?}",
            gh.calls
        );
        assert_eq!(read.source, "stale-cache");
        assert_eq!(read.github_calls, 0);
        let reason = read.throttled.as_ref().expect("throttle reason");
        assert!(reason.contains("budget_reserve"), "{reason}");
        assert!(reason.contains("remaining=120"), "{reason}");
        assert_eq!(read.items[0].number, 3);
        assert_eq!(read.items[0].ci_status, "SUCCESS");
        assert!(read.items[0].stale);
        assert_eq!(read.items[0].lifecycle, "UNDETERMINED");
        assert_eq!(read.items[0].lifecycle_source, "stale-cache");
        assert!(!read.items[0].default_action_executable);
        assert_eq!(read.items[0].default_action_operation, None);
        assert_eq!(read.items[0].blocker.as_deref(), Some("stale_pr_inventory"));
        assert!(!read.items[0].escalation_due);

        // Even a pre-existing history file stays byte-identical; stale reads
        // must not count as another observation or measure branch absence.
        let history_path = tmp.path().join(PR_INVENTORY_HISTORY_FILE);
        std::fs::write(&history_path, b"preserve the previous observation").unwrap();
        track_pr_inventory(&mut read, tmp.path(), &history_path, exhausted_at, &options)
            .expect("stale inventory does not require a local stocktake");
        assert_eq!(
            std::fs::read(&history_path).unwrap(),
            b"preserve the previous observation"
        );
        assert_eq!(read.items[0].lifecycle_source, "stale-cache");
        assert!(read.unlanded_branches.is_empty());

        // A later successful read replaces the old set, including PRs that
        // opened while the budget was unavailable.
        gh.rows = vec![light_row(4, "2026-09-01T00:30:00Z", "CLEAN")];
        let recovered = cached_read(
            tmp.path(),
            &ledger,
            &mut gh,
            shift_test_timestamp(exhausted_at, Duration::hours(1)),
            &options,
        )
        .expect("recovered read");
        assert_eq!(recovered.source, "github");
        assert_eq!(recovered.items.len(), 1);
        assert_eq!(recovered.items[0].number, 4);
        assert_eq!(recovered.items[0].lifecycle_source, "observed");
        assert!(recovered.items[0].default_action_executable);
    }

    #[test]
    fn inventory_excludes_known_terminal_rows_from_live_and_cached_sets() {
        let mut rows = Vec::new();
        for (number, state) in [(1, "OPEN"), (2, "MERGED"), (3, "CLOSED")] {
            let mut row = light_row(number, "2026-09-01T00:00:00Z", "CLEAN");
            row["state"] = serde_json::json!(state);
            rows.push(row);
        }
        // Snapshots written before state was requested remain readable.
        rows.push(light_row(4, "2026-09-01T00:00:00Z", "CLEAN"));
        let raw = serde_json::to_string(&rows).unwrap();
        let items = parse_inventory_rows(&raw).unwrap();
        assert_eq!(
            items
                .iter()
                .map(|item| item["number"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [1, 4]
        );
        let cache = PrInventoryCache {
            rows,
            ..PrInventoryCache::default()
        };
        let items = cache
            .items(now_3891(), &PrInventoryOptions::default())
            .unwrap();
        assert_eq!(
            items.iter().map(|item| item.number).collect::<Vec<_>>(),
            [1, 4]
        );
    }

    #[test]
    fn inventory_below_reserve_without_any_cache_is_unobservable() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let mut gh = FakeGh::new(vec![light_row(3, "2026-09-01T00:00:00Z", "CLEAN")]);
        gh.probe_remaining = 50;
        let error = cached_read(
            tmp.path(),
            &ledger,
            &mut gh,
            now_3891(),
            &PrInventoryOptions::default(),
        )
        .expect_err("no snapshot to serve");
        let message = error.to_string();
        assert!(message.contains("unobservable"), "{message}");
        assert!(message.contains("budget_reserve"), "{message}");
        assert_eq!(gh.calls, vec!["api rate_limit".to_string()]);
    }

    /// SPEC #4093 AC-10: `refresh:true` skips the TTL cache but not the
    /// budget. Below the reserve it answers from the stale cache; a one-step
    /// override with a reason reads live; an open refusal window is never
    /// bypassed (the 2026-09-06 refusals were exactly such reads).
    #[test]
    fn inventory_refresh_skips_the_cache_but_honors_reserve_and_window() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ledger = BudgetLedger::at(&tmp.path().join("budget"));
        let mut gh = FakeGh::new(vec![light_row(3, "2026-09-01T00:00:00Z", "CLEAN")]);
        cached_read(
            tmp.path(),
            &ledger,
            &mut gh,
            now_3891(),
            &PrInventoryOptions::default(),
        )
        .expect("warm");
        gh.calls.clear();
        gh.probe_remaining = 50;
        // Past the probe's max age, so the refresh re-probes (free) and sees
        // the exhausted window before spending.
        let later = shift_test_timestamp(
            now_3891(),
            Duration::seconds(ThrottlePolicy::default().probe_max_age_secs + 1),
        );
        let refresh = PrInventoryOptions {
            refresh: true,
            ..PrInventoryOptions::default()
        };

        let read = cached_read(tmp.path(), &ledger, &mut gh, later, &refresh).expect("read");
        assert_eq!(read.source, "stale-cache");
        let reason = read.throttled.expect("throttle reason");
        assert!(reason.contains("budget_reserve"), "{reason}");
        assert_eq!(
            gh.calls,
            vec!["api rate_limit".to_string()],
            "below the reserve a refresh probes (free) and spends nothing"
        );

        gh.calls.clear();
        let forced = PrInventoryOptions {
            refresh: true,
            force_reason: Some("PM merge decision needs live checks".to_string()),
            ..PrInventoryOptions::default()
        };
        let read = cached_read(tmp.path(), &ledger, &mut gh, later, &forced).expect("read");
        assert_eq!(read.source, "github", "the override reads live");
        assert!(
            gh.calls.iter().any(|call| call.starts_with("pr list")),
            "{:?}",
            gh.calls
        );

        gh.calls.clear();
        ledger.record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "graphql".to_string(),
                limit: 5000,
                remaining: 0,
                reset_at: shift_test_timestamp(later, Duration::seconds(300)),
            },
            later,
        );
        let read = cached_read(tmp.path(), &ledger, &mut gh, later, &forced).expect("read");
        assert_eq!(
            read.source, "stale-cache",
            "an open window beats the override"
        );
        let reason = read.throttled.expect("window reason");
        assert!(reason.starts_with(RATE_LIMITED_ERROR_CODE), "{reason}");
        assert!(
            !gh.calls.iter().any(|call| call.starts_with("pr list")),
            "no GraphQL spawn inside the window: {:?}",
            gh.calls
        );
    }

    fn inventory_fields(head_ref_name: &str, closing: Vec<PrClosingIssue>) -> PrInventoryFields {
        PrInventoryFields {
            head_ref_name: head_ref_name.to_string(),
            closing_issues: closing,
            ..sample_inventory_fields()
        }
    }

    /// SPEC #3835 AC-1: `pr.view` answers the head branch. Without it the PM
    /// had to list 789 remote refs and match commit subjects to find an owner.
    #[test]
    fn pr_view_returns_the_head_branch_name() {
        let status = parse_pr_status_json(
            r#"{"number":7,"title":"t","state":"OPEN","url":"u","headRefName":"work/issue-3712","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN"}"#,
        )
        .expect("parse");
        assert_eq!(status.head_ref_name, "work/issue-3712");
        assert!(
            PR_VIEW_JSON_FIELDS.contains("headRefName"),
            "the view query must ask for it: {PR_VIEW_JSON_FIELDS}"
        );
    }

    /// SPEC #3835 AC-2: the owner Issue says where it came from, so the PM can
    /// tell a declared owner from one guessed off a branch name.
    #[test]
    fn owner_issue_reports_whether_it_was_declared_or_derived() {
        let now = UtcTimestamp::now();

        let declared = classify_pr_lifecycle(
            &inventory_fields(
                "work/issue-99",
                vec![PrClosingIssue {
                    number: 42,
                    state: Some("OPEN".to_string()),
                }],
            ),
            now,
        );
        assert_eq!(declared.owner_issue, Some(42));
        assert_eq!(declared.owner_issue_source, Some("closing_issues"));

        let derived = classify_pr_lifecycle(&inventory_fields("work/issue-99", vec![]), now);
        assert_eq!(derived.owner_issue, Some(99));
        assert_eq!(
            derived.owner_issue_source,
            Some("head_branch"),
            "a branch-name guess must be marked as one"
        );

        let unknown = classify_pr_lifecycle(&inventory_fields("feature/whatever", vec![]), now);
        assert_eq!(unknown.owner_issue, None);
        assert_eq!(unknown.owner_issue_source, None);
    }

    /// SPEC #3835 AC-3 (and its dependency #4141): individual check states are
    /// counted, and a rollup whose only non-success entries are SKIPPED is all
    /// green — not the permanent `PENDING` that pinned #3896 at `CI-RED`.
    #[test]
    fn check_counts_separate_skipped_from_actually_pending() {
        let rollup = serde_json::json!([
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"},
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SKIPPED"},
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"NEUTRAL"},
            {"__typename":"StatusContext","state":"SUCCESS"}
        ]);
        let counts = check_counts_from_rollup(Some(&rollup)).expect("counts");
        assert_eq!(counts.success, 3, "NEUTRAL counts as success");
        let expected = check_counts_from_rollup(Some(&serde_json::json!([
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"},
            {"__typename":"StatusContext","context":"build","state":"EXPECTED"},
        ])))
        .expect("counts");
        assert_eq!(expected.in_progress, 1, "a status nobody reported yet");
        assert_eq!(expected.summary(), "PENDING");
        assert_eq!(counts.skipped, 1);
        assert_eq!(counts.failure, 0);
        assert_eq!(counts.in_progress, 0);
        assert_eq!(counts.total, 4);
        assert_eq!(counts.summary(), "SUCCESS");

        let running = serde_json::json!([
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"},
            {"__typename":"CheckRun","status":"IN_PROGRESS","conclusion":null}
        ]);
        let counts = check_counts_from_rollup(Some(&running)).expect("counts");
        assert_eq!(counts.in_progress, 1);
        assert_eq!(counts.summary(), "PENDING");

        let red = serde_json::json!([
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"FAILURE"},
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SKIPPED"}
        ]);
        let counts = check_counts_from_rollup(Some(&red)).expect("counts");
        assert_eq!(counts.failure, 1);
        assert_eq!(counts.summary(), "FAILURE");

        assert!(
            check_counts_from_rollup(Some(&serde_json::json!([]))).is_none(),
            "an empty rollup is unknown, not all green"
        );
        assert!(check_counts_from_rollup(None).is_none());
    }

    /// SPEC #3835 AC-3: the aggregate the PM already reads stays consistent
    /// with the per-state counts, so `ci_status` and `check_counts` can never
    /// disagree (Issue #4248).
    #[test]
    fn ci_status_agrees_with_the_counts_it_summarises() {
        let rollup = serde_json::json!([
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"},
            {"__typename":"CheckRun","status":"COMPLETED","conclusion":"SKIPPED"}
        ]);
        assert_eq!(ci_status_from_rollup(Some(&rollup)), "SUCCESS");
        assert_eq!(
            ci_status_from_rollup(Some(&rollup)),
            check_counts_from_rollup(Some(&rollup))
                .expect("counts")
                .summary()
        );
    }

    /// SPEC #3835 AC-6 / AC-12: a Draft PR that meets every machine-checkable
    /// promotion condition is `READY_TO_PROMOTE`, and its default action is
    /// the one operation that performs it.
    #[test]
    fn an_all_green_draft_is_ready_to_promote() {
        let now = UtcTimestamp::now();
        let fields = promotable_fields();
        assert_eq!(ready_to_promote_blocker(&fields), None);

        let decision = classify_pr_lifecycle(&fields, now);
        assert_eq!(decision.class, PrLifecycleClass::ReadyToPromote);
        assert_eq!(decision.class.as_str(), "READY_TO_PROMOTE");
        assert_eq!(decision.default_action, "mark ready");
        assert_eq!(decision.default_action_operation, Some("pr.ready"));
        assert!(decision.default_action_executable);
    }

    /// SPEC #3835 AC-13: deferral records that nobody looked yet, not that the
    /// PR may never ship. A failed agent visual check is the real refusal.
    #[test]
    fn deferred_user_verification_alone_never_blocks_promotion() {
        let now = UtcTimestamp::now();
        let deferred = promotable_fields();
        assert!(
            deferred.body.contains(DEFERRED_USER_VERIFICATION_RESULT),
            "the fixture must actually carry the deferred verdict"
        );
        assert_eq!(
            classify_pr_lifecycle(&deferred, now).class,
            PrLifecycleClass::ReadyToPromote
        );

        let failed_visual = PrInventoryFields {
            body: "User Verification Result: deferred (autonomous execution)\n\
                   Agent Visual Check: fail(dark theme regression)\n"
                .to_string(),
            ..promotable_fields()
        };
        assert_eq!(
            ready_to_promote_blocker(&failed_visual),
            Some("agent_visual_check_failed")
        );
        assert_ne!(
            classify_pr_lifecycle(&failed_visual, now).class,
            PrLifecycleClass::ReadyToPromote
        );
    }

    /// SPEC #3835 AC-12: every condition refuses on its own, and every unknown
    /// input refuses too. An unread review-thread count is not zero.
    #[test]
    fn every_promotion_condition_refuses_on_its_own() {
        let cases: Vec<(&str, PrInventoryFields)> = vec![
            (
                "not_draft",
                PrInventoryFields {
                    is_draft: false,
                    ..promotable_fields()
                },
            ),
            (
                "checks_unknown",
                PrInventoryFields {
                    check_counts: None,
                    ..promotable_fields()
                },
            ),
            (
                "checks_failing",
                PrInventoryFields {
                    check_counts: Some(PrCheckCounts {
                        success: 1,
                        failure: 1,
                        total: 2,
                        ..PrCheckCounts::default()
                    }),
                    ..promotable_fields()
                },
            ),
            (
                "checks_in_progress",
                PrInventoryFields {
                    check_counts: Some(PrCheckCounts {
                        success: 1,
                        in_progress: 1,
                        total: 2,
                        ..PrCheckCounts::default()
                    }),
                    ..promotable_fields()
                },
            ),
            (
                "not_mergeable",
                PrInventoryFields {
                    mergeable: "CONFLICTING".to_string(),
                    ..promotable_fields()
                },
            ),
            (
                "behind_base",
                PrInventoryFields {
                    merge_state_status: "BEHIND".to_string(),
                    ..promotable_fields()
                },
            ),
            (
                "review_threads_unknown",
                PrInventoryFields {
                    unresolved_review_threads: None,
                    ..promotable_fields()
                },
            ),
            (
                "unresolved_review_threads",
                PrInventoryFields {
                    unresolved_review_threads: Some(2),
                    ..promotable_fields()
                },
            ),
            (
                "agent_visual_check_unknown",
                PrInventoryFields {
                    body: "no verdict here".to_string(),
                    ..promotable_fields()
                },
            ),
        ];
        for (expected, fields) in cases {
            assert_eq!(
                ready_to_promote_blocker(&fields),
                Some(expected),
                "case {expected}"
            );
        }
    }

    /// SPEC #3835 AC-12: the visual-check verdict is read from the body line,
    /// and an absent verdict is unknown rather than permissive.
    #[test]
    fn agent_visual_check_reads_the_recorded_verdict() {
        assert_eq!(
            agent_visual_check("Agent Visual Check: pass\n"),
            AgentVisualCheck::Pass
        );
        assert_eq!(
            agent_visual_check("- **Agent Visual Check:** n/a (no UI surface)\n"),
            AgentVisualCheck::NotApplicable
        );
        assert_eq!(
            agent_visual_check("Agent Visual Check: fail(modal overflows)\n"),
            AgentVisualCheck::Fail
        );
        assert_eq!(
            agent_visual_check("nothing to see"),
            AgentVisualCheck::Absent
        );
        assert!(!AgentVisualCheck::Absent.permits_promotion());
        assert!(!AgentVisualCheck::Fail.permits_promotion());
        assert!(AgentVisualCheck::Pass.permits_promotion());
        assert!(AgentVisualCheck::NotApplicable.permits_promotion());
    }

    /// SPEC #3835 AC-4 / AC-5: `pr.list` rows carry the conflict measurement
    /// and the per-state counts through the inventory item.
    #[test]
    fn inventory_rows_carry_the_conflict_and_the_counts() {
        let now = UtcTimestamp::now();
        let fields = PrInventoryFields {
            mergeable: "CONFLICTING".to_string(),
            conflict: Some(PrConflictReport {
                conflicting_files: vec!["a.rs".to_string()],
                conflicting_file_count: 1,
                files_truncated: false,
                behind_by: Some(265),
                probe: None,
            }),
            ..sample_inventory_fields()
        };
        let item = inventory_item_from_fields(fields, now, &PrInventoryOptions::default());
        assert_eq!(item.lifecycle, "CONFLICTED");
        let conflict = item.conflict.expect("conflict travels with the row");
        assert_eq!(conflict.conflicting_files, vec!["a.rs".to_string()]);
        assert_eq!(conflict.behind_by, Some(265));
        assert_eq!(item.base_ref_name, "develop");
    }

    /// SPEC #3835 AC-6: CodeRabbit counts as finished only when its newest
    /// review is at least as recent as the head it would be reviewing.
    #[test]
    fn review_state_counts_unresolved_threads_and_dates_coderabbit() {
        let payload = |review_at: &str, threads: &str| {
            format!(
                r#"{{"data":{{"repository":{{"pullRequest":{{
                  "reviewThreads":{{"nodes":[{threads}]}},
                  "latestReviews":{{"nodes":[{{"submittedAt":"{review_at}","author":{{"login":"coderabbitai[bot]"}}}}]}},
                  "commits":{{"nodes":[{{"commit":{{"committedDate":"2026-09-10T00:00:00Z"}}}}]}}
                }}}}}}}}"#
            )
        };

        let fresh = parse_review_state(&payload(
            "2026-09-10T01:00:00Z",
            r#"{"isResolved":true},{"isResolved":false}"#,
        ))
        .expect("review state");
        assert_eq!(fresh.unresolved_threads, 1);
        assert!(fresh.coderabbit_review_complete);

        let stale = parse_review_state(&payload("2026-09-09T00:00:00Z", r#"{"isResolved":true}"#))
            .expect("review state");
        assert_eq!(stale.unresolved_threads, 0);
        assert!(
            !stale.coderabbit_review_complete,
            "a review of an older head says nothing about the code that would merge"
        );

        assert!(parse_review_state("not json").is_none());

        let truncated = payload("2026-09-10T01:00:00Z", r#"{"isResolved":true}"#).replace(
            r#""reviewThreads":{"#,
            r#""reviewThreads":{"pageInfo":{"hasNextPage":true},"#,
        );
        assert!(
            parse_review_state(&truncated).is_none(),
            "threads beyond the page are unread, not resolved"
        );
    }

    /// The probe reuses the URL every row already carries instead of spending
    /// a call to learn the repository (SPEC #3835 AC-10).
    #[test]
    fn owner_and_repo_come_from_the_pr_url() {
        assert_eq!(
            owner_repo_from_pr_url("https://github.com/akiojin/gwt/pull/4262"),
            Some(("akiojin".to_string(), "gwt".to_string()))
        );
        assert_eq!(owner_repo_from_pr_url("https://example.com/x"), None);
    }

    /// SPEC #3835 AC-2: the derivation source travels on the row the PM reads,
    /// not only on the decision.
    #[test]
    fn inventory_rows_carry_the_owner_derivation_source() {
        let now = UtcTimestamp::now();
        let item = inventory_item_from_fields(
            inventory_fields("work/issue-99", vec![]),
            now,
            &PrInventoryOptions::default(),
        );
        assert_eq!(item.owner_issue, Some(99));
        assert_eq!(item.owner_issue_source.as_deref(), Some("head_branch"));
    }

    /// SPEC #3835 AC-6 / AC-10: a Draft that is a candidate on every condition
    /// a probe cannot change is probed — twice, for its body and its review
    /// state — and then classified `READY_TO_PROMOTE`.
    #[test]
    fn a_candidate_draft_is_probed_once_and_then_promotable() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = BudgetLedger::at(tmp.path());
        let mut row = light_row(7, "2026-09-01T00:00:00Z", "CLEAN");
        row["isDraft"] = serde_json::json!(true);
        let mut gh = FakeGh::new(vec![row]);
        gh.views.insert(
            7,
            r#"{"statusCheckRollup":[{"conclusion":"SUCCESS","status":"COMPLETED"},{"conclusion":"SKIPPED","status":"COMPLETED"}],"body":"Agent Visual Check: n/a (no UI surface)\n"}"#
                .to_string(),
        );
        let options = PrInventoryOptions::default();

        let read = cached_read(tmp.path(), &ledger, &mut gh, now_3891(), &options).expect("read");
        let item = &read.items[0];
        assert_eq!(
            item.lifecycle, "READY_TO_PROMOTE",
            "blocker: {:?}",
            item.ready_to_promote_blocker
        );
        assert_eq!(item.default_action_operation.as_deref(), Some("pr.ready"));
        assert_eq!(item.unresolved_review_threads, Some(0));
        assert_eq!(item.coderabbit_review_complete, Some(true));
        assert_eq!(
            item.check_counts.expect("counts").skipped,
            1,
            "a skipped check is counted, not mistaken for a running one"
        );

        assert_eq!(
            gh.calls.iter().filter(|c| c.contains("graphql")).count(),
            1,
            "exactly one review probe: {:?}",
            gh.calls
        );
        assert_eq!(
            gh.calls
                .iter()
                .filter(|c| c.ends_with("--json body"))
                .count(),
            0,
            "the body already rode along the rollup hydration, so no second call: {:?}",
            gh.calls
        );

        // Second read inside the TTL: the snapshot answers, nothing is spent.
        gh.calls.clear();
        let cached = cached_read(tmp.path(), &ledger, &mut gh, now_3891(), &options).expect("read");
        assert_eq!(cached.github_calls, 0);
        assert_eq!(cached.items[0].lifecycle, "READY_TO_PROMOTE");
        assert!(gh.calls.is_empty(), "{:?}", gh.calls);
    }

    /// SPEC #3835 AC-7: a Draft somebody converted back to hold the merge is
    /// not the PM's to promote, however green it is; marking it Ready releases
    /// it.
    #[test]
    fn a_pr_turned_back_into_a_draft_is_held_until_it_is_marked_ready() {
        for (last_switch, lifecycle, blocker, operation) in [
            (
                Some("ConvertToDraftEvent"),
                "MERGE-CANDIDATE",
                Some("held_as_draft"),
                None,
            ),
            // Released on GitHub, then every other condition was met again.
            (
                Some("ReadyForReviewEvent"),
                "READY_TO_PROMOTE",
                None,
                Some("pr.ready"),
            ),
            // An answer without the timeline is unread, not "not held".
            (None, "MERGE-CANDIDATE", Some("draft_hold_unknown"), None),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let ledger = BudgetLedger::at(tmp.path());
            let mut row = light_row(7, "2026-09-01T00:00:00Z", "CLEAN");
            row["isDraft"] = serde_json::json!(true);
            let mut gh = FakeGh::new(vec![row]);
            gh.views.insert(
                7,
                r#"{"statusCheckRollup":[{"conclusion":"SUCCESS","status":"COMPLETED"}],"body":"Agent Visual Check: n/a (no UI surface)\n"}"#
                    .to_string(),
            );
            gh.review_state = match last_switch {
                Some(event) => REVIEW_STATE_PAYLOAD.replace(
                    r#""timelineItems":{"nodes":[]}"#,
                    &format!(r#""timelineItems":{{"nodes":[{{"__typename":"{event}"}}]}}"#),
                ),
                None => REVIEW_STATE_PAYLOAD
                    .replace(r#""timelineItems":{"nodes":[]}"#, r#""timelineItems":null"#),
            };

            let read = cached_read(
                tmp.path(),
                &ledger,
                &mut gh,
                now_3891(),
                &PrInventoryOptions::default(),
            )
            .expect("read");
            let item = &read.items[0];
            assert_eq!(item.lifecycle, lifecycle, "{last_switch:?}");
            assert_eq!(item.ready_to_promote_blocker.as_deref(), blocker);
            assert_eq!(item.default_action_operation.as_deref(), operation);
            if let Some(blocker) = blocker {
                assert_eq!(item.default_action, format!("leave as Draft: {blocker}"));
            }
        }
    }

    /// SPEC #3835 AC-10 / Issue #5169 AC-3: a BEHIND Draft reads protection
    /// without fetching the body or reviews needed only for promotion.
    #[test]
    fn a_behind_draft_probes_only_its_branch_protection() {
        let (item, query) = behind_inventory_with_strict_branch_protection(false, true);
        assert_eq!(item.lifecycle, "BEHIND");
        assert_eq!(
            item.ready_to_promote_blocker.as_deref(),
            Some("behind_base")
        );
        assert_eq!(item.required_status_checks_strict, Some(false));
        assert!(item.default_action.starts_with("leave:"));
        assert_eq!(item.default_action_operation, None);
        assert_eq!(item.merge_queue, None);
        assert!(query.contains("requiresStrictStatusChecks"), "{query}");
        assert!(!query.contains("isMergeQueueEnabled"), "{query}");
        assert!(!query.contains("reviewThreads"), "{query}");
    }
}
