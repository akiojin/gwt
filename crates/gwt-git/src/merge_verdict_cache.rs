//! Persistent squash-merge verdicts for [`crate::branch::is_branch_merged_into`]
//! (Issue #6877 AC-3).
//!
//! `git cherry <base> <branch>` computes a patch id for every commit reachable
//! from `base` but not from `branch`. For a work branch that is thousands of
//! commits behind `develop` that is several seconds of CPU, and the GUI used to
//! run it for every local branch on every branch-list load.
//!
//! This cache keys the verdict by the branch tip SHA. While the tip is
//! unchanged, a base that merely advanced is handled incrementally: only the
//! commits the base gained since the last verdict can newly contain the
//! branch's patches, so their patch ids are compared against the branch's
//! still-unmatched patch ids. `git cherry` runs again only when the branch tip
//! itself changed (or the base was rewritten).
//!
//! The same file also keeps the cleanup-readiness verdicts of
//! [`crate::branch::CleanupReadinessCache`], keyed by the exact
//! `(branch tip, base tip)` pair, so a restart does not measure them again
//! (Issue #8121).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

use gwt_core::{per_key::PerKey, GwtError, Result};
use serde::{Deserialize, Serialize};

const CACHE_FILE_NAME: &str = "branch-merge-verdicts.json";
/// Entries kept per project, in each verdict map, before
/// the least recently computed are evicted.
const MAX_ENTRIES: usize = 8192;
/// Decoded cache files (one per project) kept in memory before the memo resets.
/// The tests of one process open more projects at once than a person does, and
/// a reset takes along what another test has not written yet.
const MAX_MEMOIZED_FILES: usize = if cfg!(test) { 4096 } else { 16 };
/// Base lineages remembered per branch tip (`origin/develop`, `origin/main`,
/// ...). A named base has one; the rest is what older versions of gwt left.
const MAX_LINEAGES_PER_BRANCH: usize = 8;
/// A base that advanced by more commits than this is recomputed from scratch;
/// `git cherry` is cheaper than streaming that many patches.
const MAX_INCREMENTAL_BASE_COMMITS: usize = if cfg!(test) { 12 } else { 2000 };

#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheFile {
    #[serde(default)]
    version: u32,
    /// Branch tip SHA → verdicts against each known base lineage.
    #[serde(default)]
    entries: BTreeMap<String, Vec<Verdict>>,
    /// Branch tip SHA → positive cleanup-readiness verdicts against exact base
    /// tips (Issue #8121). Absent in files written before the field existed.
    #[serde(default)]
    readiness: BTreeMap<String, Vec<ReadinessVerdict>>,
    /// Branch tip SHA → exact base tips with a confirmed diff. Older binaries
    /// can still read the positive verdicts because this is a separate field.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    not_ready: BTreeMap<String, Vec<NotReadyVerdict>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Verdict {
    /// Tip of the base when this verdict was last brought up to date.
    base_sha: String,
    /// The branch it is the tip of, such as `origin/develop`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    /// Patch ids of the branch commits not yet found in the base. Empty means
    /// the branch is fully merged.
    unmatched_patch_ids: Vec<String>,
    /// Unix seconds of the last computation, for eviction only.
    computed_at: i64,
}

/// Why an exact `(branch tip, base tip)` pair is ready for cleanup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadinessReason {
    Merged,
    NoChanges,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ReadinessVerdict {
    /// Tip of the base this verdict was computed against.
    base_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    reason: ReadinessReason,
    /// Unix seconds of the computation, for eviction only.
    computed_at: i64,
}

#[derive(Debug, Serialize, Deserialize)]
struct NotReadyVerdict {
    base_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    computed_at: i64,
}

/// The tip of a base, and its name when the caller has one.
#[derive(Clone, Copy)]
pub(crate) struct BaseTip<'a> {
    pub(crate) sha: &'a str,
    name: Option<&'a str>,
}

impl<'a> BaseTip<'a> {
    pub(crate) fn new(sha: &'a str, name: &'a str) -> Self {
        let name = name.strip_prefix("refs/remotes/").unwrap_or(name);
        Self {
            sha,
            name: (name != sha).then_some(name),
        }
    }
}

/// A verdict against one tip of a base.
trait OfBase {
    fn base(&self) -> (&str, Option<&str>);
}

macro_rules! of_base {
    ($($verdict:ty),*) => {$(
        impl OfBase for $verdict {
            fn base(&self) -> (&str, Option<&str>) {
                (&self.base_sha, self.base.as_deref())
            }
        }
    )*};
}
of_base!(Verdict, ReadinessVerdict, NotReadyVerdict);

/// Put `verdict` first, in place of the one of an earlier tip of the same base.
/// Kept beside it, those of a base that moves with every agent start pushed out
/// the one of a base that seldom moves, and every branch was measured again.
fn remember<T: OfBase>(verdicts: &mut Vec<T>, verdict: T) {
    let (sha, name) = verdict.base();
    verdicts.retain(|known| {
        let (known_sha, known_name) = known.base();
        known_sha != sha && (name.is_none() || known_name != name)
    });
    verdicts.insert(0, verdict);
    verdicts.truncate(MAX_LINEAGES_PER_BRANCH);
}

/// Whether `branch_sha` is fully merged into `base_sha`, consulting and
/// updating the persistent verdict cache. A cached or advanced lineage answers
/// before any per-branch `merge-base`: the gained commits of a base advance
/// include a merge-commit landing's own patches, so it is still detected.
pub(crate) fn is_merged_cached(
    repo_path: &Path,
    branch_sha: &str,
    base: BaseTip<'_>,
) -> Result<bool> {
    let base_sha = base.sha;
    let path = cache_path(repo_path);
    let kept = MEMO.of(&path);
    let mut kept = kept
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = memoized(&mut kept, &path);
    // The memoised file outlives this call, so it is only modified once a
    // verdict exists: a failed computation must not leave an empty entry.
    let known = file
        .cache
        .entries
        .get(branch_sha)
        .map(Vec::as_slice)
        .unwrap_or_default();

    if let Some(verdict) = known.iter().find(|verdict| verdict.base_sha == base_sha) {
        return Ok(verdict.unmatched_patch_ids.is_empty());
    }

    let advanced = closest_lineage(repo_path, known, base_sha).cloned();
    let mut refreshed = match advanced {
        Some(previous) => match advance_verdict(repo_path, previous, base_sha)? {
            Some(verdict) => verdict,
            None => compute_verdict(repo_path, branch_sha, base_sha)?,
        },
        None => compute_verdict(repo_path, branch_sha, base_sha)?,
    };
    refreshed.base = base.name.map(str::to_string);
    let merged = refreshed.unmatched_patch_ids.is_empty();
    let verdicts = file
        .cache
        .entries
        .entry(branch_sha.to_string())
        .or_default();
    remember(verdicts, refreshed);
    evict(&mut file.cache.entries, |verdict| verdict.computed_at);
    defer_save(&path, file);
    Ok(merged)
}

/// The verdict that is the least behind `base_sha`. `develop` contains the tip
/// of `main` too, but what it gained since the last release can be too much to
/// look through, and then each branch cost a `git cherry`.
fn closest_lineage<'a>(
    repo_path: &Path,
    known: &'a [Verdict],
    base_sha: &str,
) -> Option<&'a Verdict> {
    let within = |earlier: &Verdict, later: &str| {
        base_is_ancestor_memoized(repo_path, &earlier.base_sha, later).unwrap_or(false)
    };
    known
        .iter()
        .filter(|verdict| within(verdict, base_sha))
        .reduce(|closest, verdict| {
            if within(closest, &verdict.base_sha) {
                verdict
            } else {
                closest
            }
        })
}

/// The persisted cleanup-readiness verdict for the exact `(branch_sha,
/// base_sha)` pair, if one was stored (Issue #8121). Tips are immutable, so a
/// stored verdict answers after a restart without running git again.
/// `Some(None)` is a confirmed negative verdict.
pub(crate) fn cached_readiness(
    repo_path: &Path,
    branch_sha: &str,
    base_sha: &str,
) -> Option<Option<ReadinessReason>> {
    let path = cache_path(repo_path);
    let kept = MEMO.of(&path);
    let mut kept = kept
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = memoized(&mut kept, &path);
    if let Some(verdict) = file
        .cache
        .readiness
        .get(branch_sha)
        .and_then(|verdicts| verdicts.iter().find(|verdict| verdict.base_sha == base_sha))
    {
        return Some(Some(verdict.reason));
    }
    // Issue #8121 round 11: a `Merged` verdict survives a base advance. If
    // the branch was fully merged into a base tip that is an ancestor of the
    // current base tip, its commits are reachable from the current base too,
    // so the verdict still holds without recomputing. `NoChanges` and the
    // negative verdicts are not salvaged: a diff against the advanced base
    // can differ, so those fall through to the exact recomputation.
    let merged_lineage = file
        .cache
        .readiness
        .get(branch_sha)
        .map(|verdicts| {
            verdicts
                .iter()
                .filter(|verdict| verdict.reason == ReadinessReason::Merged)
                .map(|verdict| verdict.base_sha.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if merged_lineage.iter().any(|stored_base| {
        base_is_ancestor_memoized(repo_path, stored_base, base_sha).unwrap_or(false)
    }) {
        return Some(Some(ReadinessReason::Merged));
    }
    file.cache
        .not_ready
        .get(branch_sha)?
        .iter()
        .any(|verdict| verdict.base_sha == base_sha)
        .then_some(None)
}

/// Whether `branch_sha`, known to differ from an earlier tip of this base,
/// certainly still differs from its merge base with `base_sha`.
///
/// The common ancestors of two commits change only when one of them gains a
/// commit the other has. So a branch without any commit the base gained has the
/// merge base it had, and the difference found then is still there. `false`
/// says only that Git has to be asked.
pub(crate) fn still_differs(repo_path: &Path, branch_sha: &str, base_sha: &str) -> bool {
    let known: Vec<String> = {
        let path = cache_path(repo_path);
        let kept = MEMO.of(&path);
        let mut kept = kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = memoized(&mut kept, &path);
        let verdicts = file.cache.not_ready.get(branch_sha);
        verdicts
            .into_iter()
            .flatten()
            .map(|verdict| verdict.base_sha.clone())
            .collect()
    };
    known.iter().any(|earlier| {
        base_is_ancestor_memoized(repo_path, earlier, base_sha).unwrap_or(false)
            && commits_apart_from_gain(repo_path, earlier, base_sha)
                .is_some_and(|apart| apart.contains(branch_sha))
    })
}

/// Unmerged commits read for one advance of a base before asking per branch.
const MAX_UNMERGED_COMMITS: usize = 100_000;

type CommitSet = std::sync::Arc<HashSet<String>>;
type ApartMemo = Mutex<HashMap<(PathBuf, String, String), Option<CommitSet>>>;

/// The commits of local branches, outside `old_base`, that neither are nor
/// contain a commit `new_base` gained. One process for all branches, once per
/// advance: what a commit contains never changes. A tip that is not listed,
/// such as one made later, is unknown.
fn commits_apart_from_gain(repo_path: &Path, old_base: &str, new_base: &str) -> Option<CommitSet> {
    static APART: OnceLock<ApartMemo> = OnceLock::new();
    let key = (
        repo_path.to_path_buf(),
        old_base.to_string(),
        new_base.to_string(),
    );
    let memo = APART.get_or_init(Default::default);
    if let Some(known) = memo
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
    {
        return known.clone();
    }
    // Parents come before the commits that contain them.
    let output = run_git(
        repo_path,
        &[
            "rev-list",
            "--topo-order",
            "--reverse",
            "--parents",
            &format!("--max-count={}", MAX_UNMERGED_COMMITS + 1),
            "--branches",
            new_base,
            &format!("^{old_base}"),
        ],
    )
    .ok()?;
    let apart = (output.lines().count() <= MAX_UNMERGED_COMMITS)
        .then(|| CommitSet::new(apart_from(&output, new_base)));
    let mut memo = memo
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if memo.len() >= 8 {
        memo.clear();
    }
    memo.insert(key, apart.clone());
    apart
}

/// `listing` holds `<commit> <parents…>` lines, parents first.
fn apart_from(listing: &str, new_base: &str) -> HashSet<String> {
    let commits: Vec<(&str, Vec<&str>)> = listing
        .lines()
        .filter_map(|line| {
            let mut ids = line.split_whitespace();
            Some((ids.next()?, ids.collect()))
        })
        .collect();
    let mut gained = HashSet::from([new_base]);
    for (commit, parents) in commits.iter().rev() {
        if gained.contains(commit) {
            gained.extend(parents);
        }
    }
    let mut apart = HashSet::new();
    let mut touched = gained;
    // A parent outside the listing is part of the old base, not of the gain.
    let listed: HashSet<&str> = commits.iter().map(|(commit, _)| *commit).collect();
    touched.retain(|commit| listed.contains(commit));
    for (commit, parents) in &commits {
        if touched.contains(commit) || parents.iter().any(|parent| touched.contains(parent)) {
            touched.insert(commit);
        } else {
            apart.insert((*commit).to_string());
        }
    }
    apart
}

/// Persist a completed cleanup-readiness verdict for `(branch_sha, base_sha)`.
pub(crate) fn store_readiness(
    repo_path: &Path,
    branch_sha: &str,
    base: BaseTip<'_>,
    reason: Option<ReadinessReason>,
) {
    let base_sha = base.sha.to_string();
    let name = base.name.map(str::to_string);
    let path = cache_path(repo_path);
    let kept = MEMO.of(&path);
    let mut kept = kept
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = memoized(&mut kept, &path);
    let Some(reason) = reason else {
        let verdicts = file
            .cache
            .not_ready
            .entry(branch_sha.to_string())
            .or_default();
        remember(
            verdicts,
            NotReadyVerdict {
                base_sha,
                base: name,
                computed_at: now_secs(),
            },
        );
        evict(&mut file.cache.not_ready, |verdict| verdict.computed_at);
        defer_save(&path, file);
        return;
    };
    let verdicts = file
        .cache
        .readiness
        .entry(branch_sha.to_string())
        .or_default();
    remember(
        verdicts,
        ReadinessVerdict {
            base_sha,
            base: name,
            reason,
            computed_at: now_secs(),
        },
    );
    evict(&mut file.cache.readiness, |verdict| verdict.computed_at);
    defer_save(&path, file);
}

/// Carry `previous` forward to `base_sha`: only the commits the base gained can
/// newly match the still-unmatched patches. `None` when the gained range is too
/// large to stream and a full `git cherry` is the cheaper choice.
fn advance_verdict(repo_path: &Path, previous: Verdict, base_sha: &str) -> Result<Option<Verdict>> {
    let gained = gained_patch_ids(repo_path, &previous.base_sha, base_sha)?;
    let Some(gained) = gained else {
        return Ok(None);
    };
    let unmatched_patch_ids = previous
        .unmatched_patch_ids
        .into_iter()
        .filter(|patch_id| !gained.contains(patch_id))
        .collect();
    Ok(Some(Verdict {
        base_sha: base_sha.to_string(),
        base: None,
        unmatched_patch_ids,
        computed_at: now_secs(),
    }))
}

/// Patch ids shared by every branch that advances across the same base range.
type PatchIdSet = std::sync::Arc<BTreeSet<String>>;
/// `(old_base, new_base)` → gained patch ids, or `None` when the range was too large.
type GainedMemo = Mutex<HashMap<(String, String), Option<PatchIdSet>>>;

/// Patch ids of the non-merge commits in `new_base ^old_base`, memoised per
/// process because one branch-list load asks the same question for every
/// branch that shares the previous base.
fn gained_patch_ids(
    repo_path: &Path,
    old_base: &str,
    new_base: &str,
) -> Result<Option<PatchIdSet>> {
    static GAINED: OnceLock<GainedMemo> = OnceLock::new();
    let key = (old_base.to_string(), new_base.to_string());
    let memo = GAINED.get_or_init(Default::default);
    if let Some(cached) = memo
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
    {
        return Ok(cached.clone());
    }
    let output = run_git(
        repo_path,
        &["rev-list", "--no-merges", new_base, &format!("^{old_base}")],
    )?;
    let shas: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let gained = if shas.len() > MAX_INCREMENTAL_BASE_COMMITS {
        None
    } else {
        Some(PatchIdSet::new(patch_ids_for_commits(repo_path, &shas)?))
    };
    let mut memo = memo
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if memo.len() >= 64 {
        memo.clear();
    }
    memo.insert(key, gained.clone());
    Ok(gained)
}

/// `is_ancestor` for two base tips, memoised per process: commit ancestry never
/// changes, and every branch in one branch-list load asks about the same few
/// base pairs. Errors are not memoised.
fn base_is_ancestor_memoized(repo_path: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
    type AncestryMemo = Mutex<HashMap<(PathBuf, String, String), bool>>;
    static MEMO: OnceLock<AncestryMemo> = OnceLock::new();
    let key = (
        repo_path.to_path_buf(),
        ancestor.to_string(),
        descendant.to_string(),
    );
    let memo = MEMO.get_or_init(Default::default);
    if let Some(answer) = memo
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
    {
        return Ok(*answer);
    }
    let answer = is_ancestor(repo_path, ancestor, descendant)?;
    let mut memo = memo
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if memo.len() >= 4096 {
        memo.clear();
    }
    memo.insert(key, answer);
    Ok(answer)
}

/// Full verdict for a tip with no usable lineage: a merge-commit landing
/// (`--is-ancestor`) is merged outright, otherwise `git cherry` keeps the patch
/// ids of the commits it reports as unmatched (`+`) so a later base advance can
/// settle them.
fn compute_verdict(repo_path: &Path, branch_sha: &str, base_sha: &str) -> Result<Verdict> {
    if is_ancestor(repo_path, branch_sha, base_sha)? {
        return Ok(Verdict {
            base_sha: base_sha.to_string(),
            base: None,
            unmatched_patch_ids: Vec::new(),
            computed_at: now_secs(),
        });
    }
    let stdout = run_git(repo_path, &["cherry", base_sha, branch_sha])
        .map_err(|error| GwtError::Git(format!("cherry {base_sha} {branch_sha}: {error}")))?;
    let unmatched = unmatched_cherry_commits(&stdout);
    let unmatched_patch_ids = if unmatched.is_empty() {
        Vec::new()
    } else {
        patch_ids_for_commits(repo_path, &unmatched)?
            .into_iter()
            .collect()
    };
    Ok(Verdict {
        base_sha: base_sha.to_string(),
        base: None,
        unmatched_patch_ids,
        computed_at: now_secs(),
    })
}

/// The commits `git cherry` reports as `+` (no equivalent in the upstream side).
pub(crate) fn unmatched_cherry_commits(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix('+'))
        .map(str::trim)
        .filter(|sha| !sha.is_empty())
        .collect()
}

/// `git patch-id --stable` for each listed commit, two spawns total.
fn patch_ids_for_commits(repo_path: &Path, shas: &[&str]) -> Result<BTreeSet<String>> {
    if shas.is_empty() {
        return Ok(BTreeSet::new());
    }
    let stdin = shas.join("\n") + "\n";
    let patches = run_git_with_stdin(
        repo_path,
        &["diff-tree", "--stdin", "-p", "-r", "--no-color"],
        stdin.as_bytes(),
    )?;
    let ids = run_git_with_stdin(repo_path, &["patch-id", "--stable"], patches.as_bytes())?;
    Ok(ids
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect())
}

/// `git merge-base --is-ancestor <ancestor> <descendant>`.
pub(crate) fn is_ancestor(repo_path: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
    let output = gwt_core::process::run_git_logged(
        &["merge-base", "--is-ancestor", ancestor, descendant],
        Some(repo_path),
    )
    .map_err(|error| GwtError::Git(format!("merge-base: {error}")))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(GwtError::Git(format!(
            "merge-base --is-ancestor {ancestor} {descendant}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))),
    }
}

/// Resolve `branch` and `base` to commit SHAs in one spawn; `None` when either
/// does not resolve.
pub(crate) fn resolve_commit_pair(
    repo_path: &Path,
    branch: &str,
    base: &str,
) -> Result<Option<(String, String)>> {
    let output = gwt_core::process::run_git_logged(
        // `--verify` accepts a single rev; a failed lookup fails the whole spawn.
        &[
            "rev-parse",
            &format!("{branch}^{{commit}}"),
            &format!("{base}^{{commit}}"),
        ],
        Some(repo_path),
    )
    .map_err(|error| GwtError::Git(format!("rev-parse: {error}")))?;
    if !output.status.success() {
        return Ok(None);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    match (lines.next(), lines.next()) {
        (Some(branch_sha), Some(base_sha)) => {
            Ok(Some((branch_sha.to_string(), base_sha.to_string())))
        }
        _ => Ok(None),
    }
}

fn run_git(repo_path: &Path, args: &[&str]) -> Result<String> {
    let output = gwt_core::process::run_git_logged(args, Some(repo_path))
        .map_err(|error| GwtError::Git(format!("git {}: {error}", args.join(" "))))?;
    if !output.status.success() {
        return Err(GwtError::Git(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_git_with_stdin(repo_path: &Path, args: &[&str], stdin: &[u8]) -> Result<String> {
    let output = gwt_core::process::run_git_logged_with_stdin(args, Some(repo_path), stdin)
        .map_err(|error| GwtError::Git(format!("git {}: {error}", args.join(" "))))?;
    if !output.status.success() {
        return Err(GwtError::Git(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `(mtime, len)` of a cache file; `None` while the file does not exist.
type FileStamp = Option<(SystemTime, u64)>;

/// Stores not yet flushed to disk before the cache file is written out in
/// one go (Issue #8121 round 11). Writing the whole file per verdict made a
/// cold merge scan rewrite it once per branch; the scan flushes once at the
/// end, and this bound keeps the loss window of a crash small.
const MAX_PENDING_STORES: u32 = 32;

/// A decoded cache file and the stamp it had when this process last read or
/// wrote it.
#[derive(Debug)]
struct MemoizedFile {
    stamp: FileStamp,
    cache: CacheFile,
    /// The in-memory cache holds verdicts not yet written to `path`.
    dirty: bool,
    pending_stores: u32,
}

/// Decoded cache files by path. The lock of a file serialises the access to it
/// and is held while Git computes a verdict, so it is one for each repository.
static MEMO: PerKey<PathBuf, Option<MemoizedFile>> = PerKey::new(MAX_MEMOIZED_FILES);

fn file_stamp(path: &Path) -> FileStamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// The decoded cache for `path` (Issue #8121). The file is read and decoded
/// again only when its stamp differs from the one recorded at the last load or
/// save, which is how a write by another process is noticed.
fn memoized<'memo>(kept: &'memo mut Option<MemoizedFile>, path: &Path) -> &'memo mut MemoizedFile {
    // Stamp before reading: a write racing the read is then seen as a change
    // on the next call instead of being missed.
    let stamp = file_stamp(path);
    // A stamp change while this process holds unflushed verdicts is this
    // process racing another writer; keep the dirty copy rather than silently
    // dropping verdicts computed in this process.
    if kept
        .as_ref()
        .is_some_and(|file| file.stamp != stamp && !file.dirty)
    {
        *kept = None;
    }
    kept.get_or_insert_with(|| MemoizedFile {
        stamp,
        cache: load(path),
        dirty: false,
        pending_stores: 0,
    })
}

/// Write the memoised cache and record the resulting stamp, so the next call
/// does not re-read what this process just wrote.
fn save_memoized(path: &Path, file: &mut MemoizedFile) {
    if save(path, &file.cache) {
        file.stamp = file_stamp(path);
        file.dirty = false;
        file.pending_stores = 0;
    }
}

/// Record a store without writing the file (Issue #8121 round 11): the
/// caller flushes once per scan via [`flush`]. A bound on pending stores
/// keeps a long-lived process from holding unbounded unflushed verdicts.
fn defer_save(path: &Path, file: &mut MemoizedFile) {
    file.dirty = true;
    file.pending_stores += 1;
    if file.pending_stores >= MAX_PENDING_STORES {
        save_memoized(path, file);
    }
}

/// Write any verdicts stored since the last flush for `repo_path`.
pub(crate) fn flush(repo_path: &Path) {
    let path = cache_path(repo_path);
    let kept = MEMO.of(&path);
    let mut kept = kept
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(file) = kept.as_mut().filter(|file| file.dirty) {
        save_memoized(&path, file);
    }
}

/// `~/.gwt/projects/<hash>/branch-merge-verdicts.json` for the repository.
pub(crate) fn cache_path(repo_path: &Path) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(repo_path).join(CACHE_FILE_NAME)
}

fn load(path: &Path) -> CacheFile {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<CacheFile>(&bytes).ok())
        .filter(|cache| cache.version == 1)
        .unwrap_or(CacheFile {
            version: 1,
            ..CacheFile::default()
        })
}

/// Whether the cache reached the disk.
fn save(path: &Path, cache: &CacheFile) -> bool {
    // A lost cache only costs a recomputation; never fail the verdict on it.
    let Ok(bytes) = serde_json::to_vec(cache) else {
        return false;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    gwt_core::atomic_file::write_atomic(path, &bytes).is_ok()
}

/// Drop the older half of `entries` once it holds more than [`MAX_ENTRIES`].
fn evict<T>(entries: &mut BTreeMap<String, Vec<T>>, computed_at: impl Fn(&T) -> i64) {
    let total: usize = entries.values().map(Vec::len).sum();
    if total <= MAX_ENTRIES {
        return;
    }
    let mut ages: Vec<i64> = entries.values().flatten().map(&computed_at).collect();
    ages.sort_unstable();
    let cutoff = ages[total - MAX_ENTRIES / 2];
    for verdicts in entries.values_mut() {
        verdicts.retain(|verdict| computed_at(verdict) >= cutoff);
    }
    entries.retain(|_, verdicts| !verdicts.is_empty());
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) fn forget_memoized_file(repo_path: &Path) {
    *MEMO
        .of(&cache_path(repo_path))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// Run `work` while a verdict of `repo_path` is being computed.
#[cfg(test)]
pub(crate) fn while_held(repo_path: &Path, work: impl FnOnce()) {
    let kept = MEMO.of(&cache_path(repo_path));
    let _held = kept.lock().unwrap();
    work();
}

/// What the cache file holds once the scan-end [`flush`] has run.
#[cfg(test)]
pub(crate) fn cached_branch_tips(repo_path: &Path) -> Vec<String> {
    flush(repo_path);
    load(&cache_path(repo_path)).entries.into_keys().collect()
}

#[cfg(test)]
pub(crate) fn cached_lineage_bases(repo_path: &Path, branch_sha: &str) -> Vec<String> {
    flush(repo_path);
    load(&cache_path(repo_path))
        .entries
        .remove(branch_sha)
        .unwrap_or_default()
        .into_iter()
        .map(|verdict| verdict.base_sha)
        .collect()
}
