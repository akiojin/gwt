//! Branch information and tracking

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use gwt_core::{GwtError, Result};
use serde::{Deserialize, Serialize};

use crate::merge_verdict_cache::BaseTip;

/// Branches that must never be deleted by Branch Cleanup (FR-018b).
///
/// Mirrors the protected list from the current Branch Cleanup contract.
const PROTECTED_BRANCHES: &[&str] = &["main", "master", "develop"];
const CANONICAL_BASE_BRANCHES: &[(&str, MergeTarget)] = &[
    ("develop", MergeTarget::Develop),
    ("main", MergeTarget::Main),
    ("master", MergeTarget::Main),
];

/// Returns true when `name` matches one of the hard-coded protected branches
/// (FR-018b). Comparisons strip a leading `origin/` so a remote tracking ref
/// referenced via its full name is also recognized.
pub fn is_protected_branch(name: &str) -> bool {
    let bare = name.strip_prefix("origin/").unwrap_or(name);
    PROTECTED_BRANCHES.contains(&bare)
}

/// Where a cleanable branch was determined to be merged into (FR-018a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeTarget {
    /// Branch is merged into `main` / `master`.
    Main,
    /// Branch is merged into `develop`.
    Develop,
    /// Branch's upstream tracking ref is `[gone]`.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeTargetRef {
    pub kind: MergeTarget,
    pub reference: String,
}

impl MergeTargetRef {
    pub fn new(kind: MergeTarget, reference: impl Into<String>) -> Self {
        Self {
            kind,
            reference: reference.into(),
        }
    }
}

impl MergeTarget {
    /// Human-readable label used by the Cleanup confirm modal.
    pub fn label(self) -> &'static str {
        match self {
            Self::Main => "merged → main",
            Self::Develop => "merged → develop",
            Self::Gone => "gone",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupReadinessReason {
    Merged,
    NoChanges,
}

impl From<crate::merge_verdict_cache::ReadinessReason> for CleanupReadinessReason {
    fn from(reason: crate::merge_verdict_cache::ReadinessReason) -> Self {
        match reason {
            crate::merge_verdict_cache::ReadinessReason::Merged => Self::Merged,
            crate::merge_verdict_cache::ReadinessReason::NoChanges => Self::NoChanges,
        }
    }
}

impl From<CleanupReadinessReason> for crate::merge_verdict_cache::ReadinessReason {
    fn from(reason: CleanupReadinessReason) -> Self {
        match reason {
            CleanupReadinessReason::Merged => Self::Merged,
            CleanupReadinessReason::NoChanges => Self::NoChanges,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupReadinessTarget {
    pub target: MergeTargetRef,
    pub reason: CleanupReadinessReason,
}

/// Returns true when every commit reachable from `branch` is also reachable
/// from `base` (FR-018a). Uses `git cherry`, which tolerates squash and rebase
/// merges by comparing patch IDs.
///
/// `base` and `branch` must both resolve in `repo_path`. If `base` does not
/// exist the call returns `Ok(false)` so callers can iterate over multiple
/// candidate bases without having to pre-check each one.
pub fn is_branch_merged_into(repo_path: &Path, branch: &str, base: &str) -> Result<bool> {
    if !ref_exists(repo_path, base)? {
        return Ok(false);
    }
    if !ref_exists(repo_path, branch)? {
        return Ok(false);
    }
    is_branch_merged_into_existing_refs(repo_path, branch, base)
}

/// Issue #6877 AC-3: resolve both tips once and let the persistent verdict
/// cache decide, so `merge-base` and `git cherry` run only for a branch tip it
/// has not seen.
fn is_branch_merged_into_existing_refs(repo_path: &Path, branch: &str, base: &str) -> Result<bool> {
    let Some((branch_sha, base_sha)) =
        crate::merge_verdict_cache::resolve_commit_pair(repo_path, branch, base)?
    else {
        return Ok(false);
    };
    is_tip_merged_into(repo_path, &branch_sha, BaseTip::new(&base_sha, base))
}

fn is_tip_merged_into(repo_path: &Path, branch_sha: &str, base: BaseTip<'_>) -> Result<bool> {
    if branch_sha == base.sha {
        return Ok(true);
    }
    crate::merge_verdict_cache::is_merged_cached(repo_path, branch_sha, base)
}

/// Resolves the canonical cleanup target for `branch`.
///
/// Canonical base selection follows the cleanup contract:
/// 1. prefer the execution branch's upstream remote (`<remote>/develop|main|master`)
/// 2. if that remote has no canonical base refs at all and is not `origin`,
///    fall back to `origin/develop|main|master`
/// 3. if the branch's upstream is `[gone]`, treat it as cleanable via `gone`
///
/// Branches without an upstream do not get a canonical remote fallback and
/// remain unresolved here.
pub fn detect_cleanable_target(
    repo_path: &Path,
    branch: &str,
    upstream: Option<&str>,
    gone_branches: &HashSet<String>,
) -> Result<Option<MergeTargetRef>> {
    let remote_names = list_remote_names(repo_path).unwrap_or_default();
    detect_cleanable_target_with_remote_names(
        repo_path,
        branch,
        upstream,
        gone_branches,
        &remote_names,
    )
}

/// Resolves the canonical cleanup target for `branch` using remote names
/// already discovered for the current branch-list scan.
pub fn detect_cleanable_target_with_remote_names(
    repo_path: &Path,
    branch: &str,
    upstream: Option<&str>,
    gone_branches: &HashSet<String>,
    remote_names: &[String],
) -> Result<Option<MergeTargetRef>> {
    detect_cleanable_targets(repo_path, [(branch, upstream)], gone_branches, remote_names)
        .map(|mut targets| targets.remove(branch).flatten())
}

/// [`detect_cleanable_target_with_remote_names`] for all `(branch, upstream)`
/// pairs of one branch-list scan.
///
/// The tips are read once for all of them: asking for each branch whether it
/// and each base exist, and what they are, took four Git processes per base,
/// also when the verdict was already known.
pub fn detect_cleanable_targets<'a>(
    repo_path: &Path,
    branches: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    gone_branches: &HashSet<String>,
    remote_names: &[String],
) -> Result<HashMap<String, Option<MergeTargetRef>>> {
    let tips = crate::refs::branch_ref_commits(repo_path)?;
    let mut targets = HashMap::new();
    for (branch, upstream) in branches {
        let target = cleanable_target(
            repo_path,
            branch,
            upstream,
            gone_branches,
            remote_names,
            &tips,
        )?;
        targets.insert(branch.to_string(), target);
    }
    flush_cleanup_verdict_cache(repo_path);
    Ok(targets)
}

fn cleanable_target(
    repo_path: &Path,
    branch: &str,
    upstream: Option<&str>,
    gone_branches: &HashSet<String>,
    remote_names: &[String],
    tips: &HashMap<String, String>,
) -> Result<Option<MergeTargetRef>> {
    let Some(primary_remote) =
        upstream.and_then(|reference| split_remote_ref(reference, remote_names).0)
    else {
        if gone_branches.contains(branch) {
            return Ok(Some(MergeTargetRef::new(MergeTarget::Gone, "")));
        }
        return Ok(None);
    };

    let (primary_has_bases, primary_target) =
        cleanable_target_for_remote(repo_path, branch, &primary_remote, tips)?;
    if let Some(target) = primary_target {
        return Ok(Some(target));
    }

    if !primary_has_bases && primary_remote != "origin" {
        let (_, fallback_target) = cleanable_target_for_remote(repo_path, branch, "origin", tips)?;
        if let Some(target) = fallback_target {
            return Ok(Some(target));
        }
    }
    if gone_branches.contains(branch) {
        return Ok(Some(MergeTargetRef::new(MergeTarget::Gone, "")));
    }
    Ok(None)
}

/// `tips` holds the commit of every full ref name of the repository.
fn cleanable_target_for_remote(
    repo_path: &Path,
    branch: &str,
    remote: &str,
    tips: &HashMap<String, String>,
) -> Result<(bool, Option<MergeTargetRef>)> {
    let branch_tip = tips.get(&format!("refs/heads/{branch}"));
    let mut has_canonical_base = false;
    for (base, target) in CANONICAL_BASE_BRANCHES {
        let refname = format!("{remote}/{base}");
        let Some(base_tip) = tips.get(&format!("refs/remotes/{refname}")) else {
            continue;
        };
        has_canonical_base = true;
        let Some(branch_tip) = branch_tip else {
            continue;
        };
        if is_tip_merged_into(repo_path, branch_tip, BaseTip::new(base_tip, &refname))? {
            return Ok((true, Some(MergeTargetRef::new(*target, refname))));
        }
    }
    Ok((has_canonical_base, None))
}

/// SPEC-2359 W-15 (FR-386): the canonical base target on `origin`
/// (develop / main / master) into which `branch` is fully merged —
/// squash-aware via [`is_branch_merged_into`] (`git cherry`) and independent
/// of the branch's upstream configuration. `None` when unmerged or no
/// canonical base ref exists. Protected base branches (develop / main /
/// master) are never reported — they are trivially merged into themselves
/// but must not look "safe to delete". Used by the Workspace surface
/// "safe to delete" badge; run it off the UI hot path (background scan).
pub fn merged_base_target(repo_path: &Path, branch: &str) -> Result<Option<MergeTargetRef>> {
    if is_protected_branch(branch) {
        return Ok(None);
    }
    let tips = crate::refs::branch_ref_commits(repo_path)?;
    let (_, target) = cleanable_target_for_remote(repo_path, branch, "origin", &tips)?;
    Ok(target)
}

/// Resolves whether a branch is ready for Workspace cleanup against origin's
/// canonical bases. A branch is ready when it is merged by the existing
/// squash-aware logic, or when its effective tree diff from the base is empty.
pub fn cleanup_readiness_base_target(
    repo_path: &Path,
    branch: &str,
) -> Result<Option<CleanupReadinessTarget>> {
    if is_protected_branch(branch) {
        return Ok(None);
    }
    for (base, target) in CANONICAL_BASE_BRANCHES {
        let refname = format!("origin/{base}");
        if !ref_exists(repo_path, &refname)? {
            continue;
        }
        let target_ref = MergeTargetRef::new(*target, refname.clone());
        if is_branch_merged_into(repo_path, branch, &refname)? {
            return Ok(Some(CleanupReadinessTarget {
                target: target_ref,
                reason: CleanupReadinessReason::Merged,
            }));
        }
        if branch_has_no_changes_against_base(repo_path, branch, &refname)? {
            return Ok(Some(CleanupReadinessTarget {
                target: target_ref,
                reason: CleanupReadinessReason::NoChanges,
            }));
        }
    }
    Ok(None)
}

/// Resolves cleanup readiness using a bulk ref snapshot captured by the
/// caller. Unlike [`cleanup_readiness_base_target`], this path never probes
/// branch/base existence with per-ref `git rev-parse` processes. It is used by
/// the Workspace background refresh, where historical Work rows can outnumber
/// live branches by hundreds.
///
/// `known_refs` contains short names from
/// [`crate::refs::branch_tip_committer_times`] such as `work/x` and
/// `origin/develop`.
pub fn cleanup_readiness_base_target_with_known_refs(
    repo_path: &Path,
    branch: &str,
    known_refs: &HashSet<String>,
) -> Result<Option<CleanupReadinessTarget>> {
    if is_protected_branch(branch) || !known_refs.contains(branch) {
        return Ok(None);
    }
    for (base, target) in CANONICAL_BASE_BRANCHES {
        let refname = format!("origin/{base}");
        if !known_refs.contains(&refname) {
            continue;
        }
        let target_ref = MergeTargetRef::new(*target, refname.clone());
        if is_branch_merged_into_existing_refs(repo_path, branch, &refname)? {
            return Ok(Some(CleanupReadinessTarget {
                target: target_ref,
                reason: CleanupReadinessReason::Merged,
            }));
        }
        if branch_has_no_changes_against_existing_refs(repo_path, branch, &refname)? {
            return Ok(Some(CleanupReadinessTarget {
                target: target_ref,
                reason: CleanupReadinessReason::NoChanges,
            }));
        }
    }
    Ok(None)
}

/// Flush verdicts stored during a scan to the persistent cache file
/// (Issue #8121 round 11). Stores are batched in memory; callers that run a
/// whole scan call this once at the end so the file is written at most once
/// per scan instead of once per verdict.
pub fn flush_cleanup_verdict_cache(repo_path: &Path) {
    crate::merge_verdict_cache::flush(repo_path);
}

/// Completed cleanup-readiness verdicts for immutable (branch, base) tips.
/// Keep one cache per repository; errors are retried rather than cached.
#[derive(Debug, Default)]
pub struct CleanupReadinessCache {
    verdicts: HashMap<(String, String), Option<CleanupReadinessReason>>,
}

impl CleanupReadinessCache {
    pub fn base_target(
        &mut self,
        repo_path: &Path,
        branch: &str,
        tips: &HashMap<String, crate::refs::BranchTip>,
    ) -> Result<Option<CleanupReadinessTarget>> {
        if is_protected_branch(branch) {
            return Ok(None);
        }
        let Some(branch_tip) = tips.get(branch) else {
            return Ok(None);
        };
        for (base, kind) in CANONICAL_BASE_BRANCHES {
            let reference = format!("origin/{base}");
            let Some(base_tip) = tips.get(&reference) else {
                continue;
            };
            let key = (branch_tip.sha.clone(), base_tip.sha.clone());
            let reason = if let Some(reason) = self.verdicts.get(&key) {
                *reason
            } else {
                // Issue #8121: a verdict stored by an earlier process
                // answers before any git runs.
                let persisted = crate::merge_verdict_cache::cached_readiness(
                    repo_path,
                    &branch_tip.sha,
                    &base_tip.sha,
                );
                let reason = if let Some(persisted) = persisted {
                    persisted.map(CleanupReadinessReason::from)
                } else {
                    // Use the captured SHAs, so a ref moving during this scan
                    // cannot store a newer result under the older cache key.
                    let base = BaseTip::new(&base_tip.sha, &reference);
                    let computed = if is_tip_merged_into(repo_path, &branch_tip.sha, base)? {
                        Some(CleanupReadinessReason::Merged)
                    } else if tip_has_no_changes(repo_path, branch_tip, base_tip)? {
                        Some(CleanupReadinessReason::NoChanges)
                    } else {
                        None
                    };
                    // Both diff comparisons must complete before a negative
                    // verdict can be written. Git errors return above.
                    crate::merge_verdict_cache::store_readiness(
                        repo_path,
                        &branch_tip.sha,
                        base,
                        computed.map(Into::into),
                    );
                    computed
                };
                // Prune obsolete tips only on insertion, keeping warm lookups constant-time.
                let current_shas: HashSet<&str> =
                    tips.values().map(|tip| tip.sha.as_str()).collect();
                self.verdicts.retain(|(branch, base), _| {
                    current_shas.contains(branch.as_str()) && current_shas.contains(base.as_str())
                });
                self.verdicts.insert(key, reason);
                reason
            };
            if let Some(reason) = reason {
                return Ok(Some(CleanupReadinessTarget {
                    target: MergeTargetRef::new(*kind, reference),
                    reason,
                }));
            }
        }
        Ok(None)
    }
}

fn branch_has_no_changes_against_base(repo_path: &Path, branch: &str, base: &str) -> Result<bool> {
    if !ref_exists(repo_path, base)? || !ref_exists(repo_path, branch)? {
        return Ok(false);
    }
    branch_has_no_changes_against_existing_refs(repo_path, branch, base)
}

fn branch_has_no_changes_against_existing_refs(
    repo_path: &Path,
    branch: &str,
    base: &str,
) -> Result<bool> {
    let range = format!("{base}...{branch}");
    if git_diff_quiet(repo_path, &range, None)? {
        return Ok(true);
    }
    git_diff_quiet(repo_path, base, Some(branch))
}

/// Issue #8121: a base that moves (every agent start fetches one) asked Git for
/// two diffs per unmerged branch. The tree ids of the snapshot answer whether
/// the tips are the same, and a branch that has nothing of what the base gained
/// keeps its merge base, and with it the difference already found.
fn tip_has_no_changes(
    repo_path: &Path,
    branch: &crate::refs::BranchTip,
    base: &crate::refs::BranchTip,
) -> Result<bool> {
    if !branch.tree.is_empty() && branch.tree == base.tree {
        return Ok(true);
    }
    if crate::merge_verdict_cache::still_differs(repo_path, &branch.sha, &base.sha) {
        return Ok(false);
    }
    git_diff_quiet(repo_path, &format!("{}...{}", base.sha, branch.sha), None)
}

fn git_diff_quiet(repo_path: &Path, left: &str, right: Option<&str>) -> Result<bool> {
    let mut args = vec!["diff", "--quiet", "--exit-code", left];
    if let Some(right) = right {
        args.push(right);
    }
    args.push("--");
    let output = gwt_core::process::run_git_logged(&args, Some(repo_path)).map_err(|e| {
        let range = match right {
            Some(right) => format!("{left} {right}"),
            None => left.to_string(),
        };
        GwtError::Git(format!("diff {range}: {e}"))
    })?;
    if output.status.success() {
        return Ok(true);
    }
    if output.status.code() == Some(1) {
        return Ok(false);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let range = match right {
        Some(right) => format!("{left} {right}"),
        None => left.to_string(),
    };
    Err(GwtError::Git(format!("diff {range}: {stderr}")))
}

/// Local branches whose upstream is not on GitHub.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MissingUpstreams {
    /// It was there and somebody deleted it.
    pub gone: HashSet<String>,
    /// gwt started the branch here and it never got there.
    pub unpublished: HashSet<String>,
}

/// Returns the set of local branch names whose upstream was deleted on GitHub.
/// Used to flag branches whose remote was deleted but which still exist
/// locally. One that never got to GitHub is not among them: its commits are
/// nowhere else.
pub fn list_gone_branches(repo_path: &Path) -> Result<HashSet<String>> {
    Ok(missing_upstreams(repo_path)?.gone)
}

const NOT_PUBLISHED: &str = "gwtNotPublished";

/// Where the configuration says that `branch` never got to GitHub. Git tells
/// that apart from a deleted upstream in no way, and drops this together with
/// the branch.
pub(crate) fn not_published_key(branch: &str) -> String {
    format!("branch.{branch}.{NOT_PUBLISHED}")
}

/// Git calls an upstream `[gone]` when its tracking ref is missing, whether it
/// was deleted or never pushed. [`not_published_key`] tells which.
pub fn missing_upstreams(repo_path: &Path) -> Result<MissingUpstreams> {
    let output = gwt_core::process::run_git_logged(
        &[
            "for-each-ref",
            "--format=%(refname:lstrip=2)\t%(upstream)\t%(upstream:track)",
            "refs/heads/",
        ],
        Some(repo_path),
    )
    .map_err(|e| GwtError::Git(format!("for-each-ref gone: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(GwtError::Git(format!("for-each-ref gone: {stderr}")));
    }

    let not_published = not_published_branches(repo_path)?;
    let mut missing = MissingUpstreams::default();
    let mut published = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(name), Some(upstream)) = (parts.next(), parts.next()) else {
            continue;
        };
        if upstream.is_empty() {
            continue;
        }
        let marked = not_published.contains(name);
        match (parts.next().unwrap_or("").contains("gone"), marked) {
            (true, true) => missing.unpublished.insert(name.to_string()),
            (true, false) => missing.gone.insert(name.to_string()),
            (false, true) => {
                published.push(name.to_string());
                true
            }
            (false, false) => false,
        };
    }
    remember_published(repo_path, &published);
    Ok(missing)
}

/// Call it before a fetch that prunes: the tracking refs it drops are all that
/// shows that those branches were on GitHub. Missing it keeps a branch.
pub(crate) fn note_published_branches(repo_path: &Path) {
    if !may_hold_unpublished(repo_path) {
        return;
    }
    if let Err(error) = missing_upstreams(repo_path) {
        tracing::warn!(%error, "could not note which branches are on GitHub");
    }
}

/// Whether the configuration can name a branch that never got to GitHub, read
/// without starting Git: a launch counts how often it does.
fn may_hold_unpublished(repo_path: &Path) -> bool {
    gwt_core::repo_hash::resolve_repository_common_dir(repo_path)
        .and_then(|common| std::fs::read(common.join("config")).ok())
        .is_none_or(|config| {
            String::from_utf8_lossy(&config)
                .to_ascii_lowercase()
                .contains(&NOT_PUBLISHED.to_ascii_lowercase())
        })
}

fn not_published_branches(repo_path: &Path) -> Result<HashSet<String>> {
    if !may_hold_unpublished(repo_path) {
        return Ok(HashSet::new());
    }
    let pattern = format!(r"^branch\..*\.{}$", NOT_PUBLISHED.to_ascii_lowercase());
    let output = gwt_core::process::run_git_logged(
        &[
            "config",
            "--local",
            "--name-only",
            "-z",
            "--get-regexp",
            &pattern,
        ],
        Some(repo_path),
    )
    .map_err(|e| GwtError::Git(format!("config not published: {e}")))?;
    // Git answers 1 when nothing matches.
    if !output.status.success() && output.status.code() != Some(1) {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(GwtError::Git(format!("config not published: {stderr}")));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split('\0')
        .filter_map(|key| {
            let (branch, _) = key.strip_prefix("branch.")?.rsplit_once('.')?;
            Some(branch.to_string())
        })
        .collect())
}

/// Whether gwt started `branch` here and has not seen it on GitHub since.
pub fn is_unpublished(repo_path: &Path, branch: &str) -> bool {
    may_hold_unpublished(repo_path)
        && gwt_core::process::run_git_logged(
            &["config", "--local", "--get", &not_published_key(branch)],
            Some(repo_path),
        )
        .is_ok_and(|output| output.status.success())
}

/// Note that `branch` was just seen on GitHub.
pub fn seen_on_github(repo_path: &Path, branch: &str) {
    if is_unpublished(repo_path, branch) {
        remember_published(repo_path, &[branch.to_string()]);
    }
}

/// Forget that `branches` never got to GitHub, once they have. A branch that
/// GitHub deletes later is then gone, not unpublished.
pub(crate) fn remember_published(repo_path: &Path, branches: &[String]) {
    if branches.is_empty() {
        return;
    }
    let result = crate::repository::lock_repository_config_write(repo_path).and_then(|_lock| {
        for branch in branches {
            let output = gwt_core::process::run_git_logged(
                &[
                    "config",
                    "--local",
                    "--unset-all",
                    &not_published_key(branch),
                ],
                Some(repo_path),
            )
            .map_err(|e| GwtError::Git(e.to_string()))?;
            // Another gwt may have been first, which git answers with 5.
            if !output.status.success() && output.status.code() != Some(5) {
                let stderr = String::from_utf8_lossy(&output.stderr).to_string();
                return Err(GwtError::Git(stderr));
            }
        }
        Ok(())
    });
    if let Err(error) = result {
        tracing::warn!(?branches, %error, "could not note that branches are on GitHub");
    }
}

/// What became of a branch that was to be deleted at one exact commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchDeletion {
    /// Gone, also when it was gone before.
    Deleted,
    /// Untouched, or put back; why.
    Kept(String),
}

/// Delete the local branch `name` only while it still is `tip`, the commit
/// that was judged, and no worktree has it checked out.
///
/// `git branch -D` cannot check the tip, and `git update-ref` does not look at
/// worktrees. The deletion is prepared first: Git then holds the lock of the
/// ref, so nobody can commit to the branch or move it while the worktrees are
/// listed. A checkout takes no lock of the ref, so one that came after the
/// list is looked for once more, and the branch is put back for it.
pub fn delete_local_branch_at(repo_path: &Path, name: &str, tip: &str) -> Result<BranchDeletion> {
    delete_local_branch_at_with(repo_path, name, tip, || {})
}

fn delete_local_branch_at_with(
    repo_path: &Path,
    name: &str,
    tip: &str,
    before_commit: impl FnOnce(),
) -> Result<BranchDeletion> {
    let refname = format!("refs/heads/{name}");
    let deletion = match PreparedRefDeletion::prepare(repo_path, &refname, tip) {
        Ok(deletion) => deletion,
        Err(error) => {
            return match local_branch_tip(repo_path, name)? {
                None => Ok(BranchDeletion::Deleted),
                Some(current) if current != tip => Ok(BranchDeletion::Kept(format!(
                    "it moved from {tip} to {current} after it was checked"
                ))),
                Some(_) => Err(error),
            }
        }
    };
    let checked_out = || -> std::result::Result<(), String> {
        let worktrees = crate::WorktreeManager::new(repo_path)
            .list()
            .map_err(|error| format!("git worktree list failed: {error}"))?;
        if let Some(info) = worktrees
            .iter()
            .find(|info| info.branch.as_deref() == Some(name))
        {
            return Err(format!(
                "it was just checked out in {}",
                info.path.display()
            ));
        }
        match branch_is_being_rewritten(repo_path, name) {
            Ok(false) => Ok(()),
            Ok(true) => Err("a rebase or bisect of it is under way".to_string()),
            Err(error) => Err(format!("rebase state unknown: {error}")),
        }
    };
    if let Err(reason) = checked_out() {
        // Dropping the transaction aborts it.
        return Ok(BranchDeletion::Kept(reason));
    }
    before_commit();
    deletion.commit()?;
    if let Err(reason) = checked_out() {
        // The empty old value: only if nobody made the branch again meanwhile.
        let restored = run_git_scrubbed(repo_path, &["update-ref", &refname, tip, ""])?;
        if !restored.status.success() {
            return Err(GwtError::Git(format!(
                "{reason}, and branch {name} was not put back at {tip}: {}",
                String::from_utf8_lossy(&restored.stderr).trim()
            )));
        }
        return Ok(BranchDeletion::Kept(reason));
    }
    // `git branch -D` drops these settings too; there may be none.
    run_git_scrubbed(
        repo_path,
        &["config", "--remove-section", &format!("branch.{name}")],
    )?;
    Ok(BranchDeletion::Deleted)
}

/// Whether a worktree is rebasing or bisecting `name`. Git lists it as detached
/// meanwhile, and moves or checks out the branch when it is done.
fn branch_is_being_rewritten(repo_path: &Path, name: &str) -> std::io::Result<bool> {
    let output = gwt_core::process::run_git_logged_scrubbed(
        &["rev-parse", "--git-common-dir"],
        Some(repo_path),
    )?;
    if !output.status.success() {
        return Err(std::io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    let common = repo_path.join(String::from_utf8_lossy(&output.stdout).trim());
    let mut git_dirs = vec![common.clone()];
    match std::fs::read_dir(common.join("worktrees")) {
        Ok(entries) => {
            for entry in entries {
                git_dirs.push(entry?.path());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    for (git_dir, file) in git_dirs.iter().flat_map(|git_dir| {
        [
            "rebase-merge/head-name",
            "rebase-apply/head-name",
            "BISECT_START",
        ]
        .map(|file| (git_dir, file))
    }) {
        match std::fs::read_to_string(git_dir.join(file)) {
            Ok(head) => {
                let head = head.trim();
                if head.strip_prefix("refs/heads/").unwrap_or(head) == name {
                    return Ok(true);
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

/// The commit `refs/heads/<name>` points to, or `None` without such a branch.
pub(crate) fn local_branch_tip(repo_path: &Path, name: &str) -> Result<Option<String>> {
    let output = run_git_scrubbed(
        repo_path,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{name}"),
        ],
    )?;
    Ok(output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string()))
}

fn run_git_scrubbed(repo_path: &Path, args: &[&str]) -> Result<std::process::Output> {
    gwt_core::process::run_git_logged_scrubbed(args, Some(repo_path))
        .map_err(|error| GwtError::Git(format!("git {}: {error}", args.join(" "))))
}

/// A ref deletion Git has verified and locked, but not carried out. Git undoes
/// it when its input ends, so a crash or an early return changes nothing.
struct PreparedRefDeletion {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    /// Open until Git exits: it reports the commit here as well.
    stdout: Option<std::io::BufReader<std::process::ChildStdout>>,
}

impl PreparedRefDeletion {
    fn prepare(repo_path: &Path, refname: &str, tip: &str) -> Result<Self> {
        use std::io::BufRead;
        use std::process::Stdio;

        let mut command = gwt_core::process::hidden_command("git");
        command
            .args(["update-ref", "--stdin"])
            .current_dir(repo_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        gwt_core::process::scrub_git_env(&mut command);
        let mut child = command
            .spawn()
            .map_err(|error| GwtError::Git(format!("git update-ref: {error}")))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().map(std::io::BufReader::new);
        let mut deletion = Self {
            child,
            stdin,
            stdout,
        };
        // `no-deref`: not the branch a symbolic one points to.
        let sent = deletion.send(&format!(
            "start\noption no-deref\ndelete {refname} {tip}\nprepare\n"
        ));
        let prepared = sent.is_ok()
            && deletion.stdout.as_mut().is_some_and(|stdout| {
                stdout
                    .lines()
                    .map_while(std::result::Result::ok)
                    .any(|line| line == "prepare: ok")
            });
        if prepared {
            return Ok(deletion);
        }
        Err(deletion.failure())
    }

    fn send(&mut self, lines: &str) -> std::io::Result<()> {
        use std::io::Write;

        match self.stdin.as_mut() {
            Some(stdin) => stdin
                .write_all(lines.as_bytes())
                .and_then(|()| stdin.flush()),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn commit(mut self) -> Result<()> {
        let sent = self.send("commit\n");
        self.stdin = None;
        if let Some(stdout) = self.stdout.as_mut() {
            let _ = std::io::copy(stdout, &mut std::io::sink());
        }
        let status = self
            .child
            .wait()
            .map_err(|error| GwtError::Git(format!("git update-ref: {error}")))?;
        if sent.is_ok() && status.success() {
            return Ok(());
        }
        Err(self.failure())
    }

    fn failure(&mut self) -> GwtError {
        use std::io::Read;

        self.stdin = None;
        let mut stderr = String::new();
        if let Some(mut pipe) = self.child.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        GwtError::Git(format!("git update-ref: {}", stderr.trim()))
    }
}

impl Drop for PreparedRefDeletion {
    fn drop(&mut self) {
        self.stdin = None;
        let _ = self.child.wait();
    }
}

/// Returns true when `git rev-parse --verify <ref>` succeeds.
fn ref_exists(repo_path: &Path, refname: &str) -> Result<bool> {
    let output = gwt_core::process::run_git_logged(
        &["rev-parse", "--verify", "--quiet", refname],
        Some(repo_path),
    )
    .map_err(|e| GwtError::Git(format!("rev-parse: {e}")))?;
    Ok(output.status.success())
}

/// Parse `git cherry` output. The branch is fully merged when the output is
/// empty or contains only `-` lines (commits already in the upstream side).
/// Any `+` line indicates an unmerged commit.
#[cfg(test)]
fn parse_cherry_output(stdout: &str) -> bool {
    crate::merge_verdict_cache::unmatched_cherry_commits(stdout).is_empty()
}

/// Ahead/behind divergence between a branch and its upstream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DivergenceInfo {
    /// Commits ahead of upstream.
    pub ahead: usize,
    /// Commits behind upstream.
    pub behind: usize,
}

/// Compute how far `branch` has diverged from `upstream` using `git rev-list --left-right`.
///
/// Returns `DivergenceInfo { ahead, behind }`. If either ref is missing the
/// command will fail and an error is returned.
pub fn git_divergence(repo_path: &Path, branch: &str, upstream: &str) -> Result<DivergenceInfo> {
    // `-C <path>` is on the argv so callers can run from any CWD; we
    // still pass `current_dir=None` because the `-C` flag is canonical
    // and run_git_logged should not silently re-anchor the directory.
    let repo_str = repo_path.to_string_lossy();
    let range = format!("{branch}...{upstream}");
    let output = gwt_core::process::run_git_logged(
        &[
            "-C",
            repo_str.as_ref(),
            "rev-list",
            "--count",
            "--left-right",
            &range,
        ],
        None,
    )
    .map_err(|e| GwtError::Git(format!("rev-list --left-right: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(GwtError::Git(format!("rev-list --left-right: {stderr}")));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_divergence_output(&stdout)
}

/// Parse the tab-separated output of `git rev-list --count --left-right`.
///
/// Expected format: `"<ahead>\t<behind>\n"`
fn parse_divergence_output(output: &str) -> Result<DivergenceInfo> {
    let trimmed = output.trim();
    let parts: Vec<&str> = trimmed.split('\t').collect();
    if parts.len() != 2 {
        return Err(GwtError::Git(format!(
            "unexpected rev-list output: {trimmed:?}"
        )));
    }
    let ahead = parts[0]
        .parse::<usize>()
        .map_err(|e| GwtError::Git(format!("parse ahead: {e}")))?;
    let behind = parts[1]
        .parse::<usize>()
        .map_err(|e| GwtError::Git(format!("parse behind: {e}")))?;
    Ok(DivergenceInfo { ahead, behind })
}

/// Information about a Git branch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Branch {
    /// Branch name (e.g. "main", "origin/main").
    pub name: String,
    /// Remote name for remote-tracking branches (e.g. "origin").
    #[serde(default)]
    pub remote_name: Option<String>,
    /// Branch name without the remote prefix for remote-tracking branches.
    #[serde(default)]
    pub remote_branch_name: Option<String>,
    /// Whether this is a local branch.
    pub is_local: bool,
    /// Whether this is a remote-tracking branch.
    pub is_remote: bool,
    /// Whether this branch is currently checked out (HEAD).
    pub is_head: bool,
    /// Upstream tracking branch name (e.g. "origin/main").
    pub upstream: Option<String>,
    /// Commits ahead of upstream.
    pub ahead: u32,
    /// Commits behind upstream.
    pub behind: u32,
    /// ISO 8601 date of the last commit on this branch.
    pub last_commit_date: Option<String>,
    /// Who wrote the last commit. Read for remote-tracking branches only.
    #[serde(default)]
    pub last_commit_author: Option<String>,
}

/// List branches with full tracking info for the repo at `repo_path`.
pub fn list_branches(repo_path: &Path) -> Result<Vec<Branch>> {
    let format =
        "%(refname:short)\t%(HEAD)\t%(upstream:short)\t%(upstream:track)\t%(creatordate:iso8601)";
    let format_arg = format!("--format={format}");
    let output = gwt_core::process::run_git_logged(
        &["for-each-ref", &format_arg, "refs/heads/"],
        Some(repo_path),
    )
    .map_err(|e| GwtError::Git(format!("for-each-ref: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(GwtError::Git(format!("for-each-ref: {stderr}")));
    }

    let mut branches = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(b) = parse_branch_line(line) {
            branches.push(b);
        }
    }

    let remote_names = list_remote_names(repo_path).unwrap_or_default();

    // Also list remote branches
    let remote_output = gwt_core::process::run_git_logged(
        &[
            "for-each-ref",
            "--format=%(refname:short)\t%(creatordate:iso8601)\t%(authorname)",
            "refs/remotes/",
        ],
        Some(repo_path),
    )
    .map_err(|e| GwtError::Git(format!("for-each-ref remotes: {e}")))?;

    if remote_output.status.success() {
        for line in String::from_utf8_lossy(&remote_output.stdout).lines() {
            // The name of an author can hold anything, so it is the rest.
            let parts: Vec<&str> = line.splitn(3, '\t').collect();
            if parts.is_empty() || parts[0].is_empty() {
                continue;
            }
            let name = parts[0].to_string();
            // Skip HEAD pointer
            if name.ends_with("/HEAD") {
                continue;
            }
            let date = parts.get(1).map(|s| s.trim().to_string());
            let author = parts
                .get(2)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let (remote_name, remote_branch_name) = split_remote_ref(&name, &remote_names);
            branches.push(Branch {
                name,
                remote_name,
                remote_branch_name,
                is_local: false,
                is_remote: true,
                is_head: false,
                upstream: None,
                ahead: 0,
                behind: 0,
                last_commit_date: date,
                last_commit_author: author,
            });
        }
    }

    Ok(branches)
}

pub fn list_remote_names(repo_path: &Path) -> Result<Vec<String>> {
    let output = gwt_core::process::run_git_logged(&["remote"], Some(repo_path))
        .map_err(|e| GwtError::Git(format!("remote: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(GwtError::Git(format!("remote: {stderr}")));
    }

    let mut names: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    Ok(names)
}

fn split_remote_ref(name: &str, remote_names: &[String]) -> (Option<String>, Option<String>) {
    for remote_name in remote_names {
        let Some(branch_name) = name.strip_prefix(remote_name) else {
            continue;
        };
        let Some(branch_name) = branch_name.strip_prefix('/') else {
            continue;
        };
        return (Some(remote_name.clone()), Some(branch_name.to_string()));
    }

    name.split_once('/')
        .map_or((None, None), |(remote, branch)| {
            (Some(remote.to_string()), Some(branch.to_string()))
        })
}

/// Parse ahead/behind from the tracking info string like "[ahead 3, behind 2]".
fn parse_ahead_behind(track: &str) -> (u32, u32) {
    let mut ahead = 0u32;
    let mut behind = 0u32;

    if track.contains("ahead") {
        if let Some(n) = track
            .split("ahead ")
            .nth(1)
            .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|s| s.parse().ok())
        {
            ahead = n;
        }
    }
    if track.contains("behind") {
        if let Some(n) = track
            .split("behind ")
            .nth(1)
            .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|s| s.parse().ok())
        {
            behind = n;
        }
    }

    (ahead, behind)
}

fn parse_branch_line(line: &str) -> Option<Branch> {
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.is_empty() || parts[0].is_empty() {
        return None;
    }

    let name = parts[0].to_string();
    let is_head = parts.get(1).is_some_and(|s| s.trim() == "*");
    let upstream = parts
        .get(2)
        .filter(|s| !s.is_empty())
        .map(std::string::ToString::to_string);
    let track = parts.get(3).unwrap_or(&"");
    let (ahead, behind) = parse_ahead_behind(track);
    let last_commit_date = parts
        .get(4)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim().to_string());

    Some(Branch {
        name,
        remote_name: None,
        remote_branch_name: None,
        is_local: true,
        is_remote: false,
        is_head,
        upstream,
        ahead,
        behind,
        last_commit_date,
        last_commit_author: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ahead_behind_both() {
        assert_eq!(parse_ahead_behind("[ahead 3, behind 2]"), (3, 2));
    }

    #[test]
    fn parse_ahead_behind_ahead_only() {
        assert_eq!(parse_ahead_behind("[ahead 5]"), (5, 0));
    }

    #[test]
    fn parse_ahead_behind_behind_only() {
        assert_eq!(parse_ahead_behind("[behind 1]"), (0, 1));
    }

    #[test]
    fn parse_ahead_behind_empty() {
        assert_eq!(parse_ahead_behind(""), (0, 0));
    }

    #[test]
    fn split_remote_ref_prefers_longest_known_remote_name() {
        let remote_names = vec!["team/core".to_string(), "team".to_string()];

        let (remote_name, branch_name) = split_remote_ref("team/core/main", &remote_names);

        assert_eq!(remote_name.as_deref(), Some("team/core"));
        assert_eq!(branch_name.as_deref(), Some("main"));
    }

    #[test]
    fn split_remote_ref_falls_back_to_first_path_segment() {
        let (remote_name, branch_name) = split_remote_ref("origin/feature/main", &[]);

        assert_eq!(remote_name.as_deref(), Some("origin"));
        assert_eq!(branch_name.as_deref(), Some("feature/main"));
    }

    #[test]
    fn parse_branch_line_full() {
        let line = "main\t*\torigin/main\t[ahead 1]\t2025-01-01 00:00:00 +0000";
        let b = parse_branch_line(line).unwrap();
        assert_eq!(b.name, "main");
        assert!(b.is_head);
        assert_eq!(b.upstream.as_deref(), Some("origin/main"));
        assert_eq!(b.ahead, 1);
        assert_eq!(b.behind, 0);
        assert!(b.last_commit_date.is_some());
    }

    #[test]
    fn parse_branch_line_minimal() {
        let line = "feature\t \t\t\t";
        let b = parse_branch_line(line).unwrap();
        assert_eq!(b.name, "feature");
        assert!(!b.is_head);
        assert!(b.upstream.is_none());
    }

    #[test]
    fn parse_branch_line_empty() {
        assert!(parse_branch_line("").is_none());
    }

    #[test]
    fn parse_divergence_zero() {
        let info = parse_divergence_output("0\t0\n").unwrap();
        assert_eq!(
            info,
            DivergenceInfo {
                ahead: 0,
                behind: 0
            }
        );
    }

    #[test]
    fn parse_divergence_ahead_behind() {
        let info = parse_divergence_output("3\t5\n").unwrap();
        assert_eq!(
            info,
            DivergenceInfo {
                ahead: 3,
                behind: 5
            }
        );
    }

    #[test]
    fn parse_divergence_no_trailing_newline() {
        let info = parse_divergence_output("1\t2").unwrap();
        assert_eq!(
            info,
            DivergenceInfo {
                ahead: 1,
                behind: 2
            }
        );
    }

    #[test]
    fn parse_divergence_invalid_format() {
        assert!(parse_divergence_output("bad").is_err());
    }

    #[test]
    fn parse_divergence_non_numeric() {
        assert!(parse_divergence_output("abc\tdef").is_err());
    }

    // ---------- Branch Cleanup helpers (FR-018) ----------

    fn run(args: &[&str], cwd: &Path) {
        let output = gwt_core::process::hidden_command("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap_or_else(|e| panic!("git {args:?}: {e}"));
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init_named_repo(path: &Path) {
        run(
            &["init", "--initial-branch=main", path.to_str().unwrap()],
            Path::new("."),
        );
        run(&["config", "user.email", "test@example.com"], path);
        run(&["config", "user.name", "Test"], path);
        run(&["commit", "--allow-empty", "-m", "init"], path);
    }

    fn make_commit(path: &Path, file: &str, content: &str, message: &str) {
        std::fs::write(path.join(file), content).unwrap();
        run(&["add", file], path);
        run(&["commit", "-m", message], path);
    }

    #[test]
    fn cleanup_readiness_unchanged_tips_spawn_no_git() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        init_named_repo(repo);
        run(&["branch", "work/cache"], repo);
        run(&["update-ref", "refs/remotes/origin/develop", "HEAD"], repo);
        let tips = crate::refs::branch_tip_snapshot(repo).unwrap();
        let mut cache = CleanupReadinessCache::default();
        let first = cache.base_target(repo, "work/cache", &tips).unwrap();
        let before = gwt_core::process::thread_git_spawn_count();
        let second = cache.base_target(repo, "work/cache", &tips).unwrap();
        assert_eq!(second, first);
        assert_eq!(gwt_core::process::thread_git_spawn_count() - before, 0);

        make_commit(repo, "new.txt", "unmerged", "new tip");
        run(&["update-ref", "refs/heads/work/cache", "HEAD"], repo);
        let tips = crate::refs::branch_tip_snapshot(repo).unwrap();
        let before = gwt_core::process::thread_git_spawn_count();
        assert_eq!(cache.base_target(repo, "work/cache", &tips).unwrap(), None);
        assert!(gwt_core::process::thread_git_spawn_count() > before);
        let before = gwt_core::process::thread_git_spawn_count();
        assert_eq!(cache.base_target(repo, "work/cache", &tips).unwrap(), None);
        assert_eq!(gwt_core::process::thread_git_spawn_count() - before, 0);

        run(&["update-ref", "refs/remotes/origin/develop", "HEAD"], repo);
        let tips = crate::refs::branch_tip_snapshot(repo).unwrap();
        // Issue #8121: identical tips are merged by definition, and snapshot
        // SHAs no longer cost a `rev-parse` to say so.
        let before = gwt_core::process::thread_git_spawn_count();
        assert_eq!(cache.base_target(repo, "work/cache", &tips).unwrap(), first);
        assert_eq!(gwt_core::process::thread_git_spawn_count() - before, 0);
        assert_eq!(
            cache.verdicts.len(),
            1,
            "obsolete SHA pairs must be evicted"
        );
    }

    /// Issue #8121: a positive readiness verdict outlives the process-local
    /// cache. A fresh `CleanupReadinessCache` (a restart) answers from the
    /// persisted verdict without spawning git.
    #[test]
    fn cleanup_readiness_fresh_cache_answers_from_persisted_verdict() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "develop"], repo);
        make_commit(repo, "a.txt", "base\n", "feat: base");
        run(
            &["update-ref", "refs/remotes/origin/develop", "develop"],
            repo,
        );
        run(&["checkout", "-b", "work/no-changes", "develop"], repo);
        make_commit(repo, "a.txt", "changed\n", "feat: temporary change");
        make_commit(repo, "a.txt", "base\n", "revert: temporary change");
        let tips = crate::refs::branch_tip_snapshot(repo).unwrap();

        let first = CleanupReadinessCache::default()
            .base_target(repo, "work/no-changes", &tips)
            .unwrap()
            .expect("empty net diff branch is cleanup-ready");
        assert_eq!(first.reason, CleanupReadinessReason::NoChanges);

        let before = gwt_core::process::thread_git_spawn_count();
        let restarted = CleanupReadinessCache::default()
            .base_target(repo, "work/no-changes", &tips)
            .unwrap();
        assert_eq!(restarted, Some(first));
        assert_eq!(gwt_core::process::thread_git_spawn_count() - before, 0);
    }

    #[test]
    fn cleanup_readiness_reloads_negative_verdict_for_exact_tip_pair() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        init_named_repo(repo);
        run(&["update-ref", "refs/remotes/origin/develop", "HEAD"], repo);
        run(&["checkout", "-b", "work/unmerged"], repo);
        make_commit(repo, "unmerged.txt", "work", "unmerged change");
        let tips = crate::refs::branch_tip_snapshot(repo).unwrap();

        assert_eq!(
            CleanupReadinessCache::default()
                .base_target(repo, "work/unmerged", &tips)
                .unwrap(),
            None
        );
        // A restart after the scan-end flush, not after a crash mid-scan.
        flush_cleanup_verdict_cache(repo);
        crate::merge_verdict_cache::forget_memoized_file(repo);

        let mut restarted = CleanupReadinessCache::default();
        let before = gwt_core::process::thread_git_spawn_count();
        assert_eq!(
            restarted.base_target(repo, "work/unmerged", &tips).unwrap(),
            None
        );
        assert_eq!(gwt_core::process::thread_git_spawn_count() - before, 0);

        run(&["update-ref", "refs/remotes/origin/develop", "HEAD"], repo);
        let tips = crate::refs::branch_tip_snapshot(repo).unwrap();
        let target = restarted.base_target(repo, "work/unmerged", &tips).unwrap();
        assert_eq!(target.unwrap().reason, CleanupReadinessReason::Merged);
    }

    /// Issue #8121: starting an agent fetches the base, and a base that moved
    /// asked Git for two diffs per unmerged branch. What the base gained is
    /// looked at once, and only a branch that has some of it is measured again.
    #[test]
    fn cleanup_readiness_keeps_negative_verdicts_of_untouched_branches_when_the_base_moves() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        init_named_repo(repo);
        let base = ["update-ref", "refs/remotes/origin/develop"];
        let publish = |revision: &str| run(&[&base[..], &[revision]].concat(), repo);
        publish("main");
        let untouched = ["work/one", "work/two", "work/three"];
        for (index, branch) in untouched.iter().enumerate() {
            run(&["checkout", "-b", branch, "main"], repo);
            make_commit(repo, &format!("{index}.txt"), "work", "unmerged change");
        }
        // Its first commit is about to land; what it did after that is undone.
        run(&["checkout", "-b", "work/shared", "main"], repo);
        make_commit(repo, "shared.txt", "shared", "feat: shared");
        let landed = "landed";
        run(&["tag", landed], repo);
        make_commit(repo, "extra.txt", "extra", "feat: extra");
        run(&["revert", "--no-edit", "HEAD"], repo);

        let mut cache = CleanupReadinessCache::default();
        let verdicts = |cache: &mut CleanupReadinessCache| {
            let tips = crate::refs::branch_tip_snapshot(repo).unwrap();
            let before = gwt_core::process::thread_git_spawn_count();
            let of = |cache: &mut CleanupReadinessCache, branch| {
                let target = cache.base_target(repo, branch, &tips).unwrap();
                target.map(|target| target.reason)
            };
            let kept = untouched.map(|branch| of(cache, branch));
            let spawned = gwt_core::process::thread_git_spawn_count() - before;
            (kept, spawned, of(cache, "work/shared"))
        };
        let (kept, _, shared) = verdicts(&mut cache);
        assert_eq!((kept, shared), ([None; 3], None));

        run(&["checkout", "--detach", landed], repo);
        make_commit(repo, "other.txt", "other", "feat: other");
        publish("HEAD");
        let (kept, spawned, shared) = verdicts(&mut cache);
        assert_eq!(kept, [None; 3]);
        // Ancestry, the gained patches (3) and the branches without the gain.
        assert_eq!(spawned, 5, "nothing is asked per branch");
        assert_eq!(shared, Some(CleanupReadinessReason::NoChanges));

        // The same tree is no difference, whatever the history.
        run(&["checkout", "-b", "work/same", "main"], repo);
        run(&["checkout", landed, "--", "."], repo);
        make_commit(repo, "other.txt", "other", "feat: all at once");
        let tips = crate::refs::branch_tip_snapshot(repo).unwrap();
        let same = cache.base_target(repo, "work/same", &tips).unwrap();
        assert_eq!(
            same.map(|target| target.reason),
            Some(CleanupReadinessReason::NoChanges)
        );
    }

    /// Issue #8631: on a host with 124 unmerged branches the first start of an
    /// agent took 88 s of `git cherry`. Each move of `develop` had pushed out
    /// what was known about `main`; `main` was measured again after a restart,
    /// and the next move of `develop` was counted from there, a whole release.
    #[test]
    fn a_base_that_moves_often_keeps_what_is_known_about_the_others() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        init_named_repo(repo);
        run(&["update-ref", "refs/remotes/origin/main", "main"], repo);
        run(&["checkout", "-b", "develop"], repo);
        let mut landed = 0;
        let mut land = |count: usize| {
            run(&["checkout", "develop"], repo);
            for _ in 0..count {
                landed += 1;
                make_commit(
                    repo,
                    &format!("landed-{landed}.txt"),
                    "landed",
                    "feat: landed",
                );
            }
            run(
                &["update-ref", "refs/remotes/origin/develop", "develop"],
                repo,
            );
        };
        // More than is looked through one by one since the last release.
        land(14);
        let branches: Vec<String> = (0..9).map(|index| format!("work/{index}")).collect();
        for (index, branch) in branches.iter().enumerate() {
            run(&["checkout", "-b", branch, "develop"], repo);
            make_commit(repo, &format!("{index}.txt"), "work", "unmerged change");
        }
        let scan = |cache: &mut CleanupReadinessCache| {
            let tips = crate::refs::branch_tip_snapshot(repo).unwrap();
            let before = gwt_core::process::thread_git_spawn_count();
            for branch in &branches {
                assert_eq!(cache.base_target(repo, branch, &tips).unwrap(), None);
            }
            let spawned = gwt_core::process::thread_git_spawn_count() - before;
            flush_cleanup_verdict_cache(repo);
            spawned as usize
        };
        // A new process knows only what the file holds.
        let restarted = || {
            crate::merge_verdict_cache::forget_memoized_file(repo);
            CleanupReadinessCache::default()
        };
        let mut cache = restarted();
        scan(&mut cache);
        for _ in 0..9 {
            land(1);
            let spawned = scan(&mut cache);
            assert!(
                spawned < branches.len(),
                "nothing is asked per branch: {spawned}"
            );
        }
        let mut cache = restarted();
        assert_eq!(scan(&mut cache), 0, "`main` did not move");

        // Whatever was measured last, a base goes on from its closest tip.
        for branch in &branches {
            is_branch_merged_into(repo, branch, "main").unwrap();
        }
        land(1);
        let mut cache = restarted();
        let spawned = scan(&mut cache);
        assert!(
            spawned < branches.len(),
            "nothing is asked per branch: {spawned}"
        );
    }

    /// Issue #9051: Git computes a verdict under the lock of its repository, and
    /// one that does not come back holds up no other repository.
    #[test]
    fn verdicts_of_one_repository_do_not_wait_for_another() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let (busy, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        init_named_repo(busy.path());
        init_named_repo(other.path());
        crate::merge_verdict_cache::while_held(busy.path(), || {
            crate::merge_verdict_cache::store_readiness(
                other.path(),
                "tip",
                BaseTip::new("base", "origin/develop"),
                None,
            );
            assert!(matches!(
                crate::merge_verdict_cache::cached_readiness(other.path(), "tip", "base"),
                Some(None)
            ));
        });
    }

    #[test]
    fn is_protected_matches_known_branches() {
        assert!(is_protected_branch("main"));
        assert!(is_protected_branch("master"));
        assert!(is_protected_branch("develop"));
        assert!(is_protected_branch("origin/main"));
        assert!(!is_protected_branch("development"));
        assert!(!is_protected_branch("release"));
        assert!(!is_protected_branch("feature/foo"));
        assert!(!is_protected_branch("bugfix/bar"));
        assert!(!is_protected_branch("hotfix/baz"));
    }

    #[test]
    fn is_branch_merged_into_true_for_real_merge() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "feature/x"], repo);
        make_commit(repo, "a.txt", "a", "feat: a");
        run(&["checkout", "main"], repo);
        run(&["merge", "--no-ff", "-m", "merge x", "feature/x"], repo);

        assert!(is_branch_merged_into(repo, "feature/x", "main").unwrap());
    }

    #[test]
    fn is_branch_merged_into_true_for_squash_merge() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "feature/sq"], repo);
        make_commit(repo, "a.txt", "a\n", "feat: a");
        run(&["checkout", "main"], repo);
        run(&["merge", "--squash", "feature/sq"], repo);
        run(&["commit", "-m", "feat: squashed a"], repo);

        // Squash merge: same patch IDs, so cherry shows '-' for the commit.
        assert!(is_branch_merged_into(repo, "feature/sq", "main").unwrap());
    }

    /// Issue #6877 AC-3: an unchanged branch tip never pays for `git cherry`
    /// twice. The second verdict comes from the persistent cache, so it spawns
    /// fewer git processes than the first and the cache file names the tip.
    #[test]
    fn is_branch_merged_into_reuses_verdict_for_unchanged_tip() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "feature/cached"], repo);
        make_commit(repo, "a.txt", "unmerged", "feat: unmerged");
        run(&["checkout", "main"], repo);

        let before = gwt_core::process::thread_git_spawn_count();
        assert!(!is_branch_merged_into(repo, "feature/cached", "main").unwrap());
        let first = gwt_core::process::thread_git_spawn_count() - before;

        let before = gwt_core::process::thread_git_spawn_count();
        assert!(!is_branch_merged_into(repo, "feature/cached", "main").unwrap());
        let second = gwt_core::process::thread_git_spawn_count() - before;
        assert!(
            second < first,
            "cached verdict must skip git cherry: first={first} second={second}"
        );

        let tip = String::from_utf8(
            gwt_core::process::hidden_command("git")
                .args(["rev-parse", "feature/cached"])
                .current_dir(repo)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        assert_eq!(
            crate::merge_verdict_cache::cached_branch_tips(repo),
            vec![tip.trim().to_string()],
            "the verdict is keyed by the branch tip"
        );
    }

    /// Issue #6877 AC-3: when only the base advanced, the cached verdict is
    /// brought forward from the gained commits' patch ids. A squash merge that
    /// landed after the first verdict is still detected.
    #[test]
    fn is_branch_merged_into_advances_cached_verdict_when_base_moves() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "feature/later"], repo);
        make_commit(
            repo, "a.txt", "a
", "feat: a",
        );
        run(&["checkout", "main"], repo);
        assert!(!is_branch_merged_into(repo, "feature/later", "main").unwrap());

        // Unrelated base progress keeps the branch unmerged.
        make_commit(
            repo, "c.txt", "c
", "feat: c",
        );
        assert!(!is_branch_merged_into(repo, "feature/later", "main").unwrap());

        // A squash merge afterwards: the tip is unchanged, the base advanced.
        run(&["merge", "--squash", "feature/later"], repo);
        run(&["commit", "-m", "feat: squashed a"], repo);
        assert!(is_branch_merged_into(repo, "feature/later", "main").unwrap());
        // One lineage per tip, carried forward across base SHAs.
        assert_eq!(
            crate::merge_verdict_cache::cached_branch_tips(repo).len(),
            1
        );
    }

    /// Issue #6877: a branch checked against `develop` and then `main` keeps a
    /// lineage for each base. `main` contains the old `develop` tip after a
    /// release, so advancing the `main` verdict must not consume the `develop`
    /// lineage; otherwise every pass re-runs `git cherry` for both bases. An
    /// unchanged pair answers from the cache with only the ref lookups.
    #[test]
    fn is_branch_merged_into_keeps_one_lineage_per_base_across_releases() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["branch", "develop"], repo);
        run(&["checkout", "-b", "feature/both"], repo);
        make_commit(repo, "a.txt", "a\n", "feat: a");
        run(&["checkout", "develop"], repo);
        make_commit(repo, "d1.txt", "d1\n", "feat: d1");
        let release = |repo: &Path| {
            run(&["checkout", "main"], repo);
            run(&["merge", "--no-ff", "-m", "release", "develop"], repo);
            run(&["checkout", "develop"], repo);
        };
        release(repo);

        assert!(!is_branch_merged_into(repo, "feature/both", "develop").unwrap());
        assert!(!is_branch_merged_into(repo, "feature/both", "main").unwrap());

        make_commit(repo, "d2.txt", "d2\n", "feat: d2");
        release(repo);
        assert!(!is_branch_merged_into(repo, "feature/both", "develop").unwrap());
        assert!(!is_branch_merged_into(repo, "feature/both", "main").unwrap());

        let tip_of = |reference: &str| {
            String::from_utf8(
                gwt_core::process::hidden_command("git")
                    .args(["rev-parse", reference])
                    .current_dir(repo)
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim()
            .to_string()
        };
        let bases = crate::merge_verdict_cache::cached_lineage_bases(repo, &tip_of("feature/both"));
        assert!(
            bases.contains(&tip_of("develop")) && bases.contains(&tip_of("main")),
            "each base keeps its own lineage: {bases:?}"
        );

        let before = gwt_core::process::thread_git_spawn_count();
        assert!(!is_branch_merged_into(repo, "feature/both", "develop").unwrap());
        assert_eq!(
            gwt_core::process::thread_git_spawn_count() - before,
            3,
            "an unchanged pair costs only the two ref checks and one rev-parse"
        );
    }

    #[test]
    fn is_branch_merged_into_false_for_unmerged() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "feature/unmerged"], repo);
        make_commit(repo, "a.txt", "unmerged", "feat: unmerged");

        assert!(!is_branch_merged_into(repo, "feature/unmerged", "main").unwrap());
    }

    /// SPEC-2359 W-15 (FR-386): `merged_base_target` detects a squash merge
    /// into origin/develop without requiring an upstream, and stays `None`
    /// for unmerged branches.
    #[test]
    fn merged_base_target_detects_squash_merge_into_origin_develop() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "develop"], repo);
        run(&["checkout", "-b", "work/sq"], repo);
        make_commit(repo, "a.txt", "a\n", "feat: a");
        run(&["checkout", "develop"], repo);
        run(&["merge", "--squash", "work/sq"], repo);
        run(&["commit", "-m", "feat: squashed a"], repo);
        // Simulate the fetched remote ref the scan consults.
        run(
            &["update-ref", "refs/remotes/origin/develop", "develop"],
            repo,
        );

        // Issue #3447: delivery may delete the remote work branch. Cleanup
        // must compare the local branch to the base without requiring it.
        run(
            &["update-ref", "refs/remotes/origin/work/sq", "work/sq"],
            repo,
        );
        let before_remote_delete = cleanup_readiness_base_target(repo, "work/sq").unwrap();
        assert!(before_remote_delete.is_some());
        run(&["update-ref", "-d", "refs/remotes/origin/work/sq"], repo);
        assert_eq!(
            cleanup_readiness_base_target(repo, "work/sq").unwrap(),
            before_remote_delete
        );

        let target = merged_base_target(repo, "work/sq").unwrap();
        assert!(target.is_some(), "squash-merged branch must resolve a base");

        run(&["checkout", "-b", "work/unmerged", "main"], repo);
        make_commit(repo, "b.txt", "b\n", "feat: b");
        assert!(merged_base_target(repo, "work/unmerged").unwrap().is_none());
    }

    /// SPEC-2359 W-15 (FR-386): a protected base branch is trivially merged
    /// into its own remote ref, but must never be reported "safe to delete".
    #[test]
    fn merged_base_target_excludes_protected_branches() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "develop"], repo);
        make_commit(repo, "a.txt", "a\n", "feat: a");
        run(
            &["update-ref", "refs/remotes/origin/develop", "develop"],
            repo,
        );

        assert!(merged_base_target(repo, "develop").unwrap().is_none());
        assert!(merged_base_target(repo, "main").unwrap().is_none());
    }

    /// SPEC-2359 US-84 (FR-452): a `work/*` branch with commits whose net tree
    /// diff against the canonical base is empty is cleanup-ready even when it
    /// was not merged by commit ancestry or patch-id.
    #[test]
    fn cleanup_readiness_base_target_detects_no_changes_without_merge() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "develop"], repo);
        make_commit(repo, "a.txt", "base\n", "feat: base");
        run(
            &["update-ref", "refs/remotes/origin/develop", "develop"],
            repo,
        );
        run(&["checkout", "-b", "work/no-changes", "develop"], repo);
        make_commit(repo, "a.txt", "changed\n", "feat: temporary change");
        make_commit(repo, "a.txt", "base\n", "revert: temporary change");

        assert!(
            merged_base_target(repo, "work/no-changes")
                .unwrap()
                .is_none(),
            "empty net diff is not the same as merged"
        );
        let readiness = cleanup_readiness_base_target(repo, "work/no-changes")
            .unwrap()
            .expect("empty net diff branch is cleanup-ready");

        assert_eq!(readiness.reason, CleanupReadinessReason::NoChanges);
        assert_eq!(readiness.target.reference, "origin/develop");
    }

    /// SPEC-2359 US-84 (FR-452): if a branch's final tree is identical to the
    /// current base, cleanup is safe even when patch-id merge detection cannot
    /// prove the branch merged.
    #[test]
    fn cleanup_readiness_base_target_detects_current_base_tree_equality() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "develop"], repo);
        make_commit(repo, "a.txt", "base\n", "feat: base");
        run(
            &["update-ref", "refs/remotes/origin/develop", "develop"],
            repo,
        );
        run(&["checkout", "-b", "work/same-tree", "develop"], repo);
        make_commit(repo, "b.txt", "temporary\n", "feat: temporary shape");
        make_commit(repo, "b.txt", "final\n", "feat: final shape");
        run(&["checkout", "develop"], repo);
        make_commit(repo, "b.txt", "final\n", "feat: base final shape");
        run(
            &["update-ref", "refs/remotes/origin/develop", "develop"],
            repo,
        );

        assert!(
            merged_base_target(repo, "work/same-tree")
                .unwrap()
                .is_none(),
            "tree equality is a no-changes case, not a merge-detection case"
        );
        let readiness = cleanup_readiness_base_target(repo, "work/same-tree")
            .unwrap()
            .expect("same final tree branch is cleanup-ready");

        assert_eq!(readiness.reason, CleanupReadinessReason::NoChanges);
        assert_eq!(readiness.target.reference, "origin/develop");
    }

    #[test]
    fn cleanup_readiness_with_known_refs_skips_missing_historical_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "develop"], repo);
        run(
            &["update-ref", "refs/remotes/origin/develop", "develop"],
            repo,
        );
        let known_refs = HashSet::from(["develop".to_string(), "origin/develop".to_string()]);

        assert!(
            cleanup_readiness_base_target_with_known_refs(
                repo,
                "work/deleted-history",
                &known_refs,
            )
            .unwrap()
            .is_none(),
            "a deleted historical branch must be rejected from the in-memory ref snapshot"
        );
    }

    #[test]
    fn cleanup_readiness_with_known_refs_preserves_no_changes_detection() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "develop"], repo);
        make_commit(repo, "a.txt", "base\n", "feat: base");
        run(
            &["update-ref", "refs/remotes/origin/develop", "develop"],
            repo,
        );
        run(&["checkout", "-b", "work/no-changes-fast", "develop"], repo);
        make_commit(repo, "a.txt", "changed\n", "feat: temporary change");
        make_commit(repo, "a.txt", "base\n", "revert: temporary change");
        let known_refs = HashSet::from([
            "develop".to_string(),
            "origin/develop".to_string(),
            "work/no-changes-fast".to_string(),
        ]);

        let readiness = cleanup_readiness_base_target_with_known_refs(
            repo,
            "work/no-changes-fast",
            &known_refs,
        )
        .unwrap()
        .expect("known branch with an empty effective diff remains cleanup-ready");

        assert_eq!(readiness.reason, CleanupReadinessReason::NoChanges);
        assert_eq!(readiness.target.reference, "origin/develop");
    }

    #[test]
    fn is_branch_merged_into_returns_false_for_missing_base() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "feature/x"], repo);
        make_commit(repo, "a.txt", "a", "feat: a");

        // origin/develop does not exist in this bare-init repo.
        assert!(!is_branch_merged_into(repo, "feature/x", "origin/develop").unwrap());
    }

    #[test]
    fn detect_cleanable_target_walks_bases_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "develop"], repo);
        run(&["checkout", "-b", "feature/d"], repo);
        make_commit(repo, "d.txt", "d", "feat: d");
        run(&["checkout", "develop"], repo);
        run(&["merge", "--no-ff", "-m", "merge d", "feature/d"], repo);

        run(
            &[
                "remote",
                "add",
                "origin",
                "https://example.invalid/repo.git",
            ],
            repo,
        );
        run(
            &["update-ref", "refs/remotes/origin/develop", "develop"],
            repo,
        );

        let gone = HashSet::new();
        assert_eq!(
            detect_cleanable_target(repo, "feature/d", Some("origin/feature/d"), &gone).unwrap(),
            Some(MergeTargetRef::new(MergeTarget::Develop, "origin/develop"))
        );
    }

    #[test]
    fn detect_cleanable_target_with_remote_names_handles_slash_remote() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "develop"], repo);
        run(&["checkout", "-b", "feature/slash-remote"], repo);
        make_commit(repo, "slash.txt", "slash\n", "feat: slash remote");
        run(&["checkout", "develop"], repo);
        run(
            &[
                "merge",
                "--no-ff",
                "-m",
                "merge slash",
                "feature/slash-remote",
            ],
            repo,
        );
        run(
            &["update-ref", "refs/remotes/team/core/develop", "develop"],
            repo,
        );

        let remote_names = vec!["team/core".to_string()];
        let gone = HashSet::new();
        assert_eq!(
            detect_cleanable_target_with_remote_names(
                repo,
                "feature/slash-remote",
                Some("team/core/feature/slash-remote"),
                &gone,
                &remote_names,
            )
            .unwrap(),
            Some(MergeTargetRef::new(
                MergeTarget::Develop,
                "team/core/develop"
            ))
        );
    }

    /// Startup on a host with 1,600 branches spent minutes asking Git, four
    /// times per branch and base, for tips it had just listed.
    #[test]
    fn known_verdicts_of_a_branch_list_cost_one_ref_read() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["update-ref", "refs/remotes/origin/main", "main"], repo);
        run(&["update-ref", "refs/remotes/origin/develop", "main"], repo);
        run(&["branch", "work/merged"], repo);
        let names: Vec<String> = (0..4).map(|n| format!("work/{n}")).collect();
        for name in &names {
            run(&["checkout", "-b", name, "main"], repo);
            make_commit(repo, "work.txt", name, name);
        }
        let upstreams: Vec<String> = names.iter().map(|name| format!("origin/{name}")).collect();
        let branches = || {
            names
                .iter()
                .zip(&upstreams)
                .map(|(name, upstream)| (name.as_str(), Some(upstream.as_str())))
                .chain([("work/merged", Some("origin/work/merged"))])
        };
        let (gone, remotes) = (HashSet::new(), vec!["origin".to_string()]);
        let first = detect_cleanable_targets(repo, branches(), &gone, &remotes).unwrap();

        // A restart, not only a second look by the same process.
        crate::merge_verdict_cache::forget_memoized_file(repo);
        let before = gwt_core::process::thread_git_spawn_count();
        let again = detect_cleanable_targets(repo, branches(), &gone, &remotes).unwrap();
        assert_eq!(gwt_core::process::thread_git_spawn_count() - before, 1);

        assert_eq!(again, first);
        assert_eq!(
            again["work/merged"],
            Some(MergeTargetRef::new(MergeTarget::Develop, "origin/develop"))
        );
        assert!(names.iter().all(|name| again[name].is_none()));
    }

    #[test]
    fn detect_cleanable_target_returns_none_when_unmerged() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "feature/free"], repo);
        make_commit(repo, "f.txt", "f", "feat: f");

        run(
            &[
                "remote",
                "add",
                "origin",
                "https://example.invalid/repo.git",
            ],
            repo,
        );
        run(&["update-ref", "refs/remotes/origin/main", "main"], repo);

        let gone = HashSet::new();
        assert_eq!(
            detect_cleanable_target(repo, "feature/free", Some("origin/feature/free"), &gone)
                .unwrap(),
            None
        );
    }

    #[test]
    fn detect_cleanable_target_falls_back_to_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "feature/abandoned"], repo);
        make_commit(repo, "a.txt", "a", "feat: a");

        let mut gone = HashSet::new();
        gone.insert("feature/abandoned".to_string());
        assert_eq!(
            detect_cleanable_target(repo, "feature/abandoned", None, &gone).unwrap(),
            Some(MergeTargetRef::new(MergeTarget::Gone, ""))
        );
    }

    #[test]
    fn list_gone_branches_returns_empty_for_clean_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-b", "feature/clean"], repo);
        make_commit(repo, "a.txt", "a", "feat: a");

        let gone = list_gone_branches(repo).unwrap();
        assert!(gone.is_empty());
    }

    fn branch_names(repo: &Path) -> Vec<String> {
        list_branches(repo)
            .unwrap()
            .into_iter()
            .filter(|branch| branch.is_local)
            .map(|branch| branch.name)
            .collect()
    }

    #[test]
    fn delete_local_branch_at_deletes_exactly_the_judged_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["branch", "feature/del"], repo);
        run(&["config", "branch.feature/del.remote", "origin"], repo);
        let judged = local_branch_tip(repo, "feature/del").unwrap().unwrap();
        run(&["checkout", "-q", "feature/del"], repo);
        make_commit(repo, "a.txt", "a", "feat: a");
        run(&["checkout", "-q", "main"], repo);

        let kept = delete_local_branch_at(repo, "feature/del", &judged).unwrap();
        assert!(
            matches!(&kept, BranchDeletion::Kept(reason) if reason.contains("it moved from")),
            "{kept:?}"
        );
        assert!(branch_names(repo).contains(&"feature/del".to_string()));

        let tip = local_branch_tip(repo, "feature/del").unwrap().unwrap();
        for _ in 0..2 {
            // The second time it is already gone.
            assert_eq!(
                delete_local_branch_at(repo, "feature/del", &tip).unwrap(),
                BranchDeletion::Deleted
            );
        }
        assert!(!branch_names(repo).contains(&"feature/del".to_string()));
        assert!(
            !run_git_scrubbed(repo, &["config", "branch.feature/del.remote"])
                .unwrap()
                .status
                .success()
        );
    }

    /// Issue #9053: a checkout takes no lock of the ref, so it can still come
    /// between the last look and the deletion. It gets its branch back, and
    /// until the deletion is decided nobody can commit to the branch.
    #[test]
    fn delete_local_branch_at_gives_the_branch_back_to_a_late_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = &tmp.path().join("repo");
        std::fs::create_dir(repo).unwrap();
        init_named_repo(repo);
        run(&["branch", "feature/late"], repo);
        let tip = local_branch_tip(repo, "feature/late").unwrap().unwrap();
        let late = tmp.path().join("late");
        let late_arg = late.to_str().unwrap();
        run(&["worktree", "add", "-q", "--detach", late_arg], repo);
        let mut committed = None;

        let kept = delete_local_branch_at_with(repo, "feature/late", &tip, || {
            run(&["checkout", "-q", "feature/late"], &late);
            committed = Some(
                run_git_scrubbed(&late, &["commit", "-q", "--allow-empty", "-m", "late"])
                    .unwrap()
                    .status
                    .success(),
            );
        })
        .unwrap();

        assert_eq!(committed, Some(false), "the ref is locked");
        assert!(
            matches!(&kept, BranchDeletion::Kept(reason) if reason.contains("just checked out")),
            "{kept:?}"
        );
        assert_eq!(
            local_branch_tip(repo, "feature/late").unwrap().as_deref(),
            Some(tip.as_str())
        );
        // Checked out from the start: not even deleted for a moment.
        let kept = delete_local_branch_at_with(repo, "feature/late", &tip, || {
            panic!("the deletion must not get this far")
        })
        .unwrap();
        assert!(matches!(kept, BranchDeletion::Kept(_)), "{kept:?}");
        run(&["commit", "-q", "--allow-empty", "-m", "after"], &late);
    }

    /// Git lists a worktree in the middle of a rebase as detached.
    #[test]
    fn delete_local_branch_at_keeps_a_branch_that_is_being_rebased() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        init_named_repo(repo);
        run(&["checkout", "-q", "-b", "feature/rebase"], repo);
        make_commit(repo, "a.txt", "branch", "feat: branch");
        let tip = local_branch_tip(repo, "feature/rebase").unwrap().unwrap();
        run(&["checkout", "-q", "main"], repo);
        make_commit(repo, "a.txt", "main", "feat: main");
        run(&["checkout", "-q", "feature/rebase"], repo);
        assert!(!run_git_scrubbed(repo, &["rebase", "main"])
            .unwrap()
            .status
            .success());

        let kept = delete_local_branch_at(repo, "feature/rebase", &tip).unwrap();

        assert!(
            matches!(&kept, BranchDeletion::Kept(reason) if reason.contains("rebase")),
            "{kept:?}"
        );
        assert!(branch_names(repo).contains(&"feature/rebase".to_string()));
    }

    #[test]
    fn parse_cherry_output_treats_minus_lines_as_merged() {
        assert!(parse_cherry_output(""));
        assert!(parse_cherry_output(
            "- abc123 commit message\n- def456 another\n"
        ));
        assert!(!parse_cherry_output("+ abc123 unmerged\n"));
        assert!(!parse_cherry_output("- abc123 ok\n+ def456 unmerged\n"));
    }

    // ----------------------------------------------------

    #[test]
    fn list_branches_in_test_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path();
        // Configures committer identity so the fixture works on CI runners
        // that have no global git config.
        init_named_repo(path);

        let branches = list_branches(path).unwrap();
        assert!(!branches.is_empty());
        assert!(branches.iter().any(|b| b.is_local));
    }
}
