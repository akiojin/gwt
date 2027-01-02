use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    IssueReadinessFailure, MonitorInboxState, SchedulerCandidateSource,
    SchedulerExecutionSettlement, SchedulerIssue, SchedulerIssueState, SchedulerReadiness,
    SchedulerScanSummary, SchedulerState,
};
use crate::scheduler_review_target::{HeldTarget, ReviewTarget, ReviewTargets};
use gwt_github::client::{IssueClient, LabelAssignment, OwnerMutationResult};
use gwt_github::issue_auto_claim::{renew_claim_with_work_mutation, ClaimRenewOutcome};
use gwt_github::{Cache, CacheEntry, IssueNumber, IssueState, SectionName};

pub(crate) const SCHEDULER_TARGETED_REFRESH_LIMIT: usize = 20;

/// Issue #6877 AC-2: how old a GitHub read may be before a timer-driven scan
/// spawns `gh` for it again. The poll interval is 30s; without this every
/// scan re-read the issue list, every candidate's timeline and every held PR.
pub(crate) const SCHEDULER_PERIODIC_READ_MAX_AGE: Duration = Duration::from_secs(600);

/// Entries kept per in-process read cache before it is cleared wholesale.
const REMOTE_READ_CACHE_CAPACITY: usize = 4096;

type PrLifecycle = (
    gwt_git::pr_status::PrState,
    gwt_git::pr_status::PrInventoryItem,
);

/// In-process cache of one kind of GitHub read, consulted only while the
/// scanning thread has entered a [`gwt_git::gh_rest::ScopedMonitorReadMaxAge`].
struct RemoteReadCache<T> {
    entries: OnceLock<Mutex<HashMap<String, (Instant, T)>>>,
}

impl<T: Clone> RemoteReadCache<T> {
    const fn new() -> Self {
        Self {
            entries: OnceLock::new(),
        }
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Instant, T)>> {
        self.entries
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn get(&self, key: &str, now: Instant, max_age: Option<Duration>) -> Option<T> {
        let max_age = max_age?;
        self.entries()
            .get(key)
            .filter(|(read_at, _)| now.saturating_duration_since(*read_at) <= max_age)
            .map(|(_, value)| value.clone())
    }

    fn insert(&self, key: String, now: Instant, value: T) {
        let mut entries = self.entries();
        if entries.len() >= REMOTE_READ_CACHE_CAPACITY {
            entries.clear();
        }
        entries.insert(key, (now, value));
    }
}

static LINKED_PR_READS: RemoteReadCache<Vec<crate::cli::LinkedPrSummary>> = RemoteReadCache::new();
static PR_LIFECYCLE_READS: RemoteReadCache<PrLifecycle> = RemoteReadCache::new();
static BRANCH_PROTECTION_READS: RemoteReadCache<
    gwt_git::branch_protection::BranchProtectionStatus,
> = RemoteReadCache::new();
/// Reviewing PRs whose gate last routed to "required CI still running".
static CI_WAIT_HOLDS: RemoteReadCache<()> = RemoteReadCache::new();

/// Issue #7300: review diffs of pull requests over GitHub's 300-file `gh pr
/// diff` limit, keyed by repository, PR and head SHA.
static OVERSIZED_PR_DIFFS: RemoteReadCache<String> = RemoteReadCache::new();

/// The diff a review dispatch reads. `gh pr diff` permanently answers HTTP 406
/// for a head that changes more than 300 files, so that head is read once
/// through the files API and served from `cache` afterwards: the same head
/// costs no further GitHub call and no repeated `pr-diff-readback` failure.
/// Every other outcome, including every other failure, is passed through
/// uncached.
fn read_review_diff<E: fmt::Display>(
    cache: &RemoteReadCache<String>,
    key: String,
    now: Instant,
    fetch_diff: impl FnOnce() -> Result<Option<String>, E>,
    fetch_files_diff: impl FnOnce() -> Result<String, E>,
) -> Result<String, E> {
    if let Some(diff) = cache.get(&key, now, Some(Duration::MAX)) {
        return Ok(diff);
    }
    match fetch_diff() {
        Ok(diff) => Ok(diff.unwrap_or_default()),
        Err(error) if gwt_git::pr_status::pr_diff_exceeds_github_limit(&error.to_string()) => {
            let diff = fetch_files_diff()?;
            cache.insert(key, now, diff.clone());
            Ok(diff)
        }
        Err(error) => Err(error),
    }
}

/// What each head hides. A commit never changes, so it is read once.
static HIDDEN_CHARACTERS: RemoteReadCache<gwt_core::hidden_text::HiddenInChange> =
    RemoteReadCache::new();

/// Why this head may not go on to its review, or `None`
/// (autonomous-execution-auto-merge FR-014).
fn hidden_characters_refusal(
    repo_path: &Path,
    base_branch: &str,
    branch: &str,
    issue_number: u64,
    head: &str,
) -> std::io::Result<Option<String>> {
    use crate::cli::pr::{head_check, hidden_characters};
    // Keep the worktree context when there is one. A workspace home can only
    // stand in for its bare repository when that repository is unambiguous and
    // the folder has no `.git` of its own, not even a broken one or a dead link.
    let git_root = if gwt_core::repo_hash::resolve_git_dir(repo_path).is_some() {
        repo_path.to_path_buf()
    } else {
        let has_no_git = std::fs::symlink_metadata(repo_path.join(".git"))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        let common_dir = has_no_git
            .then(|| gwt_core::repo_hash::repository_common_dir(repo_path))
            .flatten()
            .ok_or_else(|| {
                std::io::Error::other(format!(
                    "cannot resolve a unique Git repository for the PR comparison at {}",
                    repo_path.display()
                ))
            })?;
        gwt_core::paths::normalize_windows_child_process_path(&common_dir)
    };
    let key = format!("{}@{base_branch}@{head}", git_root.display());
    let now = Instant::now();
    let hidden = match HIDDEN_CHARACTERS.get(&key, now, Some(Duration::MAX)) {
        Some(hidden) => hidden,
        None => {
            let hidden = head_check::hidden_in(&git_root, "origin", base_branch, head)?;
            HIDDEN_CHARACTERS.insert(key, now, hidden.clone());
            hidden
        }
    };
    hidden_characters::refusal(
        repo_path,
        &hidden_characters::Asked {
            branch,
            issue: Some(issue_number),
            session: None,
        },
        &hidden,
    )
}

/// Issue #6877 AC-2: how long a Reviewing PR whose required CI is still
/// running waits before a timer-driven scan reads its gate evidence again.
const SCHEDULER_CI_WAIT_RECHECK: Duration = Duration::from_secs(60);

/// How long an answer that holds every start is kept.
const UNPROTECTED_RECHECK: Duration = Duration::from_secs(60);

/// Base-branch protection for the autonomous gate, cached per repository and
/// branch within the scan's read max age. Failures are never cached.
fn fetch_branch_protection_for_monitor(
    repo_path: &Path,
    repo_slug: &str,
    branch: &str,
) -> gwt_core::Result<gwt_git::branch_protection::BranchProtectionStatus> {
    let key = format!("{}|{repo_slug}|{branch}", repo_path.display());
    let (now, max_age) = (Instant::now(), monitor_read_max_age());
    // Nothing starts until the owner protects the branch: see soon that they did.
    let guarded = BRANCH_PROTECTION_READS
        .get(&key, now, max_age)
        .is_some_and(|protection| protection.is_verified());
    cached_remote_read(
        &BRANCH_PROTECTION_READS,
        key,
        if guarded {
            max_age
        } else {
            max_age.map(|age| age.min(UNPROTECTED_RECHECK))
        },
        now,
        || gwt_git::branch_protection::try_fetch_branch_protection(repo_slug, branch),
    )
}

fn ci_wait_hold_key(repo_path: &Path, pr: u64) -> String {
    format!("{}#{pr}", repo_path.display())
}

/// True while a timer-driven scan should leave a CI-pending PR unread. Manual
/// scans have no read max age and always read fresh.
fn ci_wait_hold_active(repo_path: &Path, pr: u64, now: Instant) -> bool {
    let max_age = monitor_read_max_age().map(|age| age.min(SCHEDULER_CI_WAIT_RECHECK));
    CI_WAIT_HOLDS
        .get(&ci_wait_hold_key(repo_path, pr), now, max_age)
        .is_some()
}

/// Launch discovery spreads cold and deep timelines over scans. Completion
/// probes below retain their separate, strict full-read contract.
const OPEN_PR_TIMELINE_CHUNK: usize = 5;
/// Issue #6877 AC-2: periodic scans read at most one discovery page per this
/// interval. It sits between one and two 30-second scan periods, so every
/// other scan reads: a queue longer than one cache lifetime otherwise costs a
/// `gh` start on every scan. Unread Issues keep their prior launch holds.
const OPEN_PR_TIMELINE_PAGE_INTERVAL: Duration = Duration::from_secs(45);
/// Per repository: last activity, pending pages, and the last page read.
type PendingTimelineReads = HashMap<
    String,
    (
        Instant,
        Arc<Mutex<crate::cli::issue::LinkedPrBulkRead>>,
        Option<Instant>,
    ),
>;
static PENDING_TIMELINE_READS: OnceLock<Mutex<PendingTimelineReads>> = OnceLock::new();

fn fetch_open_linked_prs_for_monitor(
    owner: &str,
    repo: &str,
    numbers: &[u64],
    observe: impl FnMut(u64, &[crate::cli::LinkedPrSummary]),
) -> std::io::Result<BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>> {
    fetch_open_linked_prs_for_monitor_with(
        owner,
        repo,
        numbers,
        monitor_read_max_age(),
        Instant::now(),
        observe,
        |query| crate::cli::issue::run_linked_prs_bulk_query(owner, repo, query),
    )
}

/// Injectable core of [`fetch_open_linked_prs_for_monitor`]: `run` executes
/// one bulk query and answers its JSON body.
fn fetch_open_linked_prs_for_monitor_with(
    owner: &str,
    repo: &str,
    numbers: &[u64],
    max_age: Option<Duration>,
    now: Instant,
    observe: impl FnMut(u64, &[crate::cli::LinkedPrSummary]),
    mut run: impl FnMut(&str) -> std::io::Result<String>,
) -> std::io::Result<BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>> {
    fetch_linked_prs_bulk_for_monitor_with(
        owner,
        repo,
        numbers,
        max_age,
        now,
        observe,
        |missing, observe| {
            let pending = {
                let mut reads = PENDING_TIMELINE_READS
                    .get_or_init(Default::default)
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // Discard idle histories, without resetting an active long
                // queue before its later pages have had a turn.
                reads.retain(|_, (started, _, _)| {
                    now.saturating_duration_since(*started) <= SCHEDULER_PERIODIC_READ_MAX_AGE
                });
                if reads.len() >= REMOTE_READ_CACHE_CAPACITY {
                    reads.clear();
                }
                let entry = reads
                    .entry(format!(
                        "{}/{}",
                        owner.to_ascii_lowercase(),
                        repo.to_ascii_lowercase()
                    ))
                    .or_insert_with(|| (now, Arc::new(Mutex::new(Default::default())), None));
                entry.0 = now;
                // A fresh scan (no max age) is never deferred.
                if max_age.is_some()
                    && entry.2.is_some_and(|read_at| {
                        now.saturating_duration_since(read_at) < OPEN_PR_TIMELINE_PAGE_INTERVAL
                    })
                {
                    return Ok(BTreeMap::new());
                }
                entry.2 = Some(now);
                entry.1.clone()
            };
            let mut pending = pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pending.sync_numbers(missing, OPEN_PR_TIMELINE_CHUNK);
            let mut linked = BTreeMap::new();
            pending.read_next_with(&mut run, |number, prs| {
                observe(number, prs);
                linked.insert(number, prs.to_vec());
            })?;
            tracing::info!(
                target: "gwt.issue_monitor.scan",
                completed_issues = linked.len(),
                pending = !pending.is_empty(),
                "Issues incremental timeline readback"
            );
            Ok(linked)
        },
    )
}

fn monitor_read_max_age() -> Option<Duration> {
    gwt_git::gh_rest::monitor_read_max_age_secs()
        .map(|secs| Duration::from_secs(u64::try_from(secs).unwrap_or_default()))
}

fn linked_pr_read_key(owner: &str, repo: &str, number: u64) -> String {
    format!(
        "{}/{}#{number}",
        owner.to_ascii_lowercase(),
        repo.to_ascii_lowercase()
    )
}

/// Linked PR timelines for the Monitor: cached per Issue within the scan's
/// read max age, bulk-read only for the Issues the cache cannot answer.
pub(crate) fn fetch_linked_prs_bulk_for_monitor(
    owner: &str,
    repo: &str,
    numbers: &[u64],
    observe: impl FnMut(u64, &[crate::cli::LinkedPrSummary]),
) -> std::io::Result<BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>> {
    fetch_linked_prs_bulk_for_monitor_with(
        owner,
        repo,
        numbers,
        monitor_read_max_age(),
        Instant::now(),
        observe,
        |missing, observe| {
            crate::cli::issue::fetch_linked_prs_bulk_via_gh_observing(owner, repo, missing, observe)
        },
    )
}

/// Issue #8651 PR 3a: the working-set reader's linked-PR evidence for
/// `repository` (`owner/repo`), through the same per-Issue read cache.
pub(crate) fn fetch_linked_prs_for_working_set(
    repository: &str,
    numbers: &[u64],
) -> Result<BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>, String> {
    let (owner, repo) = repository
        .split_once('/')
        .ok_or_else(|| format!("not an owner/repo slug: {repository}"))?;
    fetch_linked_prs_bulk_for_monitor(owner, repo, numbers, |_, _| {})
        .map_err(|error| error.to_string())
}

/// Injectable core of [`fetch_linked_prs_bulk_for_monitor`].
fn fetch_linked_prs_bulk_for_monitor_with<F>(
    owner: &str,
    repo: &str,
    numbers: &[u64],
    max_age: Option<Duration>,
    now: Instant,
    mut observe: impl FnMut(u64, &[crate::cli::LinkedPrSummary]),
    fetch: F,
) -> std::io::Result<BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>>
where
    F: FnOnce(
        &[u64],
        &mut dyn FnMut(u64, &[crate::cli::LinkedPrSummary]),
    ) -> std::io::Result<BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>>,
{
    let mut linked = BTreeMap::new();
    let mut missing = Vec::new();
    for number in numbers {
        match LINKED_PR_READS.get(&linked_pr_read_key(owner, repo, *number), now, max_age) {
            Some(prs) => {
                observe(*number, &prs);
                linked.insert(*number, prs);
            }
            None => missing.push(*number),
        }
    }
    if missing.is_empty() {
        return Ok(linked);
    }
    let fetched = fetch(&missing, &mut |number, prs| {
        LINKED_PR_READS.insert(linked_pr_read_key(owner, repo, number), now, prs.to_vec());
        observe(number, prs);
    })?;
    linked.extend(fetched);
    Ok(linked)
}

/// One Issue's linked PRs for the Monitor, through the same read cache.
pub(crate) fn fetch_linked_prs_for_monitor(
    owner: &str,
    repo: &str,
    number: u64,
) -> std::io::Result<Vec<crate::cli::LinkedPrSummary>> {
    let now = Instant::now();
    let key = linked_pr_read_key(owner, repo, number);
    if let Some(prs) = LINKED_PR_READS.get(&key, now, monitor_read_max_age()) {
        return Ok(prs);
    }
    let prs = crate::cli::issue::fetch_linked_prs_via_gh(owner, repo, IssueNumber(number))?;
    LINKED_PR_READS.insert(key, now, prs.clone());
    Ok(prs)
}

/// PR lifecycle evidence for the Monitor's launch holds, cached per PR within
/// the scan's read max age. Failures are never cached.
pub(crate) fn fetch_pr_lifecycle_for_monitor(
    repo_path: &Path,
    number: u64,
) -> gwt_core::Result<PrLifecycle> {
    cached_remote_read(
        &PR_LIFECYCLE_READS,
        format!("{}#{number}", repo_path.display()),
        monitor_read_max_age(),
        Instant::now(),
        || gwt_git::pr_status::try_fetch_pr_lifecycle_for_monitor(repo_path, number),
    )
}

/// Serve `key` from `cache` within `max_age`, otherwise run `fetch` and keep
/// its successful result. Failures are never cached.
fn cached_remote_read<T: Clone, E>(
    cache: &RemoteReadCache<T>,
    key: String,
    max_age: Option<Duration>,
    now: Instant,
    fetch: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    if let Some(value) = cache.get(&key, now, max_age) {
        return Ok(value);
    }
    let value = fetch()?;
    cache.insert(key, now, value.clone());
    Ok(value)
}

pub(crate) fn record_scan_failure_ledger(
    project_root: &Path,
    phase: &str,
    message: &str,
    continuation: Option<&str>,
) {
    // A continuation describes an optional read, not a failed scan. Aborts
    // (no continuation), data faults and unrelated maintenance retain errors.
    if continuation.is_some()
        && matches!(phase, "open-pr-readback" | "merge-reconciliation")
        && is_readback_budget_deferral(message)
    {
        tracing::info!(
            stage = phase,
            continuation,
            "Issues readback budget deferred"
        );
        return;
    }
    let mut context = BTreeMap::from([("stage".into(), phase.into())]);
    if let Some(continuation) = continuation {
        context.insert("continuation".into(), continuation.into());
    }
    let row = gwt_core::error_ledger::ErrorRecord::new(
        gwt_core::error_ledger::ErrorKind::ScanFailure,
        message,
        gwt_core::error_ledger::ErrorTarget {
            project_root: Some(project_root.display().to_string()),
            ..Default::default()
        },
    )
    .with_context(context);
    if let Err(error) = gwt_core::error_ledger::record(row) {
        tracing::warn!(error = %error, "error ledger append failed");
    }
}

pub(crate) fn is_readback_budget_deferral(message: &str) -> bool {
    message.contains(gwt_core::operation_deadline::DEADLINE_EXPIRED_MARKER)
        || message.contains("scan budget reserved for the launch stage")
}

/// Warn once on the third consecutive budget deferral of the same operation.
/// Its ordinary error/abort path remains responsible for real failures.
pub(crate) fn observe_optional_readback<T, E: fmt::Display>(
    project_root: &Path,
    operation: &str,
    result: Result<T, E>,
) -> Result<T, E> {
    static STREAKS: OnceLock<Mutex<HashMap<(std::path::PathBuf, String), u32>>> = OnceLock::new();
    let error = result.as_ref().err().map(ToString::to_string);
    let deferred = error.as_deref().is_some_and(is_readback_budget_deferral);
    let count = {
        let mut streaks = STREAKS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (project_root.to_path_buf(), operation.to_string());
        if deferred {
            if streaks.len() >= REMOTE_READ_CACHE_CAPACITY {
                streaks.clear();
            }
            let count = streaks.entry(key).or_default();
            *count = count.saturating_add(1);
            *count
        } else {
            streaks.remove(&key);
            0
        }
    };
    if deferred {
        tracing::info!(
            project_root = %project_root.display(), operation, consecutive = count,
            "Issues optional readback deferred"
        );
        if count == 3 {
            tracing::warn!(
                project_root = %project_root.display(), operation, consecutive = count,
                error = error.as_deref().unwrap_or_default(),
                "Issues readback repeatedly deferred; preserving previous observations"
            );
        }
    }
    result
}

/// Only an exact current, live Active holder can extend an existing claim.
pub fn live_claim_renewal_generations(
    project_root: &Path,
    monitor: &SchedulerState,
    now: &str,
) -> BTreeMap<u64, String> {
    monitor
        .claim_renewal_candidates(now)
        .into_iter()
        .filter_map(|identity| {
            crate::cli::execution_state::live_active_owner_generation(
                project_root,
                identity.issue_number,
            )
            .map(|generation| (identity.issue_number, generation))
        })
        .collect()
}

pub fn execute_claim_renewal<C: IssueClient + ?Sized>(
    project_root: &Path,
    payload: &crate::SchedulerEffectPayload,
    client: &C,
    now: &str,
) -> OwnerMutationResult<ClaimRenewOutcome> {
    let crate::SchedulerEffectPayload::RenewClaim {
        issue_number,
        claim_id,
        owner,
        generation_id,
        ttl_secs,
    } = payload
    else {
        return Ok(ClaimRenewOutcome::NotRenewed {
            reason: "effect is not a claim renewal".to_string(),
            conflicting_claims: Vec::new(),
        });
    };
    if crate::cli::execution_state::live_active_owner_generation(project_root, *issue_number)
        .as_deref()
        != Some(generation_id.as_str())
    {
        return Ok(ClaimRenewOutcome::NotRenewed {
            reason: "the exact Active execution holder is no longer live".to_string(),
            conflicting_claims: Vec::new(),
        });
    }
    let expires_at = gwt_core::timestamp::shift_rfc3339_seconds(
        now,
        time::Duration::seconds((*ttl_secs).min(i64::MAX as u64) as i64),
    )
    .unwrap_or_else(|| now.to_string());
    renew_claim_with_work_mutation(
        client,
        IssueNumber(*issue_number),
        claim_id,
        owner,
        now,
        &expires_at,
        crate::request_task_sharing::team::progress(project_root, claim_id).as_ref(),
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchedulerDaemonPayload {
    pub event: String,
    pub payload: Value,
}

/// One immutable selection. Keep the exact rows through the prefs transaction
/// so an unrelated publication cannot invalidate an otherwise current claim.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct CandidateSnapshot {
    pub generation: u64,
    pub repository: String,
    pub queue: Vec<u64>,
    pub rows: BTreeMap<u64, crate::issue_cache::MonitorWorkingSetRow>,
    pub confirmed: BTreeSet<u64>,
    pub deferred: Option<u64>,
    /// Queued numbers GitHub answered do not exist.
    pub absent: BTreeSet<u64>,
    /// Open Issues whose evidence cannot be used right now.
    pub unread: BTreeSet<u64>,
}

impl CandidateSnapshot {
    fn valid(
        row: &crate::issue_cache::MonitorWorkingSetRow,
        number: u64,
        prefs: &crate::SchedulerPrefs,
        version: &str,
        now: gwt_core::timestamp::UtcTimestamp,
    ) -> bool {
        let (Some(launch), Some(linked)) = (&row.evidence.launch, &row.evidence.linked_prs) else {
            return false;
        };
        let v = &launch.value;
        let issue = &v.issue;
        row.number == number
            && issue.number == number
            && issue.updated_at.as_ref() == Some(&row.updated_at)
            && issue.title == row.title
            && issue.labels == row.labels
            && (issue.body.as_deref().unwrap_or_default() == row.body
                || (is_spec_candidate(issue)
                    && issue.body.as_deref().is_some_and(|b| {
                        b.strip_prefix(&row.body)
                            .is_some_and(|rest| rest.starts_with("\n\n"))
                    })))
            && row.open == (issue.state == SchedulerIssueState::Open)
            && launch.is_current(&row.updated_at, now)
            && linked.is_current(&row.updated_at, now)
            && v.queue_version == version
            && v.authority == prefs.effect_authority_epoch
            && v.completed == linked_pr_completion_is_fresh_for_issue(issue, &linked.value)
            && (!row.open
                || !row.labels.iter().any(|l| l.eq_ignore_ascii_case("urgent"))
                || v.urgent.is_some())
            && (!prefs.autonomous_mode
                || !row.open
                || v.completed
                || v.hold.is_some()
                || v.protection.is_some())
    }

    pub(crate) fn read(
        project_root: &std::path::Path,
        owner: &str,
        repo: &str,
        monitor: &SchedulerState,
    ) -> Self {
        let root = crate::issue_cache::issue_cache_root_for_repo_path(project_root)
            .unwrap_or_else(|| crate::issue_cache::issue_cache_root_for_repo_slug(owner, repo));
        let set = crate::issue_cache::load_monitor_working_set(&root, &format!("{owner}/{repo}"));
        let absent = set.as_ref().map(|set| &set.absent);
        let targets = monitor.monitor_working_set_targets(
            &crate::process::current_hostname(),
            absent.unwrap_or(&BTreeSet::new()),
        );
        Self::select(
            set.as_ref(),
            &targets,
            &monitor.prefs(),
            gwt_core::timestamp::UtcTimestamp::now(),
        )
    }

    pub fn select(
        set: Option<&crate::issue_cache::MonitorWorkingSet>,
        targets: &crate::issue_cache::MonitorWorkingSetTargets,
        prefs: &crate::SchedulerPrefs,
        now: gwt_core::timestamp::UtcTimestamp,
    ) -> Self {
        use crate::issue_cache::MonitorWorkingSetScope;
        let mut result = Self::default();
        let Some(set) = set.filter(|s| s.queue == targets.queue && s.generation > 0) else {
            result.deferred = targets.head.first().copied();
            return result;
        };
        result.generation = set.generation;
        result.repository = set.repository.clone();
        result.queue = set.queue.clone();
        result.absent = set
            .queue
            .iter()
            .filter(|number| set.absent.contains(number))
            .copied()
            .collect();
        let version = working_set_queue_version(prefs);
        for number in &targets.head {
            let Some(row) = set.rows.get(number).filter(|row| {
                row.scope == MonitorWorkingSetScope::Head
                    && Self::valid(row, *number, prefs, &version, now)
            }) else {
                result.deferred = Some(*number);
                break;
            };
            // A primary starts once every Issue of its bundle was read, or is
            // known not to be there (FR-089): it would start without them.
            let unread = |member: &u64| {
                !set.absent.contains(member)
                    && !set
                        .rows
                        .get(member)
                        .is_some_and(|row| Self::valid(row, *member, prefs, &version, now))
            };
            if row.open && crate::issue_cache::bundled_with(row).iter().any(unread) {
                result.deferred = Some(*number);
                break;
            }
            result.rows.insert(*number, row.clone());
            if row.open
                && row
                    .evidence
                    .launch
                    .as_ref()
                    .is_some_and(|e| e.value.hold.is_none() && !e.value.completed)
            {
                result.confirmed.insert(*number);
            }
        }
        for number in targets.active.iter().chain(
            set.rows
                .iter()
                .filter_map(|(n, r)| (r.scope == MonitorWorkingSetScope::Named).then_some(n)),
        ) {
            if let Some(row) = set.rows.get(number).filter(|r| {
                matches!(
                    r.scope,
                    MonitorWorkingSetScope::Active | MonitorWorkingSetScope::Named
                ) && Self::valid(r, *number, prefs, &version, now)
            }) {
                result.rows.insert(*number, row.clone());
            }
        }
        result.unread = set
            .rows
            .iter()
            .filter(|(number, row)| row.open && !result.rows.contains_key(number))
            .map(|(number, _)| *number)
            .collect();
        result
    }

    /// The confirmed candidates at the head of the queue whose revision is the
    /// one the last complete reconciliation applied (FR-8651-3). One behind a
    /// candidate that has to wait never overtakes it (FR-8651-13).
    pub fn confirmed_as_reconciled(&self, monitor: &SchedulerState) -> BTreeSet<u64> {
        self.queue
            .iter()
            .filter(|number| self.confirmed.contains(number))
            .take_while(|number| {
                self.rows
                    .get(number)
                    .and_then(|row| row.evidence.launch.as_ref())
                    .is_some_and(|launch| is_reconciled_revision(monitor, &launch.value.issue))
            })
            .copied()
            .collect()
    }

    pub fn current_for(
        &self,
        set: &crate::issue_cache::MonitorWorkingSet,
        prefs: &crate::SchedulerPrefs,
        number: u64,
        now: gwt_core::timestamp::UtcTimestamp,
    ) -> bool {
        // A fresh release can make an earlier row eligible even though the
        // proposed row is unchanged. Replan instead of minting a claim here.
        let version = working_set_queue_version(prefs);
        for predecessor in self.queue.iter().take_while(|n| **n != number) {
            let Some(old) = self
                .rows
                .get(predecessor)
                .filter(|row| row.scope == crate::issue_cache::MonitorWorkingSetScope::Head)
            else {
                continue;
            };
            let Some(row) = set.rows.get(predecessor) else {
                return false;
            };
            if row.scope != old.scope || !Self::valid(row, *predecessor, prefs, &version, now) {
                return false;
            }
            if row.open
                && row
                    .evidence
                    .launch
                    .as_ref()
                    .is_some_and(|p| !p.value.completed && p.value.hold.is_none())
                && (!self.confirmed.contains(predecessor) || old != row)
            {
                return false;
            }
        }
        set.repository == self.repository
            && set.generation >= self.generation
            && set.queue == self.queue
            && self.confirmed.contains(&number)
            && self.rows.get(&number).is_some_and(|row| {
                set.rows.get(&number) == Some(row)
                    && Self::valid(row, number, prefs, &working_set_queue_version(prefs), now)
            })
    }

    pub fn loaded(&self, monitor: &mut SchedulerState) -> LoadedSchedulerCandidates {
        let mut loaded = LoadedSchedulerCandidates {
            issues: Vec::new(),
            open_pr_observations: BTreeMap::new(),
            open_pr_observed_at: None,
            linked_prs: BTreeMap::new(),
            urgent_assignments: BTreeMap::new(),
            source: SchedulerCandidateSource::LiveIncomplete,
            live_error: None,
            readiness_failures: Vec::new(),
            issue_parents: BTreeMap::new(),
        };
        for number in self
            .queue
            .iter()
            .filter(|n| self.rows.contains_key(n))
            .chain(self.rows.keys().filter(|n| !self.queue.contains(n)))
        {
            let row = &self.rows[number];
            let (Some(launch), Some(linked)) = (&row.evidence.launch, &row.evidence.linked_prs)
            else {
                continue;
            };
            let evidence = &launch.value;
            monitor.reconcile_open_pr_holds(
                &[(*number, evidence.hold.clone())].into(),
                &launch.fetched_at,
            );
            loaded.issues.push(evidence.issue.clone());
            loaded.linked_prs.insert(*number, linked.value.clone());
            if let Some(assignment) = &evidence.urgent {
                loaded
                    .urgent_assignments
                    .insert(*number, assignment.clone());
            }
        }
        for number in &self.absent {
            monitor.record_absent_issue(*number);
        }
        monitor.observe_unread_dependencies(&self.unread);
        loaded
    }

    pub fn has_active(&self) -> bool {
        self.rows
            .values()
            .any(|r| r.scope == crate::issue_cache::MonitorWorkingSetScope::Active)
    }

    /// The merged pull requests of the tasks that gwt runs by itself, whether
    /// their Issues still read as open or not.
    pub(crate) fn merges_of_own_work(
        &self,
        monitor: &SchedulerState,
    ) -> Vec<crate::work_results::endings::SeenMerge> {
        use crate::work_results::endings::SeenMerge;
        if !monitor.autonomous_mode() {
            return Vec::new();
        }
        let mut merges: Vec<SeenMerge> = Vec::new();
        for (&issue_number, row) in &self.rows {
            if monitor.autonomous_record(issue_number).is_none() {
                continue;
            }
            let delivery = (row.evidence.launch.as_ref())
                .and_then(|launch| launch.value.delivery.as_ref())
                .map(|(_, delivery)| (delivery.pr_number, delivery.merged_at.clone()));
            // The list of merged work can be older than the Issue that such a
            // pull request closed.
            let linked = (row.evidence.linked_prs.iter())
                .flat_map(|linked| &linked.value)
                .filter(|pr| pr.will_close_target && pr.state.eq_ignore_ascii_case("merged"))
                .filter(|pr| pr.merged_at.is_some())
                .map(|pr| (pr.number, pr.merged_at.clone()));
            for (pr_number, merged_at) in delivery.into_iter().chain(linked) {
                let same = |merge: &SeenMerge| {
                    (merge.issue_number, merge.pr_number) == (issue_number, pr_number)
                };
                if !merges.iter().any(same) {
                    merges.push(SeenMerge {
                        issue_number,
                        pr_number,
                        merged_at,
                    });
                }
            }
        }
        merges
    }

    pub fn reconcile_merges(&self, monitor: &mut SchedulerState) -> SchedulerMergeReconciliation {
        let deliveries = self
            .rows
            .values()
            .filter_map(|r| r.evidence.launch.as_ref()?.value.delivery.clone())
            .collect::<BTreeMap<_, _>>();
        let branches = deliveries.keys().cloned().collect();
        monitor.record_merged_deliveries(&deliveries);
        let mut merged = monitor.reconcile_merged_branches(&branches);
        for issue in monitor.untracked_merged_branch_candidates(&branches) {
            if self
                .rows
                .get(&issue.number)
                .and_then(|row| row.evidence.launch.as_ref())
                .is_some_and(|l| l.value.completed)
                && monitor.record_untracked_completion(issue.number)
            {
                merged.push(issue.number);
            }
        }
        SchedulerMergeReconciliation { merged, deliveries }
    }

    pub fn apply_eligibility(
        &self,
        monitor: &mut SchedulerState,
        issues: &[SchedulerIssue],
        now: &str,
    ) {
        if !monitor.config.enabled || !monitor.autonomous_mode() {
            return;
        }
        for issue in autonomous_eligibility_candidates(monitor, issues, now) {
            if let Some((_, protection)) = self
                .rows
                .get(&issue.number)
                .and_then(|r| r.evidence.launch.as_ref())
                .and_then(|l| l.value.protection.as_ref())
            {
                monitor.prepare_autonomous_candidate(issue, protection, now);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedSchedulerCandidates {
    pub issues: Vec<SchedulerIssue>,
    /// Issue #4157: read once before the scan transaction; replaying this input
    /// at commit time must neither do network I/O nor refresh its acquisition time.
    pub open_pr_observations: BTreeMap<u64, Option<crate::scheduler::SchedulerOpenPrHold>>,
    pub open_pr_observed_at: Option<String>,
    /// Complete linked-PR timelines acquired during this scan, including
    /// completed Issues retained when a later timeline read failed.
    pub linked_prs: BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>,
    pub urgent_assignments: BTreeMap<u64, LabelAssignment>,
    pub source: SchedulerCandidateSource,
    /// The live-list failure that forced a cache fallback. Kept alongside the
    /// read model so failures never render as healthy.
    ///
    /// Issue #4436 AC-1: per-issue readiness failures used to be joined into
    /// this field too, which turned one unreadable Issue into a monitor-wide
    /// `error` banner covering a list that had otherwise refreshed completely.
    /// They now travel in `readiness_failures` and land on their own rows.
    pub live_error: Option<String>,
    /// Issue #4436 AC-2: the Issues whose own readiness could not be refreshed
    /// this pass, each with the reason. Every other Issue in `issues` carries a
    /// freshly evaluated readiness.
    pub readiness_failures: Vec<IssueReadinessFailure>,
    /// Issue #7845: GitHub's sub-issue parents from the live list. Empty for a
    /// cache fallback, which keeps the previous live observation.
    pub issue_parents: BTreeMap<u64, u64>,
}

impl LoadedSchedulerCandidates {
    pub fn authorizes_remote_effects(&self) -> bool {
        self.source == SchedulerCandidateSource::Live
    }
}

/// External stage owned by one side-effect-free Issues scan proposal.
/// The stage is retained in errors so operators and tests can distinguish the
/// boundary that failed instead of observing a lossy bool/None/default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerScanStage {
    RemoteResolution,
    CandidateLoad,
    /// Issue #8651: the local reconciliation of loaded candidates into the
    /// Monitor state, bounded by the shared pre-launch deadline.
    CandidateReconciliation,
    MergeReconciliation,
    DefaultBaseBranch,
    BranchProtection,
    OpenPrReadback,
    HeadShaReadback,
    PrDiffReadback,
    StatusCheckReadback,
    MergeCommitReadback,
    /// Issue #4726: PR state + `mergeable` / `mergeStateStatus`.
    MergeabilityReadback,
    ClaimCompletionReadback,
    /// Issue #3917: PR body / Issue comment readback for delegation evidence.
    MergedIssueSettlementReadback,
    BranchPrune,
    ProposalReturn,
}

impl SchedulerScanStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RemoteResolution => "remote-resolution",
            Self::CandidateLoad => "candidate-load",
            Self::CandidateReconciliation => "candidate-reconciliation",
            Self::MergeReconciliation => "merge-reconciliation",
            Self::DefaultBaseBranch => "default-base-branch",
            Self::BranchProtection => "branch-protection",
            Self::OpenPrReadback => "open-pr-readback",
            Self::HeadShaReadback => "head-sha-readback",
            Self::PrDiffReadback => "pr-diff-readback",
            Self::StatusCheckReadback => "status-check-readback",
            Self::MergeCommitReadback => "merge-commit-readback",
            Self::MergeabilityReadback => "mergeability-readback",
            Self::ClaimCompletionReadback => "claim-completion-readback",
            Self::MergedIssueSettlementReadback => "merged-issue-settlement-readback",
            Self::BranchPrune => "branch-prune",
            Self::ProposalReturn => "proposal-return",
        }
    }
}

impl fmt::Display for SchedulerScanStage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulerScanFailure {
    pub stage: SchedulerScanStage,
    pub detail: String,
}

impl SchedulerScanFailure {
    pub fn new(stage: SchedulerScanStage, detail: impl Into<String>) -> Self {
        Self {
            stage,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for SchedulerScanFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Issues scan failed at {} stage: {}",
            self.stage, self.detail
        )
    }
}

impl std::error::Error for SchedulerScanFailure {}

/// Issue #3933: how a scan stage failed *without* discarding the scan.
///
/// A stage failure used to be fatal to the whole pass, so one slow `gh` call
/// took the launch stage down with it and free agent slots sat idle. These
/// dispositions name what the scan fell back on instead, so a reader can tell a
/// degraded scan (launch still ran) from a stopped one (launch never ran).
///
/// The `last_error` vocabulary is fixed (Issue #3963 AC-4): a line carrying one
/// of these `continued_with_*` tokens means the launch stage still ran, and a
/// line carrying `launch_suppressed` means the scan aborted before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerScanContinuation {
    /// A per-candidate readback exceeded its own budget. That candidate keeps
    /// the value the last successful readback gave it until a later scan reads
    /// it back again; every other candidate is unaffected.
    StaleReadback,
    /// A shared prerequisite failed, so the stage kept the previous scan's
    /// successful result rather than throwing this pass away.
    PreviousCandidates,
    /// Issue #3928 AC-2: the pre-launch readback of a candidate failed. That
    /// candidate is left unconfirmed — it cannot be claimed from cache alone —
    /// and stays queued for a later scan; every other candidate and stage is
    /// unaffected.
    ///
    /// Issue #4436 AC-1: this covers every per-candidate readback refusal, not
    /// only GitHub's rate limit. A candidate whose cache entry could not be
    /// parsed used to abort the whole pass, which suppressed the launch stage
    /// for every unrelated Issue in the same scan.
    DeferredCandidates,
}

impl SchedulerScanContinuation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StaleReadback => "continued_with_stale_readback",
            Self::PreviousCandidates => "continued_with_previous_candidates",
            Self::DeferredCandidates => "continued_with_deferred_candidates",
        }
    }
}

/// Issue #3928: whether a stage failure is GitHub's rate limit — either the
/// identified refusal (`github_rate_limited: … reset_at=…`) or GitHub's own
/// wording — as opposed to a transport or lookup failure. A rate limit is a
/// wait, not a fault, so the scan degrades the stage instead of aborting.
pub fn is_rate_limit_failure(detail: &str) -> bool {
    detail.contains(gwt_core::github_quota::RATE_LIMITED_ERROR_CODE)
        || gwt_core::github_quota::is_rate_limit_stderr(detail)
}

impl fmt::Display for SchedulerScanContinuation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One survived stage failure, kept whole so the status surface can name the
/// stage, the branch it was reading, and what the scan did instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulerScanDegradation {
    pub stage: SchedulerScanStage,
    /// The branch, base branch, or issue whose value is now unknown.
    pub target: Option<String>,
    pub continuation: SchedulerScanContinuation,
    pub detail: String,
}

impl SchedulerScanDegradation {
    pub fn new(
        failure: SchedulerScanFailure,
        target: Option<String>,
        continuation: SchedulerScanContinuation,
    ) -> Self {
        Self {
            stage: failure.stage,
            target,
            continuation,
            detail: failure.detail,
        }
    }
}

impl fmt::Display for SchedulerScanDegradation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "scan continued: {} failed", self.stage)?;
        if let Some(target) = &self.target {
            write!(formatter, " for {target}")?;
        }
        write!(formatter, " ({}): {}", self.continuation, self.detail)
    }
}

/// Render every survived failure into the single operator-facing line that
/// `last_error` carries (Issue #3933 AC-4). `None` when the scan was clean.
pub fn scheduler_scan_degradation_summary(
    degradations: &[SchedulerScanDegradation],
) -> Option<String> {
    if degradations.is_empty() {
        return None;
    }
    Some(
        degradations
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; "),
    )
}

/// Issue #3933 AC-3: what one per-candidate readback may spend.
///
/// Deliberately a per-call budget rather than a share of the scan deadline. The
/// readbacks are a serial fan-out over candidate branches, so a single shared
/// budget is consumed front-to-back and the last branch inherits whatever is
/// left — in the production incident, nothing.
const SCHEDULER_READBACK_BUDGET: std::time::Duration = std::time::Duration::from_secs(15);

/// The scan budget held back for the launch stage. The readback loop stops
/// issuing new calls once less than this remains, so a long fan-out degrades its
/// own findings instead of starving the launch that fills free slots.
const SCHEDULER_LAUNCH_RESERVE: std::time::Duration = std::time::Duration::from_secs(10);

pub fn scheduler_readback_budget() -> std::time::Duration {
    #[cfg(test)]
    if let Some(budget_ms) = gwt_core::env::var_os("GWT_TEST_ISSUE_MONITOR_READBACK_BUDGET_MS")
        .and_then(|value| value.to_string_lossy().parse::<u64>().ok())
        .filter(|budget_ms| *budget_ms <= 60_000)
    {
        return std::time::Duration::from_millis(budget_ms);
    }
    SCHEDULER_READBACK_BUDGET
}

thread_local! {
    static PRELAUNCH_DEADLINE: std::cell::Cell<Option<std::time::Instant>> =
        const { std::cell::Cell::new(None) };
}

/// Issue #8651 (FR-8651-1): the shared deadline of every stage before launch
/// preparation — the scan deadline minus [`SCHEDULER_LAUNCH_RESERVE`].
///
/// Entering it bounds the ambient operation deadline, so process waits, lock
/// waits and readbacks in these stages stop before they consume the reserve.
/// While it is active the reserve is already held back, so the per-readback
/// helpers below must not subtract it a second time.
pub(crate) struct ScopedPrelaunchDeadline {
    previous: Option<std::time::Instant>,
    _deadline: Option<gwt_core::operation_deadline::ScopedOperationDeadline>,
}

impl ScopedPrelaunchDeadline {
    pub(crate) fn enter() -> Self {
        // A nested scope reuses the outer one: subtracting the reserve again
        // would hold back twice the launch reserve.
        // A scan whose whole remaining budget does not exceed the reserve
        // cannot hold it back without starving every earlier stage, so it
        // keeps the historical single deadline.
        let deadline = PRELAUNCH_DEADLINE.with(std::cell::Cell::get).or_else(|| {
            gwt_core::operation_deadline::current()
                .filter(|scan_deadline| {
                    scan_deadline.saturating_duration_since(gwt_core::operation_deadline::now())
                        > SCHEDULER_LAUNCH_RESERVE
                })
                .map(|scan_deadline| scan_deadline - SCHEDULER_LAUNCH_RESERVE)
        });
        Self {
            previous: PRELAUNCH_DEADLINE.with(|current| current.replace(deadline)),
            _deadline: deadline.map(gwt_core::operation_deadline::ScopedOperationDeadline::enter),
        }
    }

    /// Whether the shared pre-launch deadline has been reached.
    pub(crate) fn expired(&self) -> bool {
        prelaunch_deadline_reached()
    }
}

impl Drop for ScopedPrelaunchDeadline {
    fn drop(&mut self) {
        PRELAUNCH_DEADLINE.with(|current| current.set(self.previous));
    }
}

/// The part of the ambient deadline a readback must still leave for launch.
/// Zero inside [`ScopedPrelaunchDeadline`], whose deadline already holds the
/// reserve back.
fn launch_reserve_to_hold() -> std::time::Duration {
    if PRELAUNCH_DEADLINE.with(std::cell::Cell::get).is_some() {
        std::time::Duration::ZERO
    } else {
        SCHEDULER_LAUNCH_RESERVE
    }
}

/// Whether the scan still has budget to start another per-candidate readback
/// and leave the launch stage something to run on. An absent ambient deadline
/// (direct callers, tests) imposes no limit of its own.
pub(crate) fn readback_fan_out_has_budget() -> bool {
    gwt_core::operation_deadline::current().is_none_or(|deadline| {
        deadline.saturating_duration_since(gwt_core::operation_deadline::now())
            > launch_reserve_to_hold()
    })
}

/// Issue #8651 (FR-8651-4): time one part of candidate reconciliation, with the
/// budget left after it, so a slow reconciliation can be attributed.
pub(crate) fn time_candidate_reconciliation_step<T>(
    step: &'static str,
    operation: impl FnOnce() -> T,
) -> T {
    let started = std::time::Instant::now();
    let value = operation();
    tracing::info!(
        target: "gwt.issue_monitor.scan",
        stage = "candidate-reconciliation",
        step,
        state = "finished",
        duration_ms = started.elapsed().as_secs_f64() * 1_000.0,
        remaining_budget_ms = ?gwt_core::operation_deadline::current().map(|deadline|
            deadline.saturating_duration_since(gwt_core::operation_deadline::now()).as_millis()),
        "Issues candidate reconciliation step"
    );
    value
}

/// Whether a daemon scan's shared pre-launch deadline has been reached.
/// Always false outside [`ScopedPrelaunchDeadline`], so GUI callers of the
/// shared reconciliation keep their behavior.
pub(crate) fn prelaunch_deadline_reached() -> bool {
    PRELAUNCH_DEADLINE
        .with(std::cell::Cell::get)
        .is_some_and(|deadline| gwt_core::operation_deadline::now() >= deadline)
}

pub fn ensure_scan_deadline(stage: SchedulerScanStage) -> Result<(), SchedulerScanFailure> {
    gwt_core::operation_deadline::ensure_remaining(stage.as_str())
        .map(|_| ())
        .map_err(|error| SchedulerScanFailure::new(stage, error.to_string()))
}

/// Run one per-candidate readback under a budget of its own (Issue #3933 AC-3).
///
/// [`run_scan_stage`] hands the call whatever is left of the shared scan
/// deadline, so in a serial fan-out the first slow branch can spend the entire
/// window and every later branch inherits an already-expired one. Entering a
/// per-call budget caps each branch instead. The budget still nests inside the
/// scan deadline minus [`SCHEDULER_LAUNCH_RESERVE`]. Enforce that boundary
/// on every call: one candidate can issue several readbacks after the loop's
/// admission check, so that check alone cannot preserve the launch reserve.
pub(crate) fn run_budgeted_readback_stage<T, E>(
    stage: SchedulerScanStage,
    operation: impl FnOnce() -> Result<T, E>,
) -> Result<T, SchedulerScanFailure>
where
    E: fmt::Display,
{
    let now = gwt_core::operation_deadline::now();
    let mut deadline = now + scheduler_readback_budget();
    if let Some(scan_deadline) = gwt_core::operation_deadline::current() {
        let reserve = launch_reserve_to_hold();
        let available = scan_deadline.saturating_duration_since(now);
        if available <= reserve {
            return Err(SchedulerScanFailure::new(
                stage,
                "scan budget reserved for the launch stage",
            ));
        }
        deadline = deadline.min(scan_deadline - reserve);
    }
    let _budget = gwt_core::operation_deadline::ScopedOperationDeadline::enter(deadline);
    run_scan_stage(stage, operation)
}

pub(crate) fn run_scan_stage<T, E>(
    stage: SchedulerScanStage,
    operation: impl FnOnce() -> Result<T, E>,
) -> Result<T, SchedulerScanFailure>
where
    E: fmt::Display,
{
    let started = std::time::Instant::now();
    let result = (|| {
        ensure_scan_deadline(stage)?;
        let value =
            operation().map_err(|error| SchedulerScanFailure::new(stage, error.to_string()))?;
        ensure_scan_deadline(stage)?;
        Ok(value)
    })();
    tracing::info!(
        target: "gwt.issue_monitor.scan",
        stage = stage.as_str(),
        duration_ms = started.elapsed().as_secs_f64() * 1_000.0,
        success = result.is_ok(),
        "Issues readback stage"
    );
    result
}

/// Attribute the whole scan, including local I/O between remote readbacks.
/// Drop records the current phase and total on every early return as well.
pub(crate) struct SchedulerScanTiming {
    started: std::time::Instant,
    phase_started: std::time::Instant,
    phase: &'static str,
}

impl SchedulerScanTiming {
    pub(crate) fn start(phase: &'static str) -> Self {
        let started = std::time::Instant::now();
        let timing = Self {
            started,
            phase_started: started,
            phase,
        };
        timing.record_started();
        timing
    }

    pub(crate) fn next(&mut self, phase: &'static str) {
        self.record(self.phase, self.phase_started.elapsed());
        self.phase = phase;
        self.phase_started = std::time::Instant::now();
        self.record_started();
    }

    fn record_started(&self) {
        tracing::info!(
            target: "gwt.issue_monitor.scan",
            stage = self.phase,
            state = "started",
            "Issues scan stage"
        );
    }

    fn record(&self, stage: &str, elapsed: std::time::Duration) {
        tracing::info!(
            target: "gwt.issue_monitor.scan",
            stage,
            state = "finished",
            duration_ms = elapsed.as_secs_f64() * 1_000.0,
            remaining_budget_ms = ?gwt_core::operation_deadline::current().map(|deadline|
                deadline.saturating_duration_since(gwt_core::operation_deadline::now()).as_millis()),
            "Issues scan stage"
        );
    }
}

impl Drop for SchedulerScanTiming {
    fn drop(&mut self) {
        self.record(self.phase, self.phase_started.elapsed());
        self.record("total", self.started.elapsed());
    }
}

#[cfg(all(test, unix))]
thread_local! {
    static CANDIDATE_RECONCILIATION_PROBE: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Issue #8651: stand in for reconciliation I/O that runs until its deadline.
/// Restores the preceding probe on drop. Its only caller is the Unix-only
/// daemon server test module, so it is gated the same way (Issue #8658):
/// a plain `#[cfg(test)]` leaves it dead code in the Windows lib test build.
#[cfg(all(test, unix))]
pub(crate) struct ScopedCandidateReconciliationProbe {
    previous: Option<Box<dyn FnMut()>>,
}

#[cfg(all(test, unix))]
impl ScopedCandidateReconciliationProbe {
    pub(crate) fn set(probe: impl FnMut() + 'static) -> Self {
        Self {
            previous: CANDIDATE_RECONCILIATION_PROBE
                .with(|current| current.replace(Some(Box::new(probe)))),
        }
    }
}

#[cfg(all(test, unix))]
impl Drop for ScopedCandidateReconciliationProbe {
    fn drop(&mut self) {
        CANDIDATE_RECONCILIATION_PROBE.with(|current| current.replace(self.previous.take()));
    }
}

/// Test seam inside candidate reconciliation. A no-op outside tests.
pub(crate) fn candidate_reconciliation_io_probe() {
    #[cfg(all(test, unix))]
    CANDIDATE_RECONCILIATION_PROBE.with(|current| {
        if let Some(probe) = current.borrow_mut().as_mut() {
            probe();
        }
    });
}

#[cfg(test)]
thread_local! {
    static EXECUTION_OBSERVATION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Execution observations this thread has started. Its only reader is the
/// Unix-only daemon server test module.
#[cfg(all(test, unix))]
pub(crate) fn execution_observation_reads() -> usize {
    EXECUTION_OBSERVATION_READS.with(std::cell::Cell::get)
}

/// Issue #4084: read the execution record state of every launched Issue so the
/// idle classifier can tell a settled implementation window from a live one.
///
/// The owner diagnosis is repository-scoped, so any worktree in the repository
/// answers for every owner. An unreadable or absent record is `Unknown`, which
/// classifies as `stuck_unknown` and is therefore never released automatically.
///
/// Issue #4131: `Blocked` is reported as `Interrupted` when the Host's Active
/// reaper wrote it, because that status means the holder died rather than
/// decided.
pub fn read_execution_observations(
    project_root: &Path,
    issue_numbers: &[u64],
) -> BTreeMap<u64, crate::scheduler::SchedulerExecutionObservation> {
    read_execution_observations_with_panes(project_root, issue_numbers, None)
}

fn read_execution_observations_with_panes(
    project_root: &Path,
    issue_numbers: &[u64],
    panes: Option<&crate::SchedulerWindowSnapshot>,
) -> BTreeMap<u64, crate::scheduler::SchedulerExecutionObservation> {
    let _timing = SchedulerScanTiming::start("execution-observation");
    if issue_numbers.is_empty() {
        return BTreeMap::new();
    }
    #[cfg(test)]
    EXECUTION_OBSERVATION_READS.with(|reads| reads.set(reads.get() + 1));
    let deadline = gwt_core::operation_deadline::current();
    let span = tracing::Span::current();
    #[cfg(test)]
    let home = gwt_core::test_support::gwt_home_override();
    let observe = || {
        #[cfg(test)]
        let _home = home
            .as_ref()
            .map(gwt_core::test_support::ScopedGwtHome::set);
        let _span = span.enter();
        let _deadline = deadline.map(gwt_core::operation_deadline::ScopedOperationDeadline::enter);
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let inventory = crate::session_inventory::observe_sessions(project_root, &sessions_dir);
        project_execution_observations(project_root, issue_numbers, &inventory, panes)
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        // Deadline-aware Git uses a synchronous runtime. Keep that work off
        // the async driver's thread while retaining its absolute deadline.
        std::thread::scope(|scope| {
            scope
                .spawn(observe)
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    } else {
        observe()
    }
}

/// Read only exact dead holder host incarnations; never infer another host's absence.
fn dead_holder_hosts(
    sessions_dir: &Path,
    diagnosis: &crate::cli::execution_state::OwnerExecutionDiagnosis,
) -> std::collections::BTreeSet<(u32, u64)> {
    let mut dead = std::collections::BTreeSet::new();
    let Some(session_id) = diagnosis.holder_session_id.as_deref() else {
        return dead;
    };
    let Ok(session) = gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml")))
    else {
        return dead;
    };
    let Ok(Some(identity)) = gwt_agent::SessionExecutionIdentity::from_session(&session) else {
        return dead;
    };
    if identity.session_id != session_id
        || identity.linked_issue_number != Some(diagnosis.owner_number)
        || identity.execution_binding.owner_number != diagnosis.owner_number
        || identity.execution_binding.owner_kind != diagnosis.owner_kind.as_str()
        || Some(identity.execution_binding.identity.generation_id.as_str())
            != diagnosis.generation_id.as_deref()
    {
        return dead;
    }
    let Ok(sidecars) = gwt_agent::runtime_sidecars::runtime_sidecars(sessions_dir, session_id)
    else {
        return dead;
    };
    for sidecar in sidecars {
        if gwt_core::operation_deadline::ensure_remaining("dead holder host observations").is_err()
        {
            return std::collections::BTreeSet::new();
        }
        let Some(pid) = sidecar.host_pid.filter(|pid| *pid > 0) else {
            continue;
        };
        let Ok(runtime) = gwt_agent::SessionRuntimeState::load(&sidecar.path) else {
            continue;
        };
        if runtime.execution_identity.as_ref() != Some(&identity) {
            continue;
        }
        let Some(started_at) = runtime.host_started_at.filter(|started_at| *started_at > 0) else {
            continue;
        };
        if !crate::process::is_host_process_alive(pid)
            || crate::process::host_process_start_time(pid)
                .is_some_and(|current| current != started_at)
        {
            dead.insert((pid, started_at));
        }
    }
    dead
}

#[cfg(test)]
pub(crate) fn read_execution_observations_from_inventory(
    project_root: &Path,
    issue_numbers: &[u64],
    inventory: &crate::session_inventory::SessionInventory,
) -> BTreeMap<u64, crate::scheduler::SchedulerExecutionObservation> {
    project_execution_observations(project_root, issue_numbers, inventory, None)
}

fn project_execution_observations(
    project_root: &Path,
    issue_numbers: &[u64],
    inventory: &crate::session_inventory::SessionInventory,
    panes: Option<&crate::SchedulerWindowSnapshot>,
) -> BTreeMap<u64, crate::scheduler::SchedulerExecutionObservation> {
    use crate::cli::execution_state::{
        diagnose_owner, ExecutionControlStatus, ExecutionOwnerKey, ExecutionOwnerKind,
        OwnerDiagnosisPass,
    };
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    // The execution ledger is keyed by the repository, not the layout
    // directory containing it. Never pick a child of an ambiguous layout.
    let identity = gwt_core::repo_hash::detect_repo_identity(project_root);
    let project_root = match identity.as_ref().map(|value| &value.source) {
        Some(gwt_core::repo_hash::RepoIdentitySource::NestedBareRepository(path)) => path.as_path(),
        _ => project_root,
    };
    // Listing checks every linked worktree's metadata and can contend
    // with other observers. Only owners without an exact path need it.
    let worktrees = std::cell::LazyCell::new(|| {
        gwt_git::worktree::WorktreeManager::new(project_root)
            .list()
            .unwrap_or_default()
    });
    let normalized = |path: &Path| dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let diagnosis_pass = OwnerDiagnosisPass::new(project_root);
    // Every Issue asks which Hosts ran its holder; one reading answers all.
    let _sidecars = gwt_agent::runtime_sidecars::RuntimeSidecarPass::enter();
    issue_numbers
        .iter()
        .map(|issue_number| {
            if gwt_core::operation_deadline::ensure_remaining("execution observations").is_err() {
                return (
                    *issue_number,
                    crate::scheduler::SchedulerExecutionObservation {
                        settlement: SchedulerExecutionSettlement::Unknown,
                        no_action: false,
                        reaped_at: None,
                        process_held: true,
                        process_hold_proven: false,
                        holder_host_dead: false,
                        dead_holder_hosts: Default::default(),
                        held_holder_session_id: None,
                        exited_holder_session_id: None,
                        person_pause: Default::default(),
                        interrupted: false,
                    },
                );
            }
            let owner = ExecutionOwnerKey {
                kind: ExecutionOwnerKind::Issue,
                number: *issue_number,
            };
            let mut diagnosis = diagnosis_pass.diagnose(owner);
            // The holder is not necessarily the only agent in this worktree:
            // an unbound/manual Session can already have a live exact PTY.
            let worktree = diagnosis
                .holder_worktree
                .as_deref()
                .map(Path::new)
                .or_else(|| {
                    if inventory.sessions.is_empty()
                        && inventory.uncertainties.is_empty()
                        && diagnosis.ecr_status != Some(ExecutionControlStatus::Active)
                        && !diagnosis.ecr_settled_by_host_reaper
                    {
                        return None;
                    }
                    let branch = format!("work/issue-{issue_number}");
                    worktrees
                        .iter()
                        .find(|worktree| worktree.branch.as_deref() == Some(branch.as_str()))
                        .map(|worktree| worktree.path.as_path())
                });
            // A bound row can retain its slot before launch admission runs.
            // Use only the native owner's pane census to recover it here.
            if diagnosis.ecr_status == Some(ExecutionControlStatus::Active)
                && diagnosis.holder_session_state.as_deref() == Some("missing")
                && worktree.zip(panes).is_some_and(|(worktree, panes)| {
                    // It releases the holder, so it looks for itself.
                    gwt_agent::runtime_sidecars::fresh(|| {
                        matches!(
                            crate::cli::execution_state::recover_missing_monitor_holder(
                                worktree,
                                &sessions_dir,
                                *issue_number,
                                panes,
                            ),
                            Ok(true)
                        )
                    })
                })
            {
                let recovered =
                    gwt_agent::runtime_sidecars::fresh(|| diagnose_owner(project_root, owner));
                if recovered.ecr_status == Some(ExecutionControlStatus::Blocked)
                    && recovered.generation_id == diagnosis.generation_id
                {
                    diagnosis.ecr_status = recovered.ecr_status;
                    diagnosis.holder_runtime = recovered.holder_runtime;
                    diagnosis.ecr_settled_by_host_reaper = recovered.ecr_settled_by_host_reaper;
                    diagnosis.reaped_at = recovered.reaped_at;
                }
            }
            let belongs_here = |path: &Path, owner: Option<u64>| {
                worktree.map_or(owner == Some(*issue_number), |target| {
                    normalized(target) == normalized(path)
                })
            };
            let process_hold_proven = inventory
                .sessions
                .iter()
                .any(|session| belongs_here(&session.worktree_path, session.issue_number))
                || diagnosis.holder_runtime.as_deref() == Some("live");
            let uncertain_runtimes = inventory.uncertainties.iter().filter(|uncertainty| {
                !(diagnosis.holder_session_state.as_deref() == Some("missing")
                    && diagnosis.holder_runtime.as_deref() == Some("child_exited")
                    && diagnosis.holder_session_id.is_some()
                    && uncertainty.session_id == diagnosis.holder_session_id
                    && uncertainty.reason.starts_with("session_unreadable:"))
            });
            let process_held = process_hold_proven
                || uncertain_runtimes.clone().any(|uncertainty| {
                    uncertainty
                        .session_id
                        .as_deref()
                        .and_then(|id| {
                            gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml"))).ok()
                        })
                        .is_none_or(|session| {
                            belongs_here(&session.worktree_path, session.linked_issue_number)
                        })
                });
            let process_held = process_held
                || diagnosis.holder_runtime.as_deref() == Some("live")
                || (diagnosis.ecr_status == Some(ExecutionControlStatus::Active)
                    && !diagnosis.reclaimable);
            let settlement = match diagnosis.ecr_status {
                Some(ExecutionControlStatus::Active) if diagnosis.reclaimable => {
                    SchedulerExecutionSettlement::Active
                }
                Some(ExecutionControlStatus::Active) => SchedulerExecutionSettlement::Unknown,
                Some(ExecutionControlStatus::Completed) => SchedulerExecutionSettlement::Completed,
                Some(ExecutionControlStatus::Blocked) if diagnosis.ecr_settled_by_host_reaper => {
                    SchedulerExecutionSettlement::Interrupted
                }
                Some(ExecutionControlStatus::Blocked) => SchedulerExecutionSettlement::Blocked,
                None => SchedulerExecutionSettlement::Unknown,
            };
            // Reaper interruption is normally retryable, but retrying a window
            // with no gate-admitted recovery only repeats the same loop.
            // Preserve real settlements and process liveness; this diagnosis
            // does not write the ECR or claim that unfinished work was delivered.
            // A live or uncertain process already vetoes recovery. Work identity
            // validation can invoke Git, so defer that recovery-only diagnosis
            // until no process holds this Issue's worktree.
            let recovery_exhausted = !process_held
                && (diagnosis.ecr_status == Some(ExecutionControlStatus::Active)
                    || diagnosis.ecr_settled_by_host_reaper)
                && worktree
                    .zip(diagnosis.holder_session_id.as_deref())
                    .is_some_and(|(worktree, session_id)| {
                        crate::cli::hook::workflow_policy::identity_gate_closed_for_session(
                            worktree, session_id,
                        ) && crate::cli::execution_state::diagnose(worktree, Some(session_id))
                            .recovery_hint
                            .as_deref()
                            == Some(crate::cli::execution_state::RECOVERY_HINT_RECOVERY_EXHAUSTED)
                    });
            let settlement = if recovery_exhausted {
                SchedulerExecutionSettlement::RecoveryExhausted
            } else {
                settlement
            };
            let no_action = settlement == SchedulerExecutionSettlement::Completed
                && worktree
                    .zip(diagnosis.holder_session_id.as_deref())
                    .is_some_and(|(worktree, session_id)| {
                        crate::cli::delivered_owner::trusted_no_action_for_session(
                            worktree, session_id,
                        )
                        .is_some()
                    });
            let dead_holder_hosts = if !process_held
                && matches!(
                    diagnosis.holder_runtime.as_deref(),
                    Some("host_dead" | "terminal" | "defunct" | "child_exited")
                )
                && matches!(
                    settlement,
                    SchedulerExecutionSettlement::Completed
                        | SchedulerExecutionSettlement::Blocked
                        | SchedulerExecutionSettlement::Interrupted
                        | SchedulerExecutionSettlement::RecoveryExhausted
                ) {
                dead_holder_hosts(&sessions_dir, &diagnosis)
            } else {
                Default::default()
            };
            // What a running agent was told last. Its hooks keep it beside the
            // execution record, so this is one small file for each launch.
            let person_pause = match (worktree, diagnosis.holder_session_id.as_deref()) {
                (Some(worktree), Some(session)) if process_held => {
                    match crate::cli::action_obligation::paused_since(worktree, session) {
                        Some(since) => crate::scheduler::PersonPauseReading::PausedSince(
                            since.to_rfc3339_seconds(),
                        ),
                        None => crate::scheduler::PersonPauseReading::GoesOn,
                    }
                }
                _ => crate::scheduler::PersonPauseReading::Unknown,
            };
            let interrupted = process_held
                && diagnosis
                    .holder_session_id
                    .as_deref()
                    .and_then(|id| {
                        gwt_agent::Session::load(&sessions_dir.join(format!("{id}.toml"))).ok()
                    })
                    .is_some_and(|session| session.interrupted_in_its_terminal());
            (
                *issue_number,
                crate::scheduler::SchedulerExecutionObservation {
                    person_pause,
                    interrupted,
                    settlement,
                    no_action,
                    reaped_at: diagnosis.reaped_at,
                    process_held,
                    process_hold_proven,
                    // A terminal sidecar can outlive its GUI host. Its exact
                    // PID/start-time death remains independent runtime evidence.
                    holder_host_dead: diagnosis.holder_runtime.as_deref() == Some("host_dead")
                        || !dead_holder_hosts.is_empty(),
                    exited_holder_session_id: diagnosis.holder_session_id.clone().filter(|_| {
                        matches!(
                            diagnosis.holder_runtime.as_deref(),
                            Some("child_exited" | "terminal")
                        )
                    }),
                    dead_holder_hosts,
                    held_holder_session_id: diagnosis.holder_session_id.clone().filter(|holder| {
                        matches!(
                            diagnosis.holder_runtime.as_deref(),
                            Some("live" | "unknown" | "not_evaluated")
                        ) || inventory
                            .sessions
                            .iter()
                            .any(|session| &session.session_id == holder)
                            || uncertain_runtimes.clone().any(|uncertainty| {
                                uncertainty
                                    .session_id
                                    .as_ref()
                                    .is_none_or(|id| id == holder)
                            })
                    }),
                },
            )
        })
        .collect()
}

/// Refresh transient Session liveness for every unbound recovery path.
pub fn refresh_scheduler_execution_observations(
    monitor: &mut SchedulerState,
    project_root: &Path,
) -> BTreeMap<u64, crate::scheduler::SchedulerExecutionObservation> {
    refresh_scheduler_execution_observations_with_panes(monitor, project_root, None)
}

pub(crate) fn refresh_scheduler_execution_observations_with_panes(
    monitor: &mut SchedulerState,
    project_root: &Path,
    panes: Option<&crate::SchedulerWindowSnapshot>,
) -> BTreeMap<u64, crate::scheduler::SchedulerExecutionObservation> {
    let settlements = read_execution_observations_with_panes(
        project_root,
        &monitor.execution_settlement_issue_numbers(),
        panes,
    );
    apply_process_holds(monitor, &settlements);
    monitor.observe_restore_candidates(project_root);
    settlements
}

/// Publish which Issues a process holds, and which of those holds no live
/// Session proves.
pub(crate) fn apply_process_holds(
    monitor: &mut SchedulerState,
    observations: &BTreeMap<u64, crate::scheduler::SchedulerExecutionObservation>,
) {
    let held = |proven: Option<bool>| {
        observations
            .iter()
            .filter(|(_, observation)| {
                observation.process_held
                    && proven.is_none_or(|proven| observation.process_hold_proven == proven)
            })
            .map(|(issue, _)| *issue)
            .collect()
    };
    monitor.set_process_holds(held(None), held(Some(false)));
    monitor.set_interrupted_issues(
        observations
            .iter()
            .filter(|(_, observation)| observation.interrupted)
            .map(|(issue, _)| *issue)
            .collect(),
    );
}

/// Issue #4783 AC-R5: prove the producing Session, owner and canonical worktree
/// before a canvas id can restore launch accounting. Unknown evidence grants nothing.
pub fn verified_live_launch_owners(
    project_root: &Path,
    snapshot: &crate::SchedulerWindowSnapshot,
    now: &str,
) -> BTreeMap<String, u64> {
    use crate::cli::execution_state::{
        execution_binding_authorizes_current_generation, ExecutionOwnerKey, ExecutionOwnerKind,
    };
    let mut owners = BTreeMap::new();
    let mut ambiguous = std::collections::BTreeSet::new();
    let Some(repo_hash) =
        crate::index_worker::detect_repo_hash(project_root).map(|hash| hash.to_string())
    else {
        return owners;
    };
    let fresh = gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&snapshot.observed_at)
        .ok()
        .zip(gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(now).ok())
        .is_some_and(|(observed, now)| {
            now >= observed
                && now.signed_duration_since(observed).whole_seconds()
                    <= crate::scheduler::IDLE_WINDOW_SNAPSHOT_MAX_AGE_SECS
        });
    if !fresh {
        return owners;
    }
    let sessions_dir = gwt_core::paths::gwt_sessions_dir();
    for window in &snapshot.windows {
        if window.review_dispatch || !crate::scheduler::idle_window_is_alive(window.status) {
            continue;
        }
        let Some((session_id, issue_number)) =
            window.session_id.as_deref().zip(window.issue_number)
        else {
            continue;
        };
        if gwt_agent::validate_session_id_path_component(session_id).is_err() {
            continue;
        }
        let Ok(session) =
            gwt_agent::Session::load(&sessions_dir.join(format!("{session_id}.toml")))
        else {
            continue;
        };
        if session.id != session_id
            || session.linked_issue_number != Some(issue_number)
            || session.repo_hash.as_deref() != Some(repo_hash.as_str())
            || session.review_dispatch
        {
            continue;
        }
        let Ok(worktree) = dunce::canonicalize(&session.worktree_path) else {
            continue;
        };
        let Ok(Some(identity)) = gwt_agent::SessionExecutionIdentity::from_session(&session) else {
            continue;
        };
        let kind = match identity.execution_binding.owner_kind.as_str() {
            "issue" => ExecutionOwnerKind::Issue,
            "spec" => ExecutionOwnerKind::Spec,
            _ => continue,
        };
        if !execution_binding_authorizes_current_generation(
            &worktree,
            ExecutionOwnerKey {
                kind,
                number: issue_number,
            },
            session_id,
            &identity.execution_binding.identity,
        )
        .unwrap_or(false)
        {
            continue;
        }
        if ambiguous.contains(&window.window_id) {
            continue;
        }
        if owners
            .insert(window.window_id.clone(), issue_number)
            .is_some()
        {
            owners.remove(&window.window_id);
            ambiguous.insert(window.window_id.clone());
        }
    }
    owners
}

/// Reapply live-owner proof after a cross-process prefs rebase, preserving the
/// canvas sample's ordering fence against a newer launch ACK.
pub fn reconcile_verified_live_launch_bindings(
    monitor: &mut SchedulerState,
    project_root: &Path,
    now: &str,
) -> Vec<u64> {
    let (live_launch_owners, observed_at) =
        read_verified_live_launch_owners(monitor, project_root, now);
    monitor.reconcile_observed_launch_bindings(&live_launch_owners, &observed_at, now)
}

/// Read producing-owner proof once, retaining the exact canvas ordering fence.
pub fn read_verified_live_launch_owners(
    monitor: &SchedulerState,
    project_root: &Path,
    now: &str,
) -> (BTreeMap<String, u64>, String) {
    monitor.fresh_window_snapshot(now).map_or_else(
        || (BTreeMap::new(), now.to_string()),
        |snapshot| {
            (
                verified_live_launch_owners(project_root, snapshot, now),
                snapshot.observed_at.clone(),
            )
        },
    )
}

/// Authenticate the current producing Session, including its capability epoch.
pub(crate) fn load_current_activity_session(
    identity: &gwt_agent::SessionExecutionIdentity,
) -> Option<gwt_agent::Session> {
    use crate::cli::execution_state::{
        current_active_execution_binding_matches, ExecutionOwnerKey, ExecutionOwnerKind,
    };
    gwt_agent::validate_session_id_path_component(&identity.session_id).ok()?;
    let session = gwt_agent::Session::load(
        &gwt_core::paths::gwt_sessions_dir().join(format!("{}.toml", identity.session_id)),
    )
    .ok()?;
    let binding = &identity.execution_binding;
    let kind = match binding.owner_kind.as_str() {
        "issue" => ExecutionOwnerKind::Issue,
        "spec" => ExecutionOwnerKind::Spec,
        _ => return None,
    };
    let worktree = dunce::canonicalize(&session.worktree_path).ok()?;
    if session.review_dispatch
        || identity.linked_issue_number != Some(binding.owner_number)
        || gwt_agent::SessionExecutionIdentity::from_session(&session)
            .ok()?
            .as_ref()
            != Some(identity)
        || crate::index_worker::detect_repo_hash(&worktree).map(|hash| hash.to_string())
            != identity.repo_hash
        || !current_active_execution_binding_matches(
            &worktree,
            ExecutionOwnerKey {
                kind,
                number: binding.owner_number,
            },
            &identity.session_id,
            &binding.identity,
        )
        .ok()?
    {
        return None;
    }
    Some(session)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ActivitySessionRoot {
    process: (u32, u64),
    host: (u32, u64),
    incarnation: u64,
}

pub(crate) fn activity_session_root(session: &gwt_agent::Session) -> Option<ActivitySessionRoot> {
    activity_session_observation(session).map(|(root, _)| root)
}

fn activity_session_observation(
    session: &gwt_agent::Session,
) -> Option<(ActivitySessionRoot, Option<BTreeSet<String>>)> {
    let identity = gwt_agent::SessionExecutionIdentity::from_session(session).ok()??;
    let inventory =
        crate::session_inventory::observe_session(session, &gwt_core::paths::gwt_sessions_dir());
    let [observed] = inventory.sessions.as_slice() else {
        return None;
    };
    if !inventory.uncertainties.is_empty()
        || observed.execution_binding_missing
        || observed.session_id != session.id
        || observed.issue_number != session.linked_issue_number
    {
        return None;
    }
    // Census liveness includes legacy hints; only this exact sidecar can
    // attribute measured CPU to the current Session and PTY incarnation.
    let runtime = gwt_agent::SessionRuntimeState::load(&gwt_agent::runtime_state_path_for_pid(
        &gwt_core::paths::gwt_sessions_dir(),
        observed.host_pid,
        &session.id,
    ))
    .ok()?;
    let host_started = runtime.host_started_at.filter(|started| *started > 0)?;
    let incarnation = runtime
        .runtime_incarnation
        .filter(|incarnation| *incarnation > 0)?;
    let process = (observed.child_pid, observed.child_started_at);
    if runtime.execution_identity.as_ref() != Some(&identity)
        || runtime.child_pid.zip(runtime.child_started_at) != Some(process)
        || crate::process::host_process_liveness(observed.host_pid) != Some(true)
        || crate::process::host_process_start_time(observed.host_pid) != Some(host_started)
        || crate::process::host_process_start_time(process.0) != Some(process.1)
    {
        return None;
    }
    Some((
        ActivitySessionRoot {
            process,
            host: (observed.host_pid, host_started),
            incarnation,
        },
        runtime.active_tool_calls,
    ))
}

/// Background scan only: observe accepted provider tool lifetimes, falling
/// back to measured child progress for legacy sidecars. Helpers alone cannot
/// extend the clock once the provider has supplied lifecycle evidence.
pub fn refresh_scheduler_child_activity(
    monitor: &mut SchedulerState,
    project_root: &Path,
    now: &str,
) {
    let Some(repo_hash) =
        crate::index_worker::detect_repo_hash(project_root).map(|hash| hash.to_string())
    else {
        return;
    };
    let (owners, _) = read_verified_live_launch_owners(monitor, project_root, now);
    let Some(snapshot) = monitor.fresh_window_snapshot(now) else {
        return;
    };
    let mut roots = BTreeMap::new();
    for pane in &snapshot.windows {
        let Some((issue, session_id)) = pane.issue_number.zip(pane.session_id.as_deref()) else {
            continue;
        };
        let launch = monitor.launch_identity(issue);
        if !pane.monitor_owned
            || pane.review_dispatch
            || !crate::scheduler::idle_window_is_alive(pane.status)
            || pane.status == crate::WindowState::Interrupted
            || !launch.active
            || launch.window_id.as_deref() != Some(pane.window_id.as_str())
            || owners.get(&pane.window_id) != Some(&issue)
        {
            continue;
        }
        let Some(identity) = gwt_agent::Session::load(
            &gwt_core::paths::gwt_sessions_dir().join(format!("{session_id}.toml")),
        )
        .ok()
        .and_then(|session| {
            gwt_agent::SessionExecutionIdentity::from_session(&session)
                .ok()
                .flatten()
        }) else {
            continue;
        };
        // Recheck the pane context after reloading the Session: the initial
        // owner proof may precede a cross-owner/cross-project rebind.
        if identity.session_id != session_id
            || identity.execution_binding.owner_number != issue
            || identity.linked_issue_number != Some(issue)
            || identity.repo_hash.as_deref() != Some(repo_hash.as_str())
        {
            continue;
        }
        let Some(session) = load_current_activity_session(&identity) else {
            continue;
        };
        let Some((root, tools)) = activity_session_observation(&session) else {
            continue;
        };
        // An ambiguous shared provider root cannot lend progress to two owners.
        roots
            .entry(root.process)
            .and_modify(|entry| *entry = None)
            .or_insert(Some((issue, identity, root, tools)));
    }
    if gwt_core::operation_deadline::ensure_remaining("child progress observation").is_err() {
        return;
    }
    let advancing = crate::cli::verification_lease::holder_activity::progressing_descendants(
        &roots
            .iter()
            .filter_map(|(root, owner)| {
                // Once lifecycle events are available, helper CPU/turnover
                // cannot substitute for a currently accepted tool call.
                owner
                    .as_ref()
                    .filter(|(_, _, _, tools)| tools.is_none())
                    .map(|_| *root)
            })
            .collect::<Vec<_>>(),
    );
    let sampled_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    for (root, owner) in &roots {
        let Some((issue, identity, observed, tools)) = owner else {
            continue;
        };
        if !tools.as_ref().map_or_else(
            || {
                advancing
                    .as_ref()
                    .is_some_and(|observed| observed.contains(root))
            },
            |calls| !calls.is_empty(),
        ) {
            continue;
        }
        let Some(session) = load_current_activity_session(identity) else {
            continue;
        };
        let Some((current_root, current_tools)) = activity_session_observation(&session) else {
            continue;
        };
        let still_active = match (tools, current_tools.as_ref()) {
            (Some(before), Some(after)) => before.intersection(after).next().is_some(),
            (None, None) => true,
            _ => false,
        };
        if current_root == *observed && still_active {
            monitor.record_bound_process_activity(
                *issue,
                &identity.session_id,
                &sampled_at,
                &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            );
        }
    }
}

/// Recover stuck launches and classify windows using the same live Session observations.
pub fn reconcile_scheduler_windows(
    monitor: &mut SchedulerState,
    project_root: &Path,
    now: &str,
) -> crate::SchedulerIdleReconciliation {
    let settlements = refresh_scheduler_execution_observations(monitor, project_root);
    refresh_scheduler_child_activity(monitor, project_root, now);
    // Dead terminal predecessors must retire before verified duplicate repair
    // can interpret their displaced binding as unfinished work.
    let terminal = monitor.reconcile_dead_terminal_launches(&settlements, now);
    let (live_launch_owners, observed_at) =
        read_verified_live_launch_owners(monitor, project_root, now);
    reconcile_scheduler_windows_with_observations(
        monitor,
        &settlements,
        &live_launch_owners,
        &observed_at,
        now,
        terminal,
    )
}

/// Finish a caller-owned reconciliation without repeating runtime I/O.
/// `terminal` is the dead-holder pass run before candidate or binding repair.
pub fn reconcile_scheduler_windows_with_observations(
    monitor: &mut SchedulerState,
    settlements: &BTreeMap<u64, crate::scheduler::SchedulerExecutionObservation>,
    live_launch_owners: &BTreeMap<String, u64>,
    observed_at: &str,
    now: &str,
    terminal: crate::SchedulerIdleReconciliation,
) -> crate::SchedulerIdleReconciliation {
    apply_process_holds(monitor, settlements);
    monitor.observe_person_pauses(settlements, now);
    monitor.reconcile_observed_launch_bindings(live_launch_owners, observed_at, now);
    monitor.reconcile_cancelled_claim_phases(settlements, observed_at, now);
    monitor.recover_stuck_autonomous(now);
    // Issue #7688: a scan with no canvas still ends an unspawned review.
    monitor.expire_unbound_review_reservations(now);
    let mut outcome = monitor.reconcile_idle_windows(settlements, now);
    outcome.released.extend(terminal.released);
    outcome.requeued.extend(terminal.requeued);
    outcome.idle_windows.extend(terminal.idle_windows);
    monitor.stop_paused_tasks_without_agent(now);
    if !outcome.released.is_empty() || !outcome.rebound.is_empty() {
        tracing::info!(
            released = ?outcome.released,
            rebound = ?outcome.rebound,
            pane_closes = ?outcome.pane_closes,
            "released idle Issues windows"
        );
    }
    outcome
}

pub fn scheduler_daemon_payloads(
    monitor: &mut SchedulerState,
    gui_connected: bool,
) -> Vec<SchedulerDaemonPayload> {
    monitor.set_gui_connected(gui_connected);
    let mut payloads = Vec::new();
    if gui_connected {
        for request in monitor.take_pending_launch_requests() {
            let delivery_id = request.delivery_id.clone();
            payloads.push(SchedulerDaemonPayload {
                event: "launch_request".to_string(),
                payload: serde_json::json!({
                    "issue_number": request.issue_number,
                    "branch_name": request.branch_name,
                    "linked_issue_kind": request.linked_issue_kind,
                    "delivery_id": delivery_id,
                    "launch_session_strategy": request.launch_session_strategy,
                    "reservation_id": request.reservation_id,
                }),
            });
            if request.delivery_id.is_none() {
                payloads.push(SchedulerDaemonPayload {
                    event: "toast".to_string(),
                    payload: serde_json::json!({
                        "level": "info",
                        "message": "Issues launch requested",
                        "issue_number": request.issue_number,
                    }),
                });
            }
        }
        // Issue #4084 AC-2/AC-3: ask the GUI to close the panes whose launch
        // this scan already released. The lifecycle edge is committed, so the
        // GUI must close them without publishing a second `window_closed`.
        for close in monitor.take_pending_idle_pane_closes() {
            payloads.push(SchedulerDaemonPayload {
                event: "idle_pane_close".to_string(),
                payload: serde_json::json!({
                    "window_id": close.window_id,
                    "issue_number": close.issue_number,
                    "idle_kind": close.idle_kind.as_str(),
                }),
            });
        }
        // SPEC #3200 Option A: surface review-agent spawn requests to the GUI.
        for dispatch in monitor.take_pending_review_dispatches() {
            payloads.push(SchedulerDaemonPayload {
                event: "review_dispatch".to_string(),
                payload: serde_json::to_value(&dispatch).expect("review dispatch serializes"),
            });
        }
        // SPEC #3200 FR-034 (T-111): surface unattended autonomous lifecycle
        // transitions (merged / needs-human / retry / auto-merge armed) as
        // toasts. Drained only while a GUI is connected so notices queued during
        // a fully-unattended window still reach the operator on the next connect.
        for notice in monitor.take_autonomous_notices() {
            payloads.push(SchedulerDaemonPayload {
                event: "toast".to_string(),
                payload: serde_json::to_value(notice).expect("operator notice serializes"),
            });
        }
    }

    payloads.extend(scheduler_read_only_daemon_payloads(monitor));
    payloads
}

/// Build the recovery-safe projection without consuming any delivery-bearing
/// outbox. Recovery-blocked daemons use this path because they may expose
/// status and inbox state, but cannot authorize launch/review/toast delivery.
pub fn scheduler_read_only_daemon_payloads(
    monitor: &SchedulerState,
) -> Vec<SchedulerDaemonPayload> {
    let now_instant = gwt_core::timestamp::UtcTimestamp::now();
    let now = now_instant.to_rfc3339_seconds();
    let mut status = monitor.status_view_at(&now);
    status.github_budget = Some(gwt_core::github_budget::status_by_resource(
        &gwt_core::github_budget::BudgetLedger::global().snapshot(now_instant),
        &gwt_core::github_budget::ThrottlePolicy::current(),
        now_instant,
    ));
    if let Some(drain) = status.update_drain.as_mut() {
        drain.blocking = monitor
            .pending_effects()
            .iter()
            .filter_map(|effect| match &effect.payload {
                crate::SchedulerEffectPayload::AcquireClaim { issue_number, .. } => {
                    Some(crate::update_drain::UpdateBlocker::PendingAcquireClaim {
                        issue_number: *issue_number,
                    })
                }
                _ => None,
            })
            .collect();
    }
    vec![
        SchedulerDaemonPayload {
            event: "status".to_string(),
            payload: serde_json::to_value(status).expect("Issues status serializes"),
        },
        SchedulerDaemonPayload {
            event: "inbox".to_string(),
            payload: serde_json::to_value(monitor.inbox_view_at(&now))
                .expect("Issues inbox serializes"),
        },
    ]
}

fn scheduler_candidate(
    issue: gwt_git::issue::Issue,
    readiness: SchedulerReadiness,
) -> SchedulerIssue {
    SchedulerIssue {
        author_login: issue.author_login,
        number: issue.number,
        title: issue.title,
        labels: issue.labels,
        state: if issue.state.eq_ignore_ascii_case("closed") {
            SchedulerIssueState::Closed
        } else {
            SchedulerIssueState::Open
        },
        body: issue.body,
        url: (!issue.url.is_empty()).then_some(issue.url),
        readiness,
        updated_at: issue.updated_at,
    }
}

/// The acceptance classifier reads comment-resident artifacts in addition
/// to the Issue body. Preserve the tasks boundary so misplaced criteria
/// can be diagnosed without counting them as acceptance criteria.
pub(crate) fn acceptance_source_text(body: &str, spec_body: &gwt_github::SpecBody) -> String {
    let comment_section = |name: &str| {
        let section = SectionName(name.to_string());
        match spec_body.sections_index.0.get(&section) {
            Some(gwt_github::SectionLocation::Comments(_)) => spec_body
                .sections
                .get(&section)
                .filter(|content| !content.trim().is_empty()),
            _ => None,
        }
    };
    let mut source = body.to_string();
    if let Some(spec) = comment_section("spec") {
        source.push_str(&format!("\n\n{spec}"));
    }
    if let Some(tasks) = comment_section("tasks") {
        source.push_str(&format!(
            "\n\n<!-- artifact:tasks BEGIN -->\n{tasks}\n<!-- artifact:tasks END -->"
        ));
    }
    source
}

fn spec_cache_entry_readiness(entry: &CacheEntry) -> SchedulerReadiness {
    let section = |name: &str| {
        entry
            .spec_body
            .sections
            .get(&SectionName(name.to_string()))
            .map(String::as_str)
            .filter(|content| !content.trim().is_empty())
    };
    let (Some(_spec), Some(_plan), Some(tasks)) =
        (section("spec"), section("plan"), section("tasks"))
    else {
        return SchedulerReadiness::NotReady;
    };
    let progress = crate::spec_tasks::parse_tasks_progress(tasks);
    if progress.open > 0 {
        SchedulerReadiness::ReadyWithOpenTasks
    } else if progress.completed > 0 {
        SchedulerReadiness::ReadyWithCompletedTasks
    } else {
        SchedulerReadiness::Ready
    }
}

fn spec_cache_entry_readiness_failure(entry: &CacheEntry) -> Option<String> {
    if let Some(error) = entry.spec_parse_error.as_ref() {
        return Some(format!("targeted refresh parse failed: {error}"));
    }
    let missing = ["spec", "plan", "tasks"]
        .into_iter()
        .filter(|name| {
            entry
                .spec_body
                .sections
                .get(&SectionName((*name).into()))
                .is_none_or(|content| content.trim().is_empty())
        })
        .map(|name| {
            let count = if name == "tasks" { " (0 tasks)" } else { "" };
            format!("{name} section missing or empty{count}")
        })
        .collect::<Vec<_>>();
    (!missing.is_empty()).then(|| format!("SPEC readiness incomplete: {}", missing.join("; ")))
}

fn cached_readiness_failures(
    issues: &[SchedulerIssue],
    cache_roots: &[Option<std::path::PathBuf>],
) -> Vec<IssueReadinessFailure> {
    issues
        .iter()
        .filter(|issue| issue.readiness == SchedulerReadiness::NotReady)
        .filter_map(|issue| {
            cache_roots
                .iter()
                .flatten()
                .find_map(|root| {
                    let entry = Cache::new(root.clone()).load_entry(IssueNumber(issue.number))?;
                    if issue.updated_at.as_deref() != Some(entry.snapshot.updated_at.0.as_str()) {
                        return None;
                    }
                    spec_cache_entry_readiness_failure(&entry)
                })
                .map(|reason| IssueReadinessFailure {
                    number: issue.number,
                    reason,
                })
        })
        .collect()
}

/// The legacy empty section index (SPEC #2780): a SPEC body whose index
/// map is the JSON literal `{}`.
///
/// The SPEC parser reads this as a malformed entry rather than as "no
/// sections", and that is deliberate everywhere else — `issue.spec.edit`
/// refuses such a body and `issue.edit` accepts the body repair precisely
/// because it is not recognised as section-managed (Issue #4392). Only the
/// readiness classifier needs the other reading, so the recognition stays here
/// instead of changing what the whole codebase calls a SPEC.
fn body_declares_an_empty_section_index(body: &str) -> bool {
    body.split("<!-- sections:")
        .skip(1)
        .filter_map(|rest| rest.split_once("-->"))
        .any(|(entries, _)| entries.trim() == "{}")
}

/// Issue #4436 AC-3: whether a SPEC labelled Issue actually carries a
/// SPEC the readiness classifier can read.
///
/// The legacy create-body transport produced Issues whose body header says
/// SPEC but which declare no sections — no `spec`, no `plan`, no
/// `tasks`, and nothing `issue.spec.section` can return. Such an Issue can
/// never become launch-ready through the structured path, so classifying it as
/// `NotReady` parked it silently and forever. Its body is still a perfectly
/// ordinary Issue body, and the autonomous gate reads acceptance criteria from
/// the body, so it is evaluated as a plain Issue instead.
///
/// A SPEC that *declares* sections it cannot resolve — a missing comment, a
/// malformed entry — is a different case and stays `NotReady`: content exists
/// and is unreadable, so blessing it as a plain Issue would launch work whose
/// plan and tasks were never read.
fn spec_cache_entry_has_no_sections(entry: &CacheEntry) -> bool {
    if !entry.spec_body.sections.is_empty() {
        return false;
    }
    entry.spec_parse_error.is_none() || body_declares_an_empty_section_index(&entry.snapshot.body)
}

#[cfg(test)]
fn scheduler_candidates_with_readiness<F>(
    issues: Vec<gwt_git::issue::Issue>,
    cache_root: &Path,
    refresh: F,
) -> (Vec<SchedulerIssue>, Vec<IssueReadinessFailure>)
where
    F: FnMut(IssueNumber) -> Result<(), String>,
{
    scheduler_candidates_with_readiness_and_refresh_limit(
        None,
        issues,
        cache_root,
        SCHEDULER_TARGETED_REFRESH_LIMIT,
        refresh,
    )
}

fn scheduler_candidates_with_readiness_and_refresh_limit<F>(
    project_root: Option<&Path>,
    issues: Vec<gwt_git::issue::Issue>,
    cache_root: &Path,
    refresh_limit: usize,
    mut refresh: F,
) -> (Vec<SchedulerIssue>, Vec<IssueReadinessFailure>)
where
    F: FnMut(IssueNumber) -> Result<(), String>,
{
    let cache = Cache::new(cache_root.to_path_buf());
    let mut candidates = Vec::with_capacity(issues.len());
    let mut errors: Vec<IssueReadinessFailure> = Vec::new();
    let mut refresh_count = 0;

    for issue in issues {
        let is_spec = gwt_github::body::is_spec_body(issue.body.as_deref().unwrap_or_default());
        if !is_spec {
            candidates.push(scheduler_candidate(
                issue,
                SchedulerReadiness::NotApplicable,
            ));
            continue;
        }

        let number = IssueNumber(issue.number);
        let cached = cache.load_entry_with_artifact_comments(number);
        // Issue #4392: the cache surfaces an unparseable SPEC with an empty
        // section map. That is not a usable readiness source, so it goes
        // through the targeted refresh and reports the parse failure.
        let cache_matches_live = issue.updated_at.as_ref().is_some_and(|updated_at| {
            cached.as_ref().is_some_and(|entry| {
                entry.spec_parse_error.is_none()
                    && entry.snapshot.updated_at.0 == *updated_at
                    // A partially read artifact can parse as an empty section.
                    // Retry it even when comment edits keep the Issue revision.
                    && (spec_cache_entry_has_no_sections(entry)
                        || spec_cache_entry_readiness(entry) != SchedulerReadiness::NotReady)
            })
        });
        let issue_number = issue.number;
        let mut fail = |reason: String| {
            errors.push(IssueReadinessFailure {
                number: issue_number,
                reason,
            });
        };
        let entry = if cache_matches_live {
            cached
        } else if refresh_count >= refresh_limit {
            fail(format!(
                "targeted refresh skipped: per-scan limit {refresh_limit} reached"
            ));
            None
        } else {
            refresh_count += 1;
            match run_budgeted_readback_stage(SchedulerScanStage::CandidateLoad, || refresh(number))
            {
                Ok(()) => {
                    let refreshed = cache.load_entry_with_artifact_comments(number);
                    match refreshed {
                        // Issue #4436 AC-3: a body that declares no sections is
                        // readable, not broken. Everything else that fails to
                        // parse declares content the classifier cannot read and
                        // stays unusable.
                        Some(entry)
                            if entry.spec_parse_error.is_some()
                                && !body_declares_an_empty_section_index(&entry.snapshot.body) =>
                        {
                            fail(format!(
                                "targeted refresh parse failed: {}",
                                entry.spec_parse_error.as_deref().unwrap_or_default()
                            ));
                            None
                        }
                        Some(entry)
                            if issue.updated_at.as_ref().is_some_and(|updated_at| {
                                entry.snapshot.updated_at.0 == *updated_at
                                    // The replacement may finish after the list read.
                                    // A newer authoritative read supersedes that list.
                                    || gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&entry.snapshot.updated_at.0)
                                        .ok()
                                        .zip(gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(updated_at).ok())
                                        .is_some_and(|(refreshed, listed)| refreshed > listed)
                            }) =>
                        {
                            Some(entry)
                        }
                        Some(entry) => {
                            fail(format!(
                                "targeted refresh generation mismatch: live={}, cache={}",
                                issue.updated_at.as_deref().unwrap_or("missing"),
                                entry.snapshot.updated_at.0
                            ));
                            None
                        }
                        None => {
                            fail("targeted refresh parse failed".to_string());
                            None
                        }
                    }
                }
                Err(error) => {
                    if let Some(project_root) = project_root {
                        record_scan_failure_ledger(
                            project_root,
                            error.stage.as_str(),
                            &error.to_string(),
                            Some(SchedulerScanContinuation::DeferredCandidates.as_str()),
                        );
                    }
                    fail(format!("targeted refresh failed: {error}"));
                    None
                }
            }
        };
        // Issue #4436 AC-3: a SPEC Issue with an empty section index has
        // no structured artifacts to classify and never will, so it is read as
        // the plain Issue its body already is instead of being parked as
        // `NotReady` with nothing to fix.
        let current_is_spec = cache_matches_live
            || entry
                .as_ref()
                .is_none_or(|entry| gwt_github::body::is_spec_body(&entry.snapshot.body));
        let degraded_to_plain = entry.as_ref().is_some_and(spec_cache_entry_has_no_sections);
        let readiness = match entry.as_ref() {
            Some(_) if !current_is_spec || degraded_to_plain => SchedulerReadiness::NotApplicable,
            Some(entry) => spec_cache_entry_readiness(entry),
            None => SchedulerReadiness::NotReady,
        };
        if readiness == SchedulerReadiness::NotReady {
            if let Some(reason) = entry.as_ref().and_then(spec_cache_entry_readiness_failure) {
                fail(reason);
            }
        }
        if degraded_to_plain {
            tracing::warn!(
                issue = issue.number,
                "SPEC Issue has no SPEC sections; evaluating its body as a plain Issue"
            );
        }
        let candidate = match entry {
            Some(entry) if !cache_matches_live => {
                // Keep labels, closure, acceptance text and revision from the same
                // snapshot; only changing readiness could launch a now-closed Issue.
                let mut candidate = cached_scheduler_candidate(entry);
                candidate.readiness = readiness;
                candidate.url = (!issue.url.is_empty()).then_some(issue.url);
                candidate
            }
            Some(entry) => {
                let mut issue = issue;
                let body = issue.body.as_deref().unwrap_or(&entry.snapshot.body);
                issue.body = Some(acceptance_source_text(body, &entry.spec_body));
                scheduler_candidate(issue, readiness)
            }
            None => scheduler_candidate(issue, readiness),
        };
        candidates.push(candidate);
    }

    (candidates, errors)
}

/// Reuse revision-bound provenance and enrich newly observed urgent labels.
fn load_urgent_assignments_with<E: fmt::Display>(
    issues: &[SchedulerIssue],
    prefs: &crate::SchedulerPrefs,
    mut fetch: impl FnMut(u64) -> Result<Option<LabelAssignment>, E>,
) -> BTreeMap<u64, LabelAssignment> {
    let mut assignments = BTreeMap::new();
    for issue in issues.iter().filter(|issue| {
        issue.state == SchedulerIssueState::Open
            && issue
                .labels
                .iter()
                .any(|label| label.eq_ignore_ascii_case("urgent"))
    }) {
        if let Some(grant) = prefs
            .urgent_queue
            .grants
            .get(&issue.number)
            .filter(|grant| {
                grant.label_present
                    && issue.updated_at.is_some()
                    && grant.issue_updated_at == issue.updated_at
                    && grant.assignment_revision == issue.updated_at
                    && grant.assigned_at.is_some()
            })
        {
            assignments.insert(
                issue.number,
                LabelAssignment {
                    actor: grant.assigned_by.clone(),
                    created_at: grant.assigned_at.clone().expect("known assignment time"),
                },
            );
            continue;
        }
        match fetch(issue.number) {
            Ok(Some(assignment)) => {
                assignments.insert(issue.number, assignment);
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(issue = issue.number, %error,
                "urgent label assignment unavailable; continuing candidate scan"),
        }
    }
    assignments
}

type OpenPrLaunchObservations = (
    BTreeMap<u64, Option<crate::scheduler::SchedulerOpenPrHold>>,
    Option<String>,
    BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>,
);

pub(crate) type OpenPrInventoryReadback =
    Result<gwt_git::pr_status::OpenPrInventory, SchedulerScanFailure>;

/// Issue #4157: discover related PRs once, then read only PRs belonging to
/// candidates this terminal could admit. Existing in-flight ownership is not
/// changed by these normal-launch observations.
fn load_open_pr_launch_observations(
    repo_path: &Path,
    owner: &str,
    repo: &str,
    issues: &[SchedulerIssue],
    prefs: &crate::SchedulerPrefs,
    observe_inventory: &mut impl FnMut(&OpenPrInventoryReadback),
) -> OpenPrLaunchObservations {
    let local = prefs
        .terminal_queues
        .get(&crate::process::current_hostname());
    let candidates: Vec<_> = issues
        .iter()
        .filter(|issue| {
            // Queue labels alone are observations, not local launch admission.
            // Retain candidates that settlement recovery may admit during this
            // scan, even before they have local membership.
            issue.state == SchedulerIssueState::Open
                && (local.is_some_and(|queue| {
                    queue
                        .entries
                        .iter()
                        .any(|entry| entry.number == issue.number)
                }) || prefs
                    .merged_issue_settlements
                    .iter()
                    .any(|settlement| settlement.issue_number == issue.number))
        })
        .collect();
    if candidates.is_empty() {
        return (BTreeMap::new(), None, BTreeMap::new());
    }
    let observed_at = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    // Existing holds must be refreshable even when expensive association
    // discovery fails. Read them first, and reuse each PR's result this scan.
    let mut readbacks = BTreeMap::new();
    let fetch = |number| {
        observe_optional_readback(
            repo_path,
            &format!("open-pr-lifecycle:{number}"),
            run_budgeted_readback_stage(SchedulerScanStage::OpenPrReadback, || {
                fetch_pr_lifecycle_for_monitor(repo_path, number)
            }),
        )
        .map_err(|error| {
            record_scan_failure_ledger(
                repo_path,
                error.stage.as_str(),
                &error.to_string(),
                Some(SchedulerScanContinuation::StaleReadback.as_str()),
            );
            error.to_string()
        })
    };
    for issue in &candidates {
        if let Some(hold) = prefs
            .open_pr_observations
            .get(&issue.number)
            .and_then(|previous| previous.hold.as_ref())
        {
            readbacks
                .entry(hold.pr_number)
                .or_insert_with(|| fetch(hold.pr_number));
        }
    }
    let branches = observe_optional_readback(
        repo_path,
        "open-pr-inventory",
        run_budgeted_readback_stage(SchedulerScanStage::OpenPrReadback, || {
            gwt_git::pr_status::try_fetch_open_pr_inventory_for_monitor(repo_path)
        }),
    );
    observe_inventory(&branches);
    let numbers: Vec<_> = candidates.iter().map(|issue| issue.number).collect();
    let mut linked = BTreeMap::new();
    let linked_result = observe_optional_readback(
        repo_path,
        "open-pr-timelines",
        run_budgeted_readback_stage(SchedulerScanStage::OpenPrReadback, || {
            fetch_open_linked_prs_for_monitor(owner, repo, &numbers, |issue, prs| {
                linked.insert(issue, prs.to_vec());
            })
        }),
    );
    if let Err(error) = &branches {
        record_scan_failure_ledger(
            repo_path,
            error.stage.as_str(),
            &error.to_string(),
            Some(SchedulerScanContinuation::StaleReadback.as_str()),
        );
        if !is_readback_budget_deferral(&error.detail) {
            tracing::warn!(%error, "open PR branch discovery failed; preserving prior launch holds");
        }
    }
    if let Err(error) = &linked_result {
        record_scan_failure_ledger(
            repo_path,
            error.stage.as_str(),
            &error.to_string(),
            Some(SchedulerScanContinuation::StaleReadback.as_str()),
        );
        if !is_readback_budget_deferral(&error.detail) {
            tracing::warn!(%error, completed_issues = linked.len(), "linked PR discovery incomplete; preserving unobserved launch holds");
        }
    }
    let related = candidates
        .iter()
        .filter_map(|issue| {
            let prs = linked.get(&issue.number);
            let mut complete = branches.is_ok() && prs.is_some();
            let mut numbers: Vec<_> = prs
                .into_iter()
                .flatten()
                .filter(|pr| pr.will_close_target && pr.state.eq_ignore_ascii_case("OPEN"))
                .map(|pr| pr.number)
                .collect();
            let branch = crate::scheduler::scheduler_launch_plan(issue).branch_name;
            numbers.extend(
                branches
                    .as_ref()
                    .ok()
                    .and_then(|inventory| inventory.numbers_by_branch.get(&branch))
                    .copied(),
            );
            if let Some(hold) = prefs
                .open_pr_observations
                .get(&issue.number)
                .and_then(|previous| previous.hold.as_ref())
            {
                let prior = readbacks.get(&hold.pr_number);
                // A terminal read releases this known hold independently of
                // discovery. Other known PRs still undergo lifecycle checks.
                complete |= matches!(prior, Some(Ok((state, _))) if *state != gwt_git::pr_status::PrState::Open);
                if prior.is_some_and(Result::is_ok) || !complete {
                    numbers.push(hold.pr_number);
                }
            }
            numbers.sort_unstable();
            numbers.dedup();
            // Keep an independently observed branch PR even if the timeline failed.
            (complete || !numbers.is_empty()).then_some((issue.number, (numbers, complete)))
        })
        .collect::<BTreeMap<_, _>>();
    let mut observations = collect_open_pr_launch_observations(&related, |number| {
        readbacks
            .entry(number)
            .or_insert_with(|| fetch(number))
            .clone()
    });
    // Discovery proved an open PR exists. A first, failed lifecycle read must
    // not admit a duplicate launch; subsequent failures retain the prior fact.
    for (issue, (prs, _)) in &related {
        if let Some(number) = prs.first().filter(|_| {
            prefs
                .open_pr_observations
                .get(issue)
                .is_none_or(|previous| previous.hold.is_none())
        }) {
            observations.entry(*issue).or_insert_with(|| {
                Some(crate::scheduler::SchedulerOpenPrHold {
                    pr_number: *number,
                    lifecycle: "UNDETERMINED".into(),
                    auto_merge_enabled: None,
                })
            });
        }
    }
    (observations, Some(observed_at), linked)
}

pub(crate) fn working_set_queue_version(prefs: &crate::SchedulerPrefs) -> String {
    use sha2::{Digest, Sha256};
    let host = crate::process::current_hostname();
    let entries = prefs.terminal_queues.get(&host).map(|q| &q.entries);
    format!(
        "{:x}",
        Sha256::digest(
            serde_json::json!([
                host,
                entries,
                prefs.priority_order,
                prefs.autonomous_mode,
                prefs.agent_registry_revision
            ])
            .to_string()
        )
    )
}

/// Why the launch evidence of an Issue could not be read.
#[derive(Debug)]
pub(crate) enum LaunchEvidenceError {
    /// A list has this pull request as open and GitHub now says otherwise, or
    /// the other way round.
    Conflict(u64),
    Unread(String),
}

impl std::fmt::Display for LaunchEvidenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict(pr) => write!(f, "conflicting lifecycle for PR #{pr}"),
            Self::Unread(reason) => f.write_str(reason),
        }
    }
}

impl From<String> for LaunchEvidenceError {
    fn from(reason: String) -> Self {
        Self::Unread(reason)
    }
}

impl From<&str> for LaunchEvidenceError {
    fn from(reason: &str) -> Self {
        Self::Unread(reason.to_owned())
    }
}

/// The reader owns all external observations. Never turn a missing timeline,
/// unreadable assignment or inconsistent PR state into permission to launch.
pub(crate) fn read_launch_evidence(
    root: &Path,
    repository: &str,
    snapshot: gwt_github::IssueSnapshot,
    prs: &[crate::cli::LinkedPrSummary],
    prefs: &crate::SchedulerPrefs,
    branches: &gwt_git::pr_status::OpenPrInventory,
) -> Result<crate::issue_cache::MonitorLaunchEvidence, LaunchEvidenceError> {
    let number = snapshot.number.0;
    let is_open = snapshot.state == IssueState::Open;
    let issue = if gwt_github::body::is_spec_body(&snapshot.body) {
        let comments = snapshot
            .comments
            .iter()
            .map(|c| gwt_github::body::Comment {
                id: c.id.0,
                body: c.body.clone(),
            })
            .collect::<Vec<_>>();
        let spec_body =
            gwt_github::SpecBody::parse(&snapshot.body, &comments).map_err(|e| e.to_string())?;
        cached_scheduler_candidate(CacheEntry {
            snapshot,
            spec_body,
            spec_parse_error: None,
        })
    } else {
        SchedulerIssue {
            number,
            author_login: snapshot.author_login,
            title: snapshot.title,
            labels: snapshot.labels,
            state: if is_open {
                SchedulerIssueState::Open
            } else {
                SchedulerIssueState::Closed
            },
            body: Some(snapshot.body),
            url: None,
            updated_at: Some(snapshot.updated_at.0),
            readiness: SchedulerReadiness::NotApplicable,
        }
    };
    let urgent = if is_open
        && issue
            .labels
            .iter()
            .any(|l| l.eq_ignore_ascii_case("urgent"))
    {
        let (owner, repo) = repository.split_once('/').ok_or("invalid repository")?;
        Some(
            gwt_github::client::http::HttpIssueClient::from_runtime_environment(owner, repo)
                .map_err(|e| e.to_string())?
                .fetch_label_assignment(IssueNumber(number), "urgent")
                .map_err(|e| e.to_string())?
                .ok_or("unobserved urgent assignment")?,
        )
    } else {
        None
    };
    let mut open = prs
        .iter()
        .filter(|pr| pr.will_close_target && pr.state.eq_ignore_ascii_case("OPEN"))
        .map(|pr| pr.number)
        .collect::<BTreeSet<_>>();
    let branch = crate::scheduler::scheduler_launch_plan(&issue).branch_name;
    open.extend(branches.numbers_by_branch.get(&branch).copied());
    let mut related = open.clone();
    if let Some(hold) = prefs
        .open_pr_observations
        .get(&number)
        .and_then(|o| o.hold.as_ref())
    {
        related.insert(hold.pr_number);
    }
    let mut readbacks = BTreeMap::new();
    for pr in &related {
        let lifecycle = fetch_pr_lifecycle_for_monitor(root, *pr).map_err(|e| e.to_string())?;
        let is_open = lifecycle.0 == gwt_git::pr_status::PrState::Open;
        if (!is_open && open.contains(pr))
            || prs
                .iter()
                .any(|p| p.number == *pr && p.state.eq_ignore_ascii_case("OPEN") != is_open)
        {
            return Err(LaunchEvidenceError::Conflict(*pr));
        }
        readbacks.insert(*pr, lifecycle);
    }
    let hold = collect_open_pr_launch_observations(
        &[(number, (related.into_iter().collect(), true))].into(),
        |pr| {
            readbacks
                .remove(&pr)
                .ok_or_else(|| "missing lifecycle".into())
        },
    )
    .remove(&number)
    .ok_or("unobserved hold")?;
    let completed = linked_pr_completion_is_fresh_for_issue(&issue, prs);
    let protection = if prefs.autonomous_mode && is_open && !completed && hold.is_none() {
        let base = try_resolve_default_base_branch(root).map_err(|e| e.to_string())?;
        let status = fetch_branch_protection_for_monitor(root, repository, &base)
            .map_err(|e| e.to_string())?;
        Some((base, status))
    } else {
        None
    };
    Ok(crate::issue_cache::MonitorLaunchEvidence {
        delivery: None,
        issue,
        completed,
        hold,
        urgent,
        protection,
        authority: prefs.effect_authority_epoch,
        queue_version: working_set_queue_version(prefs),
    })
}

fn collect_open_pr_launch_observations(
    // The bool permits release: complete association evidence or a directly
    // confirmed terminal prior hold. Other known failed reads remain unknown.
    related: &BTreeMap<u64, (Vec<u64>, bool)>,
    mut fetch: impl FnMut(
        u64,
    ) -> Result<
        (
            gwt_git::pr_status::PrState,
            gwt_git::pr_status::PrInventoryItem,
        ),
        String,
    >,
) -> BTreeMap<u64, Option<crate::scheduler::SchedulerOpenPrHold>> {
    use gwt_git::pr_status::PrState;
    let mut readbacks = BTreeMap::new();
    let mut observations = BTreeMap::new();
    for (issue, (prs, complete)) in related {
        let mut hold = None;
        let mut repair = false;
        let mut unknown = !*complete;
        for number in prs {
            let result = readbacks.entry(*number).or_insert_with(|| fetch(*number));
            match result {
                Ok((PrState::Open, pr))
                    if matches!(pr.lifecycle.as_str(), "CI-RED" | "CONFLICTED") =>
                {
                    repair = true
                }
                Ok((PrState::Open, pr)) => {
                    hold = Some(crate::scheduler::SchedulerOpenPrHold {
                        pr_number: *number,
                        lifecycle: pr.lifecycle.clone(),
                        auto_merge_enabled: Some(pr.auto_merge_enabled),
                    })
                }
                Ok(_) => {} // Closed or merged: release this PR's hold.
                result => {
                    if !matches!(&result, Err(error) if is_readback_budget_deferral(error)) {
                        tracing::warn!(
                            issue,
                            pr = number,
                            ?result,
                            "PR lifecycle unobserved; preserving prior launch hold"
                        );
                    }
                    unknown = true;
                }
            }
        }
        if repair || hold.is_some() || !unknown {
            observations.insert(*issue, if repair { None } else { hold });
        }
    }
    observations
}

/// Load live candidates with the complete REST queue label collection, while
/// retaining the general open list's capped provenance and cache fallbacks.
pub fn load_open_scheduler_candidates_for_repo_path_with_provenance(
    repo_path: &Path,
    owner: &str,
    repo: &str,
) -> Result<LoadedSchedulerCandidates, String> {
    load_open_scheduler_candidates_for_repo_path_observing(repo_path, owner, repo, |_| {})
}

/// Expose this scan's inventory result without persisting a failure across scans.
pub(crate) fn load_open_scheduler_candidates_for_repo_path_observing(
    repo_path: &Path,
    owner: &str,
    repo: &str,
    mut observe_inventory: impl FnMut(&OpenPrInventoryReadback),
) -> Result<LoadedSchedulerCandidates, String> {
    let live_error = match gwt_git::issue::fetch_scheduler_listing(owner, repo) {
        Ok(listing) => {
            let source = live_candidate_source(listing.capped);
            let cache_root = crate::issue_cache::issue_cache_root_for_repo_path(repo_path)
                .unwrap_or_else(|| crate::issue_cache::issue_cache_root_for_repo_slug(owner, repo));
            // Issue #4087: the cache fallback below and the offline
            // `issue.monitor.status` projection are only as fresh as the last
            // full refresh, and nothing else runs one on a schedule. GitHub just
            // answered the list, so the scan owns the TTL here; a refusal is
            // already a `cache_refresh_failure` ledger row and the pass goes on.
            if let Err(error) = refresh_issue_cache_for_scan_if_stale(repo_path, &cache_root) {
                if !is_readback_budget_deferral(&error) {
                    tracing::warn!(
                        cache_root = %cache_root.display(),
                        %error,
                        "issue cache full refresh failed; scanning with the live list"
                    );
                }
            }
            // Cold launch consumers reconstruct source evidence from this cache.
            // Publish the listed facts before committing their Live observation.
            cache_live_plain_issue_sources(&cache_root, &listing.issues)
                .map_err(|error| format!("Live Issue source cache: {error}"))?;
            let issue_parents = listing
                .issues
                .iter()
                .filter_map(|issue| issue.parent_number.map(|parent| (issue.number, parent)))
                .collect::<BTreeMap<_, _>>();
            let (mut issues, readiness_failures) =
                scheduler_candidates_with_readiness_and_refresh_limit(
                    Some(repo_path),
                    listing.issues,
                    &cache_root,
                    SCHEDULER_TARGETED_REFRESH_LIMIT,
                    |number| {
                        crate::issue_cache::refresh_issue_cache_entry_from_remote(
                            repo_path,
                            &cache_root,
                            number,
                        )
                    },
                );
            if owner.eq_ignore_ascii_case("akiojin") && repo.eq_ignore_ascii_case("gwt") {
                backfill_missing_issue_authors((owner, repo), &mut issues, |issue| {
                    try_refresh_scheduler_candidate(repo_path, owner, repo, issue).inspect_err(
                        |error| {
                            record_scan_failure_ledger(
                                repo_path,
                                error.stage.as_str(),
                                &error.to_string(),
                                Some(SchedulerScanContinuation::DeferredCandidates.as_str()),
                            );
                        },
                    )
                });
            }
            let prefs =
                crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(repo_path))
                    .unwrap_or_else(|error| {
                        tracing::warn!(%error, "urgent assignment cache unavailable");
                        crate::SchedulerPrefs::default()
                    });
            refresh_saved_switch_blockers(repo_path, owner, repo, &prefs, &mut issues);
            // Construct/authenticate only when a live urgent revision actually
            // needs enrichment. Retain a construction error for this scan so a
            // broken credential probe is not repeated for every urgent row.
            let mut client = None;
            let urgent_assignments = load_urgent_assignments_with(&issues, &prefs, |number| {
                if !readback_fan_out_has_budget() {
                    return Err("urgent assignment deferred to preserve launch budget".to_string());
                }
                run_budgeted_readback_stage(SchedulerScanStage::CandidateLoad, || {
                    let client = client
                        .get_or_insert_with(|| {
                            gwt_github::client::http::HttpIssueClient::from_runtime_environment(
                                owner, repo,
                            )
                        })
                        .as_ref()
                        .map_err(ToString::to_string)?;
                    client
                        .fetch_label_assignment(IssueNumber(number), "urgent")
                        .map_err(|error| error.to_string())
                })
                .map_err(|error| {
                    record_scan_failure_ledger(
                        repo_path,
                        error.stage.as_str(),
                        &error.to_string(),
                        Some(SchedulerScanContinuation::DeferredCandidates.as_str()),
                    );
                    error.to_string()
                })
            });
            let (open_pr_observations, open_pr_observed_at, linked_prs) =
                load_open_pr_launch_observations(
                    repo_path,
                    owner,
                    repo,
                    &issues,
                    &prefs,
                    &mut observe_inventory,
                );
            return Ok(LoadedSchedulerCandidates {
                issues,
                open_pr_observations,
                open_pr_observed_at,
                linked_prs,
                source,
                // Issue #4436 AC-1: the live list succeeded and every other
                // Issue's readiness was refreshed, so this pass is not a failed
                // refresh. The per-Issue reasons ride their own rows instead.
                live_error: None,
                readiness_failures,
                urgent_assignments,
                issue_parents,
            });
        }
        Err(error) => error.to_string(),
    };
    let cache_roots = [
        crate::issue_cache::issue_cache_root_for_repo_path(repo_path),
        Some(crate::issue_cache::issue_cache_root_for_repo_slug(
            owner, repo,
        )),
    ];
    let cache_results = cache_roots.iter().flatten().map(|cache_root| {
        let result = load_cached_scheduler_candidates(cache_root);
        if let Err(error) = &result {
            tracing::warn!(
                "Issues cache fallback failed for {}: {error}",
                cache_root.display()
            );
        }
        result
    });
    let mut loaded = resolve_loaded_scheduler_candidates(Err(live_error), cache_results)?;
    if let Ok(prefs) =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(repo_path))
    {
        refresh_saved_switch_blockers(repo_path, owner, repo, &prefs, &mut loaded.issues);
    }
    if owner.eq_ignore_ascii_case("akiojin") && repo.eq_ignore_ascii_case("gwt") {
        backfill_missing_issue_authors((owner, repo), &mut loaded.issues, |issue| {
            try_refresh_scheduler_candidate(repo_path, owner, repo, issue).inspect_err(|error| {
                record_scan_failure_ledger(
                    repo_path,
                    error.stage.as_str(),
                    &error.to_string(),
                    Some(SchedulerScanContinuation::DeferredCandidates.as_str()),
                );
            })
        });
    }
    loaded.readiness_failures = cached_readiness_failures(&loaded.issues, &cache_roots);
    Ok(loaded)
}

/// Legacy candidates need an authoritative author before admission, including
/// rows that the admission policy will exclude from the claim frontier.
fn backfill_missing_issue_authors<F>(
    source: (&str, &str),
    issues: &mut [SchedulerIssue],
    mut refresh: F,
) where
    F: FnMut(&SchedulerIssue) -> Result<SchedulerIssue, SchedulerScanFailure>,
{
    static CURSORS: OnceLock<Mutex<BTreeMap<(String, String), u64>>> = OnceLock::new();
    let cursors = CURSORS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let source = (source.0.to_ascii_lowercase(), source.1.to_ascii_lowercase());
    let mut remaining = issues
        .iter()
        .enumerate()
        .filter(|(_, issue)| {
            issue.state == SchedulerIssueState::Open && issue.author_login.is_none()
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    remaining.sort_unstable_by_key(|index| issues[*index].number);
    for _ in 0..SCHEDULER_TARGETED_REFRESH_LIMIT.min(remaining.len()) {
        if !readback_fan_out_has_budget() {
            break;
        }
        let index = {
            let mut cursors = cursors
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let previous = cursors.entry(source.clone()).or_default();
            let next = remaining
                .iter()
                .position(|index| issues[*index].number > *previous)
                .unwrap_or(0);
            let index = remaining.remove(next);
            // Advance only the attempted row, even on failure or unknown author.
            *previous = issues[index].number;
            index
        };
        let issue = &mut issues[index];
        match refresh(issue) {
            Ok(refreshed) => *issue = refreshed,
            Err(error) => tracing::warn!(
                issue = issue.number,
                %error,
                "original Issue author unavailable; preserving unknown provenance"
            ),
        }
    }
}

/// Issue #4087 AC-4: run the Issue cache full refresh when its TTL has
/// expired. Returns whether a refresh ran. The scan is the one consumer that
/// is always present while the Monitor is enabled, so it is the one that keeps
/// `refresh-meta.json` moving; Issues created on GitHub reach the cache (and
/// the cache-fallback inbox) within one TTL.
pub fn refresh_issue_cache_for_scan_if_stale(
    repo_path: &Path,
    cache_root: &Path,
) -> Result<bool, String> {
    if !crate::issue_cache::issue_cache_refresh_status(
        cache_root,
        crate::issue_cache::ISSUE_CACHE_TTL,
        gwt_core::timestamp::UtcTimestamp::now(),
    )
    .stale
    {
        return Ok(false);
    }
    observe_optional_readback(
        repo_path,
        "issue-cache-refresh",
        run_budgeted_readback_stage(SchedulerScanStage::CandidateLoad, || {
            crate::issue_cache::sync_issue_cache_from_remote_for_monitor(repo_path, cache_root)
        }),
    )
    .map_err(|error| error.to_string())?;
    Ok(true)
}

/// Keep cold launch consumers in step with ordinary Live rows, without
/// fetching comments or certifying a complete snapshot. SPECs retain their
/// existing targeted refresh path; the full-cache TTL is independent.
fn cache_live_plain_issue_sources(
    cache_root: &Path,
    issues: &[gwt_git::issue::Issue],
) -> Result<(), String> {
    let cache = Cache::new(cache_root.to_path_buf());
    'issues: for issue in issues
        .iter()
        .filter(|issue| !gwt_github::body::is_spec_body(issue.body.as_deref().unwrap_or_default()))
    {
        let number = IssueNumber(issue.number);
        for _ in 0..crate::issue_cache::CONTESTED_WRITE_ATTEMPTS {
            let generation = cache
                .current_generation(number)
                .map_err(|error| error.to_string())?;
            let cached = cache.load_entry(number);
            let updated_at = issue
                .updated_at
                .as_deref()
                .ok_or_else(|| format!("Issue #{number} has no listed revision"))?;
            let listed_at = gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(updated_at)
                .map_err(|error| {
                    format!("Issue #{number} has an invalid listed revision: {error}")
                })?;
            // A targeted read can be newer than a retained listing page, and so
            // can the note of an Issue closed since, which is no whole entry.
            if cache.load_meta(number).is_some_and(|meta| {
                gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&meta.updated_at)
                    .is_ok_and(|cached_at| cached_at > listed_at)
            }) {
                continue 'issues;
            }
            let snapshot = gwt_github::IssueSnapshot {
                number,
                author_login: issue.author_login.clone(),
                title: issue.title.clone(),
                body: issue.body.clone().unwrap_or_default(),
                labels: issue.labels.clone(),
                state: if issue.state.eq_ignore_ascii_case("closed") {
                    IssueState::Closed
                } else {
                    IssueState::Open
                },
                updated_at: gwt_github::UpdatedAt::new(updated_at),
                // The listing has no comment census. Preserve the existing payloads
                // and let the normal CAS write invalidate full-snapshot validation.
                comments: cached
                    .as_ref()
                    .map(|entry| entry.snapshot.comments.clone())
                    .unwrap_or_default(),
            };
            if cached
                .as_ref()
                .is_some_and(|entry| entry.snapshot == snapshot)
            {
                continue 'issues;
            }
            if cache
                .write_snapshot_if_generation(&snapshot, generation.as_ref())
                .map_err(|error| format!("Issue #{number} write failed: {error}"))?
                .is_some()
            {
                continue 'issues;
            }
        }
        return Err(format!(
            "Issue #{number} changed during Live source publication"
        ));
    }
    Ok(())
}

fn resolve_loaded_scheduler_candidates<I>(
    live_result: Result<(Vec<SchedulerIssue>, bool), String>,
    cache_results: I,
) -> Result<LoadedSchedulerCandidates, String>
where
    I: IntoIterator<Item = Result<Vec<SchedulerIssue>, String>>,
{
    match live_result {
        Ok((issues, capped)) => {
            let source = live_candidate_source(capped);
            Ok(LoadedSchedulerCandidates {
                open_pr_observations: BTreeMap::new(),
                open_pr_observed_at: None,
                linked_prs: BTreeMap::new(),
                issues,
                source,
                live_error: None,
                readiness_failures: Vec::new(),
                urgent_assignments: BTreeMap::new(),
                issue_parents: Default::default(),
            })
        }
        Err(live_error) => {
            for issues in cache_results.into_iter().flatten() {
                if !issues.is_empty() {
                    return Ok(LoadedSchedulerCandidates {
                        open_pr_observations: BTreeMap::new(),
                        open_pr_observed_at: None,
                        linked_prs: BTreeMap::new(),
                        issues,
                        source: SchedulerCandidateSource::Cache,
                        live_error: Some(live_error),
                        readiness_failures: Vec::new(),
                        urgent_assignments: BTreeMap::new(),
                        issue_parents: Default::default(),
                    });
                }
            }
            Err(live_error)
        }
    }
}

fn live_candidate_source(capped: bool) -> SchedulerCandidateSource {
    if capped {
        SchedulerCandidateSource::LiveIncomplete
    } else {
        SchedulerCandidateSource::Live
    }
}

/// Shared loader-to-state transition. Cache snapshots still follow the normal
/// candidate scan, but only Live provenance can unlock the one-shot historical
/// failure migration in the canonical core transition.
pub fn scan_loaded_scheduler_candidates(
    monitor: &mut SchedulerState,
    loaded: &LoadedSchedulerCandidates,
    repo_path: &Path,
    now: &str,
) -> SchedulerScanSummary {
    scan_loaded_scheduler_candidates_for_project_tab(monitor, loaded, repo_path, None, now)
}

/// GUI-bound variant of the shared loader transition. The project tab id is
/// optional because daemon scans have repository provenance but no GUI tab
/// identity; they still reconcile repo-absent in-flight rows on Live input.
pub fn scan_loaded_scheduler_candidates_for_project_tab(
    monitor: &mut SchedulerState,
    loaded: &LoadedSchedulerCandidates,
    repo_path: &Path,
    expected_project_tab_id: Option<&str>,
    now: &str,
) -> SchedulerScanSummary {
    if let Some(observed_at) = &loaded.open_pr_observed_at {
        monitor.reconcile_open_pr_holds(&loaded.open_pr_observations, observed_at);
    }
    monitor.require_known_authors();
    // The scan reconciles credential identity before planning claims. The
    // usage poller reads transcripts separately for usage telemetry.
    let usage_config = gwt_config::Settings::load().unwrap_or_default().usage;
    if usage_config.codex_enabled {
        if let Some(home) = gwt_core::usage::codex::codex_home() {
            if let Some(identity) = gwt_core::usage::codex::read_auth_account_identity(&home) {
                monitor.reconcile_provider_account("codex", &identity, now);
            }
        }
    }
    if usage_config.claude_account_enabled {
        if let Some(account_id) = gwt_core::usage::claude::claude_home()
            .and_then(|home| gwt_core::usage::claude::read_profile_account_identity(&home))
        {
            monitor.reconcile_provider_account("claude", &account_id, now);
        }
    }
    if loaded.source != SchedulerCandidateSource::Cache && monitor.candidate_snapshot.is_none() {
        monitor.observe_issue_parents(&loaded.issue_parents);
    }
    let summary = time_candidate_reconciliation_step("candidate-reflection", || {
        crate::scheduler::scan_scheduler_candidates_for_project_tab_with_provenance(
            monitor,
            &loaded.issues,
            loaded.source,
            repo_path,
            expected_project_tab_id,
            now,
        )
    });
    // Issue #8651 (FR-8651-2): a reconciliation past its deadline is discarded
    // by the scan, so spending more of the launch reserve on it gains nothing.
    if prelaunch_deadline_reached() {
        return summary;
    }
    for (number, assignment) in &loaded.urgent_assignments {
        let revision = loaded
            .issues
            .iter()
            .find(|issue| issue.number == *number)
            .and_then(|issue| issue.updated_at.as_deref());
        monitor.record_urgent_assignment(*number, revision, assignment);
    }
    if let Err(error) = time_candidate_reconciliation_step("agent-schedule", || {
        monitor.synchronize_agent_issue_schedule(repo_path)
    }) {
        monitor.record_scan_error(now, format!("Agent schedule refresh failed: {error}"));
    }
    if prelaunch_deadline_reached() {
        return summary;
    }
    // Issue #3964 AC-1: every scan — daemon or GUI fallback — asks the owner
    // ledger whether a generation-conflict hold still protects anything. The
    // reaper released 29 of the 45 stranded production generations and their
    // rows stayed `agent_failed` regardless, because nothing told the monitor.
    time_candidate_reconciliation_step("generation-hold", || {
        monitor.release_stranded_generation_failures(now, |issue_number| {
            match crate::cli::execution_state::owner_generation_hold_for_project(
                repo_path,
                issue_number,
            ) {
                Ok(hold) => hold,
                Err(error) => {
                    tracing::debug!(
                        issue = issue_number,
                        %error,
                        "owner generation ledger could not be read; the hold stays in place"
                    );
                    None
                }
            }
        })
    });
    time_candidate_reconciliation_step("sign-in", || {
        monitor.release_tasks_after_sign_in(now, crate::sign_in_losses::is_back)
    });
    // Issue #4436 AC-2: a readiness read that could not be completed belongs to
    // the Issue it happened on, not to the whole pass.
    monitor.record_readiness_refresh_failures(&loaded.readiness_failures);
    if let Some(error) = &loaded.live_error {
        let message = if loaded.source == SchedulerCandidateSource::Cache {
            format!("issue list failed; using cache fallback: {error}")
        } else {
            format!("issue readiness refresh failed: {error}")
        };
        monitor.record_scan_error(now, message);
    }
    summary
}

/// Issue #8651 (FR-8651-3): after a discarded reconciliation, the candidates
/// that may still authorize a claim — those whose row in this pass's Live list
/// is the revision the previous reconciliation already applied. A previous
/// `Open` alone never qualifies, and a Cache pass confirms nothing.
pub fn revision_confirmed_candidates(
    monitor: &SchedulerState,
    loaded: &LoadedSchedulerCandidates,
) -> std::collections::BTreeSet<u64> {
    if loaded.source != SchedulerCandidateSource::Live {
        return std::collections::BTreeSet::new();
    }
    loaded
        .issues
        .iter()
        .filter(|live| is_reconciled_revision(monitor, live))
        .map(|live| live.number)
        .collect()
}

fn is_reconciled_revision(monitor: &SchedulerState, live: &SchedulerIssue) -> bool {
    live.state == SchedulerIssueState::Open
        && live.updated_at.is_some()
        && monitor.inbox_item(live.number).is_some_and(|item| {
            item.issue.updated_at == live.updated_at
                && item.issue.state == live.state
                && item.issue.labels == live.labels
        })
}

/// Issue #3933 AC-2 (review follow-up): read one candidate's authoritative state
/// before the launch stage acts on a previous scan's result.
///
/// [`try_issue_completed_by_merged_pr`] decides an ordinary Issue purely from the
/// loaded row's own `state`, so a previous-result row that GitHub has since
/// closed would still read as launchable. A targeted single-issue refresh is far
/// cheaper than the issue list whose failure put the scan on this path, and an
/// unreadable state is reported as a failure rather than assumed Open.
pub fn try_refresh_scheduler_candidate(
    repo_path: &Path,
    owner: &str,
    repo: &str,
    issue: &SchedulerIssue,
) -> Result<SchedulerIssue, SchedulerScanFailure> {
    let mut refreshed =
        try_refresh_scheduler_candidate_number(repo_path, owner, repo, issue.number)?;
    refreshed.url.clone_from(&issue.url);
    Ok(refreshed)
}

fn try_refresh_scheduler_candidate_number(
    repo_path: &Path,
    owner: &str,
    repo: &str,
    issue_number: u64,
) -> Result<SchedulerIssue, SchedulerScanFailure> {
    let entry = refresh_scheduler_candidate_cache_entry(repo_path, owner, repo, issue_number)?;
    // The previous-result fallback scans this candidate again before claiming
    // it. A fresh revision must carry fresh launch prerequisites as well:
    // retaining old labels/readiness can bypass a newly added hold or missing
    // plan/tasks, while an old body feeds stale acceptance to the gate.
    let is_spec = gwt_github::body::is_spec_body(&entry.snapshot.body);
    let readiness = if is_spec && !spec_cache_entry_has_no_sections(&entry) {
        spec_cache_entry_readiness(&entry)
    } else {
        SchedulerReadiness::NotApplicable
    };
    let body = if is_spec {
        acceptance_source_text(&entry.snapshot.body, &entry.spec_body)
    } else {
        entry.snapshot.body
    };
    Ok(SchedulerIssue {
        author_login: entry.snapshot.author_login,
        number: entry.snapshot.number.0,
        title: entry.snapshot.title,
        labels: entry.snapshot.labels,
        state: match entry.snapshot.state {
            IssueState::Open => SchedulerIssueState::Open,
            IssueState::Closed => SchedulerIssueState::Closed,
        },
        body: (!body.is_empty()).then_some(body),
        url: None,
        readiness,
        updated_at: Some(entry.snapshot.updated_at.0),
    })
}

fn refresh_scheduler_candidate_cache_entry(
    repo_path: &Path,
    owner: &str,
    repo: &str,
    issue_number: u64,
) -> Result<CacheEntry, SchedulerScanFailure> {
    let cache_root = crate::issue_cache::issue_cache_root_for_repo_path(repo_path)
        .unwrap_or_else(|| crate::issue_cache::issue_cache_root_for_repo_slug(owner, repo));
    let number = IssueNumber(issue_number);
    run_budgeted_readback_stage(SchedulerScanStage::CandidateLoad, || {
        crate::issue_cache::refresh_issue_cache_entry_from_remote(repo_path, &cache_root, number)
    })?;
    Cache::new(cache_root).load_entry(number).ok_or_else(|| {
        SchedulerScanFailure::new(
            SchedulerScanStage::CandidateLoad,
            format!("issue #{issue_number} has no cache entry after a targeted refresh"),
        )
    })
}

pub(crate) fn saved_switch_blockers(prefs: &crate::SchedulerPrefs) -> BTreeSet<u64> {
    use crate::scheduler::AgentSwitchStage;
    if !prefs.enabled {
        return BTreeSet::new();
    }
    let host = crate::process::current_hostname();
    prefs
        .agent_switch_intents
        .values()
        .filter(|intent| {
            intent.source.assignment.host_id == host
                && matches!(
                    intent.stage,
                    AgentSwitchStage::Returned | AgentSwitchStage::Resuming
                )
        })
        .filter_map(|intent| intent.resume_condition.as_ref())
        .flat_map(|condition| condition.blocker_numbers.iter().copied())
        .collect()
}

fn refresh_saved_switch_blockers(
    repo_path: &Path,
    owner: &str,
    repo: &str,
    prefs: &crate::SchedulerPrefs,
    issues: &mut Vec<SchedulerIssue>,
) {
    let blockers = saved_switch_blockers(prefs);
    // Closed blockers disappear from the open listing. Read the exact Issue
    // through the existing cache refresh path even when no claim slot is free.
    // In the cache fallback an old closure cannot stand in for this read.
    issues.retain(|issue| {
        issue.state != SchedulerIssueState::Closed || !blockers.contains(&issue.number)
    });
    for number in blockers {
        if !readback_fan_out_has_budget() {
            break;
        }
        match try_refresh_scheduler_candidate_number(repo_path, owner, repo, number) {
            Ok(mut issue) => {
                if let Some(listed) = issues.iter_mut().find(|listed| listed.number == number) {
                    issue.url.clone_from(&listed.url);
                    *listed = issue;
                } else {
                    issues.push(issue);
                }
            }
            Err(error) => {
                tracing::debug!(issue = number, %error, "Saved Work dependency readback deferred")
            }
        }
    }
}

/// Checked completion probe used by scan proposal transactions.
pub fn try_issue_completed_by_merged_pr(
    owner: &str,
    repo: &str,
    issue: &SchedulerIssue,
) -> Result<bool, SchedulerScanFailure> {
    try_issue_completed_by_merged_pr_classified(owner, repo, issue)
        .map_err(SchedulerCompletionProbeFailure::into_failure)
}

/// SPEC #4093 FR-005: the linked PRs of a whole candidate set, read in one
/// bulk query per scan so the completion probe costs a constant number of
/// GraphQL calls instead of one per candidate.
///
/// Complete timelines survive a later bulk failure. Unconfirmed candidates
/// retain that failure without re-probing the entire queue one Issue at a time.
/// An Issue omitted from a successful bulk read uses the bounded single probe.
#[derive(Debug, Default)]
pub struct LinkedPrProbeBatch {
    linked: BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>,
    /// Why the bulk read failed, when it did. A refused bulk read is the
    /// candidates' refusal too: re-probing them one by one would spend the
    /// same budget again and hide GitHub's own wording behind the local gate.
    failure: Option<String>,
}

impl LinkedPrProbeBatch {
    /// Reuse complete timelines from this scan and read missing SPEC Issues in bulk.
    pub fn prefetch<'a>(
        owner: &str,
        repo: &str,
        issues: impl IntoIterator<Item = &'a SchedulerIssue>,
        linked_prs: &BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>,
    ) -> Self {
        let numbers: Vec<u64> = issues
            .into_iter()
            .filter(|issue| is_spec_candidate(issue) && spec_completion_is_possible(issue))
            .map(|issue| issue.number)
            .collect();
        Self::prefetch_with(&numbers, linked_prs, |numbers, observe| {
            fetch_linked_prs_bulk_for_monitor(owner, repo, numbers, observe)
        })
    }

    /// Injectable core of [`Self::prefetch`].
    pub fn prefetch_with<F>(
        numbers: &[u64],
        linked_prs: &BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>,
        fetch: F,
    ) -> Self
    where
        F: FnOnce(
            &[u64],
            &mut dyn FnMut(u64, &[crate::cli::LinkedPrSummary]),
        ) -> std::io::Result<BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>>,
    {
        if numbers.is_empty() {
            return Self::default();
        }
        let mut linked = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let missing: Vec<_> = numbers
            .iter()
            .filter(|number| seen.insert(**number))
            .filter_map(|number| match linked_prs.get(number) {
                Some(prs) => {
                    linked.insert(*number, prs.clone());
                    None
                }
                None => Some(*number),
            })
            .collect();
        if missing.is_empty() {
            return Self {
                linked,
                failure: None,
            };
        }
        // Issue #6746: keep the launch reserve and every completed timeline,
        // even when a later page consumes this readback's own budget.
        let fetched =
            run_budgeted_readback_stage(SchedulerScanStage::ClaimCompletionReadback, || {
                fetch(&missing, &mut |number, prs| {
                    linked.insert(number, prs.to_vec());
                })
            });
        match fetched {
            Ok(fetched) => {
                linked.extend(fetched);
                Self {
                    linked,
                    failure: None,
                }
            }
            Err(error) => {
                tracing::debug!(
                    error = %error,
                    "bulk linked-PR read failed; its candidates report that failure"
                );
                Self {
                    linked,
                    failure: Some(error.to_string()),
                }
            }
        }
    }

    /// The missing timelines' bulk failure; already complete timelines remain available.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Whether the batch answers `issue`, and how.
    pub fn completed(&self, issue: &SchedulerIssue) -> Option<bool> {
        if !is_spec_candidate(issue) {
            return Some(issue.state == SchedulerIssueState::Closed);
        }
        if !spec_completion_is_possible(issue) {
            return Some(false);
        }
        self.linked
            .get(&issue.number)
            .map(|prs| linked_pr_completion_is_fresh_for_issue(issue, prs))
    }

    /// How many candidates the batch holds.
    pub fn len(&self) -> usize {
        self.linked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.linked.is_empty()
    }
}

fn is_spec_candidate(issue: &SchedulerIssue) -> bool {
    gwt_github::body::is_spec_body(issue.body.as_deref().unwrap_or_default())
}

fn spec_completion_is_possible(issue: &SchedulerIssue) -> bool {
    issue.readiness == SchedulerReadiness::ReadyWithCompletedTasks
        && issue
            .updated_at
            .as_deref()
            .and_then(|value| gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(value).ok())
            .is_some()
}

/// [`try_issue_completed_by_merged_pr`] answered from `batch` when it holds
/// the issue, otherwise by the single-issue probe.
pub fn try_issue_completed_by_merged_pr_with(
    owner: &str,
    repo: &str,
    issue: &SchedulerIssue,
    batch: Option<&LinkedPrProbeBatch>,
) -> Result<bool, SchedulerScanFailure> {
    try_issue_completed_by_merged_pr_classified_with(owner, repo, issue, batch)
        .map_err(SchedulerCompletionProbeFailure::into_failure)
}

/// [`try_issue_completed_by_merged_pr_classified`] answered from `batch`
/// when it holds the issue, otherwise by the single-issue probe.
pub fn try_issue_completed_by_merged_pr_classified_with(
    owner: &str,
    repo: &str,
    issue: &SchedulerIssue,
    batch: Option<&LinkedPrProbeBatch>,
) -> Result<bool, SchedulerCompletionProbeFailure> {
    ensure_scan_deadline(SchedulerScanStage::ClaimCompletionReadback)
        .map_err(SchedulerCompletionProbeFailure::Deadline)?;
    if let Some(batch) = batch {
        if let Some(completed) = batch.completed(issue) {
            return Ok(completed);
        }
        if let Some(failure) = batch.failure().filter(|_| is_spec_candidate(issue)) {
            return Err(SchedulerCompletionProbeFailure::Operation(
                SchedulerScanFailure::new(
                    SchedulerScanStage::ClaimCompletionReadback,
                    failure.to_string(),
                ),
            ));
        }
    }
    try_issue_completed_by_merged_pr_classified(owner, repo, issue)
}

/// Issue #3528 (SPEC #3200 FR-059): how a completion probe failed. The two
/// arms carry different contracts — an expired observation deadline is
/// fail-closed for the whole claim proposal, an ordinary readback error keeps
/// #3165's fail-open compatibility — so a caller must be able to tell them
/// apart without parsing the failure text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchedulerCompletionProbeFailure {
    /// The observation deadline expired before or right after the readback.
    Deadline(SchedulerScanFailure),
    /// The readback itself failed while the deadline was still valid.
    Operation(SchedulerScanFailure),
}

/// A bounded readback or quota refusal defers its candidate, preserving the
/// scan's independent launch progress. The outer deadline remains authoritative.
pub fn completion_probe_should_defer(failure: &SchedulerScanFailure) -> bool {
    is_rate_limit_failure(&failure.detail)
        || failure
            .detail
            .contains(gwt_core::operation_deadline::DEADLINE_EXPIRED_MARKER)
        || failure
            .detail
            .contains("scan budget reserved for the launch stage")
}

impl SchedulerCompletionProbeFailure {
    pub fn into_failure(self) -> SchedulerScanFailure {
        match self {
            Self::Deadline(failure) | Self::Operation(failure) => failure,
        }
    }
}

/// [`try_issue_completed_by_merged_pr`] with the deadline expiry told apart
/// from an ordinary readback failure.
pub fn try_issue_completed_by_merged_pr_classified(
    owner: &str,
    repo: &str,
    issue: &SchedulerIssue,
) -> Result<bool, SchedulerCompletionProbeFailure> {
    let is_spec = gwt_github::body::is_spec_body(issue.body.as_deref().unwrap_or_default());
    if !is_spec {
        return Ok(issue.state == SchedulerIssueState::Closed);
    }
    let stage = SchedulerScanStage::ClaimCompletionReadback;
    ensure_scan_deadline(stage).map_err(SchedulerCompletionProbeFailure::Deadline)?;
    if !spec_completion_is_possible(issue) {
        return Ok(false);
    }
    let prs = run_budgeted_readback_stage(stage, || {
        fetch_linked_prs_for_monitor(owner, repo, issue.number)
    })
    .map_err(SchedulerCompletionProbeFailure::Operation)?;
    ensure_scan_deadline(stage).map_err(SchedulerCompletionProbeFailure::Deadline)?;
    Ok(linked_pr_completion_is_fresh_for_issue(issue, &prs))
}

pub fn linked_pr_completion_is_fresh_for_issue(
    issue: &SchedulerIssue,
    prs: &[crate::cli::LinkedPrSummary],
) -> bool {
    let is_spec = gwt_github::body::is_spec_body(issue.body.as_deref().unwrap_or_default());
    if !is_spec {
        return issue.state == SchedulerIssueState::Closed;
    }
    if !spec_completion_is_possible(issue) {
        return false;
    }
    let closing_merged = prs
        .iter()
        .filter(|pr| pr.will_close_target && pr.state.eq_ignore_ascii_case("merged"));
    closing_merged.into_iter().next().is_some()
}

/// Reconcile work branches that have merged, freeing the slot and delegating
/// Issue-wide completion vs requeue to the domain policy. Returns query
/// failures so the scan owner can surface them after its final state rebase.
///
/// Two entrances, one query. The tracked one matches `active_launched_branches`
/// and is the ordinary path. The untracked one (Issue #3645 AC-3/AC-4) exists
/// because emptying `launched_issues` — the repair the 2026-08-17 outage
/// required — makes every launch that was in flight invisible to the first: the
/// work merges, nothing records it, and the Issue stays a relaunch candidate
/// forever. Candidates there are nominated locally from the merged-branch list
/// and confirmed by [`try_issue_completed_by_merged_pr`]. Ordinary Open rows
/// never become terminal through this path; complete SPECs retain their linked
/// PR gate. Bounding the probe to branch matches keeps it off the whole queue.
pub fn reconcile_scheduler_merges(
    monitor: &mut SchedulerState,
    repo_path: &Path,
    owner: &str,
    repo: &str,
    linked_prs: &BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>,
) -> gwt_core::Result<SchedulerMergeReconciliation> {
    if monitor.active_launched_branches().is_empty()
        && !monitor.has_open_launch_plan_candidates()
        && !monitor.has_merged_issue_settlement_prospects()
    {
        return Ok(SchedulerMergeReconciliation::default());
    }
    let merged_prs = gwt_git::pr_status::fetch_merged_pr_deliveries_for_monitor(repo_path)?;
    let merged_branches = merged_prs.branches;
    let deliveries = merged_prs
        .deliveries
        .into_iter()
        .map(|(branch, delivery)| {
            (
                branch,
                crate::MergedIssueDelivery {
                    pr_number: delivery.number,
                    merge_sha: delivery.merge_sha,
                    head_sha: delivery.head_sha,
                    merged_at: delivery.merged_at,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    // Issue #4477 AC-1: stamp the delivery onto the rows it belongs to before
    // anything acts on it, so `recoverable_merged` reports a delivered Issue
    // that is still Open even when nothing settles it this scan.
    monitor.record_merged_deliveries(&deliveries);
    // Without the bulk read of the Issues, what is known of a merge is here.
    let own: Vec<_> = monitor
        .active_launched_branches()
        .into_iter()
        .filter(|(number, _)| {
            monitor.autonomous_mode() && monitor.autonomous_record(*number).is_some()
        })
        .filter_map(|(issue_number, branch)| {
            let delivery = deliveries.get(&branch)?;
            Some(crate::work_results::endings::SeenMerge {
                issue_number,
                pr_number: delivery.pr_number,
                merged_at: delivery.merged_at.clone(),
            })
        })
        .collect();
    crate::work_results::endings::merges_seen(repo_path, &own);
    let mut merged = monitor.reconcile_merged_branches(&merged_branches);
    if !merged.is_empty() {
        tracing::info!(
            issues = ?merged,
            "Issues reconciled merged work deliveries and freed active slots"
        );
    }

    let untracked = monitor.untracked_merged_branch_candidates(&merged_branches);
    // SPEC #4093 FR-005: one bulk read for every nominated candidate.
    let batch = LinkedPrProbeBatch::prefetch(owner, repo, untracked.iter(), linked_prs);
    let mut batch_failure_recorded = false;
    for issue in untracked {
        let issue_number = issue.number;
        // A probe failure keeps the issue launchable, matching the claim-path
        // policy: an unreachable GitHub must never mint a terminal completion.
        match try_issue_completed_by_merged_pr_with(owner, repo, &issue, Some(&batch)) {
            Ok(true) => {
                if monitor.record_untracked_completion(issue_number) {
                    tracing::info!(
                        issue = issue_number,
                        "Issues recovered a completion its launch tracking had lost"
                    );
                    merged.push(issue_number);
                }
            }
            Ok(false) => {}
            Err(error) => {
                record_untracked_completion_failure(
                    repo_path,
                    &error,
                    &batch,
                    &mut batch_failure_recorded,
                );
                tracing::warn!(
                    issue = issue_number,
                    error = %error,
                    "Issues untracked completion probe failed; issue stays launchable"
                );
            }
        }
    }
    Ok(SchedulerMergeReconciliation { merged, deliveries })
}

/// Record a failed bulk operation once; independent probes retain their events.
fn record_untracked_completion_failure(
    repo_path: &Path,
    error: &SchedulerScanFailure,
    batch: &LinkedPrProbeBatch,
    batch_failure_recorded: &mut bool,
) {
    if batch.failure().is_some() {
        if *batch_failure_recorded {
            return;
        }
        *batch_failure_recorded = true;
    }
    record_scan_failure_ledger(
        repo_path,
        error.stage.as_str(),
        &error.to_string(),
        Some(SchedulerScanContinuation::DeferredCandidates.as_str()),
    );
}

/// Result of one merged-branch reconciliation: the Issues whose slots were
/// freed plus, keyed by head branch, the latest merged delivery the same
/// query returned (Issue #3917).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchedulerMergeReconciliation {
    pub merged: Vec<u64>,
    pub deliveries: BTreeMap<String, crate::MergedIssueDelivery>,
}

/// Delete the remote `work/issue-*` branches whose delivery this scan just
/// confirmed (Issue #3970 AC-1).
///
/// The trigger is a *new* reconciliation, not the merged-PR list: that list
/// keeps naming branches long after their heads are gone, so pruning off it
/// every scan would push hundreds of no-op deletions forever. Gating on
/// `reconciliation.merged` makes the pass cost nothing on an ordinary scan and
/// run exactly when a delivery lands.
///
/// The pass then sweeps every `work/issue-*` branch the remote still has, not
/// only the one that just merged, so a backlog that accumulated before this
/// existed drains through the same safe rules instead of needing a separate
/// migration.
pub fn prune_delivered_work_branches(
    repo_path: &Path,
    base_branch: &str,
    reconciliation: &SchedulerMergeReconciliation,
) -> gwt_git::merged_branch_prune::PruneReport {
    if reconciliation.merged.is_empty() {
        return gwt_git::merged_branch_prune::PruneReport::default();
    }
    let report = run_budgeted_readback_stage(SchedulerScanStage::BranchPrune, || {
        Ok::<_, String>(prune_delivered_work_branches_observed(
            repo_path,
            base_branch,
            reconciliation,
        ))
    })
    .unwrap_or_else(|error| gwt_git::merged_branch_prune::PruneReport {
        skipped_reason: Some(error.to_string()),
        ..Default::default()
    });
    record_branch_prune_failures(repo_path, &report);
    report
}

fn record_branch_prune_failures(
    repo_path: &Path,
    report: &gwt_git::merged_branch_prune::PruneReport,
) {
    for message in report.skipped_reason.iter().cloned().chain(
        report
            .execution
            .failed
            .iter()
            .map(|failure| format!("{}: {}", failure.branch, failure.reason)),
    ) {
        record_scan_failure_ledger(
            repo_path,
            SchedulerScanStage::BranchPrune.as_str(),
            &message,
            Some(SchedulerScanContinuation::StaleReadback.as_str()),
        );
    }
}

fn prune_delivered_work_branches_observed(
    repo_path: &Path,
    base_branch: &str,
    reconciliation: &SchedulerMergeReconciliation,
) -> gwt_git::merged_branch_prune::PruneReport {
    let mut report = gwt_git::merged_branch_prune::PruneReport::default();
    // Mirrors the gh command root: a workspace home resolves to its child bare
    // repo, anything else runs where the caller pointed us.
    let git_root = gwt_git::worktree::main_worktree_root(repo_path)
        .unwrap_or_else(|_| repo_path.to_path_buf());
    let repo_path = git_root.as_path();
    if let Err(error) = gwt_git::merged_branch_prune::refresh_remote_refs(repo_path) {
        report.skipped_reason = Some(format!("git fetch origin --prune failed: {error}"));
        return report;
    }
    let branches = match gwt_git::merged_branch_prune::list_remote_work_branches(repo_path) {
        Ok(branches) => branches,
        Err(error) => {
            report.skipped_reason = Some(format!("git ls-remote failed: {error}"));
            return report;
        }
    };
    // The merged-PR inventory this scan already paid for is reused, so the
    // prune adds one `gh` call (the open-PR inventory), not two.
    let merged = reconciliation
        .deliveries
        .iter()
        .map(|(branch, delivery)| (branch.clone(), delivery.pr_number))
        .collect::<BTreeMap<_, _>>();
    let mut environment =
        gwt_git::merged_branch_prune::GitPruneEnvironment::new(repo_path, base_branch)
            .with_merged_prs(merged);
    prune_what_nobody_keeps(repo_path, &mut environment, reconciliation, branches)
}

/// `branches` is what GitHub had before this reads what the user keeps: a
/// branch is on record before it is put back, so this sees each one in the list.
fn prune_what_nobody_keeps<E: gwt_git::merged_branch_prune::PruneEnvironment>(
    repo_path: &Path,
    environment: &mut E,
    reconciliation: &SchedulerMergeReconciliation,
    mut branches: Vec<String>,
) -> gwt_git::merged_branch_prune::PruneReport {
    let kept = crate::worktree::protected_by_settings().and_then(|protected| {
        let held = gwt_core::retained_branch::hold(repo_path).map_err(|error| error.to_string())?;
        Ok((protected, held))
    });
    let (protected, held) = match kept {
        Ok(kept) => kept,
        Err(error) => {
            return gwt_git::merged_branch_prune::PruneReport {
                skipped_reason: Some(error),
                ..Default::default()
            }
        }
    };
    branches.retain(|branch| !protected.contains(branch) && !held.retained().contains_key(branch));
    let report = prune_delivered_work_branches_with(environment, reconciliation, &branches);
    drop(held);
    report
}

/// Injectable core of [`prune_delivered_work_branches`].
pub fn prune_delivered_work_branches_with<E: gwt_git::merged_branch_prune::PruneEnvironment>(
    env: &mut E,
    reconciliation: &SchedulerMergeReconciliation,
    remote_branches: &[String],
) -> gwt_git::merged_branch_prune::PruneReport {
    if reconciliation.merged.is_empty() {
        return gwt_git::merged_branch_prune::PruneReport::default();
    }
    gwt_git::merged_branch_prune::prune_merged_branches(env, remote_branches, false)
}

/// Issue #3917: propose settling every delivered Issue whose work branch
/// merged. Side-effect free like the rest of the scan: it only prepares
/// `SettleMergedIssue` effects for the durable executor. Unchecked criteria
/// always keep the Issue open. Returns the Issue numbers proposed this scan.
pub fn propose_merged_issue_settlements(
    monitor: &mut SchedulerState,
    deliveries: &BTreeMap<String, crate::MergedIssueDelivery>,
    project_root: &Path,
) -> Vec<u64> {
    if !monitor.config.enabled || deliveries.is_empty() {
        return Vec::new();
    }
    monitor.refresh_newly_certified_issues(project_root);
    let auto_close = monitor.auto_close_merged_issues_enabled();
    let mut proposed = Vec::new();
    for (issue, delivery) in monitor.merged_issue_settlement_candidates(deliveries) {
        let issue_number = issue.number;
        let Some(action) = crate::decide_merged_issue_settlement(&issue, auto_close) else {
            continue;
        };
        if monitor.propose_merged_issue_settlement(issue_number, &delivery, action) {
            proposed.push(issue_number);
        }
    }
    proposed
}

/// The branch autonomous work starts from and merges into, resolved within the
/// scan's deadline. It is the answer of `gwt_git::integration_base_branch`, so
/// a start is checked against the branch the work is delivered to.
///
/// The scan deadline is the only condition that may abort the caller here. A
/// repository whose remote refs are not known yet (a bare `git init` under a
/// workspace home, for example) is a normal state, not a scan failure.
/// Treating it as one disabled the whole autonomous progress loop before it
/// could reach `gh` (Issue #3348).
pub fn try_resolve_default_base_branch(repo_path: &Path) -> Result<String, SchedulerScanFailure> {
    ensure_scan_deadline(SchedulerScanStage::DefaultBaseBranch)?;
    // Mirrors the gh command root: a workspace home resolves to its child bare
    // repo, anything else runs where the caller pointed us.
    let git_root = gwt_git::worktree::main_worktree_root(repo_path)
        .unwrap_or_else(|_| repo_path.to_path_buf());
    if let Some(chosen) = gwt_git::chosen_base_branch(&git_root) {
        return Ok(chosen);
    }
    let hub = gwt_core::process_console::global();
    let output = gwt_core::process_console::spawn_logged_blocking(
        &hub,
        gwt_core::process_console::ProcessKind::Git,
        "git",
        &gwt_git::INTEGRATION_BASE_REFS,
        gwt_core::process_console::SpawnOptions::new("git for-each-ref integration base")
            .current_dir(&git_root),
    );
    if let Err(error) = &output {
        if error.kind() == std::io::ErrorKind::TimedOut {
            return Err(SchedulerScanFailure::new(
                SchedulerScanStage::DefaultBaseBranch,
                format!("reading the integration base exceeded the scan deadline: {error}"),
            ));
        }
    }
    ensure_scan_deadline(SchedulerScanStage::DefaultBaseBranch)?;
    let refs = output
        .ok()
        .filter(|output| output.success())
        .map(|output| output.stdout)
        .unwrap_or_default();
    Ok(gwt_git::integration_base_from_refs(&refs))
}

/// The default base branch of one scan: resolved by the first stage that needs
/// it and reused by the later ones, so a scan spawns `git` for it only once.
pub(crate) type ScanDefaultBaseBranch = std::cell::OnceCell<String>;

fn scan_default_base_branch<'a>(
    resolved: &'a ScanDefaultBaseBranch,
    repo_path: &Path,
) -> Result<&'a str, SchedulerScanFailure> {
    if let Some(branch) = resolved.get() {
        // Reuse skips the spawn, never the stage's deadline check.
        ensure_scan_deadline(SchedulerScanStage::DefaultBaseBranch)?;
        return Ok(branch);
    }
    let branch = try_resolve_default_base_branch(repo_path)?;
    Ok(resolved.get_or_init(|| branch))
}

/// SPEC #3200 T-041: apply the pre-launch autonomous eligibility gate to every
/// two-stage candidate before the scan claims/launches them. For each candidate
/// it fetches the base-branch protection and runs
/// [`SchedulerState::prepare_autonomous_candidate`], which escalates
/// ineligible issues to `NeedsHuman` (removing them from the launch queue) and
/// captures the acceptance snapshot + `Implementing` phase for eligible ones.
/// A no-op unless autonomous mode is on (default OFF preserves SPEC #3165).
pub fn apply_autonomous_eligibility(
    monitor: &mut SchedulerState,
    issues: &[SchedulerIssue],
    repo_slug: &str,
    repo_path: &Path,
    now: &str,
) {
    if let Err(error) = try_apply_autonomous_eligibility(
        monitor,
        issues,
        repo_slug,
        repo_path,
        now,
        &ScanDefaultBaseBranch::new(),
    ) {
        tracing::warn!(error = %error, "Issues autonomous eligibility scan failed");
    }
}

pub fn try_apply_autonomous_eligibility(
    monitor: &mut SchedulerState,
    issues: &[SchedulerIssue],
    repo_slug: &str,
    repo_path: &Path,
    now: &str,
    default_base_branch: &ScanDefaultBaseBranch,
) -> Result<Vec<SchedulerScanDegradation>, SchedulerScanFailure> {
    if !monitor.config.enabled || !monitor.autonomous_mode() {
        return Ok(Vec::new());
    }
    // Only fetch branch protection for candidates whose transient-retry backoff
    // window has elapsed (retry_ready) — a backed-off issue is skipped this scan
    // without a network call (SPEC #3200 T-043/FR-029).
    let candidates = autonomous_eligibility_candidates(monitor, issues, now);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let base_branch = scan_default_base_branch(default_base_branch, repo_path)?.to_string();
    // Issue #3933 AC-2: an unreadable protection snapshot is not a reason to
    // throw the pass away. Every candidate keeps the eligibility decision the
    // last successful scan gave it, and the launch stage still runs — inventing
    // a decision from an absent snapshot is the one thing that stays forbidden.
    let protection = match run_scan_stage(SchedulerScanStage::BranchProtection, || {
        fetch_branch_protection_for_monitor(repo_path, repo_slug, &base_branch)
    }) {
        Ok(protection) => protection,
        Err(failure) => {
            return Ok(vec![SchedulerScanDegradation::new(
                failure,
                Some(base_branch),
                SchedulerScanContinuation::PreviousCandidates,
            )]);
        }
    };
    for issue in candidates {
        let _ = monitor.prepare_autonomous_candidate(issue, &protection, now);
    }
    Ok(Vec::new())
}

fn autonomous_eligibility_candidates<'a>(
    monitor: &SchedulerState,
    issues: &'a [SchedulerIssue],
    now: &str,
) -> Vec<&'a SchedulerIssue> {
    issues
        .iter()
        .filter(|issue| monitor.is_autonomous_two_stage_candidate(issue))
        .filter(|issue| !monitor.open_pr_launch_held(issue.number))
        .filter(|issue| {
            monitor
                .inbox_item(issue.number)
                .is_some_and(|item| item.state == MonitorInboxState::Queued)
        })
        .filter(|issue| monitor.retry_ready_for_saved_profile(issue.number, now))
        .collect()
}

/// SPEC #3200 Option A (daemon-direct + token): advance every in-flight
/// autonomous issue one step through the loop, using freshly-fetched signals.
///
/// - **Implementing** → detect the implementation agent's open PR; on discovery
///   bind it (`begin_review`) and emit a `review_dispatch` so the GUI spawns the
///   independent review agent.
/// - **Reviewing** → once the verdict has arrived, assemble the strong-gate
///   inputs and route: `Deliver` starts the merge watch, `WaitForCi`
///   waits.
/// - **Delivering** → watch for the merge; on merge verify `merged_sha ==
///   reviewed_sha` (TOCTOU layer-4) before completing, else escalate. An
///   unmerged PR that was closed, went conflicting / behind, or outlived
///   `merge_watch_timeout_secs` leaves Delivering (Issue #4726).
///
/// No-op unless autonomous mode is on. Review-dispatch requests are queued on the
/// monitor ([`SchedulerState::take_pending_review_dispatches`]) for the GUI to
/// spawn the review agents.
pub fn advance_autonomous_in_flight(
    monitor: &mut SchedulerState,
    issues: &[SchedulerIssue],
    repo_slug: &str,
    repo_path: &Path,
    daemon_secret: &[u8],
    now: &str,
) {
    if let Err(error) =
        try_advance_autonomous_in_flight(monitor, issues, repo_slug, repo_path, daemon_secret, now)
    {
        tracing::warn!(error = %error, "Issues autonomous progress scan failed");
    }
}

pub fn try_advance_autonomous_in_flight(
    monitor: &mut SchedulerState,
    issues: &[SchedulerIssue],
    repo_slug: &str,
    repo_path: &Path,
    daemon_secret: &[u8],
    now: &str,
) -> Result<Vec<SchedulerScanDegradation>, SchedulerScanFailure> {
    try_advance_autonomous_in_flight_with_inventory(
        monitor,
        issues,
        repo_slug,
        repo_path,
        daemon_secret,
        now,
        None,
        &ScanDefaultBaseBranch::new(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn try_advance_autonomous_in_flight_with_inventory(
    monitor: &mut SchedulerState,
    issues: &[SchedulerIssue],
    repo_slug: &str,
    repo_path: &Path,
    daemon_secret: &[u8],
    now: &str,
    previously_read: Option<&OpenPrInventoryReadback>,
    default_base_branch: &ScanDefaultBaseBranch,
) -> Result<Vec<SchedulerScanDegradation>, SchedulerScanFailure> {
    if !monitor.config.enabled || !monitor.autonomous_mode() {
        return Ok(Vec::new());
    }
    let base_branch = scan_default_base_branch(default_base_branch, repo_path)?.to_string();
    let mut degradations = Vec::new();
    let in_flight = monitor.autonomous_in_flight_issues();
    // Issue #3963 AC-2: the open-PR readback is ONE inventory per scan. The
    // eligibility gate marks every eligible queued candidate Implementing before
    // it is launched, so the in-flight set is queue-sized, not slot-sized, and a
    // `gh pr list --head` per candidate grew with the queue until the fan-out
    // could not finish inside any scan budget.
    let open_prs = read_open_pr_inventory(
        monitor,
        &in_flight,
        repo_path,
        &mut degradations,
        previously_read,
    );
    for issue_number in in_flight {
        if let Some(issue) = issues.iter().find(|issue| issue.number == issue_number) {
            let body = issue.body.as_deref().unwrap_or_default();
            monitor.note_criteria_change(issue_number, body, now);
        }
        // The branch this candidate's readbacks are about, named up front so a
        // failure can say which one went unknown even when it failed before the
        // phase arm resolved it (Issue #3933 AC-4).
        let target = autonomous_readback_target(monitor, issue_number);
        // Issue #3933: the fan-out is bounded by the scan budget, not by the
        // first slow call. Once too little is left to also run the launch
        // stage, the remaining candidates stay unknown rather than starving the
        // launch that fills free agent slots.
        if !readback_fan_out_has_budget() {
            degradations.push(SchedulerScanDegradation {
                stage: SchedulerScanStage::OpenPrReadback,
                target,
                continuation: SchedulerScanContinuation::StaleReadback,
                detail: "scan budget reserved for the launch stage".to_string(),
            });
            continue;
        }
        // Issue #3933 AC-1: one candidate's failed readback degrades that
        // candidate alone. Its record is left exactly as the last successful
        // scan wrote it, and the loop moves on to the next candidate.
        if let Err(failure) = advance_one_autonomous_issue(
            monitor,
            issues,
            repo_slug,
            repo_path,
            &base_branch,
            open_prs.as_ref(),
            daemon_secret,
            issue_number,
            now,
        ) {
            tracing::warn!(
                issue = issue_number,
                stage = %failure.stage,
                error = %failure.detail,
                "Issues readback degraded; keeping the previous value"
            );
            degradations.push(SchedulerScanDegradation::new(
                failure,
                target,
                SchedulerScanContinuation::StaleReadback,
            ));
        }
    }
    Ok(degradations)
}

/// The launch branch a candidate's readbacks address, falling back to the issue
/// itself when no launch plan has been recorded yet.
fn autonomous_readback_target(monitor: &SchedulerState, issue_number: u64) -> Option<String> {
    Some(
        monitor
            .inbox_item(issue_number)
            .and_then(|item| item.launch_plan.as_ref())
            .map(|plan| plan.branch_name.clone())
            .unwrap_or_else(|| format!("issue #{issue_number}")),
    )
}

/// Issue #3963 AC-2/AC-3: the one open-PR inventory a scan reads for its
/// Implementing candidates, keyed by head branch.
///
/// `None` when no candidate needs it or the readback degraded. A degraded
/// inventory is recorded once, naming how many candidates it left unknown; the
/// Implementing arm then leaves every one of them on the phase the last
/// successful scan gave it, and the launch stage still runs.
fn read_open_pr_inventory(
    monitor: &SchedulerState,
    in_flight: &[u64],
    repo_path: &Path,
    degradations: &mut Vec<SchedulerScanDegradation>,
    previously_read: Option<&OpenPrInventoryReadback>,
) -> Option<gwt_git::pr_status::OpenPrInventory> {
    let implementing = in_flight
        .iter()
        .filter(|issue_number| {
            monitor
                .autonomous_record(**issue_number)
                .is_some_and(|record| {
                    matches!(
                        record.phase,
                        crate::AutonomousPhase::Idle | crate::AutonomousPhase::Implementing
                    )
                })
        })
        .count();
    if implementing == 0 {
        // Issue #7697: a review in flight only needs the inventory for its
        // merge hold, so it reuses the one this scan already read and never
        // costs a request of its own.
        return previously_read.and_then(|inventory| inventory.as_ref().ok().cloned());
    }
    let target = Some(if implementing == 1 {
        "1 implementing candidate".to_string()
    } else {
        format!("{implementing} implementing candidates")
    });
    let inventory = if let Some(result) = previously_read {
        result.clone()
    } else {
        if !readback_fan_out_has_budget() {
            degradations.push(SchedulerScanDegradation {
                stage: SchedulerScanStage::OpenPrReadback,
                target,
                continuation: SchedulerScanContinuation::StaleReadback,
                detail: "scan budget reserved for the launch stage".to_string(),
            });
            return None;
        }
        run_budgeted_readback_stage(SchedulerScanStage::OpenPrReadback, || {
            gwt_git::pr_status::try_fetch_open_pr_inventory_for_monitor(repo_path)
        })
    };
    match inventory {
        Ok(index) => Some(index),
        Err(failure) => {
            tracing::warn!(
                stage = %failure.stage,
                error = %failure.detail,
                implementing,
                "Issues open-PR inventory degraded; keeping the previous phases"
            );
            degradations.push(SchedulerScanDegradation::new(
                failure,
                target,
                SchedulerScanContinuation::StaleReadback,
            ));
            None
        }
    }
}

// Returns true when the gate must wait for the one allowed CI retry.
fn prepare_failed_ci_reruns(
    monitor: &mut SchedulerState,
    issue_number: u64,
    targets: &[crate::scheduler_ci::CiRerunTarget],
    now: &str,
    mut retry_state: impl FnMut(
        &crate::scheduler_ci::CiRerunTarget,
        bool,
    ) -> Result<crate::scheduler_ci::CiRetryState, String>,
) -> bool {
    use crate::scheduler_ci::CiRetryState;
    let mut waiting = false;
    for target in targets {
        let id = target.effect_id();
        if monitor
            .pending_effects()
            .iter()
            .any(|effect| effect.effect_id == id)
        {
            waiting = true;
            continue;
        }
        let consumed = monitor.ci_rerun_consumed(&id);
        match retry_state(target, consumed) {
            Ok(CiRetryState::Ready) if !consumed => {
                waiting |= monitor.prepare_effect(crate::PendingSchedulerEffect::prepared(
                    id,
                    monitor.effect_authority_epoch(),
                    crate::SchedulerEffectPayload::RerunFailedCi {
                        issue_number,
                        target: target.clone(),
                    },
                ));
            }
            Ok(CiRetryState::Failed) => {}
            Ok(CiRetryState::Pending) => waiting = true,
            Ok(CiRetryState::Ready) | Err(_) if consumed => {
                waiting = true;
                monitor.request_autonomous_steering(issue_number,
                    format!("CI run {} retry submission is consumed; awaiting GitHub readback, no duplicate will be sent", target.run_id), now);
            }
            Err(reason) => {
                waiting = true;
                monitor.request_autonomous_steering(
                    issue_number,
                    format!("CI retry readback unavailable: {reason}"),
                    now,
                );
            }
            Ok(CiRetryState::Ready) => unreachable!("unconsumed ready runs are handled above"),
        }
    }
    waiting
}

fn unread_acceptance_criteria(issue_number: u64) -> SchedulerScanFailure {
    SchedulerScanFailure::new(
        SchedulerScanStage::CandidateLoad,
        format!("issue #{issue_number}: its acceptance criteria could not be read"),
    )
}

/// The Issue a review or its gate is judged by, with the criteria it carries
/// now.
///
/// Issue #7697 AC-7 / #8912: the working-set scan drops the row of an Issue
/// whose revision just changed, and a row can lack the comment-resident SPEC
/// sections. Neither says that the criteria changed, so such an Issue is read
/// by number. Criteria that stay missing although the launch recorded some are
/// a failed read: the caller keeps the record as it is and the next scan
/// retries.
fn autonomous_issue_with_criteria(
    issues: &[SchedulerIssue],
    repo_slug: &str,
    repo_path: &Path,
    record: &crate::AutonomousIssueRecord,
) -> Result<SchedulerIssue, SchedulerScanFailure> {
    let issue_number = record.issue_number;
    let expected = record
        .acceptance_snapshot
        .as_ref()
        .is_some_and(|snapshot| !snapshot.ids.is_empty());
    let readable = |issue: &SchedulerIssue| {
        !expected
            || !crate::scheduler_gate::classify_acceptance_criteria(
                issue.body.as_deref().unwrap_or_default(),
            )
            .ids
            .is_empty()
    };
    if let Some(issue) = issues
        .iter()
        .find(|issue| issue.number == issue_number)
        .filter(|issue| readable(issue))
    {
        return Ok(issue.clone());
    }
    let (owner, repo) = repo_slug.split_once('/').unwrap_or_default();
    let issue = try_refresh_scheduler_candidate_number(repo_path, owner, repo, issue_number)?;
    if !readable(&issue) {
        return Err(unread_acceptance_criteria(issue_number));
    }
    Ok(issue)
}

/// FR-091: what the review of a primary must also cover, one entry for each
/// bundled Issue. An Issue that cannot be read holds the review back, because
/// a verdict without it would merge work nobody judged.
fn bundled_reviews(
    members: &[u64],
    issues: &[SchedulerIssue],
    repo_slug: &str,
    repo_path: &Path,
) -> Result<Vec<crate::BundledReview>, SchedulerScanFailure> {
    let readable =
        |issue: &SchedulerIssue| !issue.body.as_deref().unwrap_or_default().trim().is_empty();
    let mut reviews = Vec::new();
    for &number in members {
        let known = issues
            .iter()
            .find(|issue| issue.number == number)
            .filter(|issue| readable(issue));
        let review = match known {
            Some(issue) => crate::BundledReview::of(issue),
            None => {
                let (owner, repo) = repo_slug.split_once('/').unwrap_or_default();
                let issue = try_refresh_scheduler_candidate_number(repo_path, owner, repo, number)?;
                if !readable(&issue) {
                    return Err(unread_acceptance_criteria(number));
                }
                crate::BundledReview::of(&issue)
            }
        };
        reviews.extend(review);
    }
    Ok(reviews)
}

/// FR-181: the pull request the review of one Issue is about.
fn review_target_in(
    repo_path: &Path,
    repo_slug: &str,
    asked: &crate::scheduler_review_target::Asked<'_>,
    open_prs: &gwt_git::pr_status::OpenPrInventory,
) -> Result<ReviewTarget, SchedulerScanFailure> {
    ReviewTargets::read(repo_path, repo_slug)
        .resolve(asked, open_prs)
        .map_err(|error| SchedulerScanFailure::new(SchedulerScanStage::OpenPrReadback, error))
}

/// FR-181 (3): whether the owner now delivers through another pull request
/// than the reviewed one.
fn review_was_replaced(
    monitor: &SchedulerState,
    record: &crate::AutonomousIssueRecord,
    repo_path: &Path,
    repo_slug: &str,
    open_prs: Option<&gwt_git::pr_status::OpenPrInventory>,
) -> bool {
    let (Some(pr), Some(open_prs)) = (record.pr_number, open_prs) else {
        return false;
    };
    let branch = monitor.work_branch(record.issue_number);
    ReviewTargets::read(repo_path, repo_slug).replaces(record.issue_number, &branch, pr, open_prs)
}

/// Advance one in-flight autonomous issue by a single step. Every remote
/// readback here runs under its own budget ([`run_budgeted_readback_stage`]), so
/// a slow candidate cannot spend the budget the next candidate needs. The
/// open-PR lookup itself is served from `open_prs`, the scan's one inventory.
#[allow(clippy::too_many_arguments)]
fn advance_one_autonomous_issue(
    monitor: &mut SchedulerState,
    issues: &[SchedulerIssue],
    repo_slug: &str,
    repo_path: &Path,
    base_branch: &str,
    open_prs: Option<&gwt_git::pr_status::OpenPrInventory>,
    _daemon_secret: &[u8],
    issue_number: u64,
    now: &str,
) -> Result<(), SchedulerScanFailure> {
    let Some(record) = monitor.autonomous_record(issue_number).cloned() else {
        return Ok(());
    };
    match record.phase {
        crate::AutonomousPhase::Idle | crate::AutonomousPhase::Implementing => {
            let Some(branch) = monitor
                .inbox_item(issue_number)
                .and_then(|item| item.launch_plan.as_ref())
                .map(|plan| plan.branch_name.clone())
            else {
                return Ok(());
            };
            // Issue #3963 AC-2/AC-3: resolved from the scan's one inventory. No
            // inventory (the readback degraded) and no row (no open PR) both
            // leave the phase where the last successful readback put it.
            let target = match open_prs {
                Some(inventory) => review_target_in(
                    repo_path,
                    repo_slug,
                    &crate::scheduler_review_target::Asked {
                        issue_number,
                        branch: &branch,
                        under_review: None,
                    },
                    inventory,
                )?,
                None => ReviewTarget::None,
            };
            let pull = match target {
                ReviewTarget::Pull(pull) => Some(pull),
                ReviewTarget::Held(held) => {
                    // A paused agent is asked for nothing.
                    if record.phase != crate::AutonomousPhase::Idle && record.person_pause.is_none()
                    {
                        monitor.hold_review_for_the_agent(issue_number, held.reason, now);
                    }
                    return Ok(());
                }
                ReviewTarget::None => None,
            }
            .filter(|pull| {
                record.phase != crate::AutonomousPhase::Idle
                    || record.pr_number == Some(pull.number)
            });
            if let Some(pull) = pull {
                let pr = pull.number;
                if monitor.hold_paused_pull_request(issue_number, pr) {
                    return Ok(());
                }
                // FR-181 (3): another pull request was reviewed before.
                if pull.recorded_head.is_some()
                    && record.pr_number.is_some_and(|earlier| earlier != pr)
                {
                    monitor.forget_replaced_review(issue_number);
                }
                // autonomous-execution-auto-merge FR-014: before a review, and
                // again below where the live head is another one.
                let hides = |monitor: &mut SchedulerState, head: &str| {
                    let why =
                        run_budgeted_readback_stage(SchedulerScanStage::PrDiffReadback, || {
                            hidden_characters_refusal(
                                repo_path,
                                base_branch,
                                &pull.head_ref,
                                issue_number,
                                head,
                            )
                        })?;
                    let Some(why) = why else {
                        return Ok(false);
                    };
                    let armed = open_prs.is_some_and(|prs| prs.auto_merge_requested.contains(&pr));
                    monitor.hold_hidden_characters(issue_number, pr, head, armed, &why, now);
                    Ok(true)
                };
                let listed = open_prs
                    .and_then(|prs| prs.heads.iter().find(|head| head.number == pr))
                    .map(|head| head.head_sha.as_str());
                if let Some(head) = listed {
                    if hides(monitor, head)? {
                        return Ok(());
                    }
                }
                // Issue #4117 AC-1/AC-2: admission before the readbacks. A PR
                // whose review window is already live, or a full `max_active`,
                // keeps the record Implementing so the next scan retries; the
                // reason lands on the record for `issue.monitor.status`.
                // Issue #4815 AC-2: a review ladder is keyed by the reviewed
                // SHA, and a new head resets it, so the head is read before
                // the hold is asked whenever failures are recorded. Otherwise
                // the readback stays after admission, as before.
                let retry_head = if monitor.review_attempts_recorded(issue_number) {
                    run_budgeted_readback_stage(SchedulerScanStage::HeadShaReadback, || {
                        gwt_git::pr_status::try_fetch_pr_head_sha_for_monitor(repo_path, pr)
                    })?
                } else {
                    None
                };
                if let Some(hold) =
                    monitor.review_dispatch_hold(issue_number, pr, retry_head.as_deref(), now)
                {
                    tracing::info!(
                        issue = issue_number,
                        pr,
                        reason = %hold.reason,
                        "Issues: review dispatch held"
                    );
                    monitor.hold_review_dispatch(issue_number, hold);
                    return Ok(());
                }
                let sha = match retry_head {
                    Some(sha) if monitor_read_max_age().is_none() => Some(sha),
                    _ => {
                        // A periodic retry head is discovery from the shared
                        // inventory. Bind dispatch to live evidence; its final
                        // review_dispatch_hold check also uses this fresh SHA.
                        run_budgeted_readback_stage(SchedulerScanStage::HeadShaReadback, || {
                            gwt_git::pr_status::try_fetch_pr_head_sha(repo_path, pr)
                        })?
                    }
                };
                if let Some(sha) = sha {
                    // The record proves one commit, and the list may be older
                    // than the last push.
                    if let Some(recorded) = pull.recorded_head.as_ref().filter(|head| **head != sha)
                    {
                        let held = HeldTarget::moved(pr, recorded, &sha);
                        monitor.hold_review_for_the_agent(issue_number, held.reason, now);
                        return Ok(());
                    }
                    if listed != Some(sha.as_str()) && hides(monitor, &sha)? {
                        return Ok(());
                    }
                    let issue =
                        autonomous_issue_with_criteria(issues, repo_slug, repo_path, &record)?;
                    let issue_body = issue.body.as_deref().unwrap_or_default();
                    // The reviewer receives the snapshot its verdict is judged by.
                    let snapshot = record.acceptance_snapshot.clone().unwrap_or_else(|| {
                        crate::scheduler_gate::classify_acceptance_criteria(issue_body).snapshot()
                    });
                    // Issue #3933 (review follow-up): every readback the dispatch
                    // needs runs BEFORE the record is moved out of Implementing.
                    // A degraded readback now leaves the phase alone; committing
                    // `begin_review` first would strand the candidate in
                    // Reviewing with no dispatch and therefore no verdict to
                    // wait for, until the stuck sweep eventually reset it.
                    let diff =
                        run_budgeted_readback_stage(SchedulerScanStage::PrDiffReadback, || {
                            read_review_diff(
                                &OVERSIZED_PR_DIFFS,
                                format!("{}#{pr}@{sha}", repo_path.display()),
                                Instant::now(),
                                || gwt_git::pr_status::try_fetch_pr_diff(repo_path, pr, 200_000),
                                || {
                                    gwt_git::pr_status::try_fetch_pr_files_diff(
                                        repo_path, pr, 200_000,
                                    )
                                },
                            )
                        })?;
                    let linked_issue_kind = crate::scheduler::scheduler_linked_issue_kind(&issue);
                    // Issue #7942 AC-1/AC-4: a SPEC PR is a slice. It is reviewed
                    // against the slice its body names, or — when no slice can be
                    // identified — on code defects and a slice-declaration
                    // finding, never against the parent SPEC's AC.
                    let slice = if linked_issue_kind == crate::LinkedIssueKind::Spec {
                        let pr_body = run_budgeted_readback_stage(
                            SchedulerScanStage::PrDiffReadback,
                            || gwt_git::pr_status::try_fetch_pr_body(repo_path, pr),
                        )?;
                        Some(crate::scheduler_review::spec_pr_review_scope(
                            issue_body,
                            pr_body.as_deref().unwrap_or_default(),
                        ))
                    } else {
                        None
                    };
                    let (mut required_criteria, mut criterion_texts) = match &slice {
                        Some(scope) => (vec![scope.slice_id.clone()], Vec::new()),
                        None => {
                            // Issue #8912 AC-4: a review of no criteria can only
                            // fail by contract, and the launch admitted this
                            // Issue for its criteria: they were not read.
                            if snapshot.ids.is_empty() {
                                return Err(unread_acceptance_criteria(issue_number));
                            }
                            if record.acceptance_snapshot.is_none() {
                                monitor.capture_acceptance_snapshot(issue_number, snapshot.clone());
                            }
                            (
                                snapshot.review_required_ids(),
                                snapshot.criterion_texts.unwrap_or_default(),
                            )
                        }
                    };
                    // design-phase-agent FR-013: a project with a design catalog
                    // has every review judge the change by it.
                    let design = match gwt_git::known_integration_base_branch(repo_path) {
                        Some(base) => crate::design_catalog::brief_for_issues(
                            repo_path,
                            &base,
                            &crate::issue_cache::issue_cache_root_for_repo_path_or_detached(
                                repo_path,
                            ),
                            &[issue_number],
                        )
                        .map_err(|error| {
                            SchedulerScanFailure::new(SchedulerScanStage::CandidateLoad, error)
                        })?,
                        None => None,
                    };
                    // FR-091: the pull request delivers the whole bundle, so
                    // the review passes only when every Issue of it does.
                    let bundle = bundled_reviews(
                        &monitor.bundle_members(issue_number),
                        issues,
                        repo_slug,
                        repo_path,
                    )?;
                    for (id, text) in bundle.iter().flat_map(crate::BundledReview::named_criteria) {
                        required_criteria.push(id.clone());
                        criterion_texts.push((id, text));
                    }
                    if design.is_some() {
                        required_criteria.push(crate::design_catalog::REVIEW_CRITERION.into());
                        criterion_texts.push((
                            crate::design_catalog::REVIEW_CRITERION.into(),
                            crate::design_catalog::review_criterion_text(),
                        ));
                    }
                    // Issue #4117: `dispatch_review` binds the PR (`begin_review`),
                    // enters the review window into its own ledger, and queues
                    // the GUI spawn — or refuses and records why.
                    if let Err(hold) = monitor.dispatch_review(
                        crate::AutonomousReviewDispatch {
                            issue_number,
                            pr_number: pr,
                            reviewed_sha: sha,
                            required_criteria,
                            criterion_texts,
                            diff,
                            merged_evidence: None,
                            linked_issue_kind,
                            slice,
                            design,
                            bundle,
                        },
                        now,
                    ) {
                        tracing::info!(
                            issue = issue_number,
                            pr,
                            reason = %hold.reason,
                            "Issues: review dispatch held"
                        );
                    }
                }
            } else if open_prs.is_some() {
                // Issue #4117: the inventory is fresh and shows no open PR for
                // this branch, so a hold about an earlier PR no longer applies.
                monitor.clear_review_dispatch_hold(issue_number);
            }
        }
        crate::AutonomousPhase::Reviewing => {
            if record
                .pr_number
                .is_some_and(|pr| monitor.hold_paused_pull_request(issue_number, pr))
            {
                return Ok(());
            }
            if review_was_replaced(monitor, &record, repo_path, repo_slug, open_prs) {
                monitor.forget_replaced_review(issue_number);
                return Ok(());
            }
            // Issue #6877: gate inputs cannot use remote evidence until both
            // local review fields arrive. Keep rejecting verdicts eligible.
            if record.reviewed_sha.is_none() || record.review_passed.is_none() {
                return Ok(());
            }
            let Some(pr) = record.pr_number else {
                return Ok(());
            };
            // Issue #6877 AC-2: a PR whose required CI was still running a
            // moment ago is not re-read on every timer scan.
            if ci_wait_hold_active(repo_path, pr, Instant::now()) {
                return Ok(());
            }
            // Issue #4726 AC-1: an auto-merge armed on a conflicting / behind
            // PR never merges, so the gate reads mergeability too. Issue #6877
            // AC-2: rollup, head and mergeability come from one `gh` call.
            let gate_readback =
                run_budgeted_readback_stage(SchedulerScanStage::StatusCheckReadback, || {
                    gwt_git::pr_status::try_fetch_pr_gate_readback(repo_path, pr)
                })?;
            // Issue #7810 AC-1: GitHub merges the PR under its own base's
            // protection. The repository default branch (`origin/HEAD`) can
            // require checks a PR into another base never runs.
            let base_branch = gate_readback.base_ref.as_deref().unwrap_or(base_branch);
            let protection =
                run_budgeted_readback_stage(SchedulerScanStage::BranchProtection, || {
                    fetch_branch_protection_for_monitor(repo_path, repo_slug, base_branch)
                })?;
            let rollup = gate_readback.status_check_rollup;
            let head = gate_readback.head_sha.unwrap_or_default();
            let merge = gate_readback.merge;
            let body = autonomous_issue_with_criteria(issues, repo_slug, repo_path, &record)?
                .body
                .unwrap_or_default();
            let Some(inputs) = monitor.autonomous_gate_inputs(
                issue_number,
                protection,
                &rollup,
                &head,
                &body,
                &merge,
            ) else {
                return Ok(()); // verdict not back yet → wait
            };
            // Issue #4544 AC-3: a launch that stopped at a provider permission
            // prompt must not reach Deliver or merge. The PR gates already
            // refuse Ready for such an execution, so this closes the one
            // remaining order — a PR readied before the pane prompted.
            //
            // Held rather than remediated: a prompt regression is an
            // environment fact about the launch, and Issue #3944 AC-1 reserves
            // the retry counter for the agent's own failures.
            let mut routed = crate::scheduler_gate::route_autonomous_gate(&inputs);
            if matches!(routed, crate::scheduler_gate::GateAction::WaitForCi) {
                CI_WAIT_HOLDS.insert(ci_wait_hold_key(repo_path, pr), Instant::now(), ());
            }
            // Issue #5876 T-4a: a transient required CI failure gets one
            // persisted failed-jobs retry before handing the failure to the PM.
            // Review/acceptance/head/mergeability failures retain their routing.
            if matches!(routed, crate::scheduler_gate::GateAction::Hold(_))
                && matches!(inputs.ci, crate::scheduler_gate::CiOutcome::Failed)
                && inputs.review == crate::scheduler_review::ReviewGateOutcome::Pass
                && !inputs.changes_requested
                && inputs.acceptance_unchanged
                && !inputs.reviewed_sha.is_empty()
                && inputs.reviewed_sha == inputs.head_sha
                && crate::scheduler_gate::unmergeable_reason(inputs.mergeability).is_none()
            {
                if let gwt_git::branch_protection::BranchProtectionStatus::Verified {
                    required_checks,
                } = &inputs.branch_protection
                {
                    let targets = crate::scheduler_ci::failed_required_targets(
                        &rollup,
                        required_checks,
                        repo_slug,
                        pr,
                        &head,
                    );
                    if prepare_failed_ci_reruns(
                        monitor,
                        issue_number,
                        &targets,
                        now,
                        |target, consumed| {
                            run_budgeted_readback_stage(
                                SchedulerScanStage::StatusCheckReadback,
                                || crate::scheduler_ci::retry_state(repo_path, target, consumed),
                            )
                            .map_err(|error| error.to_string())
                        },
                    ) {
                        routed = crate::scheduler_gate::GateAction::WaitForCi;
                    }
                }
            }
            if matches!(routed, crate::scheduler_gate::GateAction::Deliver) {
                if let Some(reason) = crate::cli::permission_readiness::owner_settlement_refusal(
                    repo_path,
                    issue_number,
                ) {
                    routed = crate::scheduler_gate::GateAction::Hold(reason);
                }
            }
            // Issue #7810 AC-2: a gate that stays closed says which inputs
            // closed it, and is parked for a human once it plainly will not
            // open by itself.
            let returned = monitor.gate_waited_for_a_reviewer(issue_number);
            match &routed {
                crate::scheduler_gate::GateAction::WaitForCi
                | crate::scheduler_gate::GateAction::Hold(_) => {
                    let mut closed =
                        crate::scheduler_gate::closed_gate_inputs(&inputs, &rollup, base_branch);
                    if let crate::scheduler_gate::GateAction::Hold(reason) = &routed {
                        closed.push(format!("hold: {reason}"));
                    }
                    let reason = closed.join("; ");
                    tracing::info!(
                        issue = issue_number,
                        pr,
                        base = base_branch,
                        reason = %reason,
                        "Issues: autonomous gate closed"
                    );
                    let parked = monitor.record_gate_closed(issue_number, reason, now);
                    monitor.note_failed_checks(
                        issue_number,
                        crate::scheduler_gate::failed_check_links(
                            &inputs.branch_protection,
                            &rollup,
                        ),
                    );
                    if parked {
                        return Ok(());
                    }
                }
                crate::scheduler_gate::GateAction::Deliver
                | crate::scheduler_gate::GateAction::Remediate(_) => {
                    monitor.clear_gate_hold(issue_number);
                }
            }
            match routed {
                crate::scheduler_gate::GateAction::Deliver => {
                    crate::work_results::merges::record_open_gates(
                        repo_path,
                        issue_number,
                        pr,
                        &inputs,
                        record.attempts,
                    );
                    monitor.clear_failed_check_steering(issue_number, pr);
                    monitor.begin_delivering(issue_number);
                    if returned {
                        // gwt called the merge off when the PR came back.
                        monitor.request_autonomous_steering(
                            issue_number,
                            crate::scheduler_gate::REVIEWER_AGREED_STEERING,
                            now,
                        );
                    }
                }
                crate::scheduler_gate::GateAction::WaitForCi => {}
                crate::scheduler_gate::GateAction::Remediate(reason) => {
                    monitor.remediate_autonomous_gate(
                        issue_number,
                        reason,
                        &inputs.head_sha,
                        &body,
                        now,
                    );
                }
                // Issues #3944 and #8526: keep the PR in flight and ask the
                // PM to steer. A failed check cannot relaunch implementation.
                crate::scheduler_gate::GateAction::Hold(reason) => {
                    monitor.request_autonomous_steering(issue_number, reason, now);
                }
            }
        }
        crate::AutonomousPhase::Delivering => {
            let Some(pr) = record.pr_number else {
                return Ok(());
            };
            // Merge completion is detected by the presence of a merge commit.
            // The layer-4 identity check then compares the reviewed SHA to the
            // PR's HEAD SHA (`headRefOid`) — NOT the merge commit oid: a squash
            // / merge-commit produces a NEW oid, while `headRefOid` is the head
            // tip that was actually merged (== reviewed SHA when HEAD did not
            // advance). Live-verified against real GitHub (SPEC #3200 layer-4).
            if run_budgeted_readback_stage(SchedulerScanStage::MergeCommitReadback, || {
                gwt_git::pr_status::try_fetch_pr_merge_commit_sha(repo_path, pr)
            })?
            .is_some()
            {
                let reviewed = record.reviewed_sha.clone().unwrap_or_default();
                let merged_head =
                    run_budgeted_readback_stage(SchedulerScanStage::HeadShaReadback, || {
                        gwt_git::pr_status::try_fetch_pr_head_sha(repo_path, pr)
                    })?
                    .unwrap_or_default();
                crate::work_results::merges::record_merge(
                    repo_path,
                    issue_number,
                    pr,
                    &merged_head,
                );
                if crate::scheduler_authz::merged_sha_matches_reviewed(&reviewed, &merged_head) {
                    crate::work_results::endings::merges_seen(
                        repo_path,
                        &[crate::work_results::endings::SeenMerge {
                            issue_number,
                            pr_number: pr,
                            merged_at: None,
                        }],
                    );
                    monitor.record_merged(issue_number);
                } else {
                    tracing::error!(
                        issue = issue_number,
                        reviewed_sha = %reviewed,
                        merged_head = %merged_head,
                        "SECURITY: merged head SHA != reviewed SHA — escalating"
                    );
                    // Issue #3944 AC-5: the merge already happened, so the
                    // only remaining decision is the human's: approve the
                    // unreviewed merge or revert it.
                    monitor.escalate_to_needs_human(
                        issue_number,
                        crate::NeedsHumanKind::DestructiveChangeApproval,
                        format!(
                            "approve or revert the merge of PR #{pr}: merged head SHA {merged_head} does not match the reviewed SHA {reviewed}"
                        ),
                    );
                }
            } else if !monitor.hold_paused_pull_request(issue_number, pr) {
                if review_was_replaced(monitor, &record, repo_path, repo_slug, open_prs) {
                    monitor.forget_replaced_review(issue_number);
                    return Ok(());
                }
                // Issue #4726 AC-2/AC-3: GitHub will not merge a closed,
                // conflicting or behind PR, and nothing else would ever end
                // this watch — leave Delivering and release the slot. A failed
                // readback still reports its degradation, but only after the
                // timeout has had its say: a readback that keeps failing must
                // not hold the slot past the merge-watch.
                let readback =
                    run_budgeted_readback_stage(SchedulerScanStage::MergeabilityReadback, || {
                        gwt_git::pr_status::try_fetch_pr_merge_readback(repo_path, pr)
                    });
                // GitHub out of reach does not end a wait for a person.
                let expired = monitor.merge_watch_expired(issue_number, now)
                    && !(readback.is_err() && monitor.delivery_waits_for_approval(issue_number));
                let hand_over_due = monitor.merge_hand_over_due(issue_number, now);
                if let Some(exit) =
                    crate::DeliveringExit::decide(readback.as_ref().ok(), expired, hand_over_due)
                {
                    tracing::warn!(
                        issue = issue_number,
                        pr,
                        exit = ?exit,
                        "Issues: delivery left the merge-watch unmerged"
                    );
                    monitor.exit_delivering(issue_number, pr, exit, now);
                } else if let Ok(readback) = &readback {
                    monitor.note_merge_wait(issue_number, readback, now);
                }
                readback?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn load_cached_scheduler_candidates(cache_root: &Path) -> Result<Vec<SchedulerIssue>, String> {
    if !cache_root.is_dir() {
        return Ok(Vec::new());
    }
    let cache = Cache::new(cache_root.to_path_buf());
    let notes = cache.list_summaries().map_err(|error| error.to_string())?;
    let mut issues = cache
        .list_entries()
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(cached_scheduler_candidate)
        .chain(
            notes
                .iter()
                .filter(|summary| summary.released)
                .map(|summary| closed_scheduler_candidate(summary)),
        )
        .collect::<Vec<_>>();
    issues.sort_by_key(|issue| issue.number);
    Ok(issues)
}

/// Restore one launch's source evidence without scanning unrelated cache rows
/// or performing a remote readback. Missing/legacy evidence remains unknown.
pub fn load_cached_scheduler_candidate(
    cache_root: &Path,
    issue_number: u64,
) -> Option<SchedulerIssue> {
    let cache = Cache::new(cache_root.to_path_buf());
    let number = IssueNumber(issue_number);
    match cache.load_entry(number) {
        Some(entry) => Some(cached_scheduler_candidate(entry)),
        None => cache
            .load_summary(number)
            .filter(|summary| summary.released)
            .map(|summary| closed_scheduler_candidate(&summary)),
    }
}

/// What a closed Issue still says once only its note is cached (SPEC
/// semantic-search-infrastructure FR-448): that it is closed, and its links.
fn closed_scheduler_candidate(note: &gwt_github::IssueSummary) -> SchedulerIssue {
    SchedulerIssue {
        author_login: None,
        readiness: SchedulerReadiness::NotApplicable,
        number: note.number,
        title: note.title.clone(),
        labels: note.labels.clone(),
        state: SchedulerIssueState::Closed,
        body: (!note.body.is_empty()).then(|| note.body.clone()),
        url: None,
        updated_at: Some(note.updated_at.clone()),
    }
}

/// Resolve continuity from the existing cached owner contract without a fetch.
pub fn cached_agent_member_spec_owner(project_root: &Path, issue_number: u64) -> Option<u64> {
    let root = crate::issue_cache::issue_cache_root_for_repo_path(project_root)?;
    spec_owner_in_cache(&root, issue_number)
}

#[cfg(test)]
thread_local! {
    pub(crate) static SPEC_OWNER_PROBES: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
    static SPEC_OWNER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

type SpecOwners = HashMap<(std::path::PathBuf, u64), (gwt_github::IssueSummaryStamp, Option<u64>)>;

fn spec_owner_in_cache(root: &Path, issue_number: u64) -> Option<u64> {
    static OWNERS: OnceLock<Mutex<SpecOwners>> = OnceLock::new();
    let owners = OWNERS.get_or_init(Mutex::default);
    let cache = Cache::new(root.to_path_buf());
    let number = IssueNumber(issue_number);
    let key = (root.to_path_buf(), issue_number);
    // Stamp before reading: a write in between leaves the older stamp, which
    // the next lookup rejects.
    #[cfg(test)]
    SPEC_OWNER_PROBES.with(|probes| probes.borrow_mut().push(issue_number));
    let stamp = cache.summary_stamp(number);
    if let Some(stamp) = &stamp {
        let owners = owners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, owner)) = owners.get(&key).filter(|(seen, _)| seen == stamp) {
            return *owner;
        }
    }
    #[cfg(test)]
    SPEC_OWNER_READS.with(|reads| reads.set(reads.get() + 1));
    let summary = cache.load_summary(number)?;
    let remember = |owner: Option<u64>| {
        if let Some(stamp) = stamp {
            owners
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(key, (stamp, owner));
        }
        owner
    };
    if gwt_github::body::is_spec_body(&summary.body) {
        return remember(Some(issue_number));
    }
    remember(crate::knowledge_bridge::parent_spec_from_body(
        &summary.body,
    ))
}

/// Read only the target's cached dependency evidence, recording each source
/// before it is read so launch admission can reject changes to that evidence.
pub fn load_cached_scheduler_dependency_candidates(
    cache_root: &Path,
    issue_number: u64,
    before_load: impl FnMut(u64) -> Result<(), String>,
) -> Result<Vec<SchedulerIssue>, String> {
    load_cached_scheduler_dependency_candidates_with_roots(cache_root, [issue_number], before_load)
}

pub(crate) fn load_cached_scheduler_dependency_candidates_with_roots(
    cache_root: &Path,
    roots: impl IntoIterator<Item = u64>,
    mut before_load: impl FnMut(u64) -> Result<(), String>,
) -> Result<Vec<SchedulerIssue>, String> {
    load_scheduler_dependency_candidates(roots, |number| {
        before_load(number)?;
        Ok(load_cached_scheduler_candidate(cache_root, number))
    })
}

pub(crate) fn refresh_scheduler_dependency_candidates(
    repo_path: &Path,
    roots: impl IntoIterator<Item = u64>,
) -> Result<Vec<SchedulerIssue>, String> {
    let (owner, repo) =
        github_remote_owner_and_repo(repo_path).map_err(|error| error.to_string())?;
    load_scheduler_dependency_candidates(roots, |number| {
        refresh_scheduler_candidate_cache_entry(repo_path, &owner, &repo, number)
            .map(|entry| Some(cached_scheduler_candidate(entry)))
            .map_err(|error| error.to_string())
    })
}

fn load_scheduler_dependency_candidates(
    roots: impl IntoIterator<Item = u64>,
    mut load: impl FnMut(u64) -> Result<Option<SchedulerIssue>, String>,
) -> Result<Vec<SchedulerIssue>, String> {
    let mut pending: BTreeSet<_> = roots.into_iter().collect();
    let mut seen = BTreeSet::new();
    let mut issues = Vec::new();
    while let Some(number) = pending.pop_first() {
        if !seen.insert(number) {
            continue;
        }
        if let Some(issue) = load(number)? {
            pending.extend(
                crate::scheduler::parse_scheduler_dependencies(
                    issue.body.as_deref().unwrap_or(""),
                    number,
                )
                .blocked_by,
            );
            issues.push(issue);
        }
    }
    Ok(issues)
}

fn cached_scheduler_candidate(entry: CacheEntry) -> SchedulerIssue {
    let is_spec = gwt_github::body::is_spec_body(&entry.snapshot.body);
    let (readiness, body) = if is_spec {
        (
            spec_cache_entry_readiness(&entry),
            acceptance_source_text(&entry.snapshot.body, &entry.spec_body),
        )
    } else {
        (
            SchedulerReadiness::NotApplicable,
            entry.snapshot.body.clone(),
        )
    };
    SchedulerIssue {
        author_login: entry.snapshot.author_login,
        readiness,
        number: entry.snapshot.number.0,
        title: entry.snapshot.title,
        labels: entry.snapshot.labels,
        state: match entry.snapshot.state {
            IssueState::Open => SchedulerIssueState::Open,
            IssueState::Closed => SchedulerIssueState::Closed,
        },
        body: (!body.is_empty()).then_some(body),
        url: None,
        updated_at: Some(entry.snapshot.updated_at.0),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitHubRemoteResolutionError {
    MetadataNeedsAttention(String),
    CommandSpawnFailed(String),
    GitCommandFailed {
        status_code: Option<i32>,
        stderr: String,
    },
    OriginNotConfigured(String),
    NonGitHubOrigin(String),
    InvalidGitHubOrigin(String),
}

impl fmt::Display for GitHubRemoteResolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MetadataNeedsAttention(diagnosis) => f.write_str(diagnosis),
            Self::CommandSpawnFailed(error) => {
                write!(f, "git remote get-url origin could not be started: {error}")
            }
            Self::GitCommandFailed {
                status_code,
                stderr,
            } => {
                let status = status_code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                write!(
                    f,
                    "git remote get-url origin failed with exit status {status}: {stderr}"
                )
            }
            Self::OriginNotConfigured(detail) => {
                write!(f, "Git origin remote is not configured: {detail}")
            }
            Self::NonGitHubOrigin(remote_url) => {
                write!(f, "Git origin remote is not a GitHub URL: {remote_url}")
            }
            Self::InvalidGitHubOrigin(remote_url) => {
                write!(f, "GitHub origin remote URL is invalid: {remote_url}")
            }
        }
    }
}

impl std::error::Error for GitHubRemoteResolutionError {}

/// Bind admission to the project's actual source repository. A failed lookup
/// keeps restored launch work held until a later scan resolves its provenance.
pub fn bind_scheduler_source_repository(monitor: &mut SchedulerState, project_root: &Path) {
    let repository = configured_github_owner_and_repo(project_root)
        .or_else(|| github_remote_owner_and_repo(project_root).ok());
    monitor.set_source_repository(
        repository
            .as_ref()
            .map(|(owner, repo)| (owner.as_str(), repo.as_str())),
    );
}

/// Take over what the user answered, and who can write, before a scan plans.
/// A failed read keeps what is known; it never lets an unknown author through.
pub fn refresh_start_gate_for_scan(
    monitor: &mut SchedulerState,
    project_root: &Path,
    owner: &str,
    repo: &str,
) {
    let refreshed = crate::scheduler::refresh_start_gate(project_root, monitor, || {
        run_budgeted_readback_stage(SchedulerScanStage::CandidateLoad, || {
            gwt_git::repository_writers::fetch(owner, repo)
        })
        .map_err(|error| error.to_string())
    });
    if let Err(error) = refreshed {
        tracing::warn!(%error, "what waits for the user's answer could not be refreshed");
    }
}

/// Issue #6096: resolve a GitHub `origin` from the repository's Git config
/// files before spawning `git remote get-url origin`. Launch admission binds
/// the source on every attempt, and one Git spawn costs seconds on a loaded
/// Windows host. A Nested Bare + Worktree layout root reads its bare child's
/// config. Unresolvable layouts and non-GitHub URLs keep the Git path.
pub fn configured_github_owner_and_repo(project_root: &Path) -> Option<(String, String)> {
    if gwt_git::repository::git_health::cached_metadata_failure(project_root).is_some() {
        return None;
    }
    let origin = gwt_core::repo_hash::configured_origin_url(project_root).or_else(|| {
        let common_dir = gwt_core::repo_hash::resolve_repository_common_dir(project_root)?;
        gwt_core::repo_hash::configured_origin_url(&common_dir)
    })?;
    parse_github_remote_url(origin.trim())
}

pub fn github_remote_owner_and_repo(
    repo_path: &Path,
) -> Result<(String, String), GitHubRemoteResolutionError> {
    github_remote_owner_and_repo_with_program(repo_path, "git")
}

fn github_remote_owner_and_repo_with_program(
    repo_path: &Path,
    program: impl Into<std::ffi::OsString>,
) -> Result<(String, String), GitHubRemoteResolutionError> {
    if let Some(diagnosis) = gwt_git::repository::git_health::cached_metadata_failure(repo_path) {
        return Err(GitHubRemoteResolutionError::MetadataNeedsAttention(
            diagnosis,
        ));
    }
    let git_root = gwt_git::worktree::main_worktree_root(repo_path)
        .unwrap_or_else(|_| repo_path.to_path_buf());
    let output = gwt_core::process_console::spawn_logged_blocking(
        &gwt_core::process_console::global(),
        gwt_core::process_console::ProcessKind::Git,
        program,
        &["remote", "get-url", "origin"],
        gwt_core::process_console::SpawnOptions::new("git remote get-url origin")
            .current_dir(&git_root)
            .forward_output(false),
    )
    .map_err(|error| GitHubRemoteResolutionError::CommandSpawnFailed(error.to_string()))?;
    if !output.success() {
        if let Some(diagnosis) = gwt_git::repository::git_health::record_metadata_failure(
            repo_path,
            "git remote get-url origin",
            &output.stderr,
        ) {
            return Err(GitHubRemoteResolutionError::MetadataNeedsAttention(
                diagnosis,
            ));
        }
    }
    github_remote_owner_and_repo_from_get_url_output(
        output.success(),
        output.exit_code,
        &output.stdout,
        &output.stderr,
    )
}

pub fn parse_github_remote_url(remote_url: &str) -> Option<(String, String)> {
    let path = remote_url
        .strip_prefix("https://github.com/")
        .or_else(|| remote_url.strip_prefix("http://github.com/"))
        .or_else(|| remote_url.strip_prefix("git@github.com:"))
        .or_else(|| remote_url.strip_prefix("ssh://git@github.com/"))?;
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let (owner, repo) = path.split_once('/')?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

fn github_remote_owner_and_repo_from_get_url_output(
    success: bool,
    status_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Result<(String, String), GitHubRemoteResolutionError> {
    let stdout = stdout.trim();
    let stderr = cleaned_process_text(stderr);
    if !success {
        if stderr.to_ascii_lowercase().contains("no such remote") && stderr.contains("origin") {
            return Err(GitHubRemoteResolutionError::OriginNotConfigured(stderr));
        }
        return Err(GitHubRemoteResolutionError::GitCommandFailed {
            status_code,
            stderr,
        });
    }
    if stdout.is_empty() {
        return Err(GitHubRemoteResolutionError::OriginNotConfigured(
            "git remote get-url origin returned an empty URL".to_string(),
        ));
    }
    if let Some(owner_repo) = parse_github_remote_url(stdout) {
        return Ok(owner_repo);
    }
    if has_supported_github_remote_prefix(stdout) {
        return Err(GitHubRemoteResolutionError::InvalidGitHubOrigin(
            stdout.to_string(),
        ));
    }
    Err(GitHubRemoteResolutionError::NonGitHubOrigin(
        stdout.to_string(),
    ))
}

fn cleaned_process_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        "no stderr".to_string()
    } else {
        trimmed.to_string()
    }
}

fn has_supported_github_remote_prefix(remote_url: &str) -> bool {
    [
        "https://github.com/",
        "http://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .any(|prefix| remote_url.starts_with(prefix))
}

#[cfg(test)]
mod linked_pr_batch_tests {
    use super::*;

    #[test]
    fn issue_3924_completion_batch_failure_is_recorded_once() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // HOME fixtures must remain under OS temp when compiler TEMP moves volumes.
        // KnownFolder can cache a failure while another fixture replaces USERPROFILE.
        #[cfg(windows)]
        let temp = tempfile::tempdir_in(
            std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("OS local app data"))
                .join("Temp"),
        )
        .unwrap();
        #[cfg(not(windows))]
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let batch = LinkedPrProbeBatch::prefetch_with(&[1, 2], &BTreeMap::new(), |_, _| {
            Err(std::io::Error::other("bulk completion read failed"))
        });
        let error = SchedulerScanFailure::new(
            SchedulerScanStage::ClaimCompletionReadback,
            "bulk completion read failed",
        );
        let mut recorded = false;
        for _ in 0..2 {
            record_untracked_completion_failure(temp.path(), &error, &batch, &mut recorded);
        }
        for _ in 0..2 {
            record_untracked_completion_failure(
                temp.path(),
                &error,
                &LinkedPrProbeBatch::default(),
                &mut recorded,
            );
        }
        assert_eq!(gwt_core::error_ledger::list_since(None).unwrap().len(), 3);
    }

    fn spec_issue(number: u64) -> SchedulerIssue {
        SchedulerIssue {
            author_login: None,
            number,
            title: format!("SPEC {number}"),
            labels: vec![],
            state: SchedulerIssueState::Open,
            body: Some(format!("<!-- gwt-spec id={number} version=1 -->")),
            url: None,
            readiness: SchedulerReadiness::ReadyWithCompletedTasks,
            updated_at: Some("2026-09-01T00:00:00Z".to_string()),
        }
    }

    #[test]
    fn issue_6746_incomplete_specs_need_no_completion_readback() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut pending = spec_issue(1);
        pending.readiness = SchedulerReadiness::ReadyWithOpenTasks;
        let mut missing_revision = spec_issue(2);
        missing_revision.updated_at = None;
        let mut invalid_revision = spec_issue(3);
        invalid_revision.updated_at = Some("invalid".to_string());
        let issues = [pending, missing_revision, invalid_revision];
        let batch = LinkedPrProbeBatch::prefetch("o", "r", &issues, &BTreeMap::new());
        assert!(batch.is_empty());
        assert!(
            batch.failure().is_none(),
            "no remote completion read is needed"
        );
        let failed = LinkedPrProbeBatch {
            linked: BTreeMap::new(),
            failure: Some("process deadline expired".to_string()),
        };
        for issue in &issues {
            assert_eq!(batch.completed(issue), Some(false));
            assert_eq!(
                try_issue_completed_by_merged_pr_classified_with("o", "r", issue, Some(&failed)),
                Ok(false),
                "an irrelevant bulk timeout cannot defer this candidate"
            );
            assert_eq!(
                try_issue_completed_by_merged_pr_classified("o", "r", issue),
                Ok(false)
            );
        }
    }

    #[test]
    fn issue_6746_large_batch_timeout_preserves_confirmed_queue_head() {
        use gwt_core::operation_deadline::{ScopedOperationClock, ScopedOperationDeadline};
        use std::time::{Duration, Instant};

        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        crate::machine_agent_settings::set(
            Some(1),
            crate::scheduler::SchedulerMaxActiveChangeSource::JsonOperation,
            "2026-11-05T00:00:00Z",
        )
        .unwrap();
        let start = Instant::now();
        let _clock = ScopedOperationClock::set(start);
        let _scan = ScopedOperationDeadline::enter(start + Duration::from_secs(60));
        let issues: Vec<_> = (1..=201).map(spec_issue).collect();
        let numbers: Vec<_> = issues.iter().map(|issue| issue.number).collect();
        let mut _elapsed = None;
        let mut reads = 0;
        let batch =
            LinkedPrProbeBatch::prefetch_with(&numbers, &BTreeMap::new(), |missing, observe| {
                reads += 1;
                assert_eq!(missing.len(), 201);
                observe(1, &[]);
                let deadline = gwt_core::operation_deadline::current().unwrap();
                assert!(deadline <= start + scheduler_readback_budget());
                // Observe expiry deterministically instead of waiting on the wall clock.
                _elapsed = Some(ScopedOperationClock::set(deadline));
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "process deadline expired",
                ))
            });
        assert_eq!(reads, 1);
        assert_eq!(batch.completed(&issues[0]), Some(false));
        assert!(ensure_scan_deadline(SchedulerScanStage::ProposalReturn).is_ok());
        let failure = try_issue_completed_by_merged_pr_with("o", "r", &issues[1], Some(&batch))
            .expect_err("the timed-out candidate remains unconfirmed without a single retry");
        assert!(failure.detail.contains("deadline expired"));

        let mut monitor = crate::SchedulerState::new(crate::SchedulerConfig {
            enabled: true,
            max_active: 1,
            ..Default::default()
        });
        monitor.set_source_repository(Some(("example", "project")));
        monitor.set_gui_connected(true);
        monitor.terminal_queue_push(&numbers, "test", "2026-11-05T00:00:00Z");
        crate::scan_scheduler_candidates(&mut monitor, &issues, "2026-11-05T00:00:00Z");
        let prepared = monitor
            .try_prepare_claim_effects_with_probe("host:1", "2026-11-05T00:00:00Z", 1, |number| {
                try_issue_completed_by_merged_pr_with(
                    "o",
                    "r",
                    &issues[(number - 1) as usize],
                    Some(&batch),
                )
            })
            .expect("a later probe timeout cannot erase the confirmed head");
        assert_eq!(prepared, 1);
        assert!(matches!(
            monitor.pending_effects()[0].payload,
            crate::SchedulerEffectPayload::AcquireClaim {
                issue_number: 1,
                ..
            }
        ));
    }

    /// SPEC #4093 AC-7: the batch is one bulk read for the whole candidate
    /// set; every candidate it holds is answered without another call, and a
    /// candidate it does not hold falls back (answered `None` here).
    #[test]
    fn batch_reads_all_spec_candidates_once_and_answers_from_memory() {
        let issues = [spec_issue(1), spec_issue(2), spec_issue(3)];
        let mut reads = 0;
        let batch =
            LinkedPrProbeBatch::prefetch_with(&[3, 1, 2, 1], &BTreeMap::new(), |numbers, _| {
                reads += 1;
                assert_eq!(
                    numbers,
                    [3, 1, 2],
                    "deduplicate without changing queue order"
                );
                let mut linked = BTreeMap::new();
                linked.insert(
                    1,
                    vec![crate::cli::LinkedPrSummary {
                        number: 101,
                        title: "fix #1".to_string(),
                        state: "MERGED".to_string(),
                        url: String::new(),
                        will_close_target: true,
                        merged_at: Some("2026-09-02T00:00:00Z".to_string()),
                    }],
                );
                linked.insert(2, Vec::new());
                Ok(linked)
            });
        assert_eq!(reads, 1);
        assert_eq!(batch.len(), 2);
        assert_eq!(batch.completed(&issues[0]), Some(true));
        assert_eq!(batch.completed(&issues[1]), Some(false));
        assert_eq!(
            batch.completed(&issues[2]),
            None,
            "an unreturned candidate falls back to the single probe"
        );

        let mut seed = batch.linked.clone();
        seed.insert(99, Vec::new());
        let mut queried = Vec::new();
        let reused = LinkedPrProbeBatch::prefetch_with(&[1, 2, 3], &seed, |numbers, _| {
            queried.extend_from_slice(numbers);
            Err(std::io::Error::other("missing timeline failed"))
        });
        assert_eq!(queried, vec![3], "complete timelines are not re-read");
        assert_eq!(reused.len(), 2, "unrequested seed Issues are excluded");
        assert_eq!(reused.completed(&issues[0]), Some(true));
        assert_eq!(reused.completed(&issues[1]), Some(false));
        let error =
            try_issue_completed_by_merged_pr_classified_with("o", "r", &issues[2], Some(&reused))
                .expect_err("missing timelines retain the bulk failure without a single retry");
        assert!(error
            .into_failure()
            .detail
            .contains("missing timeline failed"));
        let fully_reused = LinkedPrProbeBatch::prefetch_with(&[1, 2], &seed, |_, _| {
            panic!("complete same-scan timelines need no remote read")
        });
        assert_eq!(fully_reused.len(), 2);
        assert!(fully_reused.failure().is_none());

        let refused = LinkedPrProbeBatch::prefetch_with(&[1], &BTreeMap::new(), |_, _| {
            Err(std::io::Error::other(
                "gh api graphql failed: API rate limit already exceeded",
            ))
        });
        assert!(refused.is_empty());
        assert!(refused.failure().is_some_and(|f| f.contains("rate limit")));
        let error =
            try_issue_completed_by_merged_pr_classified_with("o", "r", &issues[0], Some(&refused))
                .expect_err("a refused bulk read is the candidate's refusal");
        assert!(
            error.into_failure().detail.contains("rate limit"),
            "GitHub's own wording is preserved"
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn test_monitor(config: crate::SchedulerConfig) -> crate::SchedulerState {
        let mut monitor = crate::SchedulerState::new(config);
        monitor.set_source_repository(Some(("example", "project")));
        monitor
    }

    fn test_monitor_with_prefs(
        config: crate::SchedulerConfig,
        prefs: crate::SchedulerPrefs,
    ) -> crate::SchedulerState {
        let mut monitor = crate::SchedulerState::with_prefs(config, prefs);
        monitor.set_source_repository(Some(("example", "project")));
        monitor
    }

    #[test]
    fn empty_execution_observations_skip_runtime_and_git_reads() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let git_spawns = gwt_core::process::thread_git_spawn_count();

        assert!(read_execution_observations(home.path(), &[]).is_empty());
        assert_eq!(
            gwt_core::process::thread_git_spawn_count() - git_spawns,
            0,
            "no owners means no runtime census or worktree lookup is needed"
        );
    }

    #[test]
    fn issue6096_source_binding_reads_github_origin_without_spawning_git() {
        let temp = tempfile::tempdir().unwrap();
        let config =
            "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:acme/widget.git\n";
        // A plain checkout and a Nested Bare + Worktree layout root.
        let checkout = temp.path().join("checkout");
        std::fs::create_dir_all(checkout.join(".git")).unwrap();
        std::fs::write(checkout.join(".git").join("config"), config).unwrap();
        std::fs::write(checkout.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let layout = temp.path().join("layout");
        let bare = layout.join("widget.git");
        for dir in ["objects", "refs"] {
            std::fs::create_dir_all(bare.join(dir)).unwrap();
        }
        std::fs::write(
            bare.join("config"),
            config.replace("bare = false", "bare = true"),
        )
        .unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();

        let git_spawns_before = gwt_core::process::thread_git_spawn_count();
        for root in [&checkout, &layout] {
            assert_eq!(
                configured_github_owner_and_repo(root),
                Some(("acme".to_string(), "widget".to_string())),
                "{}",
                root.display()
            );
        }
        assert!(
            crate::index_worker::detect_repo_hash(&layout).is_some(),
            "a layout root resolves its repository hash from the bare child"
        );
        assert_eq!(
            gwt_core::process::thread_git_spawn_count() - git_spawns_before,
            0,
            "launch admission must not pay a Git process spawn for the source origin"
        );

        // Git reports the first of several origin URLs while config routing
        // prefers the last; only Git can settle that, so no fast answer.
        std::fs::write(
            checkout.join(".git").join("config"),
            format!("{config}[remote \"origin\"]\n\turl = https://github.com/acme/other.git\n"),
        )
        .unwrap();
        assert_eq!(configured_github_owner_and_repo(&checkout), None);
    }

    #[test]
    fn issue_3924_readiness_limits_do_not_emit_scan_failures() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let (_, failures) = scheduler_candidates_with_readiness_and_refresh_limit(
            Some(temp.path()),
            vec![
                live_spec(42, &[], Some("2026-10-22T00:00:00Z")),
                live_spec(43, &[], Some("2026-10-22T00:00:00Z")),
            ],
            temp.path(),
            1,
            |_| Err("original readiness read failure".into()),
        );
        assert_eq!(failures.len(), 2);
        let rows = gwt_core::error_ledger::list_since(None).unwrap();
        assert_eq!(rows.len(), 1, "the refresh limit is not a stage failure");
        assert_eq!(rows[0].context["stage"], "candidate-load");
        assert!(rows[0].message.contains("original readiness read failure"));
    }

    /// pm-self-completion-operations AC-032: the sweep after a delivery does
    /// not take back a branch the user keeps, nor any while that is unknown.
    #[test]
    fn the_sweep_after_a_delivery_leaves_what_the_user_keeps() {
        use gwt_core::user_instruction::{
            record_from_prompt, UserInstructionInput, UserInstructionKind,
        };
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let (origin, repo) = (temp.path().join("origin.git"), temp.path().join("repo"));
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        git(&["init", "-q", "--bare", origin.to_str().unwrap()]);
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", origin.to_str().unwrap()]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&["push", "-q", "origin", "HEAD:refs/heads/work/issue-1"]);
        let kept = record_from_prompt(
            &repo,
            UserInstructionInput {
                original: "Keep work/issue-1".into(),
                summary: "Keep it".into(),
                answer: "Noted".into(),
                actions: Vec::new(),
                issue_numbers: Vec::new(),
                kind: UserInstructionKind::OneOff,
                supersedes: Vec::new(),
                authorizations: Vec::new(),
            },
            "pm",
            "1",
        )
        .unwrap();
        gwt_core::retained_branch::keep(&repo, "work/issue-1", &kept.id).unwrap();
        let delivered = super::SchedulerMergeReconciliation {
            merged: vec![1],
            ..Default::default()
        };
        let sweep = || super::prune_delivered_work_branches_observed(&repo, "develop", &delivered);
        // The branch comes back while the sweep lists what GitHub has: the
        // record appears with the second connection, after the fetch.
        let record = gwt_core::pm_peer::project_dir(&repo)
            .join("project-state/retained-branches.json");
        let (pending, fetched) = (temp.path().join("pending"), temp.path().join("fetched"));
        std::fs::rename(&record, &pending).unwrap();
        let shell = |path: &std::path::Path| path.display().to_string().replace('\\', "/");
        let upload_pack = format!(
            "if [ -e '{fetched}' ]; then cp '{}' '{}'; fi; : > '{fetched}'; git-upload-pack",
            shell(&pending),
            shell(&record),
            fetched = shell(&fetched),
        );
        git(&["config", "remote.origin.uploadpack", &upload_pack]);
        // Nothing is left to judge, so GitHub is not even asked.
        assert_eq!(sweep(), Default::default());
        assert!(record.is_file(), "the branch came back during the sweep");
        git(&["config", "--unset", "remote.origin.uploadpack"]);

        // No branch can be put on record between that reading and the deletion.
        struct Remote(std::path::PathBuf, Vec<String>);
        impl gwt_git::merged_branch_prune::PruneEnvironment for Remote {
            fn merged_prs(&mut self) -> Result<BTreeMap<String, u64>, String> {
                Ok(BTreeMap::from([("work/issue-2".into(), 2)]))
            }
            fn open_prs(&mut self) -> Result<std::collections::HashMap<String, u64>, String> {
                Ok(Default::default())
            }
            fn unmerged_commits(&mut self, _: &str) -> Option<u64> {
                Some(0)
            }
            fn delete_batch(&mut self, branches: &[String]) -> Result<(), String> {
                let lock = std::fs::File::create(&self.0).unwrap();
                assert!(fs2::FileExt::try_lock_exclusive(&lock).is_err());
                self.1.extend(branches.iter().cloned());
                Ok(())
            }
        }
        let mut remote = Remote(record.with_extension("lock"), Vec::new());
        let listed = vec!["work/issue-1".to_string(), "work/issue-2".to_string()];
        super::prune_what_nobody_keeps(&repo, &mut remote, &delivered, listed);
        assert_eq!(remote.1, ["work/issue-2"]);

        std::fs::write(record, "{").unwrap();
        let reason = sweep().skipped_reason.expect("reason");
        assert!(reason.contains("could not be read"), "{reason}");
    }

    #[test]
    fn issue_3924_prune_failures_are_recorded_but_safety_skips_are_not() {
        use gwt_git::merged_branch_prune::{
            PruneFailure, PruneReport, PruneSkipReason, PruneSkipped,
        };
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let mut report = PruneReport::default();
        report.plan.skip.push(PruneSkipped {
            branch: "develop".into(),
            reason: PruneSkipReason::Protected,
        });
        super::record_branch_prune_failures(temp.path(), &report);
        assert!(gwt_core::error_ledger::list_since(None).unwrap().is_empty());
        report.skipped_reason = Some("original prune deadline failure".into());
        report.execution.failed.push(PruneFailure {
            branch: "work/issue-42".into(),
            reason: "original remote refusal".into(),
        });
        super::record_branch_prune_failures(temp.path(), &report);
        let rows = gwt_core::error_ledger::list_since(None).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| {
            row.kind == gwt_core::error_ledger::ErrorKind::ScanFailure
                && row.context["stage"] == "branch-prune"
        }));
        assert_eq!(rows[0].message, "original prune deadline failure");
        assert!(rows[1].message.contains("original remote refusal"));
    }

    #[test]
    fn issue_5783_daemon_reconciles_ten_closed_bindings_before_id_reuse() {
        let repo = tempfile::tempdir().unwrap();
        let now = "2026-10-20T00:00:00Z";
        let mut bindings = (0..10)
            .map(|index| (format!("tab-1::agent-{index}"), 100 + index))
            .collect::<BTreeMap<_, _>>();
        bindings.insert("foreign-tab::agent-0".into(), 500);
        bindings.insert("legacy-agent".into(), 501);
        let mut monitor = test_monitor_with_prefs(
            SchedulerConfig::default(),
            crate::SchedulerPrefs {
                launch_bindings: bindings,
                ..Default::default()
            },
        );
        monitor.record_window_snapshot(crate::SchedulerWindowSnapshot {
            project_tab_id: "tab-1".into(),
            observed_at: now.into(),
            windows: Vec::new(),
        });
        let stale = monitor.prefs();
        reconcile_verified_live_launch_bindings(&mut monitor, repo.path(), now);
        assert_eq!(monitor.prefs().launch_bindings.len(), 2);
        // The daemon's commit imports disk state before repeating reconciliation.
        monitor.rebase_daemon_driver_prefs(&stale);
        reconcile_verified_live_launch_bindings(&mut monitor, repo.path(), now);
        assert_eq!(monitor.prefs().launch_bindings.len(), 2);
        monitor.record_candidate(issue(5783));
        monitor.complete_active_launch_at(5783, "tab-1::agent-0", now);
        // The captured empty canvas predates this ACK and cannot revoke it.
        reconcile_verified_live_launch_bindings(&mut monitor, repo.path(), now);
        assert_eq!(monitor.launched_window_issue("tab-1::agent-0"), Some(5783));
        assert_eq!(
            monitor.prefs().launch_bindings.get("tab-1::agent-0"),
            Some(&5783)
        );
        assert_eq!(
            monitor.prefs().launch_bindings.get("foreign-tab::agent-0"),
            Some(&500)
        );
        assert_eq!(
            monitor.prefs().launch_bindings.get("legacy-agent"),
            Some(&501)
        );
    }
    use crate::{MonitorInboxState, SchedulerConfig};
    use gwt_github::{
        Cache, CommentId, CommentSnapshot, FakeIssueClient, IssueNumber, IssueSnapshot, IssueState,
        UpdatedAt,
    };
    use std::path::PathBuf;

    #[test]
    #[cfg(any(windows, unix))]
    fn issue_6076_silent_provider_tool_lifetime_does_not_credit_persistent_helpers() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().unwrap();
        let (session, mut monitor, now) = issue_3809_bound_activity_fixture(repo.path());
        let mut helper_monitor = monitor.clone();
        let previous = helper_monitor
            .autonomous_record(3809)
            .unwrap()
            .last_heartbeat
            .clone();
        let path = gwt_agent::runtime_state_path(&gwt_core::paths::gwt_sessions_dir(), &session.id);
        let mut runtime: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        runtime["active_tool_calls"] = serde_json::json!(["silent-command"]);
        runtime["source_event"] = serde_json::json!("PreToolUse");
        gwt_github::cache::write_atomic(&path, &serde_json::to_vec(&runtime).unwrap()).unwrap();

        let outcome = reconcile_scheduler_windows(&mut monitor, repo.path(), &now);
        assert!(outcome.released.is_empty());
        assert!(outcome.requeued.is_empty());
        assert!(monitor.take_pending_idle_pane_closes().is_empty());
        assert_ne!(
            monitor.autonomous_record(3809).unwrap().last_heartbeat,
            previous,
            "an accepted silent tool must remain active without CPU or process turnover"
        );

        struct Helper(std::process::Child);
        impl Drop for Helper {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        #[cfg(windows)]
        let mut command = gwt_core::process::hidden_command("powershell.exe");
        #[cfg(windows)]
        command.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$value = 0; while ($true) { $value = ($value + 1) % 1000000 }",
        ]);
        #[cfg(unix)]
        let mut command = gwt_core::process::hidden_command("sh");
        #[cfg(unix)]
        command.args(["-c", "while :; do :; done"]);
        let _helper = Helper(
            command
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        runtime["active_tool_calls"] = serde_json::json!([]);
        runtime["source_event"] = serde_json::json!("PostToolUse");
        gwt_github::cache::write_atomic(&path, &serde_json::to_vec(&runtime).unwrap()).unwrap();
        refresh_scheduler_child_activity(&mut helper_monitor, repo.path(), &now);
        assert_eq!(
            helper_monitor
                .autonomous_record(3809)
                .unwrap()
                .last_heartbeat,
            previous,
            "after tool completion even a busy persistent helper cannot extend RUN/activity"
        );
    }

    #[test]
    #[cfg(any(windows, unix))]
    fn issue_3809_production_reconciliation_retains_silent_owned_child_work() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().unwrap();
        let (session, mut monitor, now) = issue_3809_bound_activity_fixture(repo.path());
        let runtime_path =
            gwt_agent::runtime_state_path(&gwt_core::paths::gwt_sessions_dir(), &session.id);
        let runtime = gwt_agent::SessionRuntimeState::load(&runtime_path).unwrap();
        let mut legacy = runtime.clone();
        legacy.execution_identity = None;
        legacy.save(&runtime_path).unwrap();
        assert!(
            activity_session_root(&session).is_none(),
            "a census root without exact runtime identity cannot supply current progress"
        );
        runtime.save(&runtime_path).unwrap();
        struct OwnedChild(std::process::Child);
        impl Drop for OwnedChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        #[cfg(windows)]
        let mut command = gwt_core::process::hidden_command("powershell.exe");
        #[cfg(windows)]
        command.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$value = 0; while ($true) { $value = ($value + 1) % 1000000 }",
        ]);
        #[cfg(unix)]
        let mut command = gwt_core::process::hidden_command("sh");
        #[cfg(unix)]
        command.args(["-c", "while :; do :; done"]);
        let _child = OwnedChild(
            command
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let outcome = reconcile_scheduler_windows(&mut monitor, repo.path(), &now);
        assert!(
            outcome.released.is_empty(),
            "progressing owned work must keep its pane"
        );
        assert!(outcome.requeued.is_empty());
        assert!(monitor.take_pending_idle_pane_closes().is_empty());
        assert_eq!(monitor.active_issue_numbers(), vec![3809]);
        assert_eq!(
            monitor.inbox_item(3809).unwrap().state,
            MonitorInboxState::Launched
        );
        let activity = monitor
            .autonomous_record(3809)
            .unwrap()
            .last_heartbeat
            .clone()
            .unwrap();
        assert!(
            gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&activity).unwrap()
                >= gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&now).unwrap()
        );

        let settled = crate::cli::execution_state::settle(
            repo.path(),
            &session.id,
            crate::cli::execution_state::ExecutionSettlement::Blocked {
                reason: "stop the original holder".into(),
                missing_verification: None,
            },
        )
        .unwrap();
        assert!(matches!(
            settled,
            crate::cli::execution_state::SettleResult::Settled(_)
        ));
        refresh_scheduler_child_activity(
            &mut monitor,
            repo.path(),
            &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        );
        assert_eq!(
            monitor
                .autonomous_record(3809)
                .unwrap()
                .last_heartbeat
                .as_deref(),
            Some(activity.as_str()),
            "a settled holder's still-live child cannot refresh the activity clock"
        );
    }

    pub(crate) fn issue_3809_bound_activity_fixture(
        root: &Path,
    ) -> (gwt_agent::Session, SchedulerState, String) {
        use crate::cli::execution_state::{self, ExecutionOwnerKey, ExecutionOwnerKind};
        crate::cli::trusted_store::init_git_repo_with_origin(root);
        let owner = ExecutionOwnerKey {
            kind: ExecutionOwnerKind::Issue,
            number: 3809,
        };
        let session_id = "issue-3809-current-holder";
        execution_state::materialize_at_launch(
            root,
            owner.kind,
            owner.number,
            session_id,
            "gwt-execute",
            false,
        )
        .unwrap();
        execution_state::ensure_generation_ledger(
            root,
            owner,
            execution_state::LegacyActiveDisposition::Live,
        )
        .unwrap();
        let mut session =
            gwt_agent::Session::new(root, "work/issue-3809", gwt_agent::AgentId::Codex);
        session.id = session_id.into();
        session.linked_issue_number = Some(owner.number);
        session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: "issue".into(),
            owner_number: owner.number,
            identity: execution_state::current_execution_binding(root, owner)
                .unwrap()
                .unwrap(),
            capability_generation: 1,
        });
        session.update_status(gwt_agent::AgentStatus::Running);
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        session.save(&sessions_dir).unwrap();
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let started = crate::process::host_process_start_time(std::process::id()).unwrap();
        gwt_agent::SessionRuntimeState::for_execution_process(
            gwt_agent::AgentStatus::Running,
            &identity,
            1,
            started,
            std::process::id(),
            started,
        )
        .save(&gwt_agent::runtime_state_path(&sessions_dir, session_id))
        .unwrap();
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let old = (now - time::Duration::hours(2)).to_rfc3339();
        let now = now.to_rfc3339();
        let mut monitor = test_monitor(Default::default());
        monitor.set_autonomous_mode(true);
        monitor.terminal_queue_push(&[3809], "test", &old);
        monitor.record_candidate(issue(3809));
        monitor.complete_active_launch_at(3809, "tab-1::agent-1", &old);
        monitor.set_autonomous_phase(3809, crate::AutonomousPhase::Implementing);
        monitor.record_autonomous_heartbeat(3809, &old);
        monitor.record_window_snapshot(crate::SchedulerWindowSnapshot {
            project_tab_id: "tab-1".into(),
            observed_at: now.clone(),
            windows: vec![crate::SchedulerWindowObservation {
                monitor_owned: true,
                window_id: "tab-1::agent-1".into(),
                issue_number: Some(3809),
                status: crate::WindowState::Running,
                review_dispatch: false,
                hold_reason: None,
                last_output_at: Some(old),
                session_id: Some(session.id.clone()),
                task_agent: None,
            }],
        });
        (session, monitor, now)
    }

    #[test]
    fn issue_4783_verified_readoption_preserves_takeover_and_rejects_foreign_worktree() {
        use crate::cli::execution_state::{self, ExecutionOwnerKey, ExecutionOwnerKind};
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _session_env = [
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV),
            gwt_core::test_support::ScopedEnvOverride::unset(
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            ),
        ];
        let repo = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(repo.path());
        let owner = ExecutionOwnerKey {
            kind: ExecutionOwnerKind::Issue,
            number: 4783,
        };
        execution_state::materialize_at_launch(
            repo.path(),
            owner.kind,
            owner.number,
            "Elvor-old",
            "gwt-execute",
            false,
        )
        .unwrap();
        execution_state::ensure_generation_ledger(
            repo.path(),
            owner,
            execution_state::LegacyActiveDisposition::Live,
        )
        .unwrap();
        let mut session =
            gwt_agent::Session::new(repo.path(), "work/issue-4783", gwt_agent::AgentId::Codex);
        session.id = "Elvor-old".into();
        session.linked_issue_number = Some(4783);
        session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: "issue".into(),
            owner_number: 4783,
            identity: execution_state::current_execution_binding(repo.path(), owner)
                .unwrap()
                .unwrap(),
            capability_generation: 1,
        });
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        let mut snapshot = crate::SchedulerWindowSnapshot {
            project_tab_id: "tab-1".into(),
            observed_at: "2026-10-15T00:00:00Z".into(),
            windows: vec![crate::SchedulerWindowObservation {
                monitor_owned: true,
                window_id: "tab-1::agent-87".into(),
                issue_number: Some(4783),
                status: crate::WindowState::Running,
                review_dispatch: false,
                hold_reason: None,
                last_output_at: None,
                session_id: Some(session.id.clone()),
                task_agent: None,
            }],
        };
        let expected = BTreeMap::from([("tab-1::agent-87".to_string(), 4783)]);
        assert_eq!(
            verified_live_launch_owners(repo.path(), &snapshot, &snapshot.observed_at),
            expected
        );
        let mut future = snapshot.clone();
        future.observed_at = "2026-10-15T00:10:00Z".into();
        assert!(
            verified_live_launch_owners(repo.path(), &future, &snapshot.observed_at).is_empty()
        );

        let other = repo.path().join("other");
        std::fs::create_dir(&other).unwrap();
        session.worktree_path = other;
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        assert!(
            verified_live_launch_owners(repo.path(), &snapshot, &snapshot.observed_at).is_empty()
        );
        session.worktree_path = repo.path().into();
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();

        let takeover = execution_state::GenerationTakeoverRequest {
            operation_id: "readopt-takeover".into(),
            principal_id: "gwt-host-continuation".into(),
            work_id: None,
            source: None,
            from_session_id: session.id.clone(),
            to_session_id: "Elvor".into(),
            reason: "verified dead predecessor".into(),
            requested_at: gwt_core::timestamp::UtcTimestamp::now(),
        };
        execution_state::prepare_generation_takeover(repo.path(), owner, &takeover).unwrap();
        let binding =
            execution_state::activate_generation_takeover(repo.path(), owner, &takeover).unwrap();
        assert!(
            verified_live_launch_owners(repo.path(), &snapshot, &snapshot.observed_at).is_empty()
        );
        session.id = "Elvor".into();
        let session_binding = session.execution_binding.as_mut().unwrap();
        session_binding.session_id = session.id.clone();
        session_binding.identity = binding;
        session.save(&gwt_core::paths::gwt_sessions_dir()).unwrap();
        snapshot.windows[0].session_id = Some(session.id.clone());
        assert_eq!(
            verified_live_launch_owners(repo.path(), &snapshot, &snapshot.observed_at),
            expected
        );
        let settled = execution_state::settle(
            repo.path(),
            &session.id,
            execution_state::ExecutionSettlement::Blocked {
                reason: "operator decision".into(),
                missing_verification: None,
            },
        )
        .unwrap();
        assert!(matches!(settled, execution_state::SettleResult::Settled(_)));
        assert_eq!(
            verified_live_launch_owners(repo.path(), &snapshot, &snapshot.observed_at),
            expected,
            "an authentic same-Session lifecycle prefix remains valid"
        );
    }

    #[test]
    fn issue_4783_readoption_requires_a_readable_session() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(repo.path());
        for unreadable in [false, true] {
            if unreadable {
                std::fs::create_dir_all(gwt_core::paths::gwt_sessions_dir()).unwrap();
                std::fs::write(
                    gwt_core::paths::gwt_sessions_dir().join("missing.toml"),
                    "broken[",
                )
                .unwrap();
            }
            let mut monitor = test_monitor_with_prefs(
                crate::SchedulerConfig::default(),
                crate::SchedulerPrefs {
                    launch_bindings: BTreeMap::from([("tab-1::agent-87".into(), 5023)]),
                    ..Default::default()
                },
            );
            monitor.record_window_snapshot(crate::SchedulerWindowSnapshot {
                project_tab_id: "tab-1".into(),
                observed_at: "2026-10-15T00:00:00Z".into(),
                windows: vec![crate::SchedulerWindowObservation {
                    monitor_owned: true,
                    window_id: "tab-1::agent-87".into(),
                    issue_number: Some(5023),
                    status: crate::WindowState::Running,
                    review_dispatch: false,
                    hold_reason: None,
                    last_output_at: None,
                    session_id: Some("missing".into()),
                    task_agent: None,
                }],
            });

            reconcile_scheduler_windows(&mut monitor, repo.path(), "2026-10-15T00:00:00Z");

            assert_eq!(
                monitor.launched_window_id(5023),
                None,
                "unreadable={unreadable}"
            );
            assert_eq!(
                monitor.prefs().launch_bindings.get("tab-1::agent-87"),
                Some(&5023)
            );

            let mut bound = test_monitor(crate::SchedulerConfig::default());
            bound.record_candidate(issue(5023));
            bound.complete_active_launch_at(5023, "tab-1::old", "2026-10-14T00:00:00Z");
            let mut snapshot = monitor
                .fresh_window_snapshot("2026-10-15T00:00:00Z")
                .unwrap()
                .clone();
            snapshot.windows.push(crate::SchedulerWindowObservation {
                monitor_owned: true,
                window_id: "tab-1::old".into(),
                issue_number: Some(5023),
                status: crate::WindowState::Stopped,
                review_dispatch: false,
                hold_reason: None,
                last_output_at: None,
                session_id: None,
                task_agent: None,
            });
            bound.record_window_snapshot(snapshot);
            let outcome =
                reconcile_scheduler_windows(&mut bound, repo.path(), "2026-10-15T00:00:00Z");
            assert!(
                outcome.rebound.is_empty(),
                "an unreadable Session cannot become the replacement binding: {outcome:?}"
            );
            assert_ne!(
                bound.launched_window_id(5023).as_deref(),
                Some("tab-1::agent-87")
            );
        }
    }

    fn issue(number: u64) -> SchedulerIssue {
        SchedulerIssue {
            author_login: None,
            number,
            title: format!("Issue {number}"),
            labels: vec!["auto-improve".to_string()],
            state: SchedulerIssueState::Open,
            body: None,
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: Some("2026-08-15T00:00:00Z".to_string()),
        }
    }

    #[test]
    fn urgent_assignment_loader_reuses_revision_and_fetches_changed_urgent_only() {
        let mut cached = issue(1);
        cached.labels.push("urgent".into());
        cached.updated_at = Some("2026-10-03T00:00:00Z".into());
        let mut changed = cached.clone();
        changed.number = 2;
        changed.updated_at = Some("2026-10-03T01:00:00Z".into());
        let mut monitor = test_monitor(Default::default());
        let prior = LabelAssignment {
            actor: Some("first".into()),
            created_at: "2026-10-02T00:00:00Z".into(),
        };
        for number in [1, 2] {
            let mut old = cached.clone();
            old.number = number;
            monitor.observe_urgent_issue(&old, "2026-10-03T00:00:00Z");
            monitor.record_urgent_assignment(number, old.updated_at.as_deref(), &prior);
        }
        let fresh = LabelAssignment {
            actor: Some("second".into()),
            created_at: "2026-10-03T01:00:00Z".into(),
        };
        let mut calls = Vec::new();
        let assignments = load_urgent_assignments_with(
            &[cached, changed, issue(3)],
            &monitor.prefs(),
            |number| {
                calls.push(number);
                Ok::<_, String>(Some(fresh.clone()))
            },
        );
        assert_eq!(calls, vec![2]);
        assert_eq!(assignments.get(&1), Some(&prior));
        assert_eq!(assignments.get(&2), Some(&fresh));
    }

    #[test]
    fn urgent_assignment_failed_refresh_preserves_fifo_and_retries() {
        let mut first = issue(1);
        first.labels.push("urgent".into());
        first.updated_at = Some("2026-10-03T03:00:00Z".into());
        let mut second = first.clone();
        second.number = 2;
        let mut monitor = test_monitor(Default::default());
        monitor.terminal_queue_push(&[1, 2], "test", "2026-10-03T03:00:00Z");
        for (issue, assigned_at) in [
            (&first, "2026-10-03T01:00:00Z"),
            (&second, "2026-10-03T02:00:00Z"),
        ] {
            monitor.observe_urgent_issue(issue, "2026-10-03T03:00:00Z");
            monitor.record_urgent_assignment(
                issue.number,
                issue.updated_at.as_deref(),
                &LabelAssignment {
                    actor: Some("actor".into()),
                    created_at: assigned_at.into(),
                },
            );
        }
        first.updated_at = Some("2026-10-03T04:00:00Z".into());
        monitor.observe_urgent_issue(&first, "2026-10-03T04:00:00Z");
        let failed =
            load_urgent_assignments_with(std::slice::from_ref(&first), &monitor.prefs(), |_| {
                Err::<Option<LabelAssignment>, _>("events unavailable")
            });
        assert!(failed.is_empty());
        let projection = monitor.urgent_queue_projection(&crate::process::current_hostname());
        assert_eq!(
            projection
                .entries
                .iter()
                .map(|entry| entry.number)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(
            projection.entries[0].assigned_at.as_deref(),
            Some("2026-10-03T01:00:00Z")
        );

        // A failed refresh preserves ordering, but must not mark the new
        // revision's event history as successfully fetched.
        let mut retried = false;
        let refreshed =
            load_urgent_assignments_with(std::slice::from_ref(&first), &monitor.prefs(), |_| {
                retried = true;
                Ok::<_, String>(Some(LabelAssignment {
                    actor: Some("other".into()),
                    created_at: "2026-10-03T04:00:00Z".into(),
                }))
            });
        assert!(retried);
        monitor.record_urgent_assignment(1, first.updated_at.as_deref(), &refreshed[&1]);
        let projection = monitor.urgent_queue_projection(&crate::process::current_hostname());
        assert_eq!(
            projection
                .entries
                .iter()
                .map(|entry| entry.number)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(projection.entries[0].assigned_by.as_deref(), Some("other"));
    }

    #[test]
    fn issue_4157_related_pr_readbacks_preserve_unknown_and_release_terminal_or_repair() {
        use gwt_git::pr_status::{parse_pr_inventory_json, PrState};
        let related = BTreeMap::from([
            (42, (vec![7, 8], false)),
            (43, (vec![7], true)),
            (44, (vec![8], true)),
            (45, (vec![], true)),
            (46, (vec![], false)),
        ]);
        let now = "2026-10-21T00:00:00Z".parse().unwrap();
        let item = parse_pr_inventory_json(
            r#"[{"number":7,"state":"OPEN","isDraft":false,"headRefName":"other-branch","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","statusCheckRollup":[{"status":"IN_PROGRESS"}]}]"#,
            now,
        ).unwrap().remove(0);
        let mut calls = Vec::new();
        let observations = collect_open_pr_launch_observations(&related, |number| {
            calls.push(number);
            if number == 8 {
                return Err("read failed".into());
            }
            Ok((PrState::Open, item.clone()))
        });
        assert_eq!(calls, vec![7, 8], "a PR linked to two Issues is read once");
        assert_eq!(observations[&42].as_ref().unwrap().lifecycle, "IN-PROGRESS");
        assert_eq!(observations[&42], observations[&43]);
        assert!(
            !observations.contains_key(&44),
            "a failed read cannot clear a hold"
        );
        assert_eq!(observations[&45], None, "successful absence clears a hold");
        assert!(
            !observations.contains_key(&46),
            "partial discovery cannot clear a hold"
        );
        for state in [PrState::Open, PrState::Closed, PrState::Merged] {
            let observations = collect_open_pr_launch_observations(&related, |_| {
                let mut item = item.clone();
                item.lifecycle = "CI-RED".into();
                Ok((state, item))
            });
            assert!(observations.values().all(Option::is_none));
        }
    }

    #[test]
    fn issue_6877_launch_readback_ignores_unselected_queue_labels() {
        use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
        use gwt_git::pr_status::{parse_pr_inventory_json, PrState};

        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(tmp.path().join("home"));
        let repo_path = tmp.path().join("workspace");
        std::fs::create_dir_all(&repo_path).unwrap();
        assert!(gwt_core::process::hidden_command("git")
            .args(["init", "--bare"])
            .arg(repo_path.join("repo.git"))
            .output()
            .unwrap()
            .status
            .success());
        let calls = tmp.path().join("gh-calls.log");
        let fake_gh = write_bare_repo_bound_fake_gh(&tmp.path().join("bin"), &calls);
        let mut path_entries = vec![fake_gh.parent().unwrap().to_path_buf()];
        if let Some(existing) = std::env::var_os("PATH") {
            path_entries.extend(std::env::split_paths(&existing));
        }
        let _path = ScopedEnvOverride::set("PATH", std::env::join_paths(path_entries).unwrap());
        let _sandbox = ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let mut monitor = test_monitor(Default::default());
        monitor.terminal_queue_push(&[42], "test", "2026-11-13T00:00:00Z");
        let mut prefs = monitor.prefs();
        prefs.urgent_queue.grants.insert(
            45,
            crate::scheduler::SchedulerUrgentGrant {
                label_present: true,
                observed_at: "2026-11-13T00:00:00Z".into(),
                issue_updated_at: None,
                assignment_revision: None,
                assigned_by: None,
                assigned_at: None,
            },
        );
        prefs
            .merged_issue_settlements
            .push(crate::MergedIssueSettlement {
                issue_number: 46,
                pr_number: 9,
                merge_sha: None,
                action: crate::MergedIssueSettlementAction::ContinueWork {
                    unmet: vec!["AC-1".into()],
                },
                settled_at: "2026-11-13T00:00:00Z".into(),
                verification_declaration: None,
            });
        prefs.open_pr_observations.insert(
            43,
            crate::scheduler::SchedulerOpenPrObservation {
                observed_at: "2020-01-01T00:00:00Z".into(),
                hold: Some(crate::scheduler::SchedulerOpenPrHold {
                    pr_number: 8,
                    lifecycle: "IN-PROGRESS".into(),
                    auto_merge_enabled: None,
                }),
            },
        );
        let issues: Vec<_> = [
            (42, vec![]),
            (43, vec!["gwt-queued"]),
            (44, vec!["urgent"]),
            (45, vec![]),
            (46, vec!["gwt-queued"]),
            (47, vec![]),
        ]
        .into_iter()
        .map(|(number, labels)| SchedulerIssue {
            labels: labels.into_iter().map(str::to_string).collect(),
            ..issue(number)
        })
        .collect();
        let now = Instant::now();
        // Cached complete histories expose the actual loader's read frontier.
        for issue in &issues {
            LINKED_PR_READS.insert(
                linked_pr_read_key("issue6877", "launch-frontier", issue.number),
                now,
                vec![],
            );
        }
        let item = parse_pr_inventory_json(
            r#"[{"number":7,"state":"OPEN","isDraft":false,"headRefName":"work/issue-42","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","statusCheckRollup":[{"status":"IN_PROGRESS"}]}]"#,
            gwt_core::timestamp::UtcTimestamp::now(),
        ).unwrap().remove(0);
        PR_LIFECYCLE_READS.insert(
            format!("{}#7", repo_path.display()),
            now,
            (PrState::Open, item),
        );
        let _timer =
            gwt_git::gh_rest::ScopedMonitorReadMaxAge::enter(SCHEDULER_PERIODIC_READ_MAX_AGE);
        let (observations, observed_at, linked) = load_open_pr_launch_observations(
            &repo_path,
            "issue6877",
            "launch-frontier",
            &issues,
            &prefs,
            &mut |result| assert!(result.is_ok(), "inventory fixture failed: {result:?}"),
        );
        assert!(
            !linked.contains_key(&43),
            "a global queue label does not nominate local PR reads"
        );
        assert_eq!(
            linked.keys().copied().collect::<Vec<_>>(),
            vec![42, 46],
            "an urgent label does not nominate local PR reads either"
        );
        assert!(observations.get(&42).is_some_and(Option::is_some));
        assert!(
            !observations.contains_key(&43),
            "unselected holds stay unknown"
        );
        monitor = test_monitor_with_prefs(Default::default(), prefs.clone());
        monitor.reconcile_open_pr_holds(&observations, observed_at.as_deref().unwrap());
        assert_eq!(
            monitor.prefs().open_pr_observations[&43],
            prefs.open_pr_observations[&43]
        );
        assert!(!std::fs::read_to_string(&calls)
            .unwrap()
            .replace('"', "")
            .contains("pr view 8 "));
    }

    #[test]
    fn issue_4157_loaded_pr_observation_blocks_claim_and_new_autonomous_attempt() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let mut candidate = issue(42);
        candidate.labels.push("auto-merge".into());
        candidate.body = Some("## Acceptance Criteria\n- [ ] AC-1: delivery\n".into());
        let mut loaded = LoadedSchedulerCandidates {
            issues: vec![candidate],
            source: SchedulerCandidateSource::Live,
            live_error: None,
            readiness_failures: Vec::new(),
            urgent_assignments: BTreeMap::new(),
            open_pr_observations: BTreeMap::from([(
                42,
                Some(crate::scheduler::SchedulerOpenPrHold {
                    pr_number: 7,
                    lifecycle: "IN-PROGRESS".into(),
                    auto_merge_enabled: None,
                }),
            )]),
            open_pr_observed_at: Some("2026-10-21T00:00:00Z".into()),
            linked_prs: BTreeMap::new(),
            issue_parents: Default::default(),
        };
        let mut monitor = test_monitor(crate::SchedulerConfig {
            enabled: true,
            ..Default::default()
        });
        monitor.set_autonomous_mode(true);
        monitor.terminal_queue_push(&[42], "test", "2026-10-21T00:00:00Z");
        scan_loaded_scheduler_candidates(
            &mut monitor,
            &loaded,
            home.path(),
            "2026-10-21T00:01:00Z",
        );
        assert!(monitor.claim_probe_plan(1).1.is_empty());
        assert!(autonomous_eligibility_candidates(
            &monitor,
            &loaded.issues,
            "2026-10-21T00:01:00Z"
        )
        .is_empty());
        loaded.open_pr_observations.insert(42, None);
        loaded.open_pr_observed_at = Some("2026-10-21T00:02:00Z".into());
        scan_loaded_scheduler_candidates(
            &mut monitor,
            &loaded,
            home.path(),
            "2026-10-21T00:02:00Z",
        );
        assert_eq!(monitor.claim_probe_plan(1).1, vec![42]);
        assert_eq!(
            autonomous_eligibility_candidates(&monitor, &loaded.issues, "2026-10-21T00:02:00Z")
                .len(),
            1
        );
    }

    #[test]
    fn urgent_assignment_loaded_metadata_reaches_status_projection() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path().join("home"));
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut urgent = issue(7);
        urgent.labels.push("urgent".into());
        let loaded = LoadedSchedulerCandidates {
            open_pr_observations: BTreeMap::new(),
            open_pr_observed_at: None,
            linked_prs: BTreeMap::new(),
            issues: vec![urgent],
            source: SchedulerCandidateSource::Live,
            live_error: None,
            readiness_failures: Vec::new(),
            urgent_assignments: BTreeMap::from([(
                7,
                LabelAssignment {
                    actor: Some("octocat".into()),
                    created_at: "2026-10-02T00:00:00Z".into(),
                },
            )]),
            issue_parents: Default::default(),
        };
        let mut monitor = test_monitor(Default::default());
        monitor.terminal_queue_push(&[7], "operator", "2026-10-03T00:00:00Z");
        scan_loaded_scheduler_candidates(&mut monitor, &loaded, &repo, "2026-10-03T00:00:00Z");
        let status = monitor.status_view();
        let entry = status
            .terminal_queue
            .iter()
            .find(|entry| entry.number == 7)
            .unwrap();
        assert_eq!(entry.assigned_by.as_deref(), Some("octocat"));
        assert_eq!(entry.assigned_at.as_deref(), Some("2026-10-02T00:00:00Z"));
    }

    fn github_issue(number: u64) -> IssueSnapshot {
        IssueSnapshot {
            author_login: None,
            number: IssueNumber(number),
            title: format!("Issue {number}"),
            body: String::new(),
            labels: vec![],
            state: IssueState::Open,
            updated_at: UpdatedAt::new("t1"),
            comments: vec![],
        }
    }

    fn live_spec(number: u64, labels: &[&str], updated_at: Option<&str>) -> gwt_git::issue::Issue {
        let mut issue = live_issue(number, labels, updated_at);
        issue.body = Some(format!("<!-- gwt-spec id={number} version=1 -->"));
        issue
    }

    fn live_issue(number: u64, labels: &[&str], updated_at: Option<&str>) -> gwt_git::issue::Issue {
        gwt_git::issue::Issue {
            author_login: None,
            number,
            title: format!("Issue {number}"),
            state: "OPEN".to_string(),
            labels: labels.iter().map(|label| (*label).to_string()).collect(),
            assignee: None,
            body: None,
            url: format!("https://github.com/example/repo/issues/{number}"),
            updated_at: updated_at.map(str::to_string),
            parent_number: None,
        }
    }

    #[test]
    fn issue_5603_readiness_refresh_preserves_the_launch_reserve() {
        let temp = tempfile::tempdir().unwrap();
        let now = std::time::Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(now);
        let scan_deadline = now + std::time::Duration::from_secs(60);
        let _scan = gwt_core::operation_deadline::ScopedOperationDeadline::enter(scan_deadline);
        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![live_spec(42, &[], Some("t1"))],
            temp.path(),
            |_| {
                let deadline = gwt_core::operation_deadline::current().unwrap();
                assert!(deadline <= scan_deadline - SCHEDULER_LAUNCH_RESERVE);
                assert!(deadline <= now + scheduler_readback_budget());
                Err("readback timed out".to_string())
            },
        );
        assert_eq!(issues.len(), 1);
        assert_eq!(errors.len(), 1);
        ensure_scan_deadline(SchedulerScanStage::CandidateLoad).unwrap();
    }

    fn structured_spec(number: u64, updated_at: &str, plan: &str, tasks: &str) -> IssueSnapshot {
        IssueSnapshot {
            author_login: None,
            number: IssueNumber(number),
            title: format!("SPEC {number}"),
            body: format!(
                "<!-- gwt-spec id={number} version=1 -->\n\
                 <!-- sections:\n\
                 spec=body\n\
                 plan=body\n\
                 tasks=body\n\
                 -->\n\n\
                 <!-- artifact:spec BEGIN -->\nSpec body\n<!-- artifact:spec END -->\n\n\
                 <!-- artifact:plan BEGIN -->\n{plan}\n<!-- artifact:plan END -->\n\n\
                 <!-- artifact:tasks BEGIN -->\n{tasks}\n<!-- artifact:tasks END -->"
            ),
            labels: vec![],
            state: IssueState::Open,
            updated_at: UpdatedAt::new(updated_at),
            comments: Vec::new(),
        }
    }

    #[test]
    fn live_spec_readiness_reuses_only_matching_cache_generation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        cache
            .write_snapshot(&structured_spec(
                42,
                "2026-08-05T10:00:00Z",
                "Plan body",
                "- [ ] T-001",
            ))
            .expect("write matching spec cache");
        cache
            .write_snapshot(&structured_spec(
                43,
                "2026-08-05T10:00:00Z",
                "   ",
                "- [ ] T-001",
            ))
            .expect("write empty-plan spec cache");
        cache
            .write_snapshot(&structured_spec(
                44,
                "2026-08-05T10:00:00Z",
                "Plan body",
                "\n\t",
            ))
            .expect("write empty-tasks spec cache");
        let mut refreshes = 0;

        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![
                live_spec(42, &[], Some("2026-08-05T10:00:00Z")),
                live_spec(43, &[], Some("2026-08-05T10:00:00Z")),
                live_spec(44, &[], Some("2026-08-05T10:00:00Z")),
            ],
            dir.path(),
            |_| {
                refreshes += 1;
                Ok(())
            },
        );

        assert_eq!(errors.len(), 2);
        assert!(errors[0].reason.contains("plan section missing or empty"));
        assert!(errors[1]
            .reason
            .contains("tasks section missing or empty (0 tasks)"));
        assert_eq!(
            refreshes, 2,
            "incomplete artifacts must be retried even at the same revision"
        );
        assert_eq!(
            issues[0].readiness,
            crate::SchedulerReadiness::ReadyWithOpenTasks
        );
        assert_eq!(
            issues[0].title, "Issue 42",
            "cache reuse preserves live metadata"
        );
        assert!(issues[0].labels.is_empty());
        assert_eq!(issues[1].readiness, crate::SchedulerReadiness::NotReady);
        assert_eq!(issues[2].readiness, crate::SchedulerReadiness::NotReady);
    }

    /// Issue #9043: a SPEC without its own requirements is not ready, and the
    /// row names that section. A complete SPEC and a plain Issue stay as
    /// they were.
    #[test]
    fn issue_9043_a_spec_without_requirements_is_not_ready() {
        let updated_at = "2026-08-05T10:00:00Z";
        let complete = structured_spec(41, updated_at, "Plan", "- [ ] T-001");
        let mut empty = structured_spec(42, updated_at, "Plan", "- [ ] T-001");
        empty.body = empty.body.replace("\nSpec body\n", "\n \n");
        let mut absent = structured_spec(43, updated_at, "Plan", "- [ ] T-001");
        absent.body = absent.body.replace("spec=body\n", "").replace(
            "<!-- artifact:spec BEGIN -->\nSpec body\n<!-- artifact:spec END -->\n\n",
            "",
        );
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(dir.path().to_path_buf());
        let read = |snapshot: &IssueSnapshot| {
            cache.write_snapshot(snapshot).unwrap();
            let entry = cache.load_entry(snapshot.number).unwrap();
            (
                spec_cache_entry_readiness(&entry),
                spec_cache_entry_readiness_failure(&entry),
            )
        };
        assert_eq!(
            read(&complete),
            (crate::SchedulerReadiness::ReadyWithOpenTasks, None)
        );
        for snapshot in [&empty, &absent] {
            assert_eq!(
                read(snapshot),
                (
                    crate::SchedulerReadiness::NotReady,
                    Some("SPEC readiness incomplete: spec section missing or empty".into())
                )
            );
        }
        let mut plain = structured_spec(44, updated_at, "Plan", "- [ ] T-001");
        plain.body = "Fix the login screen".into();
        cache.write_snapshot(&plain).unwrap();
        assert_eq!(
            cached_scheduler_candidate(cache.load_entry(plain.number).unwrap()).readiness,
            crate::SchedulerReadiness::NotApplicable
        );
    }

    fn multipart_spec(updated_at: &str) -> IssueSnapshot {
        let mut snapshot = structured_spec(42, updated_at, "Plan", "");
        snapshot.body = snapshot
            .body
            .replace("tasks=body", "tasks=comment:701,comment:702");
        snapshot.comments = vec![
            CommentSnapshot {
                id: CommentId(701),
                body: "<!-- artifact:tasks BEGIN part=1/2 -->\n- [x] T-001\n<!-- artifact:tasks END part=1/2 -->".into(),
                updated_at: UpdatedAt::new(updated_at), origin: None,
            },
            CommentSnapshot {
                id: CommentId(702),
                body: "<!-- artifact:tasks BEGIN part=2/2 -->\n- [ ] T-002\n<!-- artifact:tasks END part=2/2 -->".into(),
                updated_at: UpdatedAt::new(updated_at), origin: None,
            },
        ];
        snapshot
    }

    #[test]
    fn issue_6880_multipart_repost_accepts_newer_authoritative_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(dir.path().to_path_buf());
        let mut replacement = multipart_spec("2026-11-08T15:39:00Z");
        replacement.title = "Replacement title".into();
        replacement.author_login = Some("akiojin".into());
        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![live_spec(42, &[], Some("2026-11-08T15:38:53Z"))],
            dir.path(),
            |_| {
                cache
                    .write_snapshot(&replacement)
                    .map_err(|error| error.to_string())
            },
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(issues[0].readiness, SchedulerReadiness::ReadyWithOpenTasks);
        assert_eq!(
            issues[0].updated_at.as_deref(),
            Some("2026-11-08T15:39:00Z")
        );
        assert_eq!(issues[0].title, replacement.title);
        assert_eq!(issues[0].author_login, replacement.author_login);

        // A later close/label change must travel with that same authoritative read.
        replacement.state = IssueState::Closed;
        replacement.labels = vec!["bug".into()];
        replacement.body = "Replaced by plain Issue".into();
        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![live_spec(42, &[], Some("2026-11-08T15:38:53Z"))],
            dir.path(),
            |_| {
                cache
                    .write_snapshot(&replacement)
                    .map_err(|error| error.to_string())
            },
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(issues[0].state, SchedulerIssueState::Closed);
        assert_eq!(issues[0].labels, vec!["bug"]);
        assert_eq!(issues[0].readiness, SchedulerReadiness::NotApplicable);
    }

    /// The schedule asks for the owner of every Issue a Session ever worked on,
    /// on every scan.
    #[test]
    fn the_spec_owner_of_an_unchanged_cached_issue_is_read_once() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(dir.path().to_path_buf());
        let mut issue = structured_spec(42, "2026-11-08T15:39:00Z", "Plan", "");
        issue.labels = vec!["bug".to_string()];
        issue.body = "## Related SPECs\n\n#3671\n".to_string();
        cache.write_snapshot(&issue).unwrap();
        let reads = || SPEC_OWNER_READS.with(std::cell::Cell::get);
        let before = reads();

        assert_eq!(spec_owner_in_cache(dir.path(), 42), Some(3671));
        assert_eq!(spec_owner_in_cache(dir.path(), 42), Some(3671));
        assert_eq!(reads() - before, 1);
        assert_eq!(spec_owner_in_cache(dir.path(), 43), None, "not cached");

        issue.body = "## Related SPECs\n\nSPEC-2805 (moved)\n".to_string();
        cache.write_snapshot(&issue).unwrap();
        assert_eq!(spec_owner_in_cache(dir.path(), 42), Some(2805));
        issue.body = "<!-- gwt-spec id=42 version=1 -->".into();
        cache.write_snapshot(&issue).unwrap();
        assert_eq!(spec_owner_in_cache(dir.path(), 42), Some(42));
    }

    #[test]
    fn issue_6880_incomplete_artifacts_recover_on_next_scan_without_requeue() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(dir.path().to_path_buf());
        let revision = "2026-11-08T15:39:00Z";
        let mut partial = multipart_spec(revision);
        partial.comments.pop();
        let mut monitor = test_monitor(crate::SchedulerConfig::default());
        monitor.terminal_queue_push(&[42], "test", revision);
        let mut projections = Vec::new();
        for (snapshot, reason) in [
            (partial, Some("702")),
            (structured_spec(42, revision, "Plan", ""), Some("tasks")),
            (multipart_spec(revision), None),
        ] {
            cache.write_snapshot(&snapshot).unwrap();
            let mut refreshes = 0;
            let (issues, errors) = scheduler_candidates_with_readiness(
                vec![live_spec(42, &[], Some(revision))],
                dir.path(),
                |_| {
                    refreshes += 1;
                    Ok(())
                },
            );
            monitor.record_candidate(issues[0].clone());
            monitor.record_readiness_refresh_failures(&errors);
            let row = monitor.inbox_item(42).unwrap();
            if let Some(reason) = reason {
                assert_eq!(refreshes, 1, "incomplete cache must not be sticky");
                assert_eq!(row.state, crate::MonitorInboxState::NotReady);
                assert!(
                    row.exclusion_reason.as_deref().unwrap().contains(reason),
                    "{:?}",
                    row.exclusion_reason
                );
                if reason == "tasks" {
                    assert!(row.exclusion_reason.as_deref().unwrap().contains("0 tasks"));
                }
                let cached_issues = load_cached_scheduler_candidates(dir.path()).unwrap();
                let fallback_errors =
                    cached_readiness_failures(&cached_issues, &[Some(dir.path().to_path_buf())]);
                assert_eq!(fallback_errors.len(), 1);
                assert!(fallback_errors[0].reason.contains(reason));
                assert!(monitor.queued_issue_numbers().is_empty());
            } else {
                assert_eq!(issues[0].readiness, SchedulerReadiness::ReadyWithOpenTasks);
                assert_eq!(row.state, crate::MonitorInboxState::Queued);
                assert!(row.exclusion_reason.is_none());
                assert_eq!(monitor.queued_issue_numbers(), vec![42]);
            }
            projections.push(serde_json::json!({
                "status": monitor.agent_status(),
                "inbox": monitor.inbox_view_at(revision),
            }));
        }
        println!(
            "ISSUE6880_NORMALIZED={}",
            serde_json::to_string(&projections).unwrap()
        );
    }

    #[test]
    fn structured_spec_task_completion_is_explicit_and_fail_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        for (number, tasks) in [
            (41, "- [x] T-001\n- [X] T-002"),
            (42, "- [x] T-001\n- [ ] T-002"),
            (43, "Tasks are described without checkboxes"),
            (44, "- [x] T-001\n- [?] malformed task marker"),
            (
                45,
                "```markdown\n- [x] example only\n```\n1. [x] T-001\n2. [ ] T-002",
            ),
            (46, "```markdown\n~~~\n- [x] example only\n~~~\n```"),
            (47, "    - [x] indented code only"),
            (48, "- [x] T-001\n    - [ ] T-002"),
            // Issue #4146 AC-2: every checkbox is `[x]`, but the plain rows
            // below them are untracked work, so the Issue is not complete.
            (49, "- [x] T-001\n- T-002 never tracked"),
            (
                50,
                "- [x] T-L101 replacement delivered\n\
                 - [ ] T364 excluded from the backlog <!-- gwt-task: historical -->\n\
                 - [ ] T-600 superseded by T-L101 <!-- gwt-task: historical -->",
            ),
        ] {
            cache
                .write_snapshot(&structured_spec(number, "t1", "Plan", tasks))
                .expect("write spec");
        }
        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![
                live_spec(41, &[], Some("t1")),
                live_spec(42, &[], Some("t1")),
                live_spec(43, &[], Some("t1")),
                live_spec(44, &[], Some("t1")),
                live_spec(45, &[], Some("t1")),
                live_spec(46, &[], Some("t1")),
                live_spec(47, &[], Some("t1")),
                live_spec(48, &[], Some("t1")),
                live_spec(49, &[], Some("t1")),
                live_spec(50, &[], Some("t1")),
            ],
            dir.path(),
            |_| panic!("matching cache must not refresh"),
        );

        assert!(errors.is_empty());
        assert_eq!(
            issues
                .iter()
                .map(|issue| issue.readiness)
                .collect::<Vec<_>>(),
            vec![
                SchedulerReadiness::ReadyWithCompletedTasks,
                SchedulerReadiness::ReadyWithOpenTasks,
                SchedulerReadiness::Ready,
                SchedulerReadiness::ReadyWithOpenTasks,
                SchedulerReadiness::ReadyWithOpenTasks,
                SchedulerReadiness::Ready,
                SchedulerReadiness::ReadyWithOpenTasks,
                SchedulerReadiness::ReadyWithOpenTasks,
                SchedulerReadiness::ReadyWithOpenTasks,
                SchedulerReadiness::ReadyWithCompletedTasks,
            ]
        );
    }

    #[test]
    fn linked_pr_completion_only_short_circuits_closed_ordinary_issues() {
        let ordinary = SchedulerIssue {
            updated_at: Some("2026-08-10T00:00:00Z".to_string()),
            ..issue(42)
        };
        let merged = |merged_at: Option<&str>| crate::cli::LinkedPrSummary {
            number: 99,
            title: "fix".to_string(),
            state: "MERGED".to_string(),
            url: "https://example.test/pull/99".to_string(),
            will_close_target: true,
            merged_at: merged_at.map(str::to_string),
        };

        assert!(!linked_pr_completion_is_fresh_for_issue(
            &ordinary,
            &[merged(Some("2026-08-11T00:00:00Z"))]
        ));
        assert!(!linked_pr_completion_is_fresh_for_issue(
            &ordinary,
            &[merged(Some("2026-08-09T00:00:00Z"))]
        ));
        assert!(!linked_pr_completion_is_fresh_for_issue(
            &ordinary,
            &[merged(None)]
        ));
        let closed_ordinary = SchedulerIssue {
            state: SchedulerIssueState::Closed,
            ..ordinary.clone()
        };
        assert!(linked_pr_completion_is_fresh_for_issue(
            &closed_ordinary,
            &[]
        ));

        let complete_spec = SchedulerIssue {
            body: Some("<!-- gwt-spec id=42 version=1 -->".into()),
            readiness: SchedulerReadiness::ReadyWithCompletedTasks,
            ..ordinary.clone()
        };
        let incomplete_spec = SchedulerIssue {
            readiness: SchedulerReadiness::ReadyWithOpenTasks,
            ..complete_spec.clone()
        };
        assert!(linked_pr_completion_is_fresh_for_issue(
            &complete_spec,
            &[merged(Some("2026-08-09T00:00:00Z"))],
        ));
        assert!(!linked_pr_completion_is_fresh_for_issue(
            &incomplete_spec,
            &[merged(Some("2026-08-11T00:00:00Z"))],
        ));
        let missing_revision_spec = SchedulerIssue {
            updated_at: None,
            ..complete_spec
        };
        assert!(!linked_pr_completion_is_fresh_for_issue(
            &missing_revision_spec,
            &[merged(Some("2026-08-11T00:00:00Z"))],
        ));
    }

    #[test]
    fn stale_or_missing_live_spec_cache_is_refreshed_per_issue_and_fails_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        cache
            .write_snapshot(&structured_spec(
                42,
                "2026-08-05T09:00:00Z",
                "stale plan",
                "stale tasks",
            ))
            .expect("write stale spec cache");
        let refreshed_cache = Cache::new(dir.path().to_path_buf());
        let mut refreshed_numbers = Vec::new();

        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![
                live_spec(42, &[], Some("2026-08-05T10:00:00Z")),
                live_spec(43, &[], None),
                live_issue(44, &["bug"], Some("2026-08-05T10:00:00Z")),
            ],
            dir.path(),
            |number| {
                refreshed_numbers.push(number.0);
                match number.0 {
                    42 => refreshed_cache
                        .write_snapshot(&structured_spec(
                            42,
                            "2026-08-05T10:00:00Z",
                            "fresh plan",
                            "- [ ] T-002",
                        ))
                        .map_err(|error| error.to_string()),
                    43 => Err("targeted refresh unavailable".to_string()),
                    other => panic!("ordinary issue #{other} must not refresh"),
                }
            },
        );

        assert_eq!(refreshed_numbers, vec![42, 43]);
        assert_eq!(
            issues[0].readiness,
            crate::SchedulerReadiness::ReadyWithOpenTasks
        );
        assert_eq!(issues[1].readiness, crate::SchedulerReadiness::NotReady);
        assert_eq!(
            issues[2].readiness,
            crate::SchedulerReadiness::NotApplicable
        );
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].number, 43);
        assert!(errors[0].reason.contains("targeted refresh unavailable"));
    }

    #[test]
    fn targeted_refresh_limit_bounds_serial_remote_work_and_fails_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        let mut refreshed_numbers = Vec::new();

        let (issues, errors) = scheduler_candidates_with_readiness_and_refresh_limit(
            None,
            vec![
                live_spec(42, &[], Some("2026-08-05T10:00:00Z")),
                live_spec(43, &[], Some("2026-08-05T10:00:00Z")),
            ],
            dir.path(),
            1,
            |number| {
                refreshed_numbers.push(number.0);
                cache
                    .write_snapshot(&structured_spec(
                        number.0,
                        "2026-08-05T10:00:00Z",
                        "Plan body",
                        "- [ ] T-001",
                    ))
                    .map_err(|error| error.to_string())
            },
        );

        assert_eq!(refreshed_numbers, vec![42]);
        assert_eq!(issues[0].readiness, SchedulerReadiness::ReadyWithOpenTasks);
        assert_eq!(issues[1].readiness, SchedulerReadiness::NotReady);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].number, 43);
        assert!(errors[0].reason.contains("per-scan limit 1 reached"));
    }

    #[test]
    fn targeted_refresh_with_unparseable_spec_remains_not_ready() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());

        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![live_spec(45, &[], Some("2026-08-05T10:00:00Z"))],
            dir.path(),
            |_| {
                let mut malformed = github_issue(45);
                malformed.updated_at = UpdatedAt::new("2026-08-05T10:00:00Z");
                malformed.body = "<!-- gwt-spec id=45 version=1 -->\n<!-- sections: plan=comment:999 tasks=body -->".to_string();
                cache
                    .write_snapshot(&malformed)
                    .map_err(|error| error.to_string())
            },
        );

        assert_eq!(issues[0].readiness, crate::SchedulerReadiness::NotReady);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].number, 45);
        assert!(errors[0].reason.contains("parse"));
    }

    /// Issue #4436 AC-1: one unreadable Issue may cost that Issue its readiness
    /// and nothing else. Every other Issue in the same pass keeps the readiness
    /// its own cache entry proves.
    #[test]
    fn one_unreadable_issue_does_not_cost_the_other_issues_their_readiness() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        for number in [50, 52] {
            cache
                .write_snapshot(&structured_spec(
                    number,
                    "2026-09-16T02:35:00Z",
                    "Plan body",
                    "- [ ] T-001",
                ))
                .expect("write healthy spec cache");
        }

        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![
                live_spec(50, &[], Some("2026-09-16T02:35:00Z")),
                live_spec(51, &[], Some("2026-09-16T02:35:00Z")),
                live_spec(52, &[], Some("2026-09-16T02:35:00Z")),
            ],
            dir.path(),
            |number| {
                Err(format!(
                    "parse issue cache #{} after targeted refresh",
                    number.0
                ))
            },
        );

        assert_eq!(issues[0].readiness, SchedulerReadiness::ReadyWithOpenTasks);
        assert_eq!(issues[1].readiness, SchedulerReadiness::NotReady);
        assert_eq!(issues[2].readiness, SchedulerReadiness::ReadyWithOpenTasks);
        assert_eq!(
            errors.iter().map(|error| error.number).collect::<Vec<_>>(),
            vec![51],
            "only the Issue that failed may be reported"
        );
    }

    #[test]
    fn broken_spec_reason_reaches_monitor_status() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(dir.path().to_path_buf());
        let mut broken = structured_spec(42, "2026-09-16T02:35:00Z", "Plan", "- [ ] T-001");
        broken.body = broken.body.replace(
            "<!-- artifact:tasks BEGIN -->",
            "<!-- artifact:tasks BEGIN -->\n<!-- artifact:tasks BEGIN -->",
        );
        cache.write_snapshot(&broken).unwrap();
        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![live_spec(42, &[], Some("2026-09-16T02:35:00Z"))],
            dir.path(),
            |_| Ok(()),
        );
        assert_eq!(errors.len(), 1);
        let mut monitor = test_monitor(crate::SchedulerConfig::default());
        monitor.record_candidate(issues[0].clone());
        monitor.record_readiness_refresh_failures(&errors);
        let status = serde_json::to_value(monitor.agent_status()).unwrap();
        let row = &status["inbox"][0];
        assert_eq!(row["state"], "not_ready");
        assert!(row["needs_human_reason"]
            .as_str()
            .unwrap()
            .contains("nested BEGIN"));
        assert!(monitor.queued_issue_numbers().is_empty());

        // A repaired revision is re-evaluated normally; diagnostics never park it.
        let mut repaired = issues[0].clone();
        repaired.readiness = SchedulerReadiness::ReadyWithOpenTasks;
        monitor.record_candidate(repaired);
        let status = serde_json::to_value(monitor.agent_status()).unwrap();
        assert!(status["inbox"][0].get("needs_human_reason").is_none());
    }

    /// Issue #4436 AC-3: the legacy create-body transport left SPEC
    /// Issues whose section index is `{}`. No structured artifact can ever be
    /// read from one, so classifying it `NotReady` parked it with nothing to
    /// fix. Its body is an ordinary Issue body and is read as one.
    #[test]
    fn gwt_spec_issue_without_sections_is_evaluated_as_a_plain_issue() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        let mut empty_spec = github_issue(4388);
        empty_spec.updated_at = UpdatedAt::new("2026-09-16T02:35:00Z");
        empty_spec.body = "<!-- gwt-spec id=4388 version=1 -->\n\
                           <!-- sections: {} -->\n\n\
                           ## 受け入れ基準\n\n- [ ] AC-1: 回収が自動実行される\n"
            .to_string();
        let refreshed = empty_spec.clone();

        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![live_spec(4388, &[], Some("2026-09-16T02:35:00Z"))],
            dir.path(),
            |_| {
                cache
                    .write_snapshot(&refreshed)
                    .map_err(|error| error.to_string())
            },
        );

        assert_eq!(
            issues[0].readiness,
            SchedulerReadiness::NotApplicable,
            "an empty section index has nothing to gate on"
        );
        assert!(
            issues[0]
                .body
                .as_deref()
                .is_some_and(|body| body.contains("- [ ] AC-1:")),
            "the acceptance classifier must still see the body"
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn targeted_refresh_requires_a_known_matching_live_generation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![
                live_spec(46, &[], Some("2026-08-05T10:00:00Z")),
                live_spec(47, &[], None),
            ],
            dir.path(),
            |number| {
                let updated_at = if number.0 == 46 {
                    "2026-08-05T09:00:00Z"
                } else {
                    "2026-08-05T10:00:00Z"
                };
                cache
                    .write_snapshot(&structured_spec(
                        number.0,
                        updated_at,
                        "Plan body",
                        "- [ ] T-001",
                    ))
                    .map_err(|error| error.to_string())
            },
        );

        assert_eq!(issues[0].readiness, SchedulerReadiness::NotReady);
        assert_eq!(issues[1].readiness, SchedulerReadiness::NotReady);
        assert_eq!(errors.len(), 2);
        assert!(errors
            .iter()
            .all(|error| error.reason.contains("generation mismatch")));
    }

    #[test]
    fn targeted_refresh_composes_comment_resident_plan_before_readiness() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        let (issues, errors) = scheduler_candidates_with_readiness(
            vec![live_spec(48, &[], Some("2026-08-05T10:00:00Z"))],
            dir.path(),
            |_| {
                cache
                    .write_snapshot(&IssueSnapshot {
                        author_login: None,
                        number: IssueNumber(48),
                        title: "Comment-resident plan".to_string(),
                        body: "<!-- gwt-spec id=48 version=1 -->\n\
                               <!-- sections:\n\
                               spec=body\n\
                               plan=comment:700\n\
                               tasks=body\n\
                               -->\n\n\
                               <!-- artifact:spec BEGIN -->\nSpec\n<!-- artifact:spec END -->\n\n\
                               <!-- artifact:tasks BEGIN -->\n- [ ] T-001\n<!-- artifact:tasks END -->"
                            .to_string(),
                        labels: vec!["design".to_string()],
                        state: IssueState::Open,
                        updated_at: UpdatedAt::new("2026-08-05T10:00:00Z"),
                        comments: vec![CommentSnapshot {
                            id: CommentId(700),
                            body: "<!-- artifact:plan BEGIN -->\nPlan body\n<!-- artifact:plan END -->"
                                .to_string(),
                            updated_at: UpdatedAt::new("2026-08-05T10:00:00Z"), origin: None,
                        }],
                    })
                    .map_err(|error| error.to_string())
            },
        );

        assert!(errors.is_empty());
        assert_eq!(issues[0].readiness, SchedulerReadiness::ReadyWithOpenTasks);
    }

    #[test]
    fn github_budget_pause_is_visible_in_the_gui_status_payload() {
        let home = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path().join("home"));
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let deadline = now + time::Duration::minutes(30);
        gwt_core::github_budget::BudgetLedger::global().record_block(
            &gwt_core::github_quota::RateLimitBlock {
                resource: "core".to_string(),
                limit: 5000,
                remaining: 0,
                reset_at: deadline,
            },
            now,
        );
        let monitor = test_monitor(SchedulerConfig::default());
        let payloads = scheduler_read_only_daemon_payloads(&monitor);
        let status = &payloads
            .iter()
            .find(|payload| payload.event == "status")
            .expect("status payload")
            .payload;
        let core = &status["github_budget"]["core"];
        assert_eq!(core["throttled"], true, "{status}");
        assert!(
            core["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("github_rate_limited")),
            "{status}"
        );
        assert_eq!(core["backoff_until"], serde_json::json!(deadline));
    }

    #[test]
    fn needs_human_is_visible_in_read_only_projection_without_gui() {
        // SPEC-3431 T-040 (FR-011): the PM agent consumes NeedsHuman through
        // the always-emitted status/inbox projection and must never depend on
        // toasts, which are drained only while a GUI is connected. Escalation
        // therefore has to be visible with gui_connected=false, and no toast
        // may be the only carrier.
        let mut monitor = test_monitor_with_prefs(
            SchedulerConfig {
                enabled: true,
                ..SchedulerConfig::default()
            },
            crate::SchedulerPrefs {
                autonomous_mode: true,
                ..crate::SchedulerPrefs::default()
            },
        );
        monitor.inbox.push(crate::SchedulerInboxItem {
            stuck: None,
            own_checks: 0,
            criteria_change: None,
            start_waits: Vec::new(),
            dependency: None,
            issue: issue(42),
            state: MonitorInboxState::Launched,
            claim_id: None,
            blocked_by_owner: None,
            claim_expires_at: None,
            blocked_by_claim_id: None,
            claim_block_issue_updated_at: None,
            launched_window_id: Some("window-1".to_string()),
            launch_plan: None,
            error_message: None,
            exclusion_reason: None,
        });
        monitor.record_attempt(42);
        monitor.escalate_to_needs_human(
            42,
            crate::NeedsHumanKind::UserChoiceRequired,
            "review rejected",
        );

        let payloads = scheduler_daemon_payloads(&mut monitor, false);

        let status = payloads
            .iter()
            .find(|payload| payload.event == "status")
            .expect("status projection is emitted without a GUI");
        let summary = status
            .payload
            .get("autonomous_issues")
            .and_then(|value| value.as_array())
            .and_then(|summaries| {
                summaries.iter().find(|summary| {
                    summary.get("issue_number").and_then(|v| v.as_u64()) == Some(42)
                })
            })
            .expect("escalated issue appears in autonomous_issues");
        assert_eq!(
            summary.get("needs_human").and_then(|v| v.as_bool()),
            Some(true)
        );

        let inbox = payloads
            .iter()
            .find(|payload| payload.event == "inbox")
            .expect("inbox projection is emitted without a GUI");
        let item = inbox
            .payload
            .as_array()
            .and_then(|items| {
                items.iter().find(|item| {
                    item.get("issue")
                        .and_then(|issue| issue.get("number"))
                        .and_then(|v| v.as_u64())
                        == Some(42)
                })
            })
            .expect("escalated issue appears in the inbox projection");
        assert_eq!(
            item.get("state").and_then(|v| v.as_str()),
            Some("needs_human")
        );
        assert!(item
            .get("error_message")
            .and_then(|v| v.as_str())
            .is_some_and(|message| message.contains("review rejected")));

        assert!(
            payloads.iter().all(|payload| payload.event != "toast"),
            "toasts must not be emitted while no GUI is connected"
        );
    }

    /// notification-toast-center AC-056: GitHub closed the Issue in the same
    /// pass that shows the merge, and the scheduler lets go of a closed Issue.
    #[test]
    fn a_closed_issue_still_says_which_merge_ended_the_work_of_gwt() {
        use crate::issue_cache::{
            MonitorWorkingSetObserved, MonitorWorkingSetRow, MonitorWorkingSetScope,
        };
        let row = |number: u64, prs: serde_json::Value| {
            let issue = gwt_github::IssueSnapshot {
                number: IssueNumber(number),
                author_login: None,
                title: "Task".into(),
                body: String::new(),
                labels: Vec::new(),
                state: gwt_github::IssueState::Closed,
                updated_at: gwt_github::UpdatedAt::new("2026-12-28T02:44:10Z"),
                comments: Vec::new(),
            };
            let at = "2026-12-28T02:44:20Z".to_string();
            let mut row =
                MonitorWorkingSetRow::from_snapshot(&issue, &at, MonitorWorkingSetScope::Active);
            row.evidence.linked_prs = Some(MonitorWorkingSetObserved {
                value: serde_json::from_value(prs).unwrap(),
                fetched_at: at.clone(),
                for_revision: at,
            });
            (number, row)
        };
        let pr = |number: u64, state: &str, closes: bool| {
            serde_json::json!({ "number": number, "title": "", "url": "", "state": state,
                "will_close_target": closes, "merged_at": "2026-12-28T02:44:09Z" })
        };
        let snapshot = CandidateSnapshot {
            rows: [
                row(
                    7,
                    serde_json::json!([
                        pr(68, "CLOSED", true),
                        pr(69, "MERGED", false),
                        pr(70, "MERGED", true)
                    ]),
                ),
                // Nobody but a person worked on this one.
                row(8, serde_json::json!([pr(80, "MERGED", true)])),
            ]
            .into(),
            ..CandidateSnapshot::default()
        };
        let merges = |autonomous_mode| {
            let config = SchedulerConfig {
                enabled: true,
                ..SchedulerConfig::default()
            };
            let prefs = crate::SchedulerPrefs {
                autonomous_mode,
                ..crate::SchedulerPrefs::default()
            };
            let mut monitor = test_monitor_with_prefs(config, prefs);
            monitor.record_attempt(7);
            snapshot.merges_of_own_work(&monitor)
        };
        let ended = crate::work_results::endings::SeenMerge {
            issue_number: 7,
            pr_number: 70,
            merged_at: Some("2026-12-28T02:44:09Z".into()),
        };
        assert_eq!(merges(true), [ended]);
        assert_eq!(merges(false), []);
    }

    #[test]
    fn payloads_surface_autonomous_notices_as_toasts_when_gui_is_connected() {
        // SPEC #3200 FR-034 (T-111): daemon-side autonomous transitions queue
        // operator notices; the worker drains them into `toast` payloads so the
        // GUI's issue_monitor_toast pipe (surface toast + persistent autonomous
        // notification stack) receives them.
        let mut monitor = test_monitor_with_prefs(
            SchedulerConfig {
                enabled: true,
                ..SchedulerConfig::default()
            },
            crate::SchedulerPrefs {
                autonomous_mode: true,
                ..crate::SchedulerPrefs::default()
            },
        );
        monitor.set_gui_connected(true);
        monitor.record_attempt(42);
        monitor.escalate_to_needs_human(
            42,
            crate::NeedsHumanKind::UserChoiceRequired,
            "review rejected",
        );

        let payloads = scheduler_daemon_payloads(&mut monitor, true);

        let toast = payloads
            .iter()
            .find(|payload| {
                payload.event == "toast"
                    && payload.payload.get("issue_number").and_then(|v| v.as_u64()) == Some(42)
            })
            .expect("autonomous notice surfaces as a toast payload");
        assert!(
            toast
                .payload
                .get("notification_transition_id")
                .and_then(|v| v.as_str())
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
            "typed transitions must carry a replay-stable source identity"
        );
        assert_eq!(
            toast.payload.get("level").and_then(|v| v.as_str()),
            Some("error")
        );
        assert_eq!(
            toast
                .payload
                .get("notification_transition")
                .and_then(|v| v.as_str()),
            Some("needs_human")
        );
        assert!(toast
            .payload
            .get("message")
            .and_then(|v| v.as_str())
            .is_some_and(|message| message.contains("review rejected")));
        // Re-observing the same parked state is not a new transition.
        monitor.escalate_to_needs_human(
            42,
            crate::NeedsHumanKind::UserChoiceRequired,
            "review rejected",
        );
        let again = scheduler_daemon_payloads(&mut monitor, true);
        assert!(!again.iter().any(|payload| {
            payload.event == "toast"
                && payload.payload.get("issue_number").and_then(|v| v.as_u64()) == Some(42)
        }));
    }

    #[test]
    fn payloads_retain_autonomous_notices_while_no_gui_is_connected() {
        // Fully-unattended window: with no GUI connected the notices stay queued
        // (bounded) instead of being dropped, and surface on the next connect.
        let mut monitor = test_monitor_with_prefs(
            SchedulerConfig {
                enabled: true,
                ..SchedulerConfig::default()
            },
            crate::SchedulerPrefs {
                autonomous_mode: true,
                ..crate::SchedulerPrefs::default()
            },
        );
        monitor.record_attempt(42);
        monitor.escalate_to_needs_human(42, crate::NeedsHumanKind::UserChoiceRequired, "boom");

        let offline = scheduler_daemon_payloads(&mut monitor, false);
        assert!(
            !offline.iter().any(|payload| payload.event == "toast"
                && payload.payload.get("issue_number").and_then(|v| v.as_u64()) == Some(42)),
            "no toast emitted while the GUI is disconnected"
        );

        let online = scheduler_daemon_payloads(&mut monitor, true);
        assert!(
            online.iter().any(|payload| payload.event == "toast"
                && payload.payload.get("issue_number").and_then(|v| v.as_u64()) == Some(42)),
            "queued notice surfaces once a GUI connects"
        );
    }

    #[test]
    fn payloads_surface_stalled_scan_through_status_error() {
        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            poll_interval_secs: 10,
            ..SchedulerConfig::default()
        });
        crate::scan_scheduler_candidates(&mut monitor, &[], "2000-01-01T00:00:00Z");

        let payloads = scheduler_daemon_payloads(&mut monitor, false);

        let status = payloads
            .iter()
            .find(|payload| payload.event == "status")
            .expect("status payload");
        assert_eq!(status.payload["state"], "error");
        assert_eq!(
            status.payload["last_error"],
            "Issues scan stalled; last scan at 2000-01-01T00:00:00Z"
        );
        assert_eq!(status.payload["last_scan_at"], "2000-01-01T00:00:00Z");
    }

    /// Issue #6868: a provider without a supported initial-prompt transport
    /// stays queued without a claim, launch request, or active slot. Selection
    /// explains the exclusion, and correcting the profile permits the next scan.
    #[test]
    fn initial_prompt_readiness_skips_an_unsupported_provider_before_anything_is_created() {
        let mut monitor = test_monitor(crate::SchedulerConfig {
            enabled: true,
            max_active: 1,
            ..crate::SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
        monitor.set_gui_connected(true);
        // OpenClaw has no verified initial-prompt transport.
        monitor.set_launch_profile_pool(vec![unsupported_launch_profile("openclaw")]);
        crate::scan_scheduler_candidates(&mut monitor, &[issue(42)], "2026-07-02T00:00:00Z");
        let client = FakeIssueClient::new();
        client.seed(github_issue(42));

        // Immediate admission and full scans use the durable planner, not the
        // synchronous claim API below. Both must reject before any effect.
        let mut durable = monitor.clone();
        let mut preferred = unsupported_launch_profile("openclaw");
        preferred.prefer_for = vec!["kind:issue".into()];
        durable.set_launch_profile_pool(vec![preferred]);
        assert_eq!(
            durable
                .prepare_claim_effects_with_probe("host:1", "2026-07-02T00:00:10Z", 1, |_| false),
            0,
            "an unsupported provider must produce no durable claim effect"
        );
        assert!(durable.pending_effects().is_empty());
        assert!(durable.take_pending_launch_requests().is_empty());
        assert_eq!(durable.active_count(), 0);
        let blocked = durable.inbox_item(42).expect("excluded durable candidate");
        assert_eq!(blocked.state, MonitorInboxState::Queued);
        durable.set_launch_profile_pool(vec![unsupported_launch_profile("codex")]);
        crate::scan_scheduler_candidates(&mut durable, &[issue(42)], "2026-07-02T00:00:20Z");
        assert_eq!(
            durable
                .prepare_claim_effects_with_probe("host:1", "2026-07-02T00:00:20Z", 1, |_| false),
            1,
            "a corrected profile is re-evaluated on the next scan"
        );

        let launches = monitor.claim_next_launch_requests_with_probe(
            &client,
            "host:1",
            "2026-07-02T00:00:10Z",
            1,
            |_| false,
        );

        assert!(
            launches.is_empty(),
            "an unsupported provider must produce no launch request"
        );
        assert_eq!(
            monitor.active_count(),
            0,
            "a blocked launch must not consume an active slot"
        );
        assert!(
            monitor.take_pending_launch_requests().is_empty(),
            "nothing may be queued for the GUI to materialize either"
        );
        assert!(
            client.comments(gwt_github::IssueNumber(42)).is_empty(),
            "no GitHub claim comment may be written for a blocked launch"
        );

        let item = monitor.inbox_item(42).expect("inbox item");
        assert_eq!(
            item.state,
            MonitorInboxState::Queued,
            "the unsupported profile leaves the Issue queued for another scan"
        );
        let selection = crate::select_launch_profile(
            monitor.launch_profile_pool(),
            &Default::default(),
            None,
            "2026-07-02T00:00:10Z",
        );
        assert_eq!(selection.selected, None);
        assert_eq!(selection.skipped[0].agent_id, "openclaw");
        assert!(selection.skipped[0].reason.contains("initial prompt"));
    }

    /// The same scan with a supported provider still launches — the gate must
    /// refuse a specific fault, not the mechanism.
    #[test]
    fn permission_readiness_leaves_a_supported_provider_launching() {
        let mut monitor = test_monitor(crate::SchedulerConfig {
            enabled: true,
            max_active: 1,
            ..crate::SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
        monitor.set_gui_connected(true);
        monitor.set_launch_profile_pool(vec![unsupported_launch_profile("codex")]);
        crate::scan_scheduler_candidates(&mut monitor, &[issue(42)], "2026-07-02T00:00:00Z");
        let client = FakeIssueClient::new();
        client.seed(github_issue(42));

        let mut durable = monitor.clone();
        let mut preferred = unsupported_launch_profile("codex");
        preferred.prefer_for = vec!["kind:issue".into()];
        durable.set_launch_profile_pool(vec![unsupported_launch_profile("openclaw"), preferred]);
        assert_eq!(
            durable
                .prepare_claim_effects_with_probe("host:1", "2026-07-02T00:00:10Z", 1, |_| false,),
            1,
            "a supported provider still prepares a durable claim"
        );

        let launches = monitor.claim_next_launch_requests_with_probe(
            &client,
            "host:1",
            "2026-07-02T00:00:10Z",
            1,
            |_| false,
        );

        assert_eq!(
            launches.iter().map(|l| l.issue_number).collect::<Vec<_>>(),
            vec![42]
        );
    }

    #[test]
    fn initial_prompt_readiness_rechecks_the_profile_when_a_claim_succeeds() {
        let now = "2026-07-02T00:00:10Z";
        let mut monitor = test_monitor(crate::SchedulerConfig {
            enabled: true,
            max_active: 1,
            ..crate::SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42], "test", now);
        monitor.set_gui_connected(true);
        monitor.set_launch_profile_pool(vec![unsupported_launch_profile("codex")]);
        crate::scan_scheduler_candidates(&mut monitor, &[issue(42)], now);
        // Autonomous eligibility marks a candidate Implementing before claims.
        monitor.set_autonomous_phase(42, crate::AutonomousPhase::Implementing);
        monitor.record_attempt(42);
        assert_eq!(
            monitor.prepare_claim_effects_with_probe("host:1", now, 1, |_| false),
            1
        );
        let effect = monitor.pending_effects()[0].clone();
        let crate::SchedulerEffectPayload::AcquireClaim {
            claim_id, owner, ..
        } = &effect.payload
        else {
            panic!("expected claim acquisition");
        };
        assert!(monitor.mark_pending_effect_attempting(&effect.attempt_key()));
        // config_set.launch_agent can change the selected provider while the
        // GitHub request is in flight, without changing effect authority.
        monitor.switch_launch_profile_agent("openclaw").unwrap();
        assert!(monitor
            .complete_pending_effect(&effect.attempt_key())
            .is_some());
        for _ in 0..2 {
            assert!(!monitor.apply_confirmed_claim(42, claim_id, owner, &effect.effect_id, now));
        }
        assert_eq!(
            monitor.autonomous_record(42).unwrap().phase,
            crate::AutonomousPhase::Idle
        );
        assert!(monitor.autonomous_in_flight_issues().is_empty());
        assert_eq!(monitor.attempt_count(42), 1);
        assert_eq!(monitor.active_count(), 0);
        assert!(monitor.take_pending_launch_requests().is_empty());
        let item = monitor.inbox_item(42).unwrap();
        assert_eq!(item.state, MonitorInboxState::Queued);
        assert_eq!(monitor.pending_effects().len(), 1);
        assert!(matches!(&monitor.pending_effects()[0].payload,
            crate::SchedulerEffectPayload::ReleaseClaim { issue_number: 42, claim_id: released, owner: released_owner }
                if released == claim_id && released_owner == owner));

        // The unsupported profile stays queued and fails the eligibility
        // prefilter before another provisional implementation can begin.
        crate::scan_scheduler_candidates(&mut monitor, &[issue(42)], now);
        assert_eq!(
            monitor.prepare_claim_effects_with_probe("host:1", now, 1, |_| false),
            0
        );
        assert!(monitor.autonomous_in_flight_issues().is_empty());
        assert_eq!(monitor.attempt_count(42), 1);

        monitor.switch_launch_profile_agent("codex").unwrap();
        crate::scan_scheduler_candidates(&mut monitor, &[issue(42)], now);
        let mut prefs = monitor.prefs();
        prefs
            .queued_launch_session_strategies
            .insert(42, crate::SchedulerLaunchSessionStrategy::FreshRequired);
        monitor.rebase_daemon_driver_prefs(&prefs);
        assert!(monitor.apply_confirmed_claim(42, "new-claim", owner, "new-effect", now));
        assert_eq!(monitor.active_count(), 1);
        assert_eq!(monitor.take_pending_launch_requests().len(), 1);

        // A successful claim is still unowned until a materializer takes it.
        // Both the resident driver and the CLI's cold prefs fallback switch
        // the profile inside the transaction that saves the compensation.
        for (cold_start, replace_pool) in [(false, false), (true, false), (false, true)] {
            let mut pending = if cold_start {
                test_monitor_with_prefs(monitor.config.clone(), monitor.prefs())
            } else {
                monitor.clone()
            };
            let delivery = pending.pending_launch_delivery_id(42).unwrap();
            if replace_pool {
                pending.advance_effect_authority_epoch().unwrap();
                pending.set_launch_profile_pool(vec![unsupported_launch_profile("openclaw")]);
            } else {
                pending.switch_launch_profile_agent("openclaw").unwrap();
            }
            let committed = pending.prefs();
            pending.rebase_daemon_driver_prefs(&committed);
            assert!(pending.take_pending_launch_requests().is_empty());
            assert!(!pending.claim_launch_delivery(
                42,
                &delivery,
                "gui",
                123,
                "tab::agent-42",
                |_| true
            ));
            assert_eq!(pending.pending_launch_delivery_id(42), None);
            assert_eq!(pending.active_count(), 0);
            assert_eq!(pending.attempt_count(42), 1);
            assert!(pending.autonomous_in_flight_issues().is_empty());
            if !cold_start {
                let item = pending.inbox_item(42).unwrap();
                assert_eq!(item.state, MonitorInboxState::Queued);
            }
            assert_eq!(pending.pending_effects().iter().filter(|effect| matches!(
                &effect.payload,
                crate::SchedulerEffectPayload::ReleaseClaim { issue_number: 42, claim_id, owner: released_owner }
                    if claim_id == "new-claim" && released_owner == owner
            )).count(), 1);
            pending.switch_launch_profile_agent("codex").unwrap();
            crate::scan_scheduler_candidates(&mut pending, &[issue(42)], now);
            assert!(pending.apply_confirmed_claim(42, "recovered", owner, "recovered-effect", now));
            let recovered = pending.take_pending_launch_requests();
            assert_eq!(recovered.len(), 1);
            assert_eq!(
                recovered[0].launch_session_strategy,
                crate::SchedulerLaunchSessionStrategy::FreshRequired
            );
        }

        // The cancellation boundary excludes materializer-owned work.
        let delivery = monitor.pending_launch_delivery_id(42).unwrap();
        assert!(monitor.claim_launch_delivery(42, &delivery, "gui", 123, "tab::agent-42", |_| true));
        monitor.switch_launch_profile_agent("openclaw").unwrap();
        monitor.set_launch_profile_pool(vec![unsupported_launch_profile("openclaw")]);
        assert_eq!(monitor.take_pending_launch_requests().len(), 1);
        assert!(monitor.claim_launch_delivery(42, &delivery, "gui", 123, "tab::agent-42", |_| true));
    }

    /// A launch profile naming `agent_id`, with every other field at the value
    /// a freshly saved profile carries.
    fn unsupported_launch_profile(agent_id: &str) -> crate::SchedulerLaunchProfile {
        crate::SchedulerLaunchProfile {
            agent_member_id: None,
            agent_id: agent_id.to_string(),
            model: None,
            reasoning: None,
            version: None,
            session_mode: gwt_agent::SessionMode::default(),
            skip_permissions: false,
            fast_mode: false,
            codex_speed: Default::default(),
            runtime_inherit: false,
            runtime_target: gwt_agent::LaunchRuntimeTarget::default(),
            docker_service: None,
            docker_lifecycle_intent: gwt_agent::DockerLifecycleIntent::default(),
            windows_shell: None,
            prefer_for: Vec::new(),
        }
    }

    #[test]
    fn claim_skips_closed_issue_but_keeps_open_issue_launchable_despite_merged_pr_evidence() {
        // Issue #3225 negative control, replaced by Issue #3832: GitHub Closed
        // is terminal, while an ordinary Open issue remains launchable even
        // when the linked-PR probe reports closing merged evidence.
        let mut monitor = test_monitor(crate::SchedulerConfig {
            enabled: true,
            max_active: 1,
            ..crate::SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42, 43], "test", "2026-07-02T00:00:00Z");
        monitor.set_gui_connected(true);
        let closed = SchedulerIssue {
            state: SchedulerIssueState::Closed,
            ..issue(42)
        };
        crate::scan_scheduler_candidates(
            &mut monitor,
            &[closed, issue(43)],
            "2026-07-02T00:00:00Z",
        );
        let client = FakeIssueClient::new();
        client.seed(github_issue(42));
        client.seed(github_issue(43));

        let launches = monitor.claim_next_launch_requests_with_probe(
            &client,
            "host:1",
            "2026-07-02T00:00:10Z",
            1,
            |_| true,
        );

        assert_eq!(
            launches.iter().map(|l| l.issue_number).collect::<Vec<_>>(),
            vec![43],
            "Closed is terminal, but Open merged evidence must not consume the slot"
        );
        assert!(monitor.inbox_item(42).is_none());
        assert!(monitor.prefs().closure_records.iter().any(|record| {
            record.issue_number == 42 && record.state == crate::scheduler::IssueClosureState::Closed
        }));
        assert!(!monitor.prefs().merged_issues.contains(&43));
    }

    #[test]
    fn payloads_keep_queue_when_no_gui_is_connected() {
        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            ..SchedulerConfig::default()
        });
        monitor.record_claimed(issue(42), "claim-a");

        let payloads = scheduler_daemon_payloads(&mut monitor, false);

        assert!(payloads.iter().any(|payload| payload.event == "status"));
        assert!(payloads.iter().any(|payload| payload.event == "inbox"));
        assert!(!payloads
            .iter()
            .any(|payload| payload.event == "launch_request"));
        assert_eq!(monitor.queue_len(), 1);
        assert_eq!(monitor.active_issue_number(), None);
    }

    #[test]
    fn read_only_payloads_do_not_drain_recovery_blocked_deliveries() {
        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            ..SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
        monitor.record_candidate(issue(42));
        assert!(monitor.apply_confirmed_claim(
            42,
            "claim-42",
            "host/session",
            "effect-42",
            "2026-07-28T00:00:00Z",
        ));

        let read_only = scheduler_read_only_daemon_payloads(&monitor);

        assert_eq!(
            read_only
                .iter()
                .map(|payload| payload.event.as_str())
                .collect::<Vec<_>>(),
            vec!["status", "inbox"],
        );
        assert_eq!(monitor.prefs().pending_launch_deliveries.len(), 1);

        let after_recovery = scheduler_daemon_payloads(&mut monitor, true);
        assert!(after_recovery.iter().any(|payload| {
            payload.event == "launch_request"
                && payload.payload["delivery_id"] == "launch:effect-42"
        }));
    }

    #[test]
    fn payloads_emit_launch_request_when_gui_is_connected() {
        let client = FakeIssueClient::new();
        client.seed(github_issue(42));
        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            ..SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
        monitor.set_gui_connected(true);
        monitor.record_candidate(issue(42));
        monitor.claim_next_launch_requests(&client, "host-a/session-a", "2026-06-23T10:00:00Z");

        let payloads = scheduler_daemon_payloads(&mut monitor, true);

        assert!(payloads.iter().any(|payload| {
            payload.event == "launch_request" && payload.payload["issue_number"] == 42
        }));
        assert_eq!(monitor.active_issue_number(), Some(42));
        assert_eq!(
            monitor.inbox_item(42).expect("inbox item").state,
            MonitorInboxState::Launching
        );
    }

    /// Issue #3964 AC-1: the shared scan transition — the one path both the
    /// daemon scan and the GUI fallback scan run — asks the owner ledger
    /// whether a generation-conflict hold still protects anything, so a
    /// reaped generation returns its Issue to the queue on the next scan
    /// without an operator.
    #[test]
    fn scan_transition_releases_generation_conflict_holds_from_the_owner_ledger() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _session_env = [
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV),
            gwt_core::test_support::ScopedEnvOverride::unset(
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            ),
        ];
        let worktree = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 42,
        };
        let session_id = "scan-transition-reaped-holder";
        crate::cli::execution_state::materialize_at_launch(
            worktree.path(),
            owner.kind,
            owner.number,
            session_id,
            "gwt-execute",
            false,
        )
        .unwrap();
        crate::cli::execution_state::ensure_generation_ledger(
            worktree.path(),
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .unwrap();
        let binding =
            crate::cli::execution_state::current_execution_binding(worktree.path(), owner)
                .unwrap()
                .unwrap();
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let mut session =
            gwt_agent::Session::new(worktree.path(), "work/issue-42", gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.linked_issue_number = Some(owner.number);
        session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: owner.kind.as_str().to_string(),
            owner_number: owner.number,
            identity: binding,
            capability_generation: 1,
        });
        session.update_status(gwt_agent::AgentStatus::Interrupted);
        session.save(&sessions_dir).unwrap();

        let conflict = format!(
            "{} issue #42 (active generation held by Session {session_id} (Interrupted))",
            crate::cli::execution_state::EXECUTION_GENERATION_CONFLICT_PREFIX
        );
        let loaded = LoadedSchedulerCandidates {
            open_pr_observations: BTreeMap::new(),
            open_pr_observed_at: None,
            linked_prs: BTreeMap::new(),
            issues: vec![issue(42)],
            source: SchedulerCandidateSource::Live,
            live_error: None,
            readiness_failures: Vec::new(),
            urgent_assignments: BTreeMap::new(),
            issue_parents: Default::default(),
        };
        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            ..SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
        scan_loaded_scheduler_candidates(
            &mut monitor,
            &loaded,
            worktree.path(),
            "2026-09-05T00:00:00Z",
        );
        monitor.record_agent_issue_failed(42, conflict);

        // Still Active: the scan leaves the hold in place and reports it.
        // Issue #4200 AC-4: it also parks the row, because a generation nothing
        // can prove dead never releases itself and the bare `agent_failed` row
        // is indistinguishable from a transient launch failure.
        scan_loaded_scheduler_candidates(
            &mut monitor,
            &loaded,
            worktree.path(),
            "2026-09-05T00:01:00Z",
        );
        assert_eq!(
            monitor.inbox_item(42).map(|item| item.state),
            Some(MonitorInboxState::NeedsHuman)
        );
        assert_eq!(
            monitor
                .autonomous_record(42)
                .and_then(|record| record.needs_human_kind),
            Some(crate::NeedsHumanKind::StrandedExecutionGeneration)
        );
        let reported = monitor
            .agent_status_at("2026-09-05T00:01:30Z")
            .generation_reclaim
            .expect("a held generation is reported");
        assert_eq!(reported.stranded, vec![42]);
        assert_eq!(
            reported.stranded_by_holder_state,
            std::collections::BTreeMap::from([("Interrupted".to_string(), 1)])
        );

        // The reaper releases the generation; the next scan releases the row.
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let candidate =
            crate::cli::execution_state::inspect_startup_active_generation_ledgers(&[worktree
                .path()
                .to_path_buf()])
            .candidates
            .into_iter()
            .find(|candidate| candidate.owner == owner)
            .expect("active candidate");
        assert_eq!(
            crate::cli::execution_state::reap_startup_defunct_active_generation(
                &candidate,
                &sessions_dir,
                &identity,
                &[],
            )
            .unwrap(),
            crate::cli::execution_state::StartupActiveGenerationReapOutcome::Reaped
        );

        scan_loaded_scheduler_candidates(
            &mut monitor,
            &loaded,
            worktree.path(),
            "2026-09-05T00:02:00Z",
        );
        assert_eq!(
            monitor.inbox_item(42).map(|item| item.state),
            Some(MonitorInboxState::Queued),
            "a released generation returns its Issue to the queue"
        );
        let released = monitor
            .agent_status_at("2026-09-05T00:02:30Z")
            .generation_reclaim
            .expect("the release is reported");
        assert_eq!(released.released, vec![42]);
        assert!(released.stranded.is_empty());
    }

    /// Issue #4131: the seam the idle release actually reads.
    ///
    /// The generation reaper runs earlier in the same scan, so by the time the
    /// settlements are read, a holder that an auto-update restart killed is
    /// already `Blocked` — written for it, not by it. Reporting that as an
    /// ordinary settlement is what made the release treat interrupted work as
    /// finished and leave the Issue `Launched` with no pane and no way back.
    #[test]
    fn issue_5535_stopped_holder_requeues_and_activates_a_fresh_launch() {
        use crate::cli::execution_state::{self, ExecutionControlStatus};

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _session_env = [
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV),
            gwt_core::test_support::ScopedEnvOverride::unset(
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            ),
        ];
        let worktree = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let owner = crate::cli::execution_state::ExecutionOwnerKey {
            kind: crate::cli::execution_state::ExecutionOwnerKind::Issue,
            number: 42,
        };
        let session_id = "settlement-reaped-holder";
        crate::cli::execution_state::materialize_at_launch(
            worktree.path(),
            owner.kind,
            owner.number,
            session_id,
            "gwt-execute",
            false,
        )
        .unwrap();
        crate::cli::execution_state::ensure_generation_ledger(
            worktree.path(),
            owner,
            crate::cli::execution_state::LegacyActiveDisposition::Live,
        )
        .unwrap();
        let binding =
            crate::cli::execution_state::current_execution_binding(worktree.path(), owner)
                .unwrap()
                .unwrap();
        let old_generation_id = binding.generation_id.clone();
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let mut session =
            gwt_agent::Session::new(worktree.path(), "work/issue-42", gwt_agent::AgentId::Codex);
        session.id = session_id.to_string();
        session.linked_issue_number = Some(owner.number);
        session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: owner.kind.as_str().to_string(),
            owner_number: owner.number,
            identity: binding,
            capability_generation: 1,
        });
        session.update_status(gwt_agent::AgentStatus::Running);
        session.save(&sessions_dir).unwrap();
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let started_at = crate::process::host_process_start_time(std::process::id()).unwrap();
        let runtime_path = gwt_agent::runtime_state_path(&sessions_dir, session_id);
        gwt_agent::SessionRuntimeState::for_execution_process(
            gwt_agent::AgentStatus::Running,
            &identity,
            41,
            started_at,
            std::process::id(),
            started_at,
        )
        .save(&runtime_path)
        .unwrap();
        let git_spawns_before = gwt_core::process::thread_git_spawn_count();
        let live_observations = read_execution_observations(worktree.path(), &[owner.number]);
        assert_eq!(
            gwt_core::process::thread_git_spawn_count() - git_spawns_before,
            0,
            "an exact live holder needs neither worktree listing nor recovery-gate Git validation"
        );
        assert_eq!(
            live_observations
                .get(&owner.number)
                .map(|observation| observation.settlement),
            Some(SchedulerExecutionSettlement::Unknown),
            "an exact live process must not permit recovery even without a pane"
        );
        assert!(live_observations[&owner.number].process_held);
        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            ..SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42], "test", "2026-09-07T04:00:00Z");
        monitor.set_gui_connected(true);
        monitor.set_autonomous_mode(true);
        monitor.record_candidate(issue(42));
        monitor.complete_active_launch_at(42, "tab-1::live", "2026-09-07T04:00:00Z");
        monitor.record_window_snapshot(crate::SchedulerWindowSnapshot {
            project_tab_id: "tab-1".to_string(),
            observed_at: "2026-09-07T04:10:00Z".to_string(),
            windows: Vec::new(),
        });
        let outcome =
            reconcile_scheduler_windows(&mut monitor, worktree.path(), "2026-09-07T04:10:00Z");
        assert!(
            outcome.released.is_empty(),
            "the exact agent process is alive"
        );
        assert!(outcome.requeued.is_empty());
        assert_eq!(monitor.active_issue_numbers(), vec![42]);
        assert_eq!(
            outcome.idle_windows[0].idle_kind.as_str(),
            "binding_pending"
        );
        assert!(monitor
            .vanished_launched_windows(
                "tab-1",
                &Default::default(),
                "2026-09-07T04:10:00Z",
                &read_execution_observations(worktree.path(), &[42]),
            )
            .is_empty());
        // The stop leaves an exact dead child in the surviving GUI Host's
        // namespace, but its sidecar cannot supply a successor-fencing proof.
        let mut runtime = gwt_agent::SessionRuntimeState::for_execution_process(
            gwt_agent::AgentStatus::Stopped,
            &identity,
            41,
            started_at,
            i32::MAX as u32,
            1,
        );
        runtime.runtime_incarnation = None;
        runtime.save(&runtime_path).unwrap();
        session.update_status(gwt_agent::AgentStatus::Stopped);
        session.save(&sessions_dir).unwrap();

        // A different, unbound agent in the same worktree also vetoes recovery.
        let mut unbound = session.clone();
        unbound.id = "unbound-live-agent".to_string();
        unbound.execution_binding = None;
        unbound.linked_issue_number = None;
        unbound.update_status(gwt_agent::AgentStatus::Running);
        unbound.save(&sessions_dir).unwrap();
        let unbound_path = gwt_agent::runtime_state_path(&sessions_dir, &unbound.id);
        let mut unbound_runtime =
            gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
        unbound_runtime.host_started_at = Some(started_at);
        unbound_runtime.child_pid = Some(std::process::id());
        unbound_runtime.child_started_at = Some(started_at);
        unbound_runtime.save(&unbound_path).unwrap();
        let observations = read_execution_observations(worktree.path(), &[42]);
        assert_eq!(
            observations[&42].settlement,
            SchedulerExecutionSettlement::Active
        );
        assert!(
            observations[&42].process_held,
            "inventory retains an unrelated live agent in the target worktree"
        );
        assert!(monitor
            .reconcile_idle_windows(&observations, "2026-09-07T04:10:00Z")
            .released
            .is_empty());
        std::fs::remove_file(unbound_path).unwrap();

        let mut event = gwt_core::workspace_projection::WorkEvent::new(
            gwt_core::workspace_projection::WorkEventKind::Pause,
            "work-stopped-requeue",
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        event.agent_session_id = Some(session_id.to_string());
        let shard_path = gwt_core::paths::gwt_work_event_shard_path(
            &worktree.path().join(".gwt/work/events"),
            &event.id,
        );
        std::fs::create_dir_all(shard_path.parent().unwrap()).unwrap();
        std::fs::write(
            &shard_path,
            format!("{}\n", serde_json::to_string(&event).unwrap()),
        )
        .unwrap();
        assert_eq!(
            execution_state::classify_exact_session_runtime(&sessions_dir, &identity).unwrap(),
            execution_state::ExactSessionRuntimeDisposition::ChildExited
        );

        assert_eq!(
            read_execution_observations(worktree.path(), &[owner.number])
                .get(&owner.number)
                .map(|observation| observation.settlement),
            Some(SchedulerExecutionSettlement::Active),
            "the record is still Active before the reaper runs"
        );

        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let candidate =
            crate::cli::execution_state::inspect_startup_active_generation_ledgers(&[worktree
                .path()
                .to_path_buf()])
            .candidates
            .into_iter()
            .find(|candidate| candidate.owner == owner)
            .expect("active candidate");
        assert_eq!(
            crate::cli::execution_state::reap_startup_defunct_active_generation(
                &candidate,
                &sessions_dir,
                &identity,
                &[],
            )
            .unwrap(),
            crate::cli::execution_state::StartupActiveGenerationReapOutcome::Reaped
        );
        assert!(
            !shard_path.exists(),
            "recovery archives the untracked Work event"
        );

        assert_eq!(
            read_execution_observations(worktree.path(), &[owner.number])
                .get(&owner.number)
                .map(|observation| observation.settlement),
            Some(SchedulerExecutionSettlement::Interrupted),
            "the reaper blocked it on the holder's behalf; the work is unfinished"
        );
        for phase in ["first qualified absence", "replayed canvas"] {
            let outcome =
                reconcile_scheduler_windows(&mut monitor, worktree.path(), "2026-09-07T04:10:00Z");
            assert!(outcome.released.is_empty(), "{phase}");
            assert!(outcome.requeued.is_empty(), "{phase}");
            assert_eq!(monitor.active_issue_numbers(), vec![42], "{phase}");
        }
        monitor.record_window_snapshot(crate::SchedulerWindowSnapshot {
            project_tab_id: "tab-1".to_string(),
            observed_at: "2026-09-07T04:10:01Z".to_string(),
            windows: Vec::new(),
        });
        let outcome =
            reconcile_scheduler_windows(&mut monitor, worktree.path(), "2026-09-07T04:10:01Z");
        assert_eq!(outcome.released, vec![42]);
        assert_eq!(outcome.requeued, vec![42]);
        assert!(monitor
            .autonomous_record(42)
            .unwrap()
            .last_failure_message
            .as_deref()
            .unwrap()
            .contains("agent process absent"));
        let client = FakeIssueClient::new();
        client.seed(github_issue(42));
        assert_eq!(
            monitor
                .claim_next_launch_requests(&client, "host-a/session-a", "2026-09-07T04:11:00Z")
                .iter()
                .map(|request| request.issue_number)
                .collect::<Vec<_>>(),
            vec![42]
        );
        let fresh_request = execution_state::SuccessorRequest {
            operation_id: "stopped-holder-fresh-launch".to_string(),
            principal_id: "gwt-host-launch".to_string(),
            work_id: None,
            source: execution_state::FRESH_LINKED_OWNER_LAUNCH_SOURCE.to_string(),
            session_binding_id: "binding-fresh-launch".to_string(),
            initial_session_id: "fresh-launch-holder".to_string(),
            entrypoint: "gwt-execute".to_string(),
            requested_at: gwt_core::timestamp::UtcTimestamp::now(),
        };
        execution_state::prepare_fresh_linked_owner_launch_successor(
            worktree.path(),
            owner,
            &fresh_request,
        )
        .unwrap();
        let activated =
            execution_state::activate_successor(worktree.path(), owner, &fresh_request).unwrap();
        assert_ne!(activated.generation_id, old_generation_id);
        assert_eq!(
            execution_state::load_generation_ledger(worktree.path(), owner)
                .unwrap()
                .unwrap()
                .current_effective_status(),
            Some(ExecutionControlStatus::Active)
        );
    }

    pub(crate) fn completed_child_exit_fixture(
        worktree: &Path,
    ) -> (crate::cli::execution_state::ExecutionOwnerKey, String, u64) {
        use crate::cli::execution_state::{self, ExecutionControlRecord, LegacyActiveDisposition};
        let session_id = "completed-child-exited";
        let record: ExecutionControlRecord = serde_json::from_value(serde_json::json!({
            "owner_kind": "issue", "owner_number": 42,
            "primary_session_id": session_id, "entrypoint": "gwt-execute",
            "status": "completed", "launched_at": "2026-09-07T03:00:00Z",
            "settled_at": "2026-09-07T04:00:00Z"
        }))
        .unwrap();
        execution_state::save(worktree, &record).unwrap();
        let owner = execution_state::ExecutionOwnerKey {
            kind: execution_state::ExecutionOwnerKind::Issue,
            number: 42,
        };
        execution_state::ensure_generation_ledger(
            worktree,
            owner,
            LegacyActiveDisposition::Unknown,
        )
        .unwrap();
        let binding = execution_state::current_execution_binding(worktree, owner)
            .unwrap()
            .unwrap();
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let mut session =
            gwt_agent::Session::new(worktree, "work/issue-42", gwt_agent::AgentId::Codex);
        session.id = session_id.into();
        session.linked_issue_number = Some(42);
        session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: "issue".into(),
            owner_number: 42,
            identity: binding,
            capability_generation: 1,
        });
        session.update_status(gwt_agent::AgentStatus::Running);
        session.save(&sessions_dir).unwrap();
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let host_started = crate::process::host_process_start_time(std::process::id()).unwrap();
        gwt_agent::SessionRuntimeState::for_execution_process(
            gwt_agent::AgentStatus::Running,
            &identity,
            41,
            host_started,
            i32::MAX as u32,
            1,
        )
        .save(&gwt_agent::runtime_state_path(&sessions_dir, session_id))
        .unwrap();
        (owner, session_id.to_string(), host_started)
    }

    #[test]
    fn issue_8121_layout_observes_the_same_execution_as_its_bare_repository() {
        let _guard = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let checkout = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(checkout.path());
        completed_child_exit_fixture(checkout.path());
        let layout = tempfile::tempdir().unwrap();
        let bare = layout.path().join("project.git");
        assert!(gwt_core::test_support::fixture_git_command(layout.path())
            .args(["init", "--bare", "project.git"])
            .status()
            .unwrap()
            .success());
        assert!(gwt_core::test_support::fixture_git_command(&bare)
            .args([
                "remote",
                "add",
                "origin",
                "https://example.com/t/trusted-store.git"
            ])
            .status()
            .unwrap()
            .success());
        let direct = read_execution_observations(&bare, &[42]);
        assert_eq!(
            direct[&42].settlement,
            SchedulerExecutionSettlement::Completed
        );
        assert_eq!(read_execution_observations(layout.path(), &[42]), direct);
    }

    #[test]
    fn issue_7526_ci_wait_terminal_sidecar_preserves_dead_host_recovery() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for provider in [gwt_agent::AgentId::Codex, gwt_agent::AgentId::ClaudeCode] {
            let home = tempfile::tempdir().unwrap();
            let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
            let _session_env = [
                gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV),
                gwt_core::test_support::ScopedEnvOverride::unset(
                    gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
                ),
            ];
            let worktree = tempfile::tempdir().unwrap();
            crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
            let (_, session_id, _) = completed_child_exit_fixture(worktree.path());
            let sessions = gwt_core::paths::gwt_sessions_dir();
            let mut session =
                gwt_agent::Session::load(&sessions.join(format!("{session_id}.toml"))).unwrap();
            session.agent_id = provider.clone();
            session.update_status(gwt_agent::AgentStatus::Stopped);
            session.save(&sessions).unwrap();
            std::fs::remove_file(gwt_agent::runtime_state_path(&sessions, &session_id)).unwrap();
            let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
                .unwrap()
                .unwrap();
            let dead_pid = i32::MAX as u32;
            gwt_agent::SessionRuntimeState::for_execution_process(
                gwt_agent::AgentStatus::Stopped,
                &identity,
                41,
                1,
                dead_pid,
                1,
            )
            .save(&gwt_agent::runtime_state_path_for_pid(
                &sessions,
                dead_pid,
                &session_id,
            ))
            .unwrap();

            let now = "2026-09-07T04:10:00Z";
            let mut monitor = test_monitor(SchedulerConfig {
                enabled: true,
                max_active: 1,
                ..Default::default()
            });
            monitor.record_candidate(issue(42));
            monitor.complete_active_launch_at(42, "previous-tab::finished", "2026-09-07T04:00:00Z");
            monitor.declare_autonomous_wait(42, "PR CI / auto-merge", "PR merged", now);
            let prefs = monitor.prefs();
            let mut restarted = test_monitor_with_prefs(monitor.config.clone(), prefs);
            restarted.record_candidate(issue(42));
            assert!(restarted.autonomous_wait(42).is_some());
            let observed = read_execution_observations(worktree.path(), &[42]);
            assert!(!observed[&42].process_held);
            assert!(
                observed[&42].holder_host_dead,
                "{provider:?}: terminal proof retains host death"
            );
            assert_eq!(
                observed[&42].dead_holder_hosts,
                std::collections::BTreeSet::from([(dead_pid, 1)])
            );

            let outcome = reconcile_scheduler_windows(&mut restarted, worktree.path(), now);
            assert_eq!(outcome.released, vec![42], "{provider:?}");
            assert!(
                outcome.pane_closes.is_empty(),
                "the old GUI no longer exists"
            );
            assert_eq!(restarted.active_count(), 0);
            assert_eq!(restarted.agent_status_at(now).occupied_slot_count, Some(0));
            assert_eq!(restarted.attempt_count(42), monitor.attempt_count(42));
            restarted.rebase_daemon_driver_prefs(&monitor.prefs());
            reconcile_scheduler_windows(&mut restarted, worktree.path(), now);
            assert_eq!(
                restarted.active_count(),
                0,
                "fresh evidence retires a stale merged reservation"
            );
        }
    }

    #[test]
    fn issue_5876_completed_child_exit_requeues_on_the_next_scan() {
        use crate::cli::execution_state;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _session_env = [
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV),
            gwt_core::test_support::ScopedEnvOverride::unset(
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            ),
        ];
        let worktree = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let (owner, session_id, host_started) = completed_child_exit_fixture(worktree.path());
        assert_eq!(
            execution_state::diagnose_owner(worktree.path(), owner)
                .holder_runtime
                .as_deref(),
            Some("child_exited")
        );
        let mut observed = read_execution_observations(worktree.path(), &[42]);
        assert!(!observed[&42].process_held);
        assert!(!observed[&42].holder_host_dead);

        let now = "2026-09-07T04:00:01Z";
        let mut candidate = issue(42);
        candidate.readiness = crate::SchedulerReadiness::ReadyWithOpenTasks;
        candidate.body = Some(
            "<!-- gwt-spec id=42 version=1 -->\n## Acceptance Criteria\n- [ ] AC-2: next slice\n"
                .into(),
        );
        let mut base = test_monitor(SchedulerConfig {
            enabled: true,
            max_active: 1,
            ..SchedulerConfig::default()
        });
        base.set_gui_connected(true);
        base.set_autonomous_mode(true);
        base.terminal_queue_push(&[42], "test", now);
        base.record_candidate(candidate.clone());
        base.complete_active_launch_at(42, "tab-1::finished", "2026-09-07T03:59:59Z");
        let pane = crate::SchedulerWindowObservation {
            monitor_owned: true,
            window_id: "tab-1::finished".into(),
            issue_number: Some(42),
            status: crate::WindowState::Stopped,
            review_dispatch: false,
            hold_reason: None,
            last_output_at: None,
            session_id: Some(session_id.clone()),
            task_agent: None,
        };
        let snapshot = crate::SchedulerWindowSnapshot {
            project_tab_id: "tab-1".into(),
            observed_at: now.into(),
            windows: vec![pane],
        };
        base.record_window_snapshot_from_host(
            snapshot.clone(),
            std::process::id(),
            host_started,
            Default::default(),
        );
        base.record_monitor_runtime_windows(
            std::process::id(),
            host_started,
            BTreeMap::from([(42, 1)]),
            BTreeMap::from([("tab-1::finished".into(), 42)]),
            now,
        );
        for mode in ["bound", "settled", "cold"] {
            if mode == "cold" {
                let runtime_path = gwt_agent::runtime_state_path(
                    &gwt_core::paths::gwt_sessions_dir(),
                    &session_id,
                );
                let mut runtime = gwt_agent::SessionRuntimeState::load(&runtime_path).unwrap();
                runtime.status = gwt_agent::AgentStatus::Stopped;
                runtime.save(&runtime_path).unwrap();
                assert_eq!(
                    execution_state::diagnose_owner(worktree.path(), owner)
                        .holder_runtime
                        .as_deref(),
                    Some("terminal")
                );
                observed = read_execution_observations(worktree.path(), &[42]);
            }
            let mut monitor = if mode == "cold" {
                let old = base.prefs();
                let mut cold = test_monitor_with_prefs(
                    SchedulerConfig {
                        enabled: true,
                        max_active: 1,
                        ..SchedulerConfig::default()
                    },
                    crate::SchedulerPrefs {
                        enabled: true,
                        autonomous_mode: true,
                        max_active_agents: 1,
                        terminal_queues: old.terminal_queues,
                        monitor_runtime_counts: old.monitor_runtime_counts,
                        ..crate::SchedulerPrefs::default()
                    },
                );
                cold.set_gui_connected(true);
                cold.record_window_snapshot_from_host(
                    snapshot.clone(),
                    std::process::id(),
                    host_started,
                    Default::default(),
                );
                cold.record_candidate(candidate.clone());
                cold
            } else {
                base.clone()
            };
            if mode == "settled" {
                let id = monitor.launch_identity(42);
                monitor
                    .settle_exact_terminal_delivery(&crate::SchedulerStopTarget {
                        issue_number: 42,
                        claim_id: id.claim_id,
                        delivery_id: id.delivery_id,
                        window_id: id.window_id,
                    })
                    .unwrap();
            }
            let stale = monitor.prefs();
            let attempts = monitor.attempt_count(42);
            let result = monitor.reconcile_dead_terminal_launches(&observed, now);
            assert_eq!(
                monitor.active_count(),
                0,
                "mode={mode}: exited pane cannot hold capacity"
            );
            assert_eq!(result.requeued, vec![42], "mode={mode}");
            assert_eq!(monitor.queued_issue_numbers(), vec![42]);
            assert_eq!(monitor.attempt_count(42), attempts);
            assert!(result.pane_closes.is_empty());
            monitor.record_window_snapshot_from_host(
                snapshot.clone(),
                std::process::id(),
                host_started,
                Default::default(),
            );
            assert_eq!(
                monitor.active_count(),
                0,
                "a new GUI snapshot must not restore the completed pane"
            );
            monitor.rebase_daemon_driver_prefs(&stale);
            assert_eq!(monitor.active_count(), 0, "stale accounting cannot return");
            assert!(monitor
                .reconcile_dead_terminal_launches(&observed, now)
                .requeued
                .is_empty());
            let persisted =
                serde_json::from_slice(&serde_json::to_vec(&monitor.prefs()).unwrap()).unwrap();
            let mut restored = test_monitor_with_prefs(
                SchedulerConfig {
                    enabled: true,
                    max_active: 1,
                    ..SchedulerConfig::default()
                },
                persisted,
            );
            restored.record_window_snapshot_from_host(
                snapshot.clone(),
                std::process::id(),
                host_started,
                Default::default(),
            );
            assert_eq!(
                restored.active_count(),
                0,
                "cold restore must retain exact Session retirement"
            );
            restored.set_gui_connected(true);
            restored.record_candidate(candidate.clone());
            let next = restored
                .next_launch_request(now)
                .expect("fresh successor without TTL wait");
            assert_eq!(
                next.launch_session_strategy,
                crate::SchedulerLaunchSessionStrategy::FreshRequired
            );
            assert!(restored.next_launch_request(now).is_none());
        }
    }

    #[test]
    fn issue_4446_blocked_execution_with_dead_host_releases_capacity_without_requeue() {
        use crate::cli::execution_state::{
            self, ExecutionControlStatus, ExecutionOwnerKey, ExecutionOwnerKind,
            ExecutionSettlement, LegacyActiveDisposition, SettleResult,
        };

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let _session_env = [
            gwt_core::test_support::ScopedEnvOverride::unset(gwt_agent::GWT_SESSION_ID_ENV),
            gwt_core::test_support::ScopedEnvOverride::unset(
                gwt_agent::GWT_SESSION_RUNTIME_PATH_ENV,
            ),
        ];
        let worktree = tempfile::tempdir().unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(worktree.path());
        let owner = ExecutionOwnerKey {
            kind: ExecutionOwnerKind::Issue,
            number: 4446,
        };
        let session_id = "blocked-dead-host-holder";
        execution_state::materialize_at_launch(
            worktree.path(),
            owner.kind,
            owner.number,
            session_id,
            "gwt-execute",
            false,
        )
        .unwrap();
        execution_state::ensure_generation_ledger(
            worktree.path(),
            owner,
            LegacyActiveDisposition::Live,
        )
        .unwrap();
        let binding = execution_state::current_execution_binding(worktree.path(), owner)
            .unwrap()
            .unwrap();
        let sessions_dir = gwt_core::paths::gwt_sessions_dir();
        let mut session = gwt_agent::Session::new(
            worktree.path(),
            "work/issue-4446",
            gwt_agent::AgentId::Codex,
        );
        session.id = session_id.to_string();
        session.linked_issue_number = Some(owner.number);
        session.execution_binding = Some(gwt_agent::SessionExecutionBinding {
            schema_version: gwt_agent::SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session.id.clone(),
            repo_hash: session.repo_hash.clone().unwrap(),
            owner_kind: owner.kind.as_str().to_string(),
            owner_number: owner.number,
            identity: binding,
            capability_generation: 1,
        });
        session.update_status(gwt_agent::AgentStatus::Running);
        session.save(&sessions_dir).unwrap();
        assert!(matches!(
            execution_state::settle(
                worktree.path(),
                session_id,
                ExecutionSettlement::Blocked {
                    reason: "the holder deliberately stopped this execution".to_string(),
                    missing_verification: None,
                },
            )
            .unwrap(),
            SettleResult::Settled(_)
        ));
        let identity = gwt_agent::SessionExecutionIdentity::from_session(&session)
            .unwrap()
            .unwrap();
        let dead_host_pid = i32::MAX as u32;
        gwt_agent::SessionRuntimeState::for_execution_process(
            gwt_agent::AgentStatus::Running,
            &identity,
            1,
            1,
            dead_host_pid,
            1,
        )
        .save(&gwt_agent::runtime_state_path_for_pid(
            &sessions_dir,
            dead_host_pid,
            session_id,
        ))
        .unwrap();
        let diagnosis = execution_state::diagnose_owner(worktree.path(), owner);
        assert_eq!(diagnosis.ecr_status, Some(ExecutionControlStatus::Blocked));
        assert_eq!(diagnosis.holder_runtime.as_deref(), Some("host_dead"));
        assert!(!diagnosis.ecr_settled_by_host_reaper);
        let observations = read_execution_observations(worktree.path(), &[owner.number]);
        assert_eq!(
            observations[&owner.number].settlement,
            SchedulerExecutionSettlement::Blocked
        );
        assert!(!observations[&owner.number].process_held);
        assert_eq!(
            observations[&owner.number].dead_holder_hosts,
            std::collections::BTreeSet::from([(dead_host_pid, 1)])
        );

        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            max_active: 1,
            ..SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[owner.number], "test", "2026-10-13T00:00:00Z");
        monitor.record_candidate(issue(owner.number));
        monitor.complete_active_launch_at(owner.number, "tab-1::dead", "2026-10-13T00:00:00Z");
        assert_eq!(monitor.effective_max_active_agents(), 1);
        assert_eq!(monitor.active_count(), 1);
        let now = "2026-10-13T09:00:00Z";
        monitor.record_monitor_runtime_windows(
            dead_host_pid,
            1,
            BTreeMap::from([(owner.number, 1)]),
            BTreeMap::from([("tab-1::dead".to_string(), owner.number)]),
            "2026-10-13T00:00:00Z",
        );
        monitor.record_autonomous_heartbeat(owner.number, "2026-10-13T00:00:00Z");
        let base = monitor.clone();
        let running_snapshot = crate::SchedulerWindowSnapshot {
            project_tab_id: "tab-1".to_string(),
            observed_at: now.to_string(),
            // The last canvas still calls the exact dead holder Running.
            windows: vec![crate::SchedulerWindowObservation {
                monitor_owned: true,
                window_id: "tab-1::dead".to_string(),
                issue_number: Some(owner.number),
                status: crate::WindowState::Running,
                review_dispatch: false,
                hold_reason: None,
                last_output_at: None,
                session_id: None,
                task_agent: None,
            }],
        };
        monitor.record_window_snapshot_from_host(
            running_snapshot.clone(),
            dead_host_pid,
            1,
            Default::default(),
        );
        let prefs_path = crate::scheduler_prefs_path_for_repo_path(worktree.path());
        crate::save_scheduler_prefs(&prefs_path, &monitor.prefs()).unwrap();
        let prefs_before_status = std::fs::read(&prefs_path).unwrap();
        let mut env = crate::cli::TestEnv::new(worktree.path().to_path_buf());
        let (code, output) = crate::cli::run_collect(
            &mut env,
            crate::cli::CliCommand::Issue(crate::cli::IssueCommand::MonitorStatus {
                project_root: Some(worktree.path().to_path_buf()),
            }),
        )
        .unwrap();
        assert_eq!(code, 0, "{output}");
        let status: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
        let execution = &status["execution_generations"]["4446"];
        assert_eq!(execution["ecr_status"], "blocked");
        assert_eq!(execution["holder_runtime"], "host_dead");
        assert_eq!(
            execution["generation_id"],
            serde_json::json!(diagnosis.generation_id)
        );
        assert_eq!(
            execution["settlement"],
            serde_json::json!(diagnosis.settlement)
        );
        assert_eq!(
            execution["settlement_severity"],
            serde_json::json!(diagnosis.settlement_severity)
        );
        assert_eq!(std::fs::read(&prefs_path).unwrap(), prefs_before_status);

        // A live or uncertain successor still owns capacity despite the dead holder.
        let mut held = observations.clone();
        held.get_mut(&owner.number).unwrap().process_held = true;
        for state in [crate::WindowState::Running, crate::WindowState::Idle] {
            let mut snapshot = running_snapshot.clone();
            snapshot.windows[0].status = state;
            let mut successor = snapshot.windows[0].clone();
            successor.window_id = "tab-1::successor".to_string();
            successor.status = crate::WindowState::Idle;
            snapshot.windows.push(successor);
            monitor.record_window_snapshot(snapshot);
            let active_before = monitor.active_count();
            let occupied_before = monitor.agent_status_at(now).occupied_slot_count;
            let protected = monitor.reconcile_idle_windows(&held, now);
            assert!(protected.released.is_empty(), "{state:?}");
            assert!(protected.pane_closes.is_empty(), "{state:?}");
            assert_eq!(monitor.active_count(), active_before);
            assert_eq!(
                monitor.agent_status_at(now).occupied_slot_count,
                occupied_before
            );
        }

        // The same PID with a different start token is another host incarnation.
        let mut other_host = base.clone();
        assert!(other_host.record_monitor_runtime_counts(
            dead_host_pid,
            2,
            BTreeMap::from([(owner.number, 1)]),
            now,
        ));
        let outcome = reconcile_scheduler_windows(&mut other_host, worktree.path(), now);
        assert_eq!(outcome.released, vec![owner.number]);
        assert_eq!(other_host.active_count(), 1);
        assert_eq!(
            other_host.prefs().monitor_runtime_counts[&format!("{dead_host_pid}:2")]
                .counts
                .get(&owner.number),
            Some(&1)
        );

        for (case, snapshot) in [
            ("no canvas", None),
            ("count-only census", None),
            (
                "stale Running canvas",
                Some(crate::SchedulerWindowSnapshot {
                    observed_at: "2026-10-13T00:00:00Z".to_string(),
                    ..running_snapshot.clone()
                }),
            ),
            ("fresh Running canvas", Some(running_snapshot.clone())),
        ] {
            let mut candidate = base.clone();
            if case == "count-only census" {
                assert!(candidate.record_monitor_runtime_counts(
                    dead_host_pid,
                    1,
                    BTreeMap::from([(owner.number, 1)]),
                    now,
                ));
            }
            if let Some(snapshot) = snapshot {
                candidate.record_window_snapshot_from_host(
                    snapshot,
                    dead_host_pid,
                    1,
                    Default::default(),
                );
            }
            let outcome = reconcile_scheduler_windows(&mut candidate, worktree.path(), now);
            assert_eq!(outcome.released, vec![owner.number], "{case}");
            assert!(outcome.requeued.is_empty(), "{case}");
            assert_eq!(candidate.active_count(), 0, "{case}");
            assert_eq!(
                candidate.agent_status_at(now).occupied_slot_count,
                Some(0),
                "{case}"
            );
            assert!(candidate.queued_issue_numbers().is_empty(), "{case}");
            let mut stale_observer = base.clone();
            stale_observer.rebase_gui_observer_prefs(&candidate.prefs());
            assert!(
                stale_observer
                    .prefs()
                    .monitor_runtime_counts
                    .values()
                    .all(|census| !census.counts.contains_key(&owner.number)),
                "{case}"
            );
            assert_eq!(
                candidate.inbox_item(owner.number).unwrap().state,
                MonitorInboxState::Launched,
                "{case}"
            );
            let loaded = LoadedSchedulerCandidates {
                open_pr_observations: BTreeMap::new(),
                open_pr_observed_at: None,
                linked_prs: BTreeMap::new(),
                issues: vec![issue(owner.number)],
                source: SchedulerCandidateSource::Cache,
                live_error: None,
                readiness_failures: Vec::new(),
                urgent_assignments: BTreeMap::new(),
                issue_parents: Default::default(),
            };
            let mut committed = candidate.clone();
            committed.rebase_daemon_driver_prefs(&base.prefs());
            reconcile_scheduler_windows(&mut committed, worktree.path(), now);
            scan_loaded_scheduler_candidates_for_project_tab(
                &mut committed,
                &loaded,
                worktree.path(),
                Some("tab-1"),
                now,
            );
            assert!(committed.queued_issue_numbers().is_empty(), "{case}");
            assert_eq!(committed.active_count(), 0, "{case}");
            let mut restored =
                test_monitor_with_prefs(SchedulerConfig::default(), committed.prefs());
            scan_loaded_scheduler_candidates_for_project_tab(
                &mut restored,
                &loaded,
                worktree.path(),
                Some("tab-1"),
                now,
            );
            assert!(restored.queued_issue_numbers().is_empty(), "{case}");
            assert_eq!(restored.active_count(), 0, "{case}");
            if case == "fresh Running canvas" {
                // Local queue retirement removes the inbox row, while the
                // same terminal generation must still remain diagnosable.
                let cache_root =
                    crate::issue_cache::issue_cache_root_for_repo_path_or_detached(worktree.path());
                Cache::new(cache_root)
                    .write_snapshot(&github_issue(owner.number))
                    .unwrap();
                crate::save_scheduler_prefs(&prefs_path, &candidate.prefs()).unwrap();
                let prefs_before_status = std::fs::read(&prefs_path).unwrap();
                let (code, output) = crate::cli::run_collect(
                    &mut env,
                    crate::cli::CliCommand::Issue(crate::cli::IssueCommand::MonitorStatus {
                        project_root: Some(worktree.path().to_path_buf()),
                    }),
                )
                .unwrap();
                assert_eq!(code, 0, "{output}");
                let status: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
                assert_eq!(status["source"], "degraded_cache");
                assert!(status["inbox"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|row| row["issue_number"] != owner.number));
                let execution = &status["execution_generations"]["4446"];
                assert_eq!(execution["ecr_status"], "blocked");
                assert_eq!(execution["holder_runtime"], "host_dead");
                assert_eq!(
                    execution["generation_id"],
                    serde_json::json!(diagnosis.generation_id)
                );
                assert_eq!(std::fs::read(&prefs_path).unwrap(), prefs_before_status);
            }
        }

        // A reused window id belongs to its new owner, including legacy bare aliases.
        let new_owner = 4447;
        for (old_window, new_window, tab) in [
            ("tab-1::dead", "tab-1::dead", "tab-1"),
            ("dead", "tab-new::dead", "tab-new"),
        ] {
            let mut prefs = base.prefs();
            prefs.monitor_runtime_counts.clear();
            prefs.launched_issues[0].window_id = old_window.to_string();
            prefs.launch_bindings.clear();
            prefs
                .launch_bindings
                .insert(old_window.to_string(), owner.number);
            prefs
                .launch_confirmations
                .get_mut(&owner.number)
                .unwrap()
                .window_id = old_window.to_string();
            let mut reused = test_monitor_with_prefs(SchedulerConfig::default(), prefs);
            reused.record_candidate(issue(owner.number));
            reused.record_candidate(issue(new_owner));
            // Legacy prefs can contain two owners for a reused ID. Current
            // ACKs correctly reject that conflict, so restore it explicitly.
            let mut prefs = reused.prefs();
            let mut new_launch = prefs.launched_issues[0].clone();
            new_launch.issue_number = new_owner;
            new_launch.window_id = new_window.to_string();
            prefs.launched_issues.push(new_launch);
            prefs
                .launch_bindings
                .insert(new_window.to_string(), new_owner);
            reused = test_monitor_with_prefs(SchedulerConfig::default(), prefs);
            reused.record_candidate(issue(owner.number));
            reused.record_candidate(issue(new_owner));
            let mut snapshot = running_snapshot.clone();
            snapshot.project_tab_id = tab.to_string();
            snapshot.windows[0].window_id = new_window.to_string();
            snapshot.windows[0].issue_number = Some(new_owner);
            reused.record_window_snapshot(snapshot);

            let loaded = LoadedSchedulerCandidates {
                open_pr_observations: BTreeMap::new(),
                open_pr_observed_at: None,
                linked_prs: BTreeMap::new(),
                issues: vec![issue(owner.number), issue(new_owner)],
                source: SchedulerCandidateSource::Cache,
                live_error: None,
                readiness_failures: Vec::new(),
                urgent_assignments: BTreeMap::new(),
                issue_parents: Default::default(),
            };
            let mut scanned = reused.clone();
            reconcile_scheduler_windows(&mut scanned, worktree.path(), now);
            scan_loaded_scheduler_candidates_for_project_tab(
                &mut scanned,
                &loaded,
                worktree.path(),
                Some(tab),
                now,
            );
            assert!(scanned
                .queued_issue_numbers()
                .iter()
                .all(|number| *number != owner.number));
            assert_eq!(scanned.active_issue_numbers(), vec![new_owner]);
            let outcome = reconcile_scheduler_windows(&mut reused, worktree.path(), now);
            assert_eq!(outcome.released, vec![owner.number], "{old_window}");
            assert!(outcome.pane_closes.is_empty(), "{old_window}");
            assert!(
                reused.take_pending_idle_pane_closes().is_empty(),
                "{old_window}"
            );
            assert_eq!(
                reused.active_issue_numbers(),
                vec![new_owner],
                "{old_window}"
            );
            assert_eq!(
                reused.prefs().launch_bindings.get(new_window),
                Some(&new_owner),
                "{old_window}"
            );
            let status = reused.agent_status_at(now);
            assert_eq!(status.occupied_slot_count, Some(1), "{old_window}");
            assert_eq!(
                status
                    .inbox
                    .iter()
                    .find(|row| row.issue_number == new_owner)
                    .unwrap()
                    .pane_state,
                Some(crate::WindowState::Running),
                "{old_window}"
            );
        }
    }

    #[test]
    fn synchronous_claim_path_honors_autonomous_retry_backoff() {
        let client = FakeIssueClient::new();
        client.seed(github_issue(42));
        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            ..SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
        monitor.set_gui_connected(true);
        monitor.set_autonomous_mode(true);
        monitor.record_candidate(issue(42));
        monitor.complete_active_launch(42, "tab-1::agent-42");
        assert_eq!(
            monitor.record_autonomous_failure(42, "retry later", "2026-08-26T00:00:00Z",),
            crate::scheduler::AutonomousFailureOutcome::Retry { attempt: 1 }
        );

        assert!(
            monitor
                .claim_next_launch_requests(&client, "host-a/session-a", "2026-08-26T00:00:30Z",)
                .is_empty(),
            "the legacy synchronous path must not bypass retry_not_before"
        );
        assert_eq!(monitor.active_count(), 0);
        assert_eq!(monitor.attempt_count(42), 1);

        assert_eq!(
            monitor
                .claim_next_launch_requests(&client, "host-a/session-a", "2026-08-26T00:01:00Z",)
                .iter()
                .map(|request| request.issue_number)
                .collect::<Vec<_>>(),
            vec![42]
        );
    }

    #[test]
    fn durable_launch_delivery_survives_fanout_zero_and_replays_one_stable_identity() {
        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            ..SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
        monitor.record_candidate(issue(42));
        assert!(monitor.apply_confirmed_claim(
            42,
            "claim-42",
            "host/session",
            "effect-42",
            "2026-07-28T00:00:00Z",
        ));

        let offline = scheduler_daemon_payloads(&mut monitor, false);
        assert!(!offline
            .iter()
            .any(|payload| payload.event == "launch_request"));
        assert_eq!(monitor.prefs().pending_launch_deliveries.len(), 1);

        let first = scheduler_daemon_payloads(&mut monitor, true);
        let replay = scheduler_daemon_payloads(&mut monitor, true);
        for payloads in [&first, &replay] {
            let launch = payloads
                .iter()
                .find(|payload| payload.event == "launch_request")
                .expect("durable launch request");
            assert_eq!(launch.payload["delivery_id"], "launch:effect-42");
        }
        assert_eq!(monitor.prefs().pending_launch_deliveries.len(), 1);
    }

    #[test]
    fn payloads_emit_launch_request_before_launching_snapshot_when_gui_is_connected() {
        let client = FakeIssueClient::new();
        client.seed(github_issue(42));
        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            ..SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
        monitor.set_gui_connected(true);
        monitor.record_candidate(issue(42));
        monitor.claim_next_launch_requests(&client, "host-a/session-a", "2026-06-23T10:00:00Z");

        let payloads = scheduler_daemon_payloads(&mut monitor, true);
        let launch_index = payloads
            .iter()
            .position(|payload| payload.event == "launch_request")
            .expect("launch request payload");
        let first_status_index = payloads
            .iter()
            .position(|payload| payload.event == "status")
            .expect("status payload");

        assert!(
            launch_index < first_status_index,
            "the agent window launch request must reach the GUI before the monitor renders Launching"
        );
    }

    #[test]
    fn payloads_emit_all_pending_launch_requests_when_parallel_capacity_allows() {
        let client = FakeIssueClient::new();
        client.seed(github_issue(42));
        client.seed(github_issue(43));
        client.seed(github_issue(44));
        let mut monitor = test_monitor(SchedulerConfig {
            enabled: true,
            max_active: 3,
            ..SchedulerConfig::default()
        });
        monitor.terminal_queue_push(&[42, 43, 44], "test", "2026-07-02T00:00:00Z");
        monitor.set_gui_connected(true);
        monitor.record_candidate(issue(42));
        monitor.record_candidate(issue(43));
        monitor.record_candidate(issue(44));
        monitor.claim_next_launch_requests(&client, "host-a/session-a", "2026-06-23T10:00:00Z");

        let payloads = scheduler_daemon_payloads(&mut monitor, true);
        let launch_numbers: Vec<u64> = payloads
            .iter()
            .filter(|payload| payload.event == "launch_request")
            .filter_map(|payload| payload.payload["issue_number"].as_u64())
            .collect();

        assert_eq!(launch_numbers, vec![42, 43, 44]);
        assert_eq!(monitor.active_count(), 3);
    }

    /// A gwt-spec snapshot whose `spec` section is either inlined in the body
    /// or routed to one comment — the two shapes the storage layer produces.
    fn spec_with_storage(number: u64, spec: &str, in_comment: bool) -> IssueSnapshot {
        let comment_id = 900_000 + number;
        let wrapped = format!("<!-- artifact:spec BEGIN -->\n{spec}\n<!-- artifact:spec END -->");
        let (index, body_spec, comments) = if in_comment {
            (
                format!("spec=comment:{comment_id}"),
                String::new(),
                vec![CommentSnapshot {
                    id: CommentId(comment_id),
                    body: wrapped,
                    updated_at: UpdatedAt::new("t1"),
                    origin: None,
                }],
            )
        } else {
            (
                "spec=body".to_string(),
                format!("{wrapped}\n\n"),
                Vec::new(),
            )
        };
        IssueSnapshot {
            author_login: None,
            number: IssueNumber(number),
            title: format!("SPEC {number}"),
            body: format!(
                "<!-- gwt-spec id={number} version=1 -->\n\
                 <!-- sections:\n\
                 {index}\n\
                 plan=body\n\
                 tasks=body\n\
                 -->\n\n\
                 {body_spec}\
                 <!-- artifact:plan BEGIN -->\nPlan\n<!-- artifact:plan END -->\n\n\
                 <!-- artifact:tasks BEGIN -->\n- [ ] T-001\n<!-- artifact:tasks END -->"
            ),
            labels: vec!["design".to_string()],
            state: IssueState::Open,
            updated_at: UpdatedAt::new("t1"),
            comments,
        }
    }

    /// Issue #3930 AC-4 / AC-7 (storage dimension): the acceptance-criteria
    /// text a candidate carries includes the `spec` section even when the
    /// storage layer routed it to a comment (#3864's shape), on both the cache
    /// loader and the live-readiness path. `AC-N:` present / absent × English
    /// / Japanese heading × body / comment storage all classify as
    /// machine-checkable with the same ids.
    #[test]
    fn spec_candidates_expose_comment_resident_acceptance_criteria() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        let mut expected: Vec<(u64, Vec<&str>)> = Vec::new();
        let mut number = 100;
        for heading in ["Acceptance Criteria", "受け入れ基準", "受け入れ条件"] {
            for prefixed in [true, false] {
                for in_comment in [false, true] {
                    number += 1;
                    let items = if prefixed {
                        "- [ ] AC-7: first\n- [ ] AC-8: second"
                    } else {
                        "- [ ] first\n- [ ] second"
                    };
                    let spec = format!("# Spec\n\n## {heading}\n\n{items}");
                    cache
                        .write_snapshot(&spec_with_storage(number, &spec, in_comment))
                        .expect("write spec");
                    expected.push((
                        number,
                        if prefixed {
                            vec!["AC-7", "AC-8"]
                        } else {
                            vec!["AC-1", "AC-2"]
                        },
                    ));
                }
            }
        }
        let classify = |issue: &SchedulerIssue| {
            crate::scheduler_gate::classify_acceptance_criteria(issue.body.as_deref().unwrap_or(""))
        };

        let candidates = load_cached_scheduler_candidates(dir.path()).expect("load cache");
        for (number, want) in &expected {
            let candidate = candidates
                .iter()
                .find(|candidate| candidate.number == *number)
                .expect("cached candidate");
            let criteria = classify(candidate);
            assert!(
                criteria.machine_checkable,
                "cache #{number}: {:?}",
                candidate.body
            );
            assert_eq!(criteria.ids, *want, "cache #{number}");
        }

        let live = expected
            .iter()
            .map(|(number, _)| {
                let mut issue = live_spec(*number, &[], Some("t1"));
                issue.body = Some(
                    cache
                        .load_entry(IssueNumber(*number))
                        .unwrap()
                        .snapshot
                        .body,
                );
                issue
            })
            .collect();
        let (issues, errors) = scheduler_candidates_with_readiness(live, dir.path(), |_| {
            panic!("cache matches live; no refresh expected")
        });
        assert!(errors.is_empty(), "{errors:?}");
        for (number, want) in &expected {
            let issue = issues
                .iter()
                .find(|issue| issue.number == *number)
                .expect("live candidate");
            let criteria = classify(issue);
            assert!(
                criteria.machine_checkable,
                "live #{number}: {:?}",
                issue.body
            );
            assert_eq!(criteria.ids, *want, "live #{number}");
        }
    }

    #[test]
    fn issue_3836_tasks_cannot_supply_acceptance_criteria() {
        use crate::scheduler_gate::{classify_acceptance_criteria, AcceptanceDefect};

        let tasks = "## Acceptance Criteria\n- [ ] AC-1: misplaced";
        let comment = gwt_github::body::Comment {
            id: 1,
            body: format!("<!-- artifact:tasks BEGIN -->\n{tasks}\n<!-- artifact:tasks END -->"),
        };
        let comment_body =
            "<!-- gwt-spec id=3836 version=1 -->\n<!-- sections:\ntasks=comment:1\n-->";
        let inline_body = format!(
            "<!-- gwt-spec id=3836 version=1 -->\n<!-- sections:\ntasks=body\n-->\n{}",
            comment.body,
        );
        for (body, comments) in [(comment_body, &[comment][..]), (&inline_body, &[][..])] {
            let artifacts = gwt_github::SpecBody::parse(body, comments).expect("parse artifacts");
            let criteria = classify_acceptance_criteria(&acceptance_source_text(body, &artifacts));
            assert_eq!(criteria.defect, Some(AcceptanceDefect::MisplacedInTasks));
        }
    }

    /// Issue #3959 AC-1: #3864's own shape, as it was stored in production —
    /// `plan` and `spec` both routed to comments, so the Issue body is nothing
    /// but the section header and the `tasks` artifact, while the
    /// `- [ ] AC-N:` block lives in the spec comment. Duplicating that block
    /// into the body was the only thing that un-quarantined it, which is the
    /// proof the classifier never saw the comment.
    #[test]
    fn issue_3864_comment_resident_spec_reaches_the_acceptance_classifier() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        let spec_comment = 5_502_609_215_u64;
        let plan_comment = 5_494_509_117_u64;
        let acceptance = (1..=14)
            .map(|index| format!("- [ ] AC-{index}: 受け入れ条件 {index}\n"))
            .collect::<String>();
        let snapshot = IssueSnapshot {
            author_login: None,
            number: IssueNumber(3864),
            title: "SPEC 3864".to_string(),
            body: format!(
                "<!-- gwt-spec id=3864 version=1 -->\n\
                 <!-- sections:\n\
                 plan=comment:{plan_comment}\n\
                 spec=comment:{spec_comment}\n\
                 tasks=body\n\
                 -->\n\n\
                 <!-- artifact:tasks BEGIN -->\n- [x] T-001: 実装\n<!-- artifact:tasks END -->"
            ),
            labels: vec!["design".to_string(), "auto-merge".to_string()],
            state: IssueState::Open,
            updated_at: UpdatedAt::new("t1"),
            comments: vec![
                CommentSnapshot {
                    id: CommentId(plan_comment),
                    body: "<!-- artifact:plan BEGIN -->\n## 実装計画\n\nPhase 1\n\
                           <!-- artifact:plan END -->"
                        .to_string(),
                    updated_at: UpdatedAt::new("t1"),
                    origin: None,
                },
                CommentSnapshot {
                    id: CommentId(spec_comment),
                    body: format!(
                        "<!-- artifact:spec BEGIN -->\n# Spec\n\n## 受け入れ基準\n\n{acceptance}\
                         <!-- artifact:spec END -->"
                    ),
                    updated_at: UpdatedAt::new("t1"),
                    origin: None,
                },
            ],
        };
        cache.write_snapshot(&snapshot).expect("write spec");
        let want: Vec<String> = (1..=14).map(|index| format!("AC-{index}")).collect();

        let candidates = load_cached_scheduler_candidates(dir.path()).expect("load cache");
        let candidate = candidates
            .iter()
            .find(|candidate| candidate.number == 3864)
            .expect("cached candidate");
        let criteria = crate::scheduler_gate::classify_acceptance_criteria(
            candidate.body.as_deref().unwrap_or(""),
        );
        assert!(
            criteria.machine_checkable,
            "the comment-resident block must reach the classifier: {:?}",
            candidate.body
        );
        assert_eq!(criteria.ids, want);
    }

    /// Fake `gh` with one Issue on a short first page and the remaining
    /// Issues behind its Link header. Both lists contain only plain Issues.
    fn write_fake_gh_listing(dir: &Path, numbers: &[u64]) -> PathBuf {
        let rows = numbers
            .iter()
            .map(|number| {
                format!(
                    r#"{{"number":{number},"title":"Issue {number}","body":"Body {number}","labels":[{{"name":"bug"}}],"state":"OPEN","url":"https://example.test/issues/{number}","updatedAt":"2026-09-07T03:34:02Z"}}"#
                )
            })
            .collect::<Vec<_>>();
        let next = "https://api.github.com/repositories/1/issues?per_page=2&page=2";
        for (index, page_rows) in [&rows[..1], &rows[1..]].into_iter().enumerate() {
            let body = format!("[{}]", page_rows.join(","));
            let headers = if index == 0 {
                format!("Link: <{next}>; rel=\"next\"\r\n")
            } else {
                String::new()
            };
            std::fs::write(dir.join(format!("gh-page-{}.json", index + 1)), &body)
                .expect("write page body");
            std::fs::write(
                dir.join(format!("gh-page-{}.http", index + 1)),
                format!("HTTP/2.0 200 OK\nContent-Type: application/json\r\n{headers}\r\n{body}"),
            )
            .expect("write page response");
        }
        #[cfg(windows)]
        {
            let fake_gh = dir.join("gh.cmd");
            // Keep the paginated fixture inside the production readback budget
            // without spawning cmd/findstr pipelines for each response.
            std::fs::write(
                &fake_gh,
                "@echo off\r\n\
                 if /I \"%~1 %~2\"==\"issue view\" (\r\n\
                   type \"%~dp0gh-view-%~3.json\"\r\n\
                   exit /b 0\r\n\
                 )\r\n\
                 set \"page=1\"\r\n\
                 set \"suffix=json\"\r\n\
                 :scan_args\r\n\
                 if \"%~1\"==\"\" goto output_page\r\n\
                 if \"%~1\"==\"https://api.github.com/repositories/1/issues?per_page=2&page=2\" set \"page=2\"\r\n\
                 if \"%~1\"==\"--include\" set \"suffix=http\"\r\n\
                 shift /1\r\n\
                 goto scan_args\r\n\
                 :output_page\r\n\
                 type \"%~dp0gh-page-%page%.%suffix%\"\r\n\
                 exit /b 0\r\n",
            )
            .expect("write fake gh");
            fake_gh
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let fake_gh = dir.join("gh");
            std::fs::write(
                &fake_gh,
                "#!/bin/sh\n\
                 if [ \"$1 $2\" = \"issue view\" ]; then\n\
                   cat \"$(dirname \"$0\")/gh-view-$3.json\"\n\
                   exit $?\n\
                 fi\n\
                 page=1\n\
                 suffix=json\n\
                 case \"$*\" in *page=2*) page=2 ;; esac\n\
                 case \"$*\" in *--include*) suffix=http ;; esac\n\
                 cat \"$(dirname \"$0\")/gh-page-$page.$suffix\"\n",
            )
            .expect("write fake gh");
            std::fs::set_permissions(&fake_gh, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake gh");
            fake_gh
        }
    }

    #[test]
    fn inbox_population_shrink_is_recorded_in_the_error_ledger() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let mut monitor = test_monitor(SchedulerConfig::default());
        monitor.record_candidate(issue(7));
        monitor.record_candidate(issue(8));
        crate::scheduler::scan_scheduler_candidates_with_provenance(
            &mut monitor,
            &[issue(7)],
            SchedulerCandidateSource::Live,
            temp.path(),
            "2026-09-10T00:00:00Z",
        );
        let rows = gwt_core::error_ledger::list_since(None).unwrap();
        assert!(
            rows.iter().any(|row| {
                row.message.contains("inbox population shrank")
                    && row.message.contains("2 -> 1")
                    && row.message.contains("8")
                    && row.target.project_root.as_deref() == temp.path().to_str()
            }),
            "missing population diagnostic: {rows:?}"
        );
    }

    #[test]
    fn inbox_population_shrink_from_explicit_closed_issue_is_not_a_fault() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let mut monitor = test_monitor(SchedulerConfig::default());
        monitor.record_candidate(issue(7));
        monitor.record_candidate(issue(8));
        let mut closed = issue(8);
        closed.state = SchedulerIssueState::Closed;
        let summary = crate::scheduler::scan_scheduler_candidates_with_provenance(
            &mut monitor,
            &[issue(7), closed],
            SchedulerCandidateSource::Live,
            temp.path(),
            "2026-09-10T00:00:00Z",
        );
        assert!(monitor.inbox_item(8).is_none());
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        assert!(gwt_core::error_ledger::list_since(None).unwrap().is_empty());
    }

    #[test]
    fn targeted_refresh_rechecks_launch_prerequisites_before_fallback_scan() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let fake_gh = write_fake_gh_listing(temp.path(), &[7, 8]);
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", fake_gh);
        let repo = shrink_probe_repo(temp.path(), &[]);
        let previous = SchedulerIssue {
            labels: vec!["design".into(), "gwt-queued".into()],
            body: Some("<!-- gwt-spec id=42 version=1 -->\nold acceptance criteria".into()),
            readiness: SchedulerReadiness::ReadyWithOpenTasks,
            ..issue(42)
        };
        let mut monitor = test_monitor(SchedulerConfig::default());
        monitor.terminal_queue_push(&[42], "operator", "2026-10-16T00:00:00Z");
        monitor.record_candidate(previous.clone());
        assert_eq!(
            monitor.inbox_item(42).unwrap().state,
            MonitorInboxState::Queued
        );

        let mut snapshot = structured_spec(42, "2026-10-16T00:00:01Z", "", "- [ ] T-1");
        snapshot.author_login = Some("OriginalCreator".into());
        snapshot.labels.extend(["gwt-queued".into(), "hold".into()]);
        let write_remote = |snapshot: &IssueSnapshot| {
            std::fs::write(
                temp.path().join("gh-view-42.json"),
                serde_json::json!({
                    "number": 42, "title": snapshot.title, "body": snapshot.body,
                    "author": {"login": snapshot.author_login},
                    "labels": snapshot.labels.iter().map(|name| serde_json::json!({"name": name})).collect::<Vec<_>>(),
                    "state": "OPEN", "updatedAt": snapshot.updated_at.0,
                    "comments": snapshot.comments.iter().map(|comment| serde_json::json!({"databaseId": comment.id.0, "body": comment.body})).collect::<Vec<_>>()
                }).to_string(),
            ).unwrap();
        };
        write_remote(&snapshot);
        let held = try_refresh_scheduler_candidate(&repo, "owner", "repo", &previous).unwrap();
        // This is the same refresh -> scan boundary as the daemon's previous-result fallback.
        crate::scan_scheduler_candidates(
            &mut monitor,
            std::slice::from_ref(&held),
            "2026-10-16T00:00:02Z",
        );
        let row = monitor.inbox_item(42).unwrap();
        assert_eq!(row.state, MonitorInboxState::NotReady);
        assert!(row
            .exclusion_reason
            .as_deref()
            .unwrap()
            .contains("plan/tasks"));
        assert_eq!(held.title, snapshot.title);
        assert_eq!(held.author_login, snapshot.author_login);
        assert_eq!(held.body.as_deref(), Some(snapshot.body.as_str()));
        assert_eq!(held.readiness, SchedulerReadiness::NotReady);
        assert_eq!(
            held.updated_at.as_deref(),
            Some(snapshot.updated_at.0.as_str())
        );

        snapshot.labels.retain(|label| label != "hold");
        write_remote(&snapshot);
        let unready = try_refresh_scheduler_candidate(&repo, "owner", "repo", &held).unwrap();
        crate::scan_scheduler_candidates(
            &mut monitor,
            std::slice::from_ref(&unready),
            "2026-10-16T00:00:03Z",
        );
        let row = monitor.inbox_item(42).unwrap();
        assert_eq!(row.state, MonitorInboxState::NotReady);
        assert!(row
            .exclusion_reason
            .as_deref()
            .unwrap()
            .contains("plan/tasks"));
        assert!(monitor.queued_issue_numbers().is_empty());

        // A plain body supersedes the previous SPEC, even with cached comments.
        snapshot.body = "Plain issue".into();
        snapshot.labels = vec!["gwt-queued".into()];
        snapshot.updated_at = UpdatedAt::new("2026-10-16T00:00:04Z");
        write_remote(&snapshot);
        let plain = try_refresh_scheduler_candidate(&repo, "owner", "repo", &unready).unwrap();
        assert_eq!(plain.readiness, SchedulerReadiness::NotApplicable);
        assert_eq!(plain.body.as_deref(), Some(snapshot.body.as_str()));
    }

    fn shrink_probe_repo(dir: &Path, states: &[(u64, &str)]) -> PathBuf {
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/owner/repo.git",
            ],
        ] {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output);
        }
        for (number, state) in states {
            std::fs::write(
                dir.join(format!("gh-view-{number}.json")),
                serde_json::json!({
                    "number": number, "title": format!("Issue {number}"),
                    "body": "Body", "labels": [{"name": "auto-improve"}],
                    "state": state, "updatedAt": "2026-09-10T00:00:00Z", "comments": []
                })
                .to_string(),
            )
            .unwrap();
        }
        repo
    }

    #[test]
    fn inbox_population_shrink_from_confirmed_closed_issue_is_not_a_fault() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let fake_gh = write_fake_gh_listing(temp.path(), &[7, 8]);
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", fake_gh);
        let repo = shrink_probe_repo(temp.path(), &[(8, "CLOSED")]);
        let mut monitor = test_monitor(SchedulerConfig::default());
        monitor.record_candidate(issue(7));
        monitor.record_candidate(issue(8));
        let summary = crate::scheduler::scan_scheduler_candidates_with_provenance(
            &mut monitor,
            &[issue(7)],
            SchedulerCandidateSource::Live,
            &repo,
            "2026-09-10T00:00:00Z",
        );
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        assert!(gwt_core::error_ledger::list_since(None).unwrap().is_empty());
    }

    /// Issue #9044: more rows left at once than one scan asks about. The rest
    /// are unconfirmed, not faults, and the next scan asks about them.
    #[test]
    fn inbox_population_shrink_beyond_one_scans_questions_waits_for_the_next_scan() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let fake_gh = write_fake_gh_listing(temp.path(), &[7, 8]);
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", fake_gh);
        let asked = SCHEDULER_TARGETED_REFRESH_LIMIT as u64;
        let last = 100 + asked + 1;
        let mut states: Vec<_> = (100..last).map(|number| (number, "CLOSED")).collect();
        states.push((last, "OPEN"));
        let repo = shrink_probe_repo(temp.path(), &states);
        let mut monitor = test_monitor(SchedulerConfig::default());
        monitor.record_candidate(issue(7));
        for (number, _) in &states {
            monitor.record_candidate(issue(*number));
        }
        let mut scan = |source, now| {
            let summary = crate::scheduler::scan_scheduler_candidates_with_provenance(
                &mut monitor,
                &[issue(7)],
                source,
                &repo,
                now,
            );
            (
                summary.errors,
                monitor.agent_status().unconfirmed_departures,
            )
        };

        let waiting = vec![last - 1, last];
        let first = scan(SchedulerCandidateSource::Live, "2026-09-10T00:00:00Z");
        assert_eq!(first, (Vec::new(), waiting.clone()));
        let cached = scan(SchedulerCandidateSource::Cache, "2026-09-10T00:00:10Z");
        assert_eq!(cached, (Vec::new(), waiting), "only a complete list asks");
        assert!(gwt_core::error_ledger::list_since(None).unwrap().is_empty());

        let (errors, waiting) = scan(SchedulerCandidateSource::Live, "2026-09-10T00:00:20Z");
        assert_eq!(waiting, [0_u64; 0]);
        assert_eq!(errors.len(), 1, "Open for no known reason stays a fault");
        assert!(
            errors[0].contains(&format!("removed issues: [{last}]")),
            "{errors:?}"
        );
        assert_eq!(gwt_core::error_ledger::list_since(None).unwrap().len(), 1);
    }

    /// Issue #9044: a queue label that went and a number that is a pull
    /// request explain why a row left.
    #[test]
    fn inbox_population_shrink_from_a_removed_label_or_a_pull_request_is_not_a_fault() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let fake_gh = write_fake_gh_listing(temp.path(), &[7, 8]);
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", fake_gh);
        let repo = shrink_probe_repo(temp.path(), &[(8, "OPEN"), (9, "OPEN")]);
        let pull = temp.path().join("gh-view-9.json");
        let mut row: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&pull).unwrap()).unwrap();
        row["url"] = "https://github.com/owner/repo/pull/9".into();
        std::fs::write(&pull, row.to_string()).unwrap();
        let mut monitor = test_monitor(SchedulerConfig::default());
        let mut labelled = issue(8);
        labelled.labels.push("gwt-queued".into());
        for candidate in [issue(7), labelled, issue(9)] {
            monitor.record_candidate(candidate);
        }
        let summary = crate::scheduler::scan_scheduler_candidates_with_provenance(
            &mut monitor,
            &[issue(7)],
            SchedulerCandidateSource::Live,
            &repo,
            "2026-09-10T00:00:00Z",
        );
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        assert!(monitor.agent_status().unconfirmed_departures.is_empty());
        assert!(gwt_core::error_ledger::list_since(None).unwrap().is_empty());
    }

    #[test]
    fn inbox_population_shrink_with_open_issue_is_a_single_fault_across_replays() {
        let _lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let fake_gh = write_fake_gh_listing(temp.path(), &[7, 8, 9]);
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", fake_gh);
        let repo = shrink_probe_repo(temp.path(), &[(8, "CLOSED"), (9, "OPEN")]);
        let mut before = test_monitor(SchedulerConfig::default());
        for number in [7, 8, 9] {
            before.record_candidate(issue(number));
        }
        let mut newcomer = issue(10);
        newcomer.labels.push("gwt-queued".into());
        for now in ["2026-09-10T00:00:00Z", "2026-09-10T00:00:10Z"] {
            let mut monitor = before.clone();
            let summary = crate::scheduler::scan_scheduler_candidates_with_provenance(
                &mut monitor,
                &[issue(7), newcomer.clone()],
                SchedulerCandidateSource::Live,
                &repo,
                now,
            );
            assert_eq!(monitor.inbox.len(), 2);
            assert_eq!(summary.errors.len(), 1);
        }
        let rows = gwt_core::error_ledger::list_since(None).unwrap();
        assert_eq!(rows.len(), 1, "same reduction was recorded twice: {rows:?}");
        assert_eq!(rows[0].kind, gwt_core::error_ledger::ErrorKind::DaemonFault);
        assert!(rows[0].message.contains("removed issues: [9]"), "{rows:?}");
    }

    /// Issue #4087 AC-4: an Issue created on GitHub (never seen by gwtd) reaches
    /// the cache and the inbox through the scan-owned full refresh once the
    /// cache TTL has expired; a second pass inside the TTL costs no list call.
    /// Issue #4184: short pages with a next link must retain NeedsHuman and
    /// Launched rows through consecutive complete Live scans.
    #[test]
    fn externally_created_issue_reaches_cache_and_inbox_through_the_scan_full_refresh() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo_path = temp.path().join("repo");
        let cache_root = temp.path().join("cache");
        std::fs::create_dir_all(&repo_path).expect("create repo path");
        let fake_gh = write_fake_gh_listing(temp.path(), &[4080, 7, 8]);
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);

        // The cache knows only #7 and its last full refresh is 50 minutes past
        // the 15-minute TTL — the production state on 2026-09-07.
        Cache::new(cache_root.clone())
            .write_snapshot(&github_issue(7))
            .expect("seed cached issue");
        std::fs::write(
            cache_root.join("refresh-meta.json"),
            serde_json::json!({
                "last_full_refresh":
                    (gwt_core::timestamp::UtcTimestamp::now() - time::Duration::minutes(65)).to_rfc3339(),
                "ttl_minutes": 15,
            })
            .to_string(),
        )
        .expect("write stale refresh meta");

        let refreshed = refresh_issue_cache_for_scan_if_stale(&repo_path, &cache_root)
            .expect("stale cache is fully refreshed");
        assert!(refreshed, "an expired TTL triggers the full refresh");

        let candidates = load_cached_scheduler_candidates(&cache_root).expect("cached candidates");
        assert!(
            candidates.iter().any(|candidate| candidate.number == 4080),
            "the externally created Issue is in the cache: {candidates:?}"
        );
        assert_eq!(
            candidates.len(),
            3,
            "full refresh follows the short page's Link"
        );
        let mut monitor = test_monitor(SchedulerConfig::default());
        monitor.terminal_queue_push(&[4080, 7, 8], "test", "2026-07-02T00:00:00Z");
        crate::scheduler::scan_scheduler_candidates(
            &mut monitor,
            &candidates,
            "2026-09-07T04:00:00Z",
        );
        assert_eq!(
            monitor.inbox_item(4080).map(|item| item.state),
            Some(MonitorInboxState::Queued),
            "the externally created Issue has an inbox row"
        );
        monitor.escalate_to_needs_human(
            7,
            crate::NeedsHumanKind::UserChoiceRequired,
            "operator decision required",
        );
        monitor.complete_active_launch(8, "window-8");
        for _ in 0..2 {
            crate::issue_cache::sync_issue_cache_from_remote(&repo_path, &cache_root)
                .expect("full refresh");
            let listing = gwt_git::issue::fetch_issue_listing_with("example", "repo", |path| {
                let output = gwt_core::process::hidden_command(&fake_gh)
                    .args(["api", path, "--include"])
                    .current_dir(&repo_path)
                    .output()
                    .map_err(|error| error.to_string())?;
                if !output.status.success() {
                    return Err(String::from_utf8_lossy(&output.stderr).into_owned());
                }
                String::from_utf8(output.stdout).map_err(|error| error.to_string())
            })
            .expect("live listing through the fake gh executable");
            let candidates = listing
                .issues
                .into_iter()
                .map(|issue| scheduler_candidate(issue, SchedulerReadiness::NotApplicable))
                .collect();
            let loaded = resolve_loaded_scheduler_candidates(
                Ok((candidates, listing.capped)),
                std::iter::empty(),
            )
            .expect("live provenance");
            assert_eq!(loaded.source, SchedulerCandidateSource::Live);
            crate::scheduler::scan_scheduler_candidates_with_provenance(
                &mut monitor,
                &loaded.issues,
                loaded.source,
                &repo_path,
                "2026-09-10T00:00:00Z",
            );
            assert_eq!(monitor.agent_status().inbox.len(), 3);
            let held = monitor.inbox_item(7).unwrap();
            assert_eq!(held.state, MonitorInboxState::NeedsHuman);
            assert_eq!(
                held.error_message.as_deref(),
                Some("operator decision required")
            );
            let launched = monitor.inbox_item(8).unwrap();
            assert_eq!(launched.state, MonitorInboxState::Launched);
            assert_eq!(launched.launched_window_id.as_deref(), Some("window-8"));
            assert_eq!(monitor.launched_window_issue("window-8"), Some(8));
            assert_eq!(monitor.active_issue_numbers(), vec![8]);
        }

        let within_ttl = refresh_issue_cache_for_scan_if_stale(&repo_path, &cache_root)
            .expect("fresh cache is left alone");
        assert!(!within_ttl, "a fresh cache does not spend a list call");
    }

    #[test]
    fn issue_5876_live_plain_source_reaches_cold_delivery_inside_cache_ttl() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_slug("example", "repo");
        let cache = Cache::new(cache_root.clone());
        let mut source = github_issue(42);
        source.author_login = Some("akiojin".into());
        source.updated_at = UpdatedAt::new("2026-11-01T00:00:00Z");
        source.comments = vec![gwt_github::client::CommentSnapshot {
            id: gwt_github::client::CommentId(1),
            body: "Keep the existing discussion".into(),
            updated_at: source.updated_at.clone(),
            origin: None,
        }];
        assert!(cache
            .write_snapshot_with_receipt(&source)
            .unwrap()
            .renewed());
        let refresh_meta = cache_root.join("refresh-meta.json");
        let fresh = serde_json::json!({"last_full_refresh": gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(), "ttl_minutes": 15}).to_string();
        std::fs::write(&refresh_meta, &fresh).unwrap();
        let fake_gh = write_fake_gh_listing(temp.path(), &[42]);
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let _path = gwt_core::test_support::ScopedEnvOverride::set(
            "PATH",
            std::env::join_paths(
                std::iter::once(temp.path().to_path_buf()).chain(std::env::split_paths(&path)),
            )
            .unwrap(),
        );
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        let mut monitor = test_monitor(Default::default());
        monitor.set_source_repository(Some(("akiojin", "gwt")));
        monitor.terminal_queue_push(&[42], "operator", &now);
        monitor.record_candidate(cached_scheduler_candidate(
            cache.load_entry(IssueNumber(42)).unwrap(),
        ));
        assert!(monitor.apply_confirmed_claim(42, "claim", "owner", "effect", &now));
        let delivery = monitor.pending_launch_delivery_id(42).unwrap();
        assert!(monitor.claim_launch_delivery(42, &delivery, "gui", 123, "tab::agent-42", |_| true));
        let prefs = monitor.prefs();
        for (label, body, updated_at, allowed) in [
            (
                "gwt-feedback",
                "<!-- gwt-feedback:raw -->",
                "2026-11-02T00:00:00Z",
                false,
            ),
            (
                "bug",
                "Curated repair requirements",
                "2026-11-02T00:01:00Z",
                true,
            ),
        ] {
            let rows = serde_json::json!([{"number":42,"user":{"login":"akiojin"},"title":"Owner","body":body,"labels":[{"name":label},{"name":"gwt-queued"}],"state":"open","html_url":"https://example.test/issues/42","updated_at":updated_at}]);
            let response =
                format!("HTTP/2.0 200 OK\r\nContent-Type: application/json\r\n\r\n{rows}");
            std::fs::write(temp.path().join("gh-page-1.http"), response).unwrap();
            let loaded = load_open_scheduler_candidates_for_repo_path_with_provenance(
                &repo, "example", "repo",
            )
            .unwrap();
            assert_eq!(loaded.source, SchedulerCandidateSource::Live, "{loaded:?}");
            let mut observed = test_monitor_with_prefs(Default::default(), prefs.clone());
            observed.set_source_repository(Some(("akiojin", "gwt")));
            observed.record_candidate(loaded.issues[0].clone());
            assert_eq!(observed.launch_source_exclusion(42).is_none(), allowed);
            // Each GUI boundary starts from prefs, then re-reads this cache.
            let mut cold = test_monitor_with_prefs(Default::default(), observed.prefs());
            cold.set_source_repository(Some(("akiojin", "gwt")));
            cold.record_candidate(load_cached_scheduler_candidate(&cache_root, 42).unwrap());
            assert_eq!(
                cold.launch_source_exclusion(42).is_none(),
                allowed,
                "cold cache must preserve the Live source decision"
            );
            assert_eq!(cold.has_capacity_for_monitor_spawn(42, false), allowed);
            assert_eq!(
                cold.claim_launch_delivery(42, &delivery, "gui", 123, "tab::agent-42", |_| true),
                allowed
            );
            assert_eq!(
                cold.pending_launch_delivery_id(42).as_deref(),
                Some(delivery.as_str())
            );
            assert_eq!(cold.attempt_count(42), monitor.attempt_count(42));
            let cached = cache.load_entry(IssueNumber(42)).unwrap().snapshot;
            assert_eq!(cached.comments.len(), 1);
            assert_eq!(cached.comments[0].id, source.comments[0].id);
            assert_eq!(cached.comments[0].body, source.comments[0].body);
            assert_eq!(std::fs::read_to_string(&refresh_meta).unwrap(), fresh);
        }
        assert!(
            matches!(
                cache
                    .load_validated_entry(IssueNumber(42), std::time::Duration::from_secs(60))
                    .unwrap(),
                gwt_github::ValidatedCacheEntry::Unvalidated(_)
            ),
            "a listing must not fabricate full-comment validation"
        );
        let generation = cache.current_generation(IssueNumber(42)).unwrap();
        load_open_scheduler_candidates_for_repo_path_with_provenance(&repo, "example", "repo")
            .unwrap();
        assert_eq!(
            cache.current_generation(IssueNumber(42)).unwrap(),
            generation,
            "unchanged Live rows must not rewrite the cache"
        );
        let mut newer = cache.load_entry(IssueNumber(42)).unwrap().snapshot;
        newer.updated_at = UpdatedAt::new("2026-11-02T00:02:00Z");
        newer.body = "Newer targeted read".into();
        cache.write_snapshot_with_receipt(&newer).unwrap();
        let newer = cache.load_entry(IssueNumber(42)).unwrap().snapshot;
        let generation = cache.current_generation(IssueNumber(42)).unwrap();
        load_open_scheduler_candidates_for_repo_path_with_provenance(&repo, "example", "repo")
            .unwrap();
        assert_eq!(cache.load_entry(IssueNumber(42)).unwrap().snapshot, newer);
        assert_eq!(
            cache.current_generation(IssueNumber(42)).unwrap(),
            generation
        );
    }

    /// semantic-search-infrastructure FR-448: a page read before the Issue was
    /// closed does not open it again in the cache.
    #[test]
    fn an_older_live_row_leaves_the_note_of_an_issue_closed_since() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let cache_root = temp.path().join("cache");
        let cache = Cache::new(cache_root.clone());
        let mut note = github_issue(42);
        note.state = IssueState::Closed;
        note.updated_at = UpdatedAt::new("2026-12-26T10:05:00Z");
        cache
            .release_closed_if_generation(&note, None)
            .unwrap()
            .expect("the note is written");
        let generation = cache.current_generation(IssueNumber(42)).unwrap();
        let state = || cache.load_meta(IssueNumber(42)).unwrap().state;

        let row = |updated_at| [live_issue(42, &["bug"], Some(updated_at))];
        cache_live_plain_issue_sources(&cache_root, &row("2026-12-26T10:00:00Z")).unwrap();
        assert_eq!(state(), "closed");
        assert_eq!(
            cache.current_generation(IssueNumber(42)).unwrap(),
            generation
        );

        // Opened again on GitHub since: the newer row counts.
        cache_live_plain_issue_sources(&cache_root, &row("2026-12-26T10:10:00Z")).unwrap();
        assert_eq!(state(), "open");
    }

    #[test]
    fn issue_5876_live_plain_cache_write_failure_refuses_live_scan() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_slug("example", "repo");
        std::fs::create_dir_all(cache_root.parent().unwrap()).unwrap();
        std::fs::write(&cache_root, "not a cache directory").unwrap();
        let fake_gh = write_fake_gh_listing(temp.path(), &[42]);
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let _path = gwt_core::test_support::ScopedEnvOverride::set(
            "PATH",
            std::env::join_paths(
                std::iter::once(temp.path().to_path_buf()).chain(std::env::split_paths(&path)),
            )
            .unwrap(),
        );
        let error =
            load_open_scheduler_candidates_for_repo_path_with_provenance(&repo, "example", "repo")
                .expect_err(
                    "a Live scan must not commit source facts that cold consumers cannot read back",
                );
        assert!(error.contains("Live Issue source cache:"), "{error}");
    }

    #[test]
    fn cached_dependency_candidates_follow_blockers_once_and_preserve_body_and_hold() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        let mut target = github_issue(42);
        target.body = "Blocked-by: #43 #44\nBundle-with: #99".into();
        let mut blocker = github_issue(43);
        blocker.body = "Blocked-by: #44 #45".into();
        blocker.labels = vec!["hold".into()];
        let mut cycle = github_issue(44);
        cycle.body = "Blocked-by: #42".into();
        let unrelated = github_issue(99);
        for snapshot in [&target, &blocker, &cycle, &unrelated] {
            cache.write_snapshot(snapshot).expect("write cached issue");
        }
        let mut read_numbers = Vec::new();
        let candidates = load_cached_scheduler_dependency_candidates(dir.path(), 42, |number| {
            read_numbers.push(number);
            Ok(())
        })
        .expect("read cached dependency closure");
        assert_eq!(
            candidates
                .iter()
                .map(|issue| issue.number)
                .collect::<Vec<_>>(),
            vec![42, 43, 44]
        );
        assert_eq!(candidates[0].body.as_deref(), Some(target.body.as_str()));
        assert_eq!(candidates[1].labels, vec!["hold"]);
        read_numbers.sort_unstable();
        assert_eq!(read_numbers, vec![42, 43, 44, 45]);
    }

    #[test]
    fn cached_issue_candidates_load_from_issue_cache_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::new(dir.path().to_path_buf());
        let mut spec = github_issue(3165);
        spec.author_login = Some("OriginalCreator".into());
        spec.title = "SPEC: Missing plan and tasks".to_string();
        spec.body = "<!-- gwt-spec id=3165 version=1 -->".into();
        let ready_spec = structured_spec(3166, "t1", "Plan body", "- [ ] T-001");
        let mut closed = github_issue(3000);
        closed.title = "Closed issue".to_string();
        closed.state = IssueState::Closed;
        cache.write_snapshot(&spec).expect("write spec");
        cache.write_snapshot(&ready_spec).expect("write ready spec");
        cache.write_snapshot(&closed).expect("write closed issue");

        let mut candidates = load_cached_scheduler_candidates(dir.path()).expect("load cache");

        assert_eq!(candidates.len(), 3);
        assert_eq!(candidates[0].number, 3000);
        assert_eq!(candidates[0].state, SchedulerIssueState::Closed);
        assert_eq!(candidates[1].number, 3165);
        assert_eq!(candidates[1].author_login, spec.author_login);
        assert_eq!(candidates[1].title, "SPEC: Missing plan and tasks");
        assert!(candidates[1].labels.is_empty());
        assert_eq!(candidates[1].state, SchedulerIssueState::Open);
        assert_eq!(candidates[1].readiness, crate::SchedulerReadiness::NotReady);
        assert_eq!(candidates[2].number, 3166);
        assert_eq!(
            candidates[2].readiness,
            crate::SchedulerReadiness::ReadyWithOpenTasks,
            "unchecked tasks are launch-ready but not completion-ready"
        );
        let mut refreshed_numbers = Vec::new();
        backfill_missing_issue_authors(("test", "cache-authors"), &mut candidates, |issue| {
            refreshed_numbers.push(issue.number);
            Err(SchedulerScanFailure::new(
                SchedulerScanStage::CandidateLoad,
                "readback unavailable",
            ))
        });
        assert_eq!(refreshed_numbers, vec![3166]);
        assert!(candidates[2].author_login.is_none());
        backfill_missing_issue_authors(("test", "cache-authors"), &mut candidates, |issue| {
            let mut refreshed = issue.clone();
            refreshed.author_login = Some("akiojin".into());
            Ok(refreshed)
        });
        assert_eq!(candidates[2].author_login.as_deref(), Some("akiojin"));
    }

    #[test]
    fn missing_author_backfill_reaches_past_permanently_unresolved_rows() {
        let mut candidates = (1..=SCHEDULER_TARGETED_REFRESH_LIMIT as u64 + 1)
            .map(issue)
            .collect::<Vec<_>>();
        let mut attempted = Vec::new();
        for _ in 0..2 {
            backfill_missing_issue_authors(("test", "author-fairness"), &mut candidates, |issue| {
                attempted.push(issue.number);
                if issue.number == 1 {
                    return Err(SchedulerScanFailure::new(
                        SchedulerScanStage::CandidateLoad,
                        "permanently unreadable",
                    ));
                }
                let mut refreshed = issue.clone();
                if issue.number > SCHEDULER_TARGETED_REFRESH_LIMIT as u64 {
                    refreshed.author_login = Some("akiojin".into());
                }
                Ok(refreshed)
            });
        }
        assert_eq!(
            attempted[SCHEDULER_TARGETED_REFRESH_LIMIT],
            SCHEDULER_TARGETED_REFRESH_LIMIT as u64 + 1,
            "the next pass must start after the rows already attempted"
        );
        assert_eq!(
            candidates.last().unwrap().author_login.as_deref(),
            Some("akiojin")
        );
    }

    #[test]
    fn loaded_candidate_provenance_distinguishes_live_success_from_cache_fallback() {
        let live_issue = issue(42);
        let cached_issue = issue(43);

        let live = resolve_loaded_scheduler_candidates(
            Ok((vec![live_issue.clone()], false)),
            [Ok(vec![cached_issue.clone()])],
        )
        .expect("live result");
        assert_eq!(live.source, SchedulerCandidateSource::Live);
        assert!(live.authorizes_remote_effects());
        assert_eq!(live.live_error, None);
        assert_eq!(live.issues, vec![live_issue]);

        let live_with_failed_spec_enrichment = LoadedSchedulerCandidates {
            open_pr_observations: BTreeMap::new(),
            open_pr_observed_at: None,
            linked_prs: BTreeMap::new(),
            issues: vec![cached_issue.clone()],
            source: SchedulerCandidateSource::Live,
            live_error: Some("issue #43 targeted refresh failed".to_string()),
            readiness_failures: Vec::new(),
            urgent_assignments: BTreeMap::new(),
            issue_parents: Default::default(),
        };
        assert!(
            live_with_failed_spec_enrichment.authorizes_remote_effects(),
            "a complete live list remains authoritative; the affected spec fails closed via readiness"
        );

        let empty_live = resolve_loaded_scheduler_candidates(
            Ok((Vec::new(), false)),
            [Ok(vec![cached_issue.clone()])],
        )
        .expect("empty live result still authoritative");
        assert_eq!(empty_live.source, SchedulerCandidateSource::Live);
        assert!(empty_live.authorizes_remote_effects());
        assert!(empty_live.issues.is_empty());

        let limit_sized_live = resolve_loaded_scheduler_candidates(
            Ok(((1..=990).map(issue).collect(), true)),
            std::iter::empty::<Result<Vec<SchedulerIssue>, String>>(),
        )
        .expect("limit-sized live result");
        assert_eq!(
            limit_sized_live.source,
            SchedulerCandidateSource::LiveIncomplete,
            "a capped gh list cannot prove that an absent in-flight Issue no longer exists"
        );

        let cache = resolve_loaded_scheduler_candidates(
            Err("gh unavailable".to_string()),
            [Ok(Vec::new()), Ok(vec![cached_issue.clone()])],
        )
        .expect("cache fallback");
        assert_eq!(cache.source, SchedulerCandidateSource::Cache);
        assert!(!cache.authorizes_remote_effects());
        assert_eq!(cache.live_error.as_deref(), Some("gh unavailable"));
        assert_eq!(cache.issues, vec![cached_issue]);

        let error = resolve_loaded_scheduler_candidates(
            Err("gh unavailable".to_string()),
            [Ok(Vec::new()), Err("cache corrupt".to_string())],
        )
        .expect_err("no usable cache preserves live error");
        assert_eq!(error, "gh unavailable");
    }

    #[test]
    fn cached_candidates_preserve_live_scan_error_after_read_model_refresh() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let mut monitor = test_monitor(crate::SchedulerConfig::default());
        let loaded = LoadedSchedulerCandidates {
            open_pr_observations: BTreeMap::new(),
            open_pr_observed_at: None,
            linked_prs: BTreeMap::new(),
            issues: vec![issue(42)],
            source: SchedulerCandidateSource::Cache,
            live_error: Some("operation deadline exceeded at issue-list stage".to_string()),
            readiness_failures: Vec::new(),
            urgent_assignments: BTreeMap::new(),
            issue_parents: Default::default(),
        };

        let summary = scan_loaded_scheduler_candidates(
            &mut monitor,
            &loaded,
            dir.path(),
            "2026-07-27T00:00:00Z",
        );

        assert_eq!(summary.scanned, 1);
        assert_eq!(
            monitor.status_view().last_error.as_deref(),
            Some(
                "issue list failed; using cache fallback: operation deadline exceeded at issue-list stage"
            )
        );
    }

    #[test]
    fn parse_github_remote_url_accepts_https_and_ssh_forms() {
        assert_eq!(
            parse_github_remote_url("https://github.com/owner/repo.git"),
            Some(("owner".to_string(), "repo".to_string()))
        );
        assert_eq!(
            parse_github_remote_url("git@github.com:owner/repo.git"),
            Some(("owner".to_string(), "repo".to_string()))
        );
        assert_eq!(
            parse_github_remote_url("https://example.com/owner/repo"),
            None
        );
    }

    /// Issue #3933 AC-3: a per-candidate readback spends its own budget, not the
    /// scan's. Under `run_scan_stage` the operation below would be handed the
    /// whole remaining scan window and every later candidate would inherit an
    /// exhausted one — the production fan-out failure this Issue is about.
    #[test]
    fn a_readback_is_cut_at_its_own_budget_not_the_whole_scan_window() {
        use gwt_core::operation_deadline::{now, ScopedOperationClock, ScopedOperationDeadline};
        use std::time::{Duration, Instant};

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _budget = gwt_core::test_support::ScopedEnvOverride::set(
            "GWT_TEST_ISSUE_MONITOR_READBACK_BUDGET_MS",
            "50",
        );
        let started = Instant::now();
        let _clock = ScopedOperationClock::set(started);
        let scan_window = Duration::from_secs(30);
        let _scan_deadline = ScopedOperationDeadline::enter(started + scan_window);

        let observed = run_budgeted_readback_stage(SchedulerScanStage::OpenPrReadback, || {
            let remaining = gwt_core::operation_deadline::current()
                .expect("the readback runs under a deadline")
                .saturating_duration_since(now());
            Ok::<_, String>(remaining)
        })
        .expect("the stage itself succeeds");

        assert_eq!(
            observed,
            // test-hygiene: allow-short-duration Logical budget under the fixed operation clock; no real-time wait.
            Duration::from_millis(50),
            "the call must see its own budget"
        );

        // The scan window is intact afterwards, so the next candidate is not
        // paying for this one.
        let remaining = gwt_core::operation_deadline::current()
            .expect("the scan deadline is restored")
            .saturating_duration_since(now());
        assert_eq!(
            remaining, scan_window,
            "the shared scan window must survive one readback"
        );
    }

    /// Issue #3933: the fan-out yields before it eats the launch stage's budget.
    #[test]
    fn the_readback_fan_out_stops_while_the_launch_stage_still_has_budget() {
        use gwt_core::operation_deadline::{ScopedOperationClock, ScopedOperationDeadline};

        assert!(
            readback_fan_out_has_budget(),
            "no ambient deadline imposes no fan-out limit"
        );

        let started = std::time::Instant::now();
        let _clock = ScopedOperationClock::set(started);
        let _almost_spent = ScopedOperationDeadline::enter(started + SCHEDULER_LAUNCH_RESERVE);

        assert!(
            !readback_fan_out_has_budget(),
            "the reserve belongs to the launch stage, not to another readback"
        );
    }

    #[test]
    fn proposal_return_deadline_expiry_is_stage_typed() {
        let expiry = std::time::Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(expiry);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(expiry);

        let error = ensure_scan_deadline(SchedulerScanStage::ProposalReturn)
            .expect_err("expired final deadline must reject the proposal");

        assert_eq!(error.stage, SchedulerScanStage::ProposalReturn);
        assert!(error.to_string().contains("proposal-return"));
    }

    #[test]
    fn issue_5557_readbacks_preserve_the_launch_reserve_across_one_candidate() {
        use gwt_core::operation_deadline::{now, ScopedOperationClock, ScopedOperationDeadline};
        use std::time::{Duration, Instant};

        let started = Instant::now();
        let _clock = ScopedOperationClock::set(started);
        let outer = started + Duration::from_secs(11);
        let _scan = ScopedOperationDeadline::enter(outer);
        let stage = SchedulerScanStage::StatusCheckReadback;
        let first = run_budgeted_readback_stage(stage, || {
            Ok::<_, String>(gwt_core::operation_deadline::current().unwrap())
        })
        .unwrap();
        // The old helper gives this call all 11 remaining seconds, although
        // only one belongs to maintenance. A candidate's next call then eats
        // the same launch reserve unless every call enforces this boundary.
        assert_eq!(first, outer - SCHEDULER_LAUNCH_RESERVE);

        let _spent = ScopedOperationClock::set(first);
        let mut called = false;
        let refused = run_budgeted_readback_stage(stage, || {
            called = true;
            Ok::<_, String>(())
        });
        assert!(refused.is_err());
        assert!(!called, "maintenance must not spend the launch reserve");
        assert_eq!(outer.duration_since(now()), SCHEDULER_LAUNCH_RESERVE);
        ensure_scan_deadline(SchedulerScanStage::ProposalReturn).unwrap();
        println!("{{\"scenario\":\"readback-reserve\",\"before_readback_budget_seconds\":11,\"after_readback_budget_seconds\":1,\"launch_reserve_seconds\":10,\"proposal_return_valid\":true}}");
    }

    /// Issue #8651 (FR-8651-1): inside the pre-launch scope the reserve is
    /// already held back once; readbacks and nested scopes must not hold it
    /// back again.
    #[test]
    fn issue_8651_prelaunch_scope_holds_the_launch_reserve_once() {
        use gwt_core::operation_deadline::{
            current, ScopedOperationClock, ScopedOperationDeadline,
        };
        use std::time::{Duration, Instant};

        let started = Instant::now();
        let _clock = ScopedOperationClock::set(started);
        let scan_deadline = started + Duration::from_secs(20);
        let _scan = ScopedOperationDeadline::enter(scan_deadline);
        let prelaunch = ScopedPrelaunchDeadline::enter();
        let prelaunch_deadline = scan_deadline - SCHEDULER_LAUNCH_RESERVE;
        assert_eq!(current(), Some(prelaunch_deadline));
        {
            let _nested = ScopedPrelaunchDeadline::enter();
            assert_eq!(current(), Some(prelaunch_deadline));
        }
        let readback =
            run_budgeted_readback_stage(SchedulerScanStage::CandidateReconciliation, || {
                Ok::<_, String>(current().unwrap())
            })
            .expect("ten seconds before the pre-launch deadline is not reserved");
        assert_eq!(readback, prelaunch_deadline);
        assert!(readback_fan_out_has_budget());
        assert!(!prelaunch.expired());

        let _spent = ScopedOperationClock::set(prelaunch_deadline);
        assert!(prelaunch.expired());
        assert!(!readback_fan_out_has_budget());
        drop(prelaunch);
        assert_eq!(current(), Some(scan_deadline));
        assert!(
            !prelaunch_deadline_reached(),
            "no scope, no pre-launch deadline"
        );

        // A budget that does not exceed the reserve keeps its single deadline.
        let short = started + Duration::from_secs(2);
        let _short_scan = ScopedOperationDeadline::enter(short);
        let short_prelaunch = ScopedPrelaunchDeadline::enter();
        assert_eq!(current(), Some(short));
        assert!(!short_prelaunch.expired());
    }

    /// Issue #8651 (FR-8651-3): after a discarded reconciliation, only a Live
    /// row at the revision, state and labels the previous scan applied counts.
    #[test]
    fn issue_8651_revision_confirmation_requires_the_reconciled_live_revision() {
        let issue = |updated_at: &str, labels: &[&str]| SchedulerIssue {
            number: 44,
            title: "Queued issue".into(),
            labels: labels.iter().map(ToString::to_string).collect(),
            state: SchedulerIssueState::Open,
            readiness: crate::SchedulerReadiness::NotApplicable,
            author_login: None,
            body: None,
            url: None,
            updated_at: Some(updated_at.into()),
        };
        let loaded = |issue: SchedulerIssue, source| LoadedSchedulerCandidates {
            issues: vec![issue],
            open_pr_observations: BTreeMap::new(),
            open_pr_observed_at: None,
            linked_prs: BTreeMap::new(),
            urgent_assignments: BTreeMap::new(),
            source,
            live_error: None,
            readiness_failures: Vec::new(),
            issue_parents: BTreeMap::new(),
        };
        let mut monitor = SchedulerState::new(crate::SchedulerConfig::default());
        monitor.record_candidate(issue("2026-08-15T00:00:00Z", &["bug"]));
        assert!(
            monitor.inbox_item(44).is_some(),
            "the previous scan holds #44"
        );

        let same = issue("2026-08-15T00:00:00Z", &["bug"]);
        assert_eq!(
            revision_confirmed_candidates(
                &monitor,
                &loaded(same.clone(), SchedulerCandidateSource::Live)
            ),
            [44].into()
        );
        for (changed, why) in [
            (issue("2026-08-16T00:00:00Z", &["bug"]), "newer revision"),
            (
                issue("2026-08-15T00:00:00Z", &["bug", "hold"]),
                "changed labels",
            ),
            (
                SchedulerIssue {
                    state: SchedulerIssueState::Closed,
                    ..same.clone()
                },
                "closed",
            ),
            (
                SchedulerIssue {
                    updated_at: None,
                    ..same.clone()
                },
                "no revision",
            ),
        ] {
            assert!(
                revision_confirmed_candidates(
                    &monitor,
                    &loaded(changed, SchedulerCandidateSource::Live)
                )
                .is_empty(),
                "{why}"
            );
        }
        assert!(
            revision_confirmed_candidates(&monitor, &loaded(same, SchedulerCandidateSource::Cache))
                .is_empty(),
            "a Cache pass confirms nothing"
        );
    }

    #[test]
    fn issue_6394_prune_expiry_keeps_new_queued_candidate_launchable() {
        use gwt_core::operation_deadline::{ScopedOperationClock, ScopedOperationDeadline};
        use std::time::{Duration, Instant};

        let started = Instant::now();
        let _clock = ScopedOperationClock::set(started);
        let scan_deadline = started + Duration::from_secs(11);
        let _scan = ScopedOperationDeadline::enter(scan_deadline);
        let mut monitor = test_monitor(crate::SchedulerConfig {
            enabled: true,
            max_active: 1,
            ..Default::default()
        });
        let now = "2026-10-26T00:00:00Z";
        monitor.terminal_queue_push(&[42], "operator", now);
        monitor.set_gui_connected(true);
        assert!(monitor.inbox_item(42).is_none());
        crate::scan_scheduler_candidates(&mut monitor, &[issue(42)], now);

        // Model maintenance exhausting its own budget under load. Use the real
        // prune Git boundary: it must refuse before touching this non-repo.
        let temp = tempfile::tempdir().unwrap();
        let failure = run_budgeted_readback_stage(SchedulerScanStage::BranchPrune, || {
            let _spent =
                ScopedOperationClock::set(gwt_core::operation_deadline::current().unwrap());
            gwt_git::merged_branch_prune::refresh_remote_refs(temp.path())
        })
        .unwrap_err();
        assert!(failure.detail.contains("deadline expired"), "{failure}");
        let _after_prune = ScopedOperationClock::set(scan_deadline - SCHEDULER_LAUNCH_RESERVE);
        ensure_scan_deadline(SchedulerScanStage::ProposalReturn).unwrap();

        let client = FakeIssueClient::new();
        client.seed(github_issue(42));
        let launches =
            monitor.claim_next_launch_requests_with_probe(&client, "host:1", now, 1, |_| false);
        assert_eq!(launches.len(), 1);
        assert_eq!(launches[0].issue_number, 42);
        assert!(monitor.inbox_item(42).is_some());
        assert!(!monitor.agent_status().scan_aborted);
    }

    #[test]
    fn issue_5557_failed_stages_record_timing_without_losing_the_error() {
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(std::io::stdout)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let mut timing = SchedulerScanTiming::start("maintenance");
            let stage = SchedulerScanStage::OpenPrReadback;
            let result = run_scan_stage(stage, || Err::<(), _>("fixture readback failed"));
            assert_eq!(result.unwrap_err().stage, stage);
            timing.next("proposal-return");
            ensure_scan_deadline(SchedulerScanStage::ProposalReturn).unwrap();
        });
    }

    #[test]
    fn github_remote_output_resolves_valid_origin() {
        assert_eq!(
            github_remote_owner_and_repo_from_get_url_output(
                true,
                Some(0),
                "https://github.com/owner/repo.git\n",
                ""
            )
            .expect("valid origin"),
            ("owner".to_string(), "repo".to_string())
        );
    }

    #[test]
    fn github_remote_owner_and_repo_accepts_workspace_home_with_child_bare_repo() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        let bare_repo_path = tmp.path().join("gwt.git");
        let status = gwt_core::process::hidden_command("git")
            .args(["init", "--bare"])
            .arg(&bare_repo_path)
            .status()
            .expect("git init --bare");
        assert!(status.success(), "git init --bare failed");
        let status = gwt_core::process::hidden_command("git")
            .args([
                "remote",
                "add",
                "origin",
                "https://github.com/owner/repo.git",
            ])
            .current_dir(&bare_repo_path)
            .status()
            .expect("git remote add origin");
        assert!(status.success(), "git remote add origin failed");

        assert_eq!(
            github_remote_owner_and_repo(tmp.path()).expect("workspace home origin"),
            ("owner".to_string(), "repo".to_string())
        );
        // Git fetches the first URL; metadata routing can select a later one.
        // Admission must follow the actual upstream even with another URL.
        std::fs::write(
            bare_repo_path.join("origin.inc"),
            "[remote \"origin\"]\n url = https://github.com/akiojin/gwt.git\n",
        )
        .unwrap();
        std::fs::write(
            bare_repo_path.join("config"),
            "[core]\n bare = true\n[include]\n path = origin.inc\n[remote \"origin\"]\n url = https://github.com/example/other.git\n",
        )
        .unwrap();
        assert_eq!(
            github_remote_owner_and_repo(tmp.path()).unwrap(),
            ("akiojin".into(), "gwt".into())
        );
        let mut monitor = SchedulerState::new(crate::SchedulerConfig::default());
        bind_scheduler_source_repository(&mut monitor, tmp.path());
        let mut external = issue(42);
        external.author_login = Some("external-reporter".into());
        assert!(monitor
            .source_exclusion(&external)
            .expect("the actual upstream requires curation")
            .1
            .contains("untrusted external Issue"));
    }

    #[cfg(unix)]
    #[test]
    fn github_remote_fatal_metadata_failure_waits_for_repair() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let marker = repo.join(".git");
        std::fs::write(&marker, "gitdir: /mnt/e/gwt/worktrees/develop\n").unwrap();
        let fake_git = temp.path().join("git");
        gwt_core::test_support::write_executable_script(
            &fake_git,
            r#"#!/bin/sh
printf 'attempt\n' >> attempts
if [ -e repaired ]; then
  printf '%s\n' 'https://github.com/owner/repo.git'
  exit 0
fi
printf '%s\n' "fatal: Invalid path '/mnt': No such file or directory" >&2
exit 128
"#,
        )
        .unwrap();
        let first = github_remote_owner_and_repo_with_program(&repo, fake_git.as_os_str())
            .unwrap_err()
            .to_string();
        let second = github_remote_owner_and_repo_with_program(&repo, fake_git.as_os_str())
            .unwrap_err()
            .to_string();
        assert_eq!(
            std::fs::read_to_string(repo.join("attempts")).unwrap(),
            "attempt\n"
        );
        assert_eq!(first, second);
        assert!(first.contains("Git needs attention"), "{first}");
        assert!(first.contains("git remote get-url origin"), "{first}");
        assert!(first.contains("Invalid path '/mnt'"), "{first}");
        assert!(
            first.contains(&format!("{}:1", marker.display())),
            "{first}"
        );
        assert!(first.contains("E:/gwt/worktrees/develop"), "{first}");
        std::fs::write(&marker, "gitdir: .git-admin\n").unwrap();
        std::fs::write(repo.join("repaired"), "").unwrap();
        assert_eq!(
            github_remote_owner_and_repo_with_program(&repo, fake_git.as_os_str()).unwrap(),
            ("owner".to_string(), "repo".to_string()),
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("attempts")).unwrap(),
            "attempt\nattempt\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn github_remote_owner_and_repo_stops_hanging_program_at_operation_deadline() {
        let temp = tempfile::tempdir().expect("tempdir");
        let fake_git = temp.path().join("git");
        // Issue #3521: written by a child shell so no fork in a sibling test
        // can inherit a writable descriptor and turn the exec into ETXTBSY.
        gwt_core::test_support::write_executable_script(
            &fake_git,
            r#"#!/bin/sh
if [ "$1" = "remote" ] && [ "$2" = "get-url" ] && [ "$3" = "origin" ]; then
  sleep 60
  printf '%s\n' 'https://github.com/owner/repo.git'
  exit 0
fi
exit 1
"#,
        )
        .expect("write fake git");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo path");
        let started = std::time::Instant::now();
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            started + std::time::Duration::from_millis(150),
        );

        let error = github_remote_owner_and_repo_with_program(&repo, fake_git.as_os_str())
            .expect_err("ambient deadline must stop the hanging git remote lookup");

        assert!(error.to_string().contains("deadline"), "{error}");
        assert!(
            // test-hygiene: allow-wall-clock-deadline Discriminator, not latency: a lookup that reports the deadline only after the stalled git's own 60s exit cannot return before 30s; no event exposes which happened.
            started.elapsed() < std::time::Duration::from_secs(30),
            "hanging git outlived the deadline: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn github_remote_output_classifies_missing_origin() {
        let error = github_remote_owner_and_repo_from_get_url_output(
            false,
            Some(2),
            "",
            "error: No such remote 'origin'\n",
        )
        .expect_err("missing origin");

        assert_eq!(
            error.to_string(),
            "Git origin remote is not configured: error: No such remote 'origin'"
        );
    }

    #[test]
    fn github_remote_output_classifies_git_failure() {
        let error = github_remote_owner_and_repo_from_get_url_output(
            false,
            Some(128),
            "",
            "fatal: not a git repository\n",
        )
        .expect_err("git failure");

        assert_eq!(
            error.to_string(),
            "git remote get-url origin failed with exit status 128: fatal: not a git repository"
        );
    }

    #[test]
    fn github_remote_output_classifies_non_github_origin() {
        let error = github_remote_owner_and_repo_from_get_url_output(
            true,
            Some(0),
            "https://example.com/owner/repo.git\n",
            "",
        )
        .expect_err("non GitHub origin");

        assert_eq!(
            error.to_string(),
            "Git origin remote is not a GitHub URL: https://example.com/owner/repo.git"
        );
    }

    #[test]
    fn github_remote_output_classifies_invalid_github_origin() {
        let error = github_remote_owner_and_repo_from_get_url_output(
            true,
            Some(0),
            "https://github.com/owner\n",
            "",
        )
        .expect_err("invalid GitHub origin");

        assert_eq!(
            error.to_string(),
            "GitHub origin remote URL is invalid: https://github.com/owner"
        );
    }

    #[test]
    fn apply_autonomous_eligibility_is_noop_when_mode_off() {
        // SPEC #3200 FR-001: default autonomous_mode OFF ⇒ no autonomous state is
        // created and (crucially) no branch-protection network call is made. The
        // early return runs before any gh invocation, so this test exercises the
        // gate without touching the network.
        use crate::{SchedulerConfig, SchedulerIssue, SchedulerIssueState};
        let mut monitor = test_monitor(SchedulerConfig::default());
        let issues = vec![SchedulerIssue {
            author_login: None,
            number: 50,
            title: "t".to_string(),
            labels: vec!["auto-merge".to_string()],
            state: SchedulerIssueState::Open,
            body: Some("## Acceptance Criteria\n- [ ] AC-1: x\n".to_string()),
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: None,
        }];
        apply_autonomous_eligibility(
            &mut monitor,
            &issues,
            "owner/repo",
            std::path::Path::new("/tmp/repo"),
            "2026-06-29T00:00:00Z",
        );
        assert!(
            monitor.autonomous_record(50).is_none(),
            "off ⇒ no autonomous state created, no network call",
        );
    }

    #[test]
    fn autonomous_eligibility_candidate_filter_skips_non_terminal_exclusions() {
        let mut monitor = test_monitor_with_prefs(
            SchedulerConfig {
                enabled: true,
                ..SchedulerConfig::default()
            },
            crate::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                ..crate::SchedulerPrefs::default()
            },
        );
        monitor.terminal_queue_push(&[50, 51], "test", "2026-07-02T00:00:00Z");
        monitor.set_source_repository(Some(("akiojin", "gwt")));
        let mut not_ready = issue(50);
        not_ready.author_login = Some("akiojin".into());
        not_ready.body = Some("<!-- gwt-spec id=50 version=1 -->".into());
        not_ready.readiness = SchedulerReadiness::NotReady;
        let mut held = issue(51);
        held.author_login = Some("akiojin".into());
        held.labels = vec!["auto-merge".to_string(), "gwt-feedback".to_string()];
        crate::scan_scheduler_candidates(
            &mut monitor,
            &[not_ready.clone(), held.clone()],
            "2026-08-05T10:00:00Z",
        );

        assert!(autonomous_eligibility_candidates(
            &monitor,
            &[not_ready.clone(), held.clone()],
            "2026-08-05T10:00:01Z",
        )
        .is_empty());
        assert!(monitor.autonomous_record(50).is_none());
        assert!(monitor.autonomous_record(51).is_none());
        assert_eq!(
            monitor.inbox_item(50).map(|item| item.state),
            Some(MonitorInboxState::NotReady)
        );
        assert_eq!(
            monitor.inbox_item(51).map(|item| item.state),
            Some(MonitorInboxState::SourceExcluded)
        );

        // Eligibility precedes claim acquisition. A fresh exclusion must also
        // retire that provisional phase, without spending a retry attempt.
        let now = "2026-08-05T10:00:02Z";
        let protection = gwt_git::branch_protection::BranchProtectionStatus::Verified {
            required_checks: vec!["ci".to_string()],
        };
        monitor.set_gui_connected(true);
        monitor.set_max_active_agents(2);
        monitor.set_launch_profile_pool(vec![unsupported_launch_profile("codex")]);
        monitor.terminal_queue_push(&[50, 51], "test", now);
        for mut ready in [not_ready.clone(), held.clone()] {
            ready.labels.retain(|label| label != "gwt-feedback");
            ready.readiness = SchedulerReadiness::ReadyWithOpenTasks;
            ready.body = Some("## Acceptance Criteria\n- [ ] AC-1: execute\n".to_string());
            monitor.record_candidate(ready.clone());
            assert_eq!(
                monitor.prepare_autonomous_candidate(&ready, &protection, now),
                crate::EligibilityDecision::Eligible
            );
            monitor.record_attempt(ready.number);
        }
        let mut running = monitor.clone();
        assert!(running.apply_confirmed_claim(50, "claim", "host:1", "effect", now));
        running.complete_active_launch(50, "tab-1::agent-50");
        let mut resuming_review = monitor.clone();
        resuming_review.begin_review(50, 500, "reviewed-head");
        assert_eq!(
            resuming_review.resume_inflight_reviews_after_restart(now),
            vec![50]
        );
        assert_eq!(
            monitor.prepare_claim_effects_with_probe("host:1", now, 2, |_| false),
            2
        );
        crate::scan_scheduler_candidates(&mut monitor, &[not_ready.clone(), held], now);
        assert!(monitor.pending_effects().is_empty());
        assert_eq!(monitor.active_count(), 0);
        assert!(monitor.take_pending_launch_requests().is_empty());
        for number in [50, 51] {
            assert_eq!(
                monitor.autonomous_record(number).unwrap().phase,
                crate::AutonomousPhase::Idle
            );
            assert_eq!(monitor.attempt_count(number), 1);
            assert!(monitor
                .inbox_item(number)
                .unwrap()
                .exclusion_reason
                .is_some());
        }
        assert!(monitor.autonomous_in_flight_issues().is_empty());

        crate::scan_scheduler_candidates(&mut resuming_review, &[not_ready.clone()], now);
        assert_eq!(
            resuming_review.autonomous_record(50).unwrap().phase,
            crate::AutonomousPhase::Implementing,
            "restart recovery must retain its pending review"
        );
        crate::scan_scheduler_candidates(&mut running, &[not_ready], now);
        assert_eq!(
            running.autonomous_record(50).unwrap().phase,
            crate::AutonomousPhase::Implementing,
            "fresh readiness does not revoke a running implementation"
        );
        assert_eq!(running.active_count(), 1);
    }

    /// Issue #8041 AC-3: the check each open PR shows follows this Monitor's
    /// own review of it, and a PR it does not review is never passed for it.
    #[test]
    fn issue_8041_review_check_follows_the_accepted_verdict_of_each_open_pr() {
        use crate::scheduler_review_check::{desired_review_checks, ReviewCheckState};
        use crate::{
            AutonomousPhase, SchedulerConfig, SchedulerIssue, SchedulerIssueState, SchedulerPrefs,
        };
        let mut monitor = test_monitor_with_prefs(
            SchedulerConfig::default(),
            SchedulerPrefs {
                autonomous_mode: true,
                ..SchedulerPrefs::default()
            },
        );
        let issue = |number: u64, labels: &[&str]| SchedulerIssue {
            author_login: None,
            number,
            title: "t".to_string(),
            labels: labels.iter().map(|label| label.to_string()).collect(),
            state: SchedulerIssueState::Open,
            body: None,
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: None,
        };
        // 50: implementing, PR not bound. 51: under review. 52: passed.
        // 53: failed. 54: passed an older head. 60: reviewed elsewhere.
        // 61–62: no local record.
        monitor.record_claimed(issue(50, &["auto-merge"]), "claim-50");
        monitor.set_autonomous_phase(50, AutonomousPhase::Implementing);
        monitor.begin_review(51, 510, "sha51");
        monitor.begin_review(52, 520, "sha52");
        monitor.record_review_verdict(52, true);
        monitor.begin_review(53, 530, "sha53");
        monitor.record_review_verdict(53, false);
        monitor.begin_review(54, 540, "old54");
        monitor.record_review_verdict(54, true);
        let head = |number: u64, head_ref: &str, head_sha: &str| gwt_git::pr_status::OpenPrHead {
            number,
            head_ref: head_ref.to_string(),
            head_sha: head_sha.to_string(),
            ..Default::default()
        };
        let heads = [
            head(500, "work/issue-50", "sha50"),
            head(510, "work/issue-51", "sha51"),
            head(520, "work/issue-52", "sha52"),
            head(530, "work/issue-53", "sha53"),
            head(540, "work/issue-54", "new54"),
            head(600, "work/issue-60", "sha60"),
            head(610, "work/issue-61", "sha61"),
            head(620, "work/issue-62", "sha62"),
            head(700, "dependabot/cargo/serde", "sha70"),
        ];

        let open = crate::scheduler_review_target::tests::open(&heads);
        let targets = crate::scheduler_review_target::tests::targets(Vec::new(), |_| Ok(true));
        let desired: Vec<_> = desired_review_checks(&monitor, &open, &targets)
            .into_iter()
            .map(|check| (check.pr_number, check.head_sha, check.state))
            .collect();

        let expect = |pr: u64, sha: &str, state| (pr, sha.to_string(), state);
        assert_eq!(
            desired,
            [
                expect(500, "sha50", ReviewCheckState::Pending),
                expect(510, "sha51", ReviewCheckState::Pending),
                expect(520, "sha52", ReviewCheckState::Passed),
                expect(530, "sha53", ReviewCheckState::Failed),
                expect(540, "new54", ReviewCheckState::Pending),
                // No local record for 60–62: never overwrite another host's check.
                expect(700, "sha70", ReviewCheckState::NotApplicable),
            ]
        );
    }

    #[test]
    fn advance_autonomous_in_flight_is_noop_when_mode_off() {
        // Default OFF ⇒ no phase advancement, no network call, no merge.
        use crate::{AutonomousPhase, SchedulerConfig, SchedulerIssue, SchedulerIssueState};
        let mut monitor = test_monitor(SchedulerConfig::default());
        monitor.set_autonomous_phase(50, AutonomousPhase::Reviewing); // would otherwise act
        let issues = vec![SchedulerIssue {
            author_login: None,
            number: 50,
            title: "t".to_string(),
            labels: vec!["auto-merge".to_string()],
            state: SchedulerIssueState::Open,
            body: None,
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: None,
        }];
        advance_autonomous_in_flight(
            &mut monitor,
            &issues,
            "owner/repo",
            std::path::Path::new("/tmp/repo"),
            b"secret",
            "2026-06-29T00:00:00Z",
        );
        assert_eq!(
            monitor.autonomous_record(50).map(|r| r.phase),
            Some(AutonomousPhase::Reviewing),
            "off ⇒ phase unchanged, no network/merge",
        );
        assert!(monitor.take_pending_review_dispatches().is_empty());
    }

    #[test]
    fn advance_autonomous_in_flight_is_noop_when_global_monitor_is_disabled() {
        use crate::{AutonomousPhase, SchedulerConfig};
        let mut monitor = test_monitor(SchedulerConfig::default());
        monitor.set_autonomous_mode(true);
        monitor.set_autonomous_phase(50, AutonomousPhase::Reviewing);

        advance_autonomous_in_flight(
            &mut monitor,
            &[],
            "owner/repo",
            std::path::Path::new("/tmp/repo"),
            b"secret",
            "2026-06-29T00:00:00Z",
        );

        assert_eq!(
            monitor.autonomous_record(50).map(|record| record.phase),
            Some(AutonomousPhase::Reviewing)
        );
        assert!(monitor.pending_effects().is_empty());
    }

    /// A repository with `refs/remotes/origin/<branch>` for each of `branches`.
    fn bare_repo_with_remote_branches(home: &Path, branches: &[&str]) -> PathBuf {
        let bare = home.join("repo.git");
        let git = |args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
                .args(args)
                .current_dir(if bare.exists() { &bare } else { home })
                .output()
                .expect("run git");
            assert!(output.status.success(), "git {args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-q", "--bare", bare.to_str().unwrap()]);
        let tree = git(&["hash-object", "-w", "-t", "tree", "--stdin"]);
        let commit = git(&["commit-tree", "-m", "first", &tree]);
        for branch in branches {
            git(&[
                "update-ref",
                &format!("refs/remotes/origin/{branch}"),
                &commit,
            ]);
        }
        bare
    }

    fn point_origin_head_at(bare: &Path, branch: &str) {
        let output = gwt_core::process::hidden_command("git")
            .args([
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                &format!("refs/remotes/origin/{branch}"),
            ])
            .current_dir(bare)
            .output()
            .expect("set origin HEAD");
        assert!(output.status.success(), "{output:?}");
    }

    /// A start is checked against the branch the work goes to, which is not
    /// always the repository's default one.
    #[test]
    fn a_start_is_checked_against_the_branch_work_is_delivered_to() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (branches, head) in [
            (&["main", "develop"][..], "main"),
            (&["develop"], "develop"),
            (&["main", "trunk"], "trunk"),
            (&["main"], "main"),
        ] {
            let tmp = tempfile::tempdir().expect("tempdir");
            // A workspace home, whose repository is a child folder.
            let bare = bare_repo_with_remote_branches(tmp.path(), branches);
            point_origin_head_at(&bare, head);
            let expected = if branches.contains(&"develop") {
                "develop"
            } else {
                head
            };
            assert_eq!(
                try_resolve_default_base_branch(tmp.path()).unwrap(),
                expected
            );
            assert_eq!(gwt_git::integration_base_branch(tmp.path()), expected);
            // The branch a person chose for the project comes before both.
            std::fs::write(bare.join("gwt-base-branch"), "release/next").unwrap();
            assert_eq!(
                try_resolve_default_base_branch(tmp.path()).unwrap(),
                "release/next"
            );
        }
    }

    /// Issue #8121: the eligibility and progress stages of one scan each
    /// spawned `git symbolic-ref` for the same answer. A scan resolves it once;
    /// the next scan starts from an empty cell and reads the repository again.
    #[test]
    fn one_scan_resolves_the_default_base_branch_once() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        let bare = bare_repo_with_remote_branches(tmp.path(), &["trunk", "release"]);
        point_origin_head_at(&bare, "trunk");

        let scan = ScanDefaultBaseBranch::new();
        assert_eq!(
            scan_default_base_branch(&scan, tmp.path()).expect("first stage"),
            "trunk"
        );
        point_origin_head_at(&bare, "release");
        assert_eq!(
            scan_default_base_branch(&scan, tmp.path()).expect("later stage"),
            "trunk",
            "a later stage of the same scan reuses the first answer"
        );
        assert_eq!(
            scan_default_base_branch(&ScanDefaultBaseBranch::new(), tmp.path()).expect("next scan"),
            "release",
            "the next scan reads the repository again"
        );
    }

    /// Issue #8121: reusing the answer never skips the stage's deadline check.
    #[test]
    fn expired_scan_deadline_fails_a_reused_default_base_branch() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        let scan = ScanDefaultBaseBranch::new();
        scan_default_base_branch(&scan, tmp.path()).expect("resolved before the deadline");
        let expiry = std::time::Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(expiry);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(expiry);

        let failure = scan_default_base_branch(&scan, tmp.path())
            .expect_err("an expired deadline must abort the stage");

        assert_eq!(failure.stage, SchedulerScanStage::DefaultBaseBranch);
    }

    /// Issue #3348: a repository whose remote refs are not known is a normal
    /// state. Reporting it as a scan failure aborted the whole autonomous
    /// progress loop before it could reach `gh`.
    #[test]
    fn unknown_remote_refs_do_not_fail_the_scan() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        bare_repo_with_remote_branches(tmp.path(), &[]);

        assert_eq!(
            try_resolve_default_base_branch(tmp.path()).expect("not a failure"),
            gwt_git::integration_base_branch(tmp.path()),
        );
    }

    /// Issue #3349: the scan deadline is still the one condition that aborts
    /// this stage, so a hung `git` can never freeze the driver.
    #[test]
    fn expired_scan_deadline_still_fails_default_base_resolution() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        let expiry = std::time::Instant::now();
        let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(expiry);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(expiry);

        let failure = try_resolve_default_base_branch(tmp.path())
            .expect_err("an expired deadline must abort the stage");

        assert_eq!(failure.stage, SchedulerScanStage::DefaultBaseBranch);
    }

    /// A `gh` stand-in that refuses to answer unless it was spawned from inside
    /// a bare repository (`HEAD` + `objects/` + `refs/` sit directly in the
    /// cwd). A container root holds none of those, so this is exactly the
    /// failure Issue #3348 observed in production.
    /// Put a design catalog on `origin/develop` of `bare_repo`.
    fn publish_design_catalog(temp: &Path, bare_repo: &Path) {
        let source = temp.join("catalog-source");
        std::fs::create_dir_all(source.join("docs")).unwrap();
        std::fs::write(
            source.join(crate::design_catalog::CATALOG_PATH),
            "### UI-1: One state model\n\nA screen draws from one model.\n",
        )
        .unwrap();
        let bare = bare_repo.display().to_string();
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "rules",
            ],
            &["push", "-q", &bare, "HEAD:refs/remotes/origin/develop"],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(&source)
                .status()
                .unwrap()
                .success());
        }
    }

    fn write_bare_repo_bound_fake_gh(bin_dir: &Path, call_log: &Path) -> PathBuf {
        std::fs::create_dir_all(bin_dir).expect("create fake gh bin dir");
        let pulls_response = bin_dir.join("open-pulls.txt");
        std::fs::write(
            &pulls_response,
            "HTTP/1.1 200 OK\r\n\r\n[{\"number\":7,\"head\":{\"ref\":\"work/issue-42\",\"sha\":\"abc123\"}}]\n",
        )
        .expect("write open pulls response");
        let pulls_response = pulls_response.display().to_string();
        let call_log = call_log.display().to_string();
        #[cfg(windows)]
        {
            let fake_gh = bin_dir.join("gh.cmd");
            std::fs::write(
                &fake_gh,
                format!(
                    "@echo off\r\n\
if not exist \"HEAD\" goto notbare\r\n\
if not exist \"objects\\\" goto notbare\r\n\
if not exist \"refs\\\" goto notbare\r\n\
echo %*>>\"{call_log}\"\r\n\
if \"%~1\"==\"issue\" (\r\n\
  type \"%~dp0gh-view-%~3.json\"\r\n\
  exit /b 0\r\n\
)\r\n\
if \"%~1\"==\"api\" (\r\n\
  type \"{pulls_response}\"\r\n\
  exit /b 0\r\n\
)\r\n\
echo %* | findstr /C:\"mergeCommit\" >nul\r\n\
if not errorlevel 1 (\r\n\
  echo {{\"mergeCommit\":{{\"oid\":\"squash999\"}}}}\r\n\
  exit /b 0\r\n\
)\r\n\
echo %* | findstr /C:\"headRefOid\" >nul\r\n\
if not errorlevel 1 (\r\n\
  echo {{\"headRefOid\":\"abc123\"}}\r\n\
  exit /b 0\r\n\
)\r\n\
echo {{}}\r\n\
exit /b 0\r\n\
:notbare\r\n\
>&2 echo gh ran outside the child bare repository: %CD%\r\n\
exit /b 1\r\n"
                ),
            )
            .expect("write fake gh");
            fake_gh
        }
        #[cfg(not(windows))]
        {
            let fake_gh = bin_dir.join("gh");
            std::fs::write(
                &fake_gh,
                format!(
                    r#"#!/bin/sh
if [ ! -f HEAD ] || [ ! -d objects ] || [ ! -d refs ]; then
  printf '%s\n' "gh ran outside the child bare repository: $(pwd)" >&2
  exit 1
fi
printf '%s\n' "$*" >> "{call_log}"
case "$*" in
  issue\ view\ *) cat "$(dirname "$0")/gh-view-$3.json" || exit 1 ;;
  api\ *) cat "{pulls_response}" ;;
  *mergeCommit*) printf '%s\n' '{{"mergeCommit":{{"oid":"squash999"}}}}' ;;
  *headRefOid*)  printf '%s\n' '{{"headRefOid":"abc123"}}' ;;
  *)             printf '%s\n' '{{}}' ;;
esac
exit 0
"#
                ),
            )
            .expect("write fake gh");
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake_gh, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake gh");
            fake_gh
        }
    }

    /// Issue #3348 regression: in a container-layout project the monitored
    /// project root is NOT a git repository — it merely holds the bare
    /// `<repo>.git` plus the worktrees. Every autonomous-loop `gh` call used to
    /// be spawned with that raw root as cwd, so gh could not resolve the base
    /// repo and each fetch failed silently: the loop never advanced, the merge
    /// was never observed, and the active slot stayed held forever. The fake
    /// `gh` here fails unless it runs inside the child bare repo, so reverting
    /// the `main_worktree_root` normalization turns this test red.
    #[test]
    fn advance_autonomous_in_flight_reaches_gh_from_child_bare_repo_for_container_root() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        let container_root = tmp.path().join("workspace");
        std::fs::create_dir_all(&container_root).expect("create container root");
        let bare_repo = container_root.join("repo.git");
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

        let call_log = tmp.path().join("gh-calls.log");
        let fake_gh = write_bare_repo_bound_fake_gh(&tmp.path().join("bin"), &call_log);
        let mut path_entries = vec![fake_gh.parent().expect("fake gh parent").to_path_buf()];
        if let Some(existing) = std::env::var_os("PATH") {
            path_entries.extend(std::env::split_paths(&existing));
        }
        let _path = gwt_core::test_support::ScopedEnvOverride::set(
            "PATH",
            std::env::join_paths(path_entries).expect("join PATH"),
        );
        // Issue #3675: mark the fake as installed so the unsandboxed-gh spawn
        // guard lets ProcessKind::Gh spawns through inside this scope.
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");

        let issues = vec![SchedulerIssue {
            author_login: None,
            number: 42,
            title: "Issue 42".to_string(),
            labels: vec!["auto-merge".to_string()],
            state: SchedulerIssueState::Open,
            body: Some("## Acceptance Criteria\n- [ ] AC-1: returns 200\n".to_string()),
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: Some("2026-08-15T00:00:00Z".to_string()),
        }];
        // `enabled` is required as well as `autonomous_mode`: the global kill
        // switch gates every autonomous remote call
        // (`advance_autonomous_in_flight_is_noop_when_global_monitor_is_disabled`),
        // and this test is about the gh command root, not the kill switch.
        let mut monitor = test_monitor_with_prefs(
            SchedulerConfig::default(),
            crate::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                ..crate::SchedulerPrefs::default()
            },
        );
        monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
        crate::scan_scheduler_candidates(&mut monitor, &issues, "2026-07-28T00:00:00Z");
        // Delivering is the narrowest phase that proves the loop reaches gh: it
        // watches the merge (`--json mergeCommit`) and then re-reads the merged
        // head (`--json headRefOid`) for the layer-4 identity check.
        monitor.begin_review(42, 7, "abc123");
        monitor.record_review_verdict(42, true);
        monitor.begin_delivering(42);

        advance_autonomous_in_flight(
            &mut monitor,
            &issues,
            "owner/repo",
            &container_root,
            b"secret",
            "2026-07-28T00:10:00Z",
        );

        let calls = std::fs::read_to_string(&call_log).unwrap_or_default();
        assert!(
            calls.contains("mergeCommit") && calls.contains("headRefOid"),
            "the loop must reach gh from the child bare repo (calls={calls:?})",
        );
        assert_eq!(
            monitor.inbox_item(42).map(|item| item.state),
            Some(MonitorInboxState::Queued),
            "a merged PR observed through the normalized gh path frees the slot without terminalizing an Open Issue",
        );
        assert_eq!(monitor.active_count(), 0);
        assert_eq!(monitor.queued_issue_numbers(), vec![42]);
    }

    #[test]
    fn issue_9911_hidden_character_read_uses_the_project_repository() {
        let temp = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let origin = temp.path().join("origin");
        let layout = temp.path().join("layout");
        let bare = layout.join("repo.git");
        let linked = layout.join("work");
        let checkout = temp.path().join("checkout");
        std::fs::create_dir(&origin).unwrap();
        std::fs::create_dir(&layout).unwrap();
        let git = |repo: &Path, args: &[&str]| {
            let output = gwt_core::process::hidden_command("git")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                ])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{args:?} in {}: {}",
                repo.display(),
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        git(&origin, &["init", "-q", "-b", "develop"]);
        git(&origin, &["commit", "-qm", "base", "--allow-empty"]);
        git(
            &layout,
            &["clone", "-q", "--bare", origin.to_str().unwrap(), "repo.git"],
        );
        git(&bare, &["worktree", "add", "-qb", "pr", "../work"]);
        let commit = |contents: &str| {
            std::fs::write(linked.join("review.txt"), contents).unwrap();
            git(&linked, &["add", "review.txt"]);
            git(&linked, &["commit", "-qm", "change"]);
            git(&linked, &["rev-parse", "HEAD"])
        };
        let clean = commit("A readable change.\n");
        let hidden = commit("A line with four hidden spaces: \u{200b}\u{200b}\u{200b}\u{200b}\n");
        git(
            temp.path(),
            &["clone", "-q", bare.to_str().unwrap(), "checkout"],
        );
        let origin_url = git(&bare, &["config", "--local", "--get", "remote.origin.url"]);

        let read = |path: &Path, base, head| hidden_characters_refusal(path, base, "pr", 9911, head);
        let raw = crate::cli::pr::head_check::hidden_in;
        assert!(raw(&linked, "origin", "develop", &clean).unwrap().is_empty());
        let parent_error = raw(&layout, "origin", "develop", &clean).unwrap_err();
        assert!(
            parent_error.to_string().contains("git ls-remote"),
            "{parent_error}"
        );
        assert!(read(&checkout, "develop", &clean).unwrap().is_none());
        for _ in 0..2 {
            assert!(read(&layout, "develop", &clean).unwrap().is_none());
        }
        let missing_base = read(&layout, "missing-base", &clean).unwrap_err();
        assert!(missing_base.to_string().contains("refs/heads/missing-base"));
        for path in [&layout, &checkout] {
            let refusal = read(path, "develop", &hidden).unwrap().unwrap();
            assert!(refusal.contains("review.txt"), "{refusal}");
        }

        // A folder with a broken `.git` of its own is not the workspace home of
        // the repository below it.
        std::fs::write(layout.join(".git"), "not a gitdir file").unwrap();
        assert!(
            read(&layout, "develop", &clean).is_err(),
            "a broken .git must not send the comparison to another repository"
        );
        std::fs::remove_file(layout.join(".git")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(temp.path().join("gone"), layout.join(".git")).unwrap();
            assert!(
                read(&layout, "develop", &clean).is_err(),
                "a dangling .git link must not send the comparison to another repository"
            );
            std::fs::remove_file(layout.join(".git")).unwrap();
        }

        git(
            &layout,
            &["clone", "-q", "--bare", bare.to_str().unwrap(), "another.git"],
        );
        assert!(raw(&layout.join("another.git"), "origin", "develop", &clean)
            .unwrap()
            .is_empty());
        assert!(
            read(&layout, "develop", &clean).is_err(),
            "an ambiguous layout must fail even for a previously scanned head"
        );
        assert!(!layout.join(".git").exists());
        assert!(git(&linked, &["status", "--porcelain"]).is_empty());
        assert_eq!(
            git(&bare, &["config", "--local", "--get", "remote.origin.url"]),
            origin_url
        );
    }

    /// What the scan reads from git, for a head that is in no repository.
    fn read_as_hiding(repo: &Path, head: &str, hidden: usize) {
        let repo = gwt_core::paths::normalize_windows_child_process_path(
            &dunce::canonicalize(repo).unwrap(),
        );
        let mut change = gwt_core::hidden_text::HiddenInChange::default();
        if hidden > 0 {
            change.lines.push(gwt_core::hidden_text::HiddenLine {
                path: "x.js".into(),
                line: 1,
                hidden: vec!['\u{e0101}'; hidden],
            });
        }
        HIDDEN_CHARACTERS.insert(
            format!("{}@develop@{head}", repo.display()),
            Instant::now(),
            change,
        );
    }

    /// Issue #4815 AC-1: the scan step itself honours the review ladder. A
    /// review window that fails after the first dispatch is counted once for
    /// its SHA; the two scans inside the backoff re-detect the open PR and
    /// produce no dispatch; the scan after the backoff dispatches once more.
    #[test]
    fn issue_4815_two_scans_inside_the_review_backoff_dispatch_nothing() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let container_root = tmp.path().join("workspace");
        std::fs::create_dir_all(&container_root).expect("create container root");
        let bare_repo = container_root.join("repo.git");
        let init = gwt_core::process::hidden_command("git")
            .args([
                "init",
                "--bare",
                bare_repo.to_str().expect("bare repo path"),
            ])
            .output()
            .expect("git init --bare");
        assert!(init.status.success());
        let call_log = tmp.path().join("gh-calls.log");
        let fake_gh = write_bare_repo_bound_fake_gh(&tmp.path().join("bin"), &call_log);
        let mut path_entries = vec![fake_gh.parent().expect("fake gh parent").to_path_buf()];
        if let Some(existing) = std::env::var_os("PATH") {
            path_entries.extend(std::env::split_paths(&existing));
        }
        let _path = gwt_core::test_support::ScopedEnvOverride::set(
            "PATH",
            std::env::join_paths(path_entries).expect("join PATH"),
        );
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");

        let issues = vec![SchedulerIssue {
            author_login: None,
            number: 42,
            title: "Issue 42".to_string(),
            labels: vec!["auto-merge".to_string()],
            state: SchedulerIssueState::Open,
            body: Some("## Acceptance Criteria\n- [ ] AC-1: returns 200\n".to_string()),
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: Some("2026-08-15T00:00:00Z".to_string()),
        }];
        let mut monitor = test_monitor_with_prefs(
            SchedulerConfig::default(),
            crate::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                max_active_agents: 3,
                max_active_agents_mode: crate::scheduler::SchedulerMaxActiveMode::Manual,
                ..crate::SchedulerPrefs::default()
            },
        );
        monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
        crate::scan_scheduler_candidates(&mut monitor, &issues, "2026-07-28T00:00:00Z");
        monitor.complete_active_launch_at(42, "tab-1::impl-42", "2026-07-28T00:00:00Z");
        monitor.set_autonomous_phase(42, crate::AutonomousPhase::Implementing);
        let branch = monitor
            .inbox_item(42)
            .and_then(|item| item.launch_plan.as_ref())
            .map(|plan| plan.branch_name.clone())
            .expect("launch plan branch");
        let open_prs = gwt_git::pr_status::OpenPrInventory {
            numbers_by_branch: [(branch.clone(), 7_u64)].into(),
            heads: vec![gwt_git::pr_status::OpenPrHead {
                number: 7,
                head_ref: branch,
                head_sha: "abc123".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        // autonomous-execution-auto-merge AC-023: a head that hides characters
        // gets no review until they are gone or the user agrees.
        read_as_hiding(&bare_repo, "abc123", 40);
        let scan = |monitor: &mut SchedulerState, now: &str| {
            advance_one_autonomous_issue(
                monitor,
                &issues,
                "owner/repo",
                &container_root,
                "develop",
                Some(&open_prs),
                b"secret",
                42,
                now,
            )
            .expect("scan step");
            monitor.take_pending_review_dispatches().len()
        };
        assert_eq!(scan(&mut monitor, "2026-07-28T00:09:00Z"), 0);
        let hold = monitor
            .autonomous_record(42)
            .and_then(|record| record.review_dispatch_hold.clone())
            .expect("the review waits");
        assert!(
            hold.reason.contains("40 hidden characters"),
            "{}",
            hold.reason
        );
        assert_eq!(
            gwt_core::decision_queue::list(&container_root, Some(42), false)
                .unwrap()
                .len(),
            1
        );
        read_as_hiding(&bare_repo, "abc123", 0);
        read_as_hiding(&bare_repo, "def456", 0);

        assert_eq!(
            scan(&mut monitor, "2026-07-28T00:10:00Z"),
            1,
            "first scan dispatches"
        );
        assert_eq!(
            monitor.autonomous_record(42).map(|record| record.phase),
            Some(crate::AutonomousPhase::Reviewing)
        );
        // Issue #6877: before a verdict arrives, gate readback cannot be used.
        // An exhausted read budget makes any attempted remote stage observable
        // without running gh or relying on wall-clock scheduling.
        let reviewing = monitor.autonomous_record(42).cloned();
        let calls_before_wait = std::fs::read_to_string(&call_log).unwrap();
        {
            let deadline = Instant::now();
            let _clock = gwt_core::operation_deadline::ScopedOperationClock::set(deadline);
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(deadline);
            assert_eq!(scan(&mut monitor, "2026-07-28T00:10:01Z"), 0);
            let _timer =
                gwt_git::gh_rest::ScopedMonitorReadMaxAge::enter(SCHEDULER_PERIODIC_READ_MAX_AGE);
            assert_eq!(scan(&mut monitor, "2026-07-28T00:10:02Z"), 0);
            assert_eq!(monitor.autonomous_record(42), reviewing.as_ref());
            assert!(monitor.pending_effects().is_empty());
            assert_eq!(
                std::fs::read_to_string(&call_log).unwrap(),
                calls_before_wait
            );
            for passed in [false, true] {
                let mut ready = monitor.clone();
                ready.record_review_verdict(42, passed);
                let failure = advance_one_autonomous_issue(
                    &mut ready,
                    &issues,
                    "owner/repo",
                    &container_root,
                    "develop",
                    Some(&open_prs),
                    b"secret",
                    42,
                    "2026-07-28T00:10:03Z",
                )
                .expect_err("either completed verdict must resume live gate readback");
                // Issue #7810: the PR readback comes first; it names the base
                // whose protection the gate then reads.
                assert_eq!(failure.stage, SchedulerScanStage::StatusCheckReadback);
            }
        }
        // The review window fails to start.
        monitor.record_launch_failed_at(42, "spawn failed: os error 206", "2026-07-28T00:10:05Z");
        let attempts = monitor
            .autonomous_record(42)
            .and_then(|record| record.review_attempts.clone())
            .expect("review attempt recorded");
        assert_eq!(
            (attempts.reviewed_sha.as_str(), attempts.count),
            ("abc123", 1)
        );
        assert_eq!(attempts.not_before.as_deref(), Some("2026-07-28T00:11:05Z"));

        // Two scans inside the backoff: the PR is re-detected, nothing is
        // dispatched, and the hold names the backoff on the record.
        let periodic =
            gwt_git::gh_rest::ScopedMonitorReadMaxAge::enter(SCHEDULER_PERIODIC_READ_MAX_AGE);
        assert_eq!(scan(&mut monitor, "2026-07-28T00:10:30Z"), 0);
        assert_eq!(scan(&mut monitor, "2026-07-28T00:10:50Z"), 0);
        let calls = std::fs::read_to_string(&call_log).expect("gh calls");
        assert_eq!(
            calls.matches("headRefOid").count(),
            1,
            "held timer scans reuse the open-pulls page, not per-PR head reads"
        );
        assert_eq!(calls.matches("pulls?state=open").count(), 1);
        assert!(monitor
            .autonomous_record(42)
            .and_then(|record| record.review_dispatch_hold.clone())
            .is_some_and(|hold| hold
                .reason
                .contains("backing off until 2026-07-28T00:11:05Z")));
        assert_eq!(
            monitor.active_issue_numbers(),
            vec![42],
            "the implementation keeps its slot"
        );
        assert_eq!(
            monitor.inbox_item(42).map(|item| item.state),
            Some(MonitorInboxState::Launched)
        );

        // The cached discovery head is still abc123, but actual dispatch must
        // read the live head (which moved) instead of binding to that cache.
        let script = std::fs::read_to_string(&fake_gh).unwrap();
        std::fs::write(
            &fake_gh,
            script.replace("\"headRefOid\":\"abc123\"", "\"headRefOid\":\"def456\""),
        )
        .unwrap();
        assert_eq!(scan(&mut monitor, "2026-07-28T00:12:00Z"), 1);
        assert_eq!(
            monitor.autonomous_record(42).map(|record| record.phase),
            Some(crate::AutonomousPhase::Reviewing)
        );
        assert_eq!(
            monitor
                .autonomous_record(42)
                .unwrap()
                .reviewed_sha
                .as_deref(),
            Some("def456"),
            "dispatch is bound to fresh evidence"
        );
        drop(periodic);
        monitor.record_launch_failed_at(42, "spawn failed", "2026-07-28T00:12:05Z");
        assert_eq!(scan(&mut monitor, "2026-07-28T00:12:30Z"), 0);
        let calls = std::fs::read_to_string(&call_log).expect("gh calls");
        assert_eq!(
            calls.matches("headRefOid").count(),
            3,
            "initial dispatch, resumed dispatch and explicit scan each read live"
        );
    }

    /// FR-091: one pull request delivers a bundle, so its review passes only
    /// when it covers every Issue of the bundle, and each of them keeps the
    /// review of its own criteria for its own certification.
    #[test]
    fn the_review_of_a_bundle_judges_every_issue_of_it() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let container_root = tmp.path().join("workspace");
        std::fs::create_dir_all(&container_root).expect("create container root");
        let bare_repo = container_root.join("repo.git");
        assert!(gwt_core::process::hidden_command("git")
            .args(["init", "--bare", bare_repo.to_str().unwrap()])
            .output()
            .expect("git init --bare")
            .status
            .success());
        let fake_gh = write_bare_repo_bound_fake_gh(
            &tmp.path().join("bin"),
            &tmp.path().join("gh-calls.log"),
        );
        let mut path_entries = vec![fake_gh.parent().unwrap().to_path_buf()];
        if let Some(existing) = std::env::var_os("PATH") {
            path_entries.extend(std::env::split_paths(&existing));
        }
        let _path = gwt_core::test_support::ScopedEnvOverride::set(
            "PATH",
            std::env::join_paths(path_entries).expect("join PATH"),
        );
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);

        let row = |number: u64, body: &str| SchedulerIssue {
            body: Some(body.to_string()),
            ..issue(number)
        };
        let issues = [
            row(
                42,
                "Bundle-with: #43 #44 #45\n\n## Acceptance Criteria\n- [ ] AC-1: returns 200\n",
            ),
            row(
                43,
                "## Acceptance Criteria\n- [ ] AC-1: saves\n- [ ] AC-2: [release-verification] on a Mac\n",
            ),
            row(44, "Rename the button."),
            row(
                45,
                "## Acceptance Criteria\n- [ ] AC-1: [release-verification] on a Mac\n",
            ),
        ];
        let start = || {
            let mut monitor = test_monitor_with_prefs(
                SchedulerConfig::default(),
                crate::SchedulerPrefs {
                    enabled: true,
                    autonomous_mode: true,
                    max_active_agents: 3,
                    max_active_agents_mode: crate::scheduler::SchedulerMaxActiveMode::Manual,
                    ..crate::SchedulerPrefs::default()
                },
            );
            monitor.set_wait_project_root(&container_root);
            monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
            crate::scan_scheduler_candidates(&mut monitor, &issues, "2026-07-28T00:00:00Z");
            monitor.complete_active_launch_at(42, "tab-1::impl-42", "2026-07-28T00:00:00Z");
            monitor.set_autonomous_phase(42, crate::AutonomousPhase::Implementing);
            monitor
        };
        let scan = |monitor: &mut SchedulerState, issues: &[SchedulerIssue]| {
            let branch = monitor
                .inbox_item(42)
                .and_then(|item| item.launch_plan.as_ref())
                .map(|plan| plan.branch_name.clone())
                .expect("launch plan branch");
            advance_one_autonomous_issue(
                monitor,
                issues,
                "owner/repo",
                &container_root,
                "develop",
                Some(&gwt_git::pr_status::OpenPrInventory {
                    numbers_by_branch: [(branch, 7_u64)].into(),
                    ..Default::default()
                }),
                b"secret",
                42,
                "2026-07-28T00:10:00Z",
            )
        };
        let verdict = |ids: &[&str]| {
            let criteria = ids
                .iter()
                .map(|id| serde_json::json!({"id": id, "verdict": "pass"}))
                .collect::<Vec<_>>();
            serde_json::json!({
                "schema": crate::scheduler_review::REVIEW_VERDICT_SCHEMA,
                "overall": "pass", "criteria": criteria,
            })
            .to_string()
        };

        // An Issue of the bundle that cannot be read holds the review back.
        let mut monitor = start();
        scan(&mut monitor, &issues[..2]).expect_err("#44 could not be read");
        assert!(monitor.take_pending_review_dispatches().is_empty());
        assert_eq!(
            monitor.autonomous_record(42).map(|record| record.phase),
            Some(crate::AutonomousPhase::Implementing)
        );

        let passed = |number| {
            crate::scheduler_settlement::passed_reviews(&container_root, number)
                .unwrap()
                .into_iter()
                .map(|review| (review.pr_number, review.reviewed_sha, review.criteria))
                .collect::<Vec<_>>()
        };
        for (ids, expected) in [
            (&["AC-1"][..], false),
            (&["AC-1", "#43 AC-1", "#44"][..], true),
        ] {
            let mut monitor = start();
            read_as_hiding(&bare_repo, "abc123", 0);
            scan(&mut monitor, &issues).expect("the review starts");
            let dispatches = monitor.take_pending_review_dispatches();
            assert_eq!(
                dispatches[0].required_criteria,
                ["AC-1", "#43 AC-1", "#44"],
                "what is confirmed after the merge is not asked of the review"
            );
            let asked = dispatches[0].criteria_for_prompt();
            assert_eq!(asked[1], "#43 AC-1: saves");
            assert!(asked[2].starts_with("#44: read Issue #44"), "{asked:?}");
            assert_eq!(
                monitor.apply_review_verdict(42, "abc123", &verdict(ids)),
                Some(expected)
            );
            let saved = |text: &str| {
                expected
                    .then(|| {
                        (
                            7,
                            "abc123".to_string(),
                            vec![("AC-1".to_string(), text.to_string())],
                        )
                    })
                    .into_iter()
                    .collect::<Vec<_>>()
            };
            assert_eq!(passed(42), saved("returns 200"));
            assert_eq!(passed(43), saved("saves"));
            assert!(passed(44).is_empty() && passed(45).is_empty());
        }
    }

    /// Issue #9997, FR-181 (AC-194 to AC-196): a pull request from another
    /// branch is reviewed once its owner recorded it, for the recorded commit
    /// only, and its check says the same as its review at every step.
    #[cfg(unix)]
    #[test]
    fn a_pull_request_from_another_branch_is_reviewed_by_its_record() {
        use crate::cli::pr::tests as pr_fixtures;
        use crate::scheduler_review_check::{desired_review_checks, ReviewCheckState};
        use crate::scheduler_review_target::{tests::open, ReviewTargets};
        use crate::AutonomousPhase;
        use std::os::unix::fs::PermissionsExt;

        const SESSION: &str = "alias-owner";
        const NOW: &str = "2026-07-28T00:10:00Z";
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let repo = dunce::canonicalize(tmp.path()).unwrap().join("repo");
        std::fs::create_dir(&repo).unwrap();
        crate::cli::trusted_store::init_git_repo_with_origin(&repo);
        let git = |args: &[&str]| {
            let output = gwt_core::test_support::fixture_git_command(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        git(&["branch", "-M", "work/issue-42"]);
        git(&["update-ref", "refs/remotes/origin/develop", "HEAD"]);
        let first = git(&["rev-parse", "HEAD"]);
        git(&["commit", "--allow-empty", "-qm", "more"]);
        let second = git(&["rev-parse", "HEAD"]);
        git(&["reset", "-q", "--soft", &first]);
        for head in [&first, &second] {
            read_as_hiding(&repo, head, 0);
        }

        // The head GitHub names when it is asked about the pull request.
        let live = tmp.path().join("live-head");
        let bin = tmp.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let gh = bin.join("gh");
        std::fs::write(
            &gh,
            format!(
                "#!/bin/sh\ncase \"$*\" in\n  *headRefOid*) printf '{{\"headRefOid\":\"%s\"}}' \"$(cat '{}')\" ;;\n  *) printf '{{}}' ;;\nesac\n",
                live.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut path_entries = vec![bin.clone()];
        if let Some(existing) = std::env::var_os("PATH") {
            path_entries.extend(std::env::split_paths(&existing));
        }
        let _path = gwt_core::test_support::ScopedEnvOverride::set(
            "PATH",
            std::env::join_paths(path_entries).expect("join PATH"),
        );
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &gh);
        std::fs::write(&live, &first).unwrap();

        let identity = pr_fixtures::initialize_pr_generation_authority(&repo, SESSION);
        pr_fixtures::persist_pr_generation_session(&repo, SESSION, identity);
        let record = || {
            let mut env = crate::cli::TestEnv::new(repo.clone());
            pr_fixtures::seed_alias_pr(&mut env, 9, "claude/fix", &first);
            let (code, out) = pr_fixtures::record_review_target(&mut env, SESSION, 9);
            assert_eq!(code, 0, "{out}");
        };

        let issues = [SchedulerIssue {
            body: Some("## Acceptance Criteria\n- [ ] AC-1: returns 200\n".to_string()),
            ..issue(42)
        }];
        let start = || {
            let mut monitor = test_monitor_with_prefs(
                SchedulerConfig::default(),
                crate::SchedulerPrefs {
                    enabled: true,
                    autonomous_mode: true,
                    max_active_agents: 3,
                    max_active_agents_mode: crate::scheduler::SchedulerMaxActiveMode::Manual,
                    ..crate::SchedulerPrefs::default()
                },
            );
            monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
            crate::scan_scheduler_candidates(&mut monitor, &issues, "2026-07-28T00:00:00Z");
            monitor.complete_active_launch_at(42, "tab-1::impl-42", "2026-07-28T00:00:00Z");
            monitor.set_autonomous_phase(42, AutonomousPhase::Implementing);
            monitor
        };
        let listed = |sha: &str| {
            let mut head =
                crate::scheduler_review_target::tests::head(9, "claude/fix", &[42]);
            head.head_sha = sha.to_string();
            open(&[head])
        };
        let scan = |monitor: &mut SchedulerState, sha: &str| {
            advance_one_autonomous_issue(
                monitor,
                &issues,
                "owner/repo",
                &repo,
                "develop",
                Some(&listed(sha)),
                b"secret",
                42,
                NOW,
            )
            .expect("scan step");
            monitor.take_pending_review_dispatches()
        };
        let shown = |monitor: &SchedulerState, sha: &str| {
            let targets = ReviewTargets::read(&repo, "owner/repo");
            desired_review_checks(monitor, &listed(sha), &targets)
                .first()
                .map(|check| check.state)
        };
        let held = |monitor: &SchedulerState| {
            let record = monitor.autonomous_record(42).unwrap();
            assert_eq!(record.phase, AutonomousPhase::Implementing);
            record.review_dispatch_hold.clone().expect("held").reason
        };

        // The body alone starts nothing, and the agent hears once what to do.
        let mut monitor = start();
        for _ in 0..2 {
            assert!(scan(&mut monitor, &first).is_empty());
        }
        assert!(held(&monitor).contains("no record"), "{}", held(&monitor));
        assert!(held(&monitor).contains("pr.review_target.record"));
        let steering = monitor.autonomous_record(42).unwrap().steering.clone();
        assert_eq!(steering.expect("the agent is asked").count, 1);
        assert_eq!(shown(&monitor, &first), Some(ReviewCheckState::Unproven));

        record();
        assert_eq!(shown(&monitor, &first), Some(ReviewCheckState::Pending));
        let dispatches = scan(&mut monitor, &first);
        assert_eq!(dispatches.len(), 1);
        assert_eq!(
            (dispatches[0].pr_number, &dispatches[0].reviewed_sha),
            (9, &first)
        );
        assert!(scan(&mut monitor, &first).is_empty(), "one review");
        monitor.record_review_verdict(42, true);
        assert_eq!(shown(&monitor, &first), Some(ReviewCheckState::Passed));
        assert_eq!(shown(&monitor, &second), Some(ReviewCheckState::Unproven));

        // A push after the record: listed already, or only known to GitHub.
        for (list, github) in [(&second, &second), (&first, &second)] {
            std::fs::write(&live, github).unwrap();
            let mut monitor = start();
            assert!(scan(&mut monitor, list).is_empty());
            assert!(held(&monitor).contains("record mismatch"), "{}", held(&monitor));
            assert!(held(&monitor).contains(second.as_str()));
        }
        std::fs::write(&live, &first).unwrap();

        // PR #7 is closed. Its verdict, for the very same commit, is not the
        // verdict of PR #9.
        for passed in [false, true] {
            let mut monitor = start();
            monitor.begin_review(42, 7, first.clone());
            monitor.record_review_verdict(42, passed);
            if passed {
                monitor.begin_delivering(42);
            }
            assert_eq!(shown(&monitor, &first), Some(ReviewCheckState::Pending));
            assert!(scan(&mut monitor, &first).is_empty());
            let forgotten = monitor.autonomous_record(42).unwrap();
            assert_eq!(forgotten.phase, AutonomousPhase::Implementing);
            assert_eq!((forgotten.pr_number, forgotten.review_passed), (None, None));
            assert_eq!(scan(&mut monitor, &first).len(), 1, "PR #9 gets its own review");
        }
    }

    /// Issue #7697 AC-7: the working-set scan drops the row of an Issue whose
    /// revision just changed. Its review still starts with the criteria of the
    /// Issue body, whether or not the launch recorded a snapshot of them.
    #[test]
    fn issue_7697_review_receives_the_criteria_when_the_scan_has_no_issue_row() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(tmp.path());
        let container_root = tmp.path().join("workspace");
        std::fs::create_dir_all(&container_root).expect("create container root");
        let bare_repo = container_root.join("repo.git");
        assert!(gwt_core::process::hidden_command("git")
            .args(["init", "--bare", bare_repo.to_str().unwrap()])
            .output()
            .expect("git init --bare")
            .status
            .success());
        let fake_gh = write_bare_repo_bound_fake_gh(
            &tmp.path().join("bin"),
            &tmp.path().join("gh-calls.log"),
        );
        let mut path_entries = vec![fake_gh.parent().unwrap().to_path_buf()];
        if let Some(existing) = std::env::var_os("PATH") {
            path_entries.extend(std::env::split_paths(&existing));
        }
        let _path = gwt_core::test_support::ScopedEnvOverride::set(
            "PATH",
            std::env::join_paths(path_entries).expect("join PATH"),
        );
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);

        let body = "## 受け入れ条件\n\n- [x] AC-1: hook が exit 0 で終わる\n\
                    - [ ] AC-2: 再試行しない\n- [ ] AC-3: [release-verification] 実機で確認\n";
        let view = fake_gh.with_file_name("gh-view-42.json");
        let issue = SchedulerIssue {
            labels: vec!["bug".to_string()],
            body: Some(body.to_string()),
            ..issue(42)
        };
        let snapshot = crate::scheduler_gate::classify_acceptance_criteria(body).snapshot();
        for (recorded, designed) in [(true, false), (false, false), (true, true)] {
            if designed {
                publish_design_catalog(tmp.path(), &bare_repo);
            }
            let _ = std::fs::remove_file(&view);
            let mut monitor = test_monitor_with_prefs(
                SchedulerConfig::default(),
                crate::SchedulerPrefs {
                    enabled: true,
                    autonomous_mode: true,
                    max_active_agents: 3,
                    max_active_agents_mode: crate::scheduler::SchedulerMaxActiveMode::Manual,
                    ..crate::SchedulerPrefs::default()
                },
            );
            monitor.terminal_queue_push(&[42], "test", "2026-07-02T00:00:00Z");
            crate::scan_scheduler_candidates(
                &mut monitor,
                std::slice::from_ref(&issue),
                "2026-07-28T00:00:00Z",
            );
            monitor.complete_active_launch_at(42, "tab-1::impl-42", "2026-07-28T00:00:00Z");
            monitor.set_autonomous_phase(42, crate::AutonomousPhase::Implementing);
            if recorded {
                monitor.capture_acceptance_snapshot(42, snapshot.clone());
            }
            let branch = monitor
                .inbox_item(42)
                .and_then(|item| item.launch_plan.as_ref())
                .map(|plan| plan.branch_name.clone())
                .expect("launch plan branch");
            let open_prs = gwt_git::pr_status::OpenPrInventory {
                numbers_by_branch: [(branch, 7_u64)].into(),
                ..Default::default()
            };
            let issues = CandidateSnapshot::default().loaded(&mut monitor).issues;
            assert!(issues.is_empty(), "the scan holds no row for the Issue");
            read_as_hiding(&bare_repo, "abc123", 0);
            let scan = |monitor: &mut SchedulerState| {
                advance_one_autonomous_issue(
                    monitor,
                    &issues,
                    "owner/repo",
                    &container_root,
                    "develop",
                    Some(&open_prs),
                    b"secret",
                    42,
                    "2026-07-28T00:10:00Z",
                )
            };

            let write_view = |body: &str| {
                std::fs::write(
                    &view,
                    serde_json::json!({
                        "number": 42, "title": "Issue 42", "body": body,
                        "author": {"login": "akiojin"}, "labels": [{"name": "bug"}],
                        "state": "OPEN", "updatedAt": "2026-07-28T00:09:00Z", "comments": []
                    })
                    .to_string(),
                )
                .unwrap();
            };
            // An Issue that cannot be read, or is read without its criteria
            // (Issue #8912 AC-4), starts no review; the next scan retries.
            for live in [None, Some("# No criteria here\n")] {
                if let Some(body) = live {
                    write_view(body);
                }
                scan(&mut monitor).expect_err("the criteria are unavailable");
                assert!(monitor.take_pending_review_dispatches().is_empty());
                assert_eq!(
                    monitor.autonomous_record(42).unwrap().phase,
                    crate::AutonomousPhase::Implementing
                );
            }

            write_view(body);
            scan(&mut monitor).expect("scan step");
            let dispatch = monitor
                .take_pending_review_dispatches()
                .pop()
                .expect("review dispatched");
            assert_eq!(dispatch.slice, None);
            // design-phase-agent FR-013: only a project with a design catalog
            // has the review judge by it, and the verdict must cover it.
            assert_eq!(dispatch.design.is_some(), designed);
            let mut required = vec!["AC-1", "AC-2"];
            let mut texts = snapshot.criterion_texts.clone().unwrap();
            if designed {
                required.push(crate::design_catalog::REVIEW_CRITERION);
                texts.push((
                    crate::design_catalog::REVIEW_CRITERION.into(),
                    crate::design_catalog::review_criterion_text(),
                ));
                let verdict = |design: &str| {
                    format!(
                        "{{\"schema\":\"gwt-autonomous-review/v1\",\"overall\":\"pass\",\"criteria\":[\
                         {{\"id\":\"AC-1\",\"verdict\":\"pass\"}},{{\"id\":\"AC-2\",\"verdict\":\"pass\"}}{design}]}}"
                    )
                };
                for (verdict, passed) in [
                    (verdict(""), false),
                    (
                        verdict(",{\"id\":\"design-catalog\",\"verdict\":\"pass\"}"),
                        true,
                    ),
                ] {
                    let mut judged = monitor.clone();
                    judged.apply_review_verdict(42, &dispatch.reviewed_sha, &verdict);
                    assert_eq!(
                        judged.autonomous_record(42).unwrap().review_passed,
                        Some(passed)
                    );
                }
            }
            assert_eq!(dispatch.required_criteria, required);
            assert_eq!(dispatch.criterion_texts, texts);
            assert_eq!(
                monitor
                    .autonomous_record(42)
                    .unwrap()
                    .acceptance_snapshot
                    .as_ref(),
                Some(&snapshot),
                "the verdict is judged by the criteria the reviewer received"
            );
        }
    }

    #[test]
    fn ci_rerun_gate_waits_without_new_generation_and_proposes_once() {
        let mut monitor = test_monitor_with_prefs(
            crate::SchedulerConfig::default(),
            crate::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                ..Default::default()
            },
        );
        let target = crate::scheduler_ci::CiRerunTarget {
            pr_number: 7,
            head_sha: "abc123".into(),
            run_id: 90,
        };
        for _ in 0..2 {
            assert!(prepare_failed_ci_reruns(
                &mut monitor,
                42,
                std::slice::from_ref(&target),
                "2026-10-21T09:00:00Z",
                |_, consumed| {
                    assert!(!consumed);
                    Ok(crate::scheduler_ci::CiRetryState::Ready)
                }
            ));
        }
        assert_eq!(monitor.pending_effects().len(), 1);
        assert_eq!(monitor.pending_effects()[0].effect_id, target.effect_id());
        assert!(
            monitor.autonomous_record(42).is_none(),
            "waiting creates no retry generation"
        );
    }

    #[test]
    fn ci_rerun_gate_waits_for_running_workflow_and_preserves_terminal_failure() {
        use crate::scheduler_ci::{CiRerunTarget, CiRetryState};
        let target = CiRerunTarget {
            pr_number: 7,
            head_sha: "abc123".into(),
            run_id: 90,
        };
        let mut monitor = test_monitor(crate::SchedulerConfig::default());
        assert!(prepare_failed_ci_reruns(
            &mut monitor,
            42,
            std::slice::from_ref(&target),
            "2026-10-21T09:00:00Z",
            |_, _| Ok(CiRetryState::Pending)
        ));
        assert!(
            monitor.pending_effects().is_empty(),
            "do not consume a still-running workflow"
        );
        assert!(!prepare_failed_ci_reruns(
            &mut monitor,
            42,
            &[target],
            "2026-10-21T09:00:00Z",
            |_, _| Ok(CiRetryState::Failed)
        ));
        assert!(
            monitor.pending_effects().is_empty(),
            "a failed retry leaves the gate held for the PM"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ci_rerun_reviewing_route_waits_for_retry_then_requests_pm() {
        use std::os::unix::fs::PermissionsExt;

        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        for args in [
            vec!["init", "--bare"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/owner/repo.git",
            ],
        ] {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(temp.path())
                .output()
                .expect("initialize repository");
            assert!(output.status.success(), "git fixture: {output:?}");
        }
        let bin = temp.path().join("bin");
        std::fs::create_dir(&bin).expect("create bin");
        let fake_gh = bin.join("gh");
        std::fs::write(
            &fake_gh,
            r#"#!/bin/sh
case "$*" in
  *repos/owner/repo/branches/develop/protection)
    printf '%s\n' '{"required_status_checks":{"contexts":["Rust"]},"allow_force_pushes":{"enabled":false}}' ;;
  'pr view 7 --json statusCheckRollup,headRefOid,state,mergeable,mergeStateStatus,baseRefName,reviewDecision')
    printf '%s\n' '{"statusCheckRollup":[{"name":"Rust","status":"COMPLETED","conclusion":"FAILURE","detailsUrl":"https://github.com/owner/repo/actions/runs/90/job/10"}],"headRefOid":"abc123","state":"OPEN","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN"}' ;;
  'api /repos/owner/repo/actions/runs/90')
    cat "$GWT_TEST_CI_RERUN_FIXTURES/run.json" ;;
  *) printf '%s\n' "unexpected gh call: $*" >&2; exit 1 ;;
esac
"#,
        )
        .expect("write fake gh");
        std::fs::set_permissions(&fake_gh, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake gh");
        let mut paths = vec![bin];
        if let Some(existing) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&existing));
        }
        let _path = gwt_core::test_support::ScopedEnvOverride::set(
            "PATH",
            std::env::join_paths(paths).expect("join PATH"),
        );
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let _fixtures = gwt_core::test_support::ScopedEnvOverride::set(
            "GWT_TEST_CI_RERUN_FIXTURES",
            temp.path(),
        );
        let workflow = |attempt, status| {
            std::fs::write(
                temp.path().join("run.json"),
                serde_json::json!({
                    "id": 90, "repository": {"full_name": "owner/repo"},
                    "head_sha": "abc123", "event": "pull_request",
                    "run_attempt": attempt, "status": status, "conclusion": "failure"
                })
                .to_string(),
            )
            .expect("write workflow readback");
        };
        let body = "## Acceptance Criteria\n- [ ] AC-1: returns 200\n";
        let issues = [SchedulerIssue {
            labels: vec!["auto-merge".into()],
            body: Some(body.into()),
            ..issue(42)
        }];
        let mut monitor = test_monitor_with_prefs(
            SchedulerConfig::default(),
            crate::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                ..Default::default()
            },
        );
        monitor.capture_acceptance_snapshot(
            42,
            crate::scheduler_gate::classify_acceptance_criteria(body).snapshot(),
        );
        monitor.begin_review(42, 7, "abc123");
        monitor.record_review_verdict(42, true);
        monitor.set_active_launch_id(42, Some("generation-1".into()));
        let reviewing = monitor.autonomous_record(42).cloned();
        let scan = |monitor: &mut SchedulerState| {
            advance_one_autonomous_issue(
                monitor,
                &issues,
                "owner/repo",
                temp.path(),
                "develop",
                None,
                b"secret",
                42,
                "2026-10-21T09:00:00Z",
            )
            .expect("reviewing scan");
        };

        // Issue #7810 AC-2: waiting on the retry keeps the gate closed, and
        // the record names why; everything else is left as it was.
        let without_gate_hold = |monitor: &SchedulerState| {
            monitor.autonomous_record(42).cloned().map(|mut record| {
                record.gate_hold = None;
                record
            })
        };
        workflow(1, "completed");
        scan(&mut monitor);
        assert_eq!(without_gate_hold(&monitor), reviewing);
        assert_eq!(
            monitor
                .autonomous_record(42)
                .and_then(|record| record.gate_hold.clone())
                .map(|hold| hold.reason),
            Some("ci: required checks of develop not passed: Rust (failed)".to_string())
        );
        assert_eq!(monitor.pending_effects().len(), 1);
        let effect = monitor.pending_effects()[0].clone();
        assert_eq!(effect.effect_id, "ci-rerun:7:abc123:90");
        assert!(matches!(
            &effect.payload,
            crate::SchedulerEffectPayload::RerunFailedCi {
                issue_number: 42,
                ..
            }
        ));
        let key = effect.attempt_key();
        assert!(monitor.mark_pending_effect_attempting(&key));
        assert!(monitor.complete_pending_effect(&key).is_some());

        workflow(2, "in_progress");
        scan(&mut monitor);
        assert_eq!(
            without_gate_hold(&monitor),
            reviewing,
            "a pending retry retains the reviewed generation and attempt count"
        );
        assert!(monitor.pending_effects().is_empty());

        workflow(2, "completed");
        scan(&mut monitor);
        let held = monitor.autonomous_record(42).expect("PM decision record");
        assert_eq!(held.phase, crate::AutonomousPhase::Reviewing);
        assert_eq!(held.attempts, 0);
        assert!(held.retry_not_before.is_none());
        assert_eq!(
            held.steering
                .as_ref()
                .map(|request| request.reason.as_str()),
            Some("CI failed or independent review rejected — PM decision required")
        );
        assert!(monitor.pending_effects().is_empty());
    }

    /// A bare repository and a fake `gh` that answers the Reviewing gate from
    /// `pr.json` and, for a read by number, `issue.json` in `temp`.
    #[cfg(unix)]
    fn reviewing_gate_gh(temp: &Path) -> [gwt_core::test_support::ScopedEnvOverride; 4] {
        use std::os::unix::fs::PermissionsExt;

        for args in [
            vec!["init", "--bare"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/owner/repo.git",
            ],
        ] {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(temp)
                .output()
                .expect("initialize repository");
            assert!(output.status.success(), "git fixture: {output:?}");
        }
        let bin = temp.join("bin");
        std::fs::create_dir(&bin).expect("create bin");
        let fake_gh = bin.join("gh");
        std::fs::write(
            &fake_gh,
            r#"#!/bin/sh
case "$*" in
  *repos/owner/repo/branches/main/protection)
    printf '%s\n' '{"required_status_checks":{"contexts":["Rust","check-source-branch"]},"allow_force_pushes":{"enabled":false}}' ;;
  *repos/owner/repo/branches/develop/protection)
    printf '%s\n' '{"required_status_checks":{"contexts":["Rust"]},"allow_force_pushes":{"enabled":false}}' ;;
  'pr view 7 --json mergeCommit')
    printf '%s\n' '{"mergeCommit":null}' ;;
  'pr view 7 --json statusCheckRollup,headRefOid,state,mergeable,mergeStateStatus,baseRefName,reviewDecision')
    cat "$GWT_TEST_GATE_FIXTURES/pr.json" ;;
  'pr view 7 --json state,mergeable,mergeStateStatus,reviewDecision,autoMergeRequest')
    cat "$GWT_TEST_GATE_FIXTURES/merge.json" ;;
  issue\ view\ 42\ *)
    cat "$GWT_TEST_GATE_FIXTURES/issue.json" ;;
  *) printf '%s\n' "unexpected gh call: $*" >&2; exit 1 ;;
esac
"#,
        )
        .expect("write fake gh");
        std::fs::set_permissions(&fake_gh, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake gh");
        let mut paths = vec![bin];
        if let Some(existing) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&existing));
        }
        let path = gwt_core::test_support::ScopedEnvOverride::set(
            "PATH",
            std::env::join_paths(paths).expect("join PATH"),
        );
        let sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let fixtures =
            gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GATE_FIXTURES", temp);
        let gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        [path, sandbox, fixtures, gh]
    }

    /// Issue #7810 AC-1/AC-2: the Reviewing gate reads the branch protection
    /// of the PR's own base, not the repository default branch. A PR into
    /// `develop` never runs a check only `main` requires, so reading `main`'s
    /// protection left the gate waiting on CI forever, without a word.
    #[cfg(unix)]
    #[test]
    fn issue_7810_reviewing_gate_reads_the_protection_of_the_pr_base() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let _gh = reviewing_gate_gh(temp.path());
        let pr_base = |base: &str| {
            std::fs::write(
                temp.path().join("pr.json"),
                serde_json::json!({
                    "statusCheckRollup": [
                        {"name": "Rust", "status": "COMPLETED", "conclusion": "SUCCESS"}
                    ],
                    "headRefOid": "abc123", "state": "OPEN",
                    "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
                    "baseRefName": base
                })
                .to_string(),
            )
            .expect("write PR readback");
        };
        let body = "## Acceptance Criteria\n- [ ] AC-1: returns 200\n";
        let issues = [SchedulerIssue {
            labels: vec!["auto-merge".into()],
            body: Some(body.into()),
            ..issue(42)
        }];
        let mut reviewed = test_monitor_with_prefs(
            SchedulerConfig::default(),
            crate::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                ..Default::default()
            },
        );
        reviewed.capture_acceptance_snapshot(
            42,
            crate::scheduler_gate::classify_acceptance_criteria(body).snapshot(),
        );
        reviewed.begin_review(42, 7, "abc123");
        reviewed.record_review_verdict(42, true);
        let scan = |monitor: &mut SchedulerState| {
            advance_one_autonomous_issue(
                monitor,
                &issues,
                "owner/repo",
                temp.path(),
                // The repository default branch (`origin/HEAD`) is `main`.
                "main",
                None,
                b"secret",
                42,
                "2026-11-23T09:00:00Z",
            )
            .expect("reviewing scan");
        };

        // Issue #8630: a successful review starts observation only.
        pr_base("develop");
        let mut monitor = reviewed.clone();
        scan(&mut monitor);
        assert!(monitor.pending_effects().is_empty());
        assert_eq!(
            monitor.autonomous_record(42).unwrap().phase,
            crate::AutonomousPhase::Delivering
        );
        assert_eq!(
            monitor
                .autonomous_record(42)
                .and_then(|r| r.gate_hold.clone()),
            None
        );

        // A PR into main still waits on main's own required check — and
        // now says so, on the record that `issue.monitor.status` shows.
        pr_base("main");
        let mut monitor = reviewed.clone();
        scan(&mut monitor);
        assert!(monitor.pending_effects().is_empty());
        let hold = monitor
            .autonomous_record(42)
            .and_then(|record| record.gate_hold.clone())
            .expect("a closed gate records why");
        assert_eq!(hold.scans, 1);
        assert!(
            hold.reason.contains("check-source-branch") && hold.reason.contains("main"),
            "reason names the closed input: {}",
            hold.reason
        );
        let summary = monitor
            .status_view()
            .autonomous_issues
            .into_iter()
            .find(|summary| summary.issue_number == 42)
            .expect("status row");
        assert_eq!(summary.gate_hold, Some(hold));

        // pr-management AC-008: a reviewer returned the PR on GitHub. Green
        // checks and gwt's own review do not deliver it, no attempt is spent,
        // and the approval that follows opens the gate.
        let decide = |decision: &str| {
            let path = temp.path().join("pr.json");
            pr_base("develop");
            let mut pr: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            pr["reviewDecision"] = decision.into();
            std::fs::write(path, pr.to_string()).unwrap();
        };
        let mut monitor = reviewed.clone();
        decide("CHANGES_REQUESTED");
        scan(&mut monitor);
        let record = monitor.autonomous_record(42).unwrap();
        assert_eq!(record.phase, crate::AutonomousPhase::Reviewing);
        assert_eq!(
            record.attempts,
            reviewed.autonomous_record(42).unwrap().attempts
        );
        assert!(record
            .gate_hold
            .as_ref()
            .unwrap()
            .reason
            .contains("review: changes requested on GitHub"));
        assert!(record.steering.is_some(), "the PM is asked to steer");
        decide("APPROVED");
        scan(&mut monitor);
        let record = monitor.autonomous_record(42).unwrap();
        assert_eq!(record.phase, crate::AutonomousPhase::Delivering);
        assert_eq!(record.gate_hold, None);
        // Nothing else turns the auto-merge on again.
        assert_eq!(
            record.steering.as_ref().unwrap().reason,
            crate::scheduler_gate::REVIEWER_AGREED_STEERING
        );

        // issue-monitor-autonomous-mode AC-192: the base branch asks for an
        // approval. The delivered PR waits for it, also while GitHub cannot
        // be read, and the usual watch is back once somebody approved.
        let mut monitor = reviewed.clone();
        monitor.begin_delivering(42);
        let merge = temp.path().join("merge.json");
        let mut watch = |decision: Option<&str>, now: &str| {
            match decision {
                Some(decision) => std::fs::write(
                    &merge,
                    serde_json::json!({
                        "state": "OPEN", "mergeable": "MERGEABLE",
                        "mergeStateStatus": "BLOCKED", "reviewDecision": decision,
                        "autoMergeRequest": {"mergeMethod": "MERGE"}
                    })
                    .to_string(),
                )
                .unwrap(),
                None => std::fs::remove_file(&merge).unwrap(),
            }
            let outcome = advance_one_autonomous_issue(
                &mut monitor,
                &issues,
                "owner/repo",
                temp.path(),
                "main",
                None,
                b"secret",
                42,
                now,
            );
            assert_eq!(outcome.is_ok(), decision.is_some());
            let record = monitor.autonomous_record(42).unwrap();
            (
                record.phase,
                record.non_agent_attempts,
                record.gate_hold.is_some(),
            )
        };
        let delivering = crate::AutonomousPhase::Delivering;
        for (decision, now) in [
            (Some("REVIEW_REQUIRED"), "2026-11-23T09:00:00Z"),
            (Some("REVIEW_REQUIRED"), "2026-11-25T09:00:00Z"),
            (None, "2026-11-26T09:00:00Z"),
            (Some("REVIEW_REQUIRED"), "2026-11-27T09:00:00Z"),
        ] {
            assert_eq!(watch(decision, now), (delivering, 0, true), "{now}");
        }
        assert_eq!(
            watch(Some("APPROVED"), "2026-11-27T09:05:00Z"),
            (delivering, 0, false)
        );
        assert_eq!(
            watch(Some("APPROVED"), "2026-11-27T10:05:00Z"),
            (crate::AutonomousPhase::Idle, 1, false)
        );

        // managed-hooks-v2 AS-0707r-136: the person paused the task in its
        // terminal. The open gate delivers nothing, the auto-merge the
        // repository may have turned on is called off once, and the same
        // verdict delivers it when the task goes on.
        let read = |reading: crate::scheduler::PersonPauseReading| {
            std::collections::BTreeMap::from([(
                42,
                crate::scheduler::SchedulerExecutionObservation {
                    settlement: SchedulerExecutionSettlement::Unknown,
                    no_action: false,
                    reaped_at: None,
                    process_held: true,
                    process_hold_proven: true,
                    holder_host_dead: false,
                    dead_holder_hosts: Default::default(),
                    held_holder_session_id: None,
                    exited_holder_session_id: None,
                    person_pause: reading,
                    interrupted: false,
                },
            )])
        };
        let now = "2026-11-23T09:00:00Z";
        let paused = read(crate::scheduler::PersonPauseReading::PausedSince(
            now.into(),
        ));
        for delivering in [false, true] {
            let mut monitor = reviewed.clone();
            if delivering {
                monitor.begin_delivering(42);
            }
            monitor.observe_person_pauses(&paused, now);
            scan(&mut monitor);
            scan(&mut monitor);
            let record = monitor.autonomous_record(42).unwrap();
            assert_eq!(record.phase, crate::AutonomousPhase::Reviewing);
            assert_eq!(record.review_passed, Some(true));
            assert!(
                matches!(
                    monitor.pending_effects(),
                    [crate::PendingSchedulerEffect {
                        payload: crate::SchedulerEffectPayload::DisarmAutoMerge {
                            issue_number: 42,
                            pr_number: 7,
                            ..
                        },
                        ..
                    }]
                ),
                "{:?}",
                monitor.pending_effects()
            );
            monitor.observe_person_pauses(&read(crate::scheduler::PersonPauseReading::GoesOn), now);
            scan(&mut monitor);
            let record = monitor.autonomous_record(42).unwrap();
            assert_eq!(record.phase, crate::AutonomousPhase::Delivering);
            assert!(
                record
                    .steering
                    .as_ref()
                    .unwrap()
                    .reason
                    .contains("Turn auto-merge on again"),
                "gwt called it off, so the PM is told"
            );
        }
    }

    /// Issue #8912: a scan that did not read the Issue's criteria says nothing
    /// about them. The gate reads the Issue by number, and a read that brings
    /// no criteria either spends no attempt.
    #[cfg(unix)]
    #[test]
    fn issue_8912_gate_never_takes_unread_criteria_for_changed_ones() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempfile::tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let _gh = reviewing_gate_gh(temp.path());
        std::fs::write(
            temp.path().join("pr.json"),
            serde_json::json!({
                "statusCheckRollup": [
                    {"name": "Rust", "status": "COMPLETED", "conclusion": "SUCCESS"}
                ],
                "headRefOid": "abc123", "state": "OPEN", "mergeable": "MERGEABLE",
                "mergeStateStatus": "CLEAN", "baseRefName": "develop"
            })
            .to_string(),
        )
        .expect("write PR readback");
        let body = "## Acceptance Criteria\n- [ ] AC-1: returns 200\n";
        let mut reviewed = test_monitor_with_prefs(
            SchedulerConfig::default(),
            crate::SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                ..Default::default()
            },
        );
        reviewed.capture_acceptance_snapshot(
            42,
            crate::scheduler_gate::classify_acceptance_criteria(body).snapshot(),
        );
        reviewed.begin_review(42, 7, "abc123");
        reviewed.record_review_verdict(42, true);
        let scan = |issues: &[SchedulerIssue], live: Option<&str>| {
            let view = temp.path().join("issue.json");
            match live {
                Some(body) => std::fs::write(
                    &view,
                    serde_json::json!({
                        "number": 42, "title": "Issue 42", "body": body,
                        "author": {"login": "akiojin"}, "labels": [{"name": "bug"}],
                        "state": "OPEN", "updatedAt": "2026-07-28T00:09:00Z", "comments": []
                    })
                    .to_string(),
                )
                .unwrap(),
                None => {
                    let _ = std::fs::remove_file(&view);
                }
            }
            let mut monitor = reviewed.clone();
            let outcome = advance_one_autonomous_issue(
                &mut monitor,
                issues,
                "owner/repo",
                temp.path(),
                "develop",
                None,
                b"secret",
                42,
                "2026-11-23T09:00:00Z",
            );
            (outcome, monitor.autonomous_record(42).cloned().unwrap())
        };
        // The scan holds no row, or the index of a SPEC without its sections.
        let index_only = SchedulerIssue {
            body: Some("<!-- gwt-spec id=42 version=1 -->\n# SPEC\n".into()),
            ..issue(42)
        };
        for issues in [vec![], vec![index_only]] {
            for unreadable in [None, Some("# No criteria here\n")] {
                let (outcome, record) = scan(&issues, unreadable);
                let failure = outcome.expect_err("unread criteria are a failed read");
                assert_eq!(failure.stage, SchedulerScanStage::CandidateLoad);
                assert_eq!(
                    Some(&record),
                    reviewed.autonomous_record(42),
                    "a failed read leaves the reviewed attempt as it was"
                );
            }

            let (outcome, record) = scan(&issues, Some(body));
            outcome.expect("the Issue is read by number");
            assert_eq!(record.phase, crate::AutonomousPhase::Delivering);

            // AC-2: criteria that were read and did change are still a change.
            let (outcome, record) =
                scan(&issues, Some("## Acceptance Criteria\n- [ ] AC-2: other\n"));
            outcome.expect("changed criteria are a gate decision");
            assert_eq!(record.attempts, 1);
            assert_eq!(record.deliver_fix_loops, 1);
        }
    }
}

#[cfg(test)]
mod remote_read_cache_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn ci_wait_hold_skips_reviewing_rereads_only_in_timer_scans() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        let now = Instant::now();
        CI_WAIT_HOLDS.insert(ci_wait_hold_key(repo, 7), now, ());
        assert!(
            !ci_wait_hold_active(repo, 7, now),
            "manual scans read fresh"
        );
        let _timer =
            gwt_git::gh_rest::ScopedMonitorReadMaxAge::enter(SCHEDULER_PERIODIC_READ_MAX_AGE);
        assert!(ci_wait_hold_active(repo, 7, now));
        assert!(!ci_wait_hold_active(repo, 8, now), "other PRs still read");
        assert!(!ci_wait_hold_active(
            repo,
            7,
            now + SCHEDULER_CI_WAIT_RECHECK + Duration::from_secs(1)
        ));
    }

    #[test]
    fn optional_readback_budget_deferrals_do_not_become_scan_errors() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let root = temp.path().join("repo");
        for _ in 0..5 {
            record_scan_failure_ledger(
                &root,
                "open-pr-readback",
                "process deadline expired",
                Some(SchedulerScanContinuation::StaleReadback.as_str()),
            );
        }
        assert!(gwt_core::error_ledger::list_since(None).unwrap().is_empty());

        record_scan_failure_ledger(
            &root,
            "open-pr-readback",
            "invalid GitHub response",
            Some(SchedulerScanContinuation::StaleReadback.as_str()),
        );
        record_scan_failure_ledger(&root, "outer-watchdog", "process deadline expired", None);
        let rows = gwt_core::error_ledger::list_since(None).unwrap();
        assert_eq!(rows.len(), 2, "data failures and aborted scans stay errors");
    }

    #[test]
    fn optional_readback_warns_once_per_consecutive_degradation_and_resets() {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("warnings.log");
        let output = std::fs::File::create(&log).unwrap();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(move || output.try_clone().unwrap())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let defer = || {
                observe_optional_readback(
                    temp.path(),
                    "open-pr-timelines",
                    Err::<(), _>("process deadline expired"),
                )
                .unwrap_err();
            };
            defer();
            defer();
            assert!(std::fs::read_to_string(&log).unwrap().is_empty());
            for _ in 0..3 {
                defer();
            }
            let warning = "Issues readback repeatedly deferred";
            assert_eq!(
                std::fs::read_to_string(&log)
                    .unwrap()
                    .matches(warning)
                    .count(),
                1
            );
            observe_optional_readback(temp.path(), "open-pr-timelines", Ok::<_, &str>(())).unwrap();
            for _ in 0..3 {
                defer();
            }
            assert_eq!(
                std::fs::read_to_string(&log)
                    .unwrap()
                    .matches(warning)
                    .count(),
                2
            );
        });
    }

    fn summary(number: u64) -> crate::cli::LinkedPrSummary {
        crate::cli::LinkedPrSummary {
            number,
            title: format!("PR {number}"),
            state: "OPEN".into(),
            url: format!("https://example.test/pull/{number}"),
            will_close_target: true,
            merged_at: None,
        }
    }

    /// Issue #6877 AC-2: within the periodic read max age the second scan
    /// answers every Issue from the cache and spawns no bulk read; a fresh
    /// (control-driven) scan with no max age reads GitHub again.
    #[test]
    fn linked_pr_bulk_reads_are_reused_within_the_periodic_max_age() {
        let owner = "issue6877";
        let repo = "linked-bulk";
        let now = Instant::now();
        let fetches = Cell::new(0);
        let fetch =
            |numbers: &[u64], observe: &mut dyn FnMut(u64, &[crate::cli::LinkedPrSummary])| {
                fetches.set(fetches.get() + 1);
                let mut linked = BTreeMap::new();
                for number in numbers {
                    let prs = vec![summary(*number + 100)];
                    observe(*number, &prs);
                    linked.insert(*number, prs);
                }
                Ok(linked)
            };
        let max_age = Some(SCHEDULER_PERIODIC_READ_MAX_AGE);

        let first = fetch_linked_prs_bulk_for_monitor_with(
            owner,
            repo,
            &[1, 2],
            max_age,
            now,
            |_, _| {},
            fetch,
        )
        .unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(fetches.get(), 1);

        let mut observed = Vec::new();
        let second = fetch_linked_prs_bulk_for_monitor_with(
            owner,
            repo,
            &[1, 2],
            max_age,
            now + Duration::from_secs(60),
            |number, _| observed.push(number),
            fetch,
        )
        .unwrap();
        assert_eq!(second, first, "cached timelines answer the second scan");
        assert_eq!(observed, vec![1, 2], "cached Issues are still observed");
        assert_eq!(fetches.get(), 1, "no bulk read within the max age");

        let third = fetch_linked_prs_bulk_for_monitor_with(
            owner,
            repo,
            &[1, 2, 3],
            max_age,
            now,
            |_, _| {},
            fetch,
        )
        .unwrap();
        assert_eq!(third.len(), 3);
        assert_eq!(fetches.get(), 2, "only the missing Issue is read");

        fetch_linked_prs_bulk_for_monitor_with(owner, repo, &[1], None, now, |_, _| {}, fetch)
            .unwrap();
        assert_eq!(fetches.get(), 3, "a fresh scan never reuses the cache");

        fetch_linked_prs_bulk_for_monitor_with(
            owner,
            repo,
            &[1],
            max_age,
            now + SCHEDULER_PERIODIC_READ_MAX_AGE + Duration::from_secs(1),
            |_, _| {},
            fetch,
        )
        .unwrap();
        assert_eq!(fetches.get(), 4, "an expired entry is read again");
    }

    /// Issue #6877 AC-2: periodic scans read launch-discovery timelines at
    /// most one page per [`OPEN_PR_TIMELINE_PAGE_INTERVAL`], so a queue longer
    /// than one cache lifetime no longer costs one `gh` start on every scan.
    /// A fresh (control-driven) scan is never deferred.
    #[test]
    fn open_pr_timeline_pages_are_paced_across_periodic_scans() {
        let owner = "issue6877";
        let repo = "timeline-pace";
        let numbers: Vec<u64> = (1..=12).collect();
        let now = Instant::now();
        let pages = Cell::new(0);
        let run = |query: &str| {
            pages.set(pages.get() + 1);
            let issues: serde_json::Map<_, _> = numbers
                .iter()
                .filter(|number| query.contains(&format!("i{number}: issue(")))
                .map(|number| {
                    (
                        format!("i{number}"),
                        serde_json::json!({"timelineItems": {
                            "nodes": [],
                            "pageInfo": {"hasNextPage": false}
                        }}),
                    )
                })
                .collect();
            Ok(serde_json::json!({"data": {"repository": issues}}).to_string())
        };
        let scan = |max_age, at| {
            fetch_open_linked_prs_for_monitor_with(
                owner,
                repo,
                &numbers,
                max_age,
                at,
                |_, _| {},
                run,
            )
            .unwrap()
        };
        let max_age = Some(SCHEDULER_PERIODIC_READ_MAX_AGE);

        assert_eq!(scan(max_age, now).len(), OPEN_PR_TIMELINE_CHUNK);
        assert_eq!(pages.get(), 1, "the first scan reads one page");

        let next_scan = scan(max_age, now + Duration::from_secs(30));
        assert_eq!(pages.get(), 1, "the next 30-second scan spawns no read");
        assert_eq!(
            next_scan.len(),
            OPEN_PR_TIMELINE_CHUNK,
            "completed timelines still answer from the cache"
        );

        let later = scan(max_age, now + Duration::from_secs(60));
        assert_eq!(pages.get(), 2, "the scan after that reads the next page");
        assert_eq!(later.len(), 2 * OPEN_PR_TIMELINE_CHUNK);

        scan(None, now + Duration::from_secs(61));
        assert_eq!(pages.get(), 3, "a fresh scan is never deferred");
    }

    /// Issue #6877 AC-2: a held PR's lifecycle (`gh pr view`) is read once per
    /// read max age during periodic scans; errors are not cached and a fresh
    /// scan (no max age) always reads again.
    /// Issue #7300 AC-1..AC-4: a PR over GitHub's 300-file diff limit reads
    /// through the files API once per head SHA; later scans of that head call
    /// GitHub for neither read and report no `pr-diff-readback` failure.
    #[test]
    fn oversized_pr_diff_is_classified_once_per_head_sha() {
        const TOO_LARGE: &str = "gh pr diff: HTTP 406: Sorry, the diff exceeded the maximum \
                                 number of files (300).";
        let cache: RemoteReadCache<String> = RemoteReadCache::new();
        let now = Instant::now();
        let (diffs, files) = (Cell::new(0), Cell::new(0));
        let scan = |key: &str, diff: Result<Option<String>, String>| {
            run_budgeted_readback_stage(SchedulerScanStage::PrDiffReadback, || {
                read_review_diff(
                    &cache,
                    key.to_string(),
                    now,
                    || {
                        diffs.set(diffs.get() + 1);
                        diff
                    },
                    || {
                        files.set(files.get() + 1);
                        Ok("files diff".to_string())
                    },
                )
            })
        };
        let too_large = || Err(TOO_LARGE.to_string());

        for _ in 0..3 {
            assert_eq!(scan("repo#7@abc", too_large()).unwrap(), "files diff");
        }
        assert_eq!(
            (diffs.get(), files.get()),
            (1, 1),
            "the same head is never asked of GitHub again"
        );

        // A new head is a new question.
        assert_eq!(scan("repo#7@def", too_large()).unwrap(), "files diff");
        assert_eq!((diffs.get(), files.get()), (2, 2));

        // AC-4: an ordinary PR keeps the live `gh pr diff` on every scan, and
        // any other failure still degrades the scan and is never cached.
        for _ in 0..2 {
            assert_eq!(
                scan("repo#8@abc", Ok(Some("small".to_string()))).unwrap(),
                "small"
            );
        }
        let failure = scan("repo#8@abc", Err("gh pr diff: HTTP 502".to_string())).unwrap_err();
        assert_eq!(failure.stage, SchedulerScanStage::PrDiffReadback);
        assert_eq!((diffs.get(), files.get()), (5, 2));
    }

    #[test]
    fn cached_remote_reads_are_reused_within_the_periodic_max_age() {
        let cache: RemoteReadCache<u32> = RemoteReadCache::new();
        let key = || "E:/issue6877#7".to_string();
        let now = Instant::now();
        let max_age = Some(SCHEDULER_PERIODIC_READ_MAX_AGE);
        let fetches = Cell::new(0);

        let failed = cached_remote_read(&cache, key(), max_age, now, || {
            fetches.set(fetches.get() + 1);
            Err::<u32, &str>("offline")
        });
        assert_eq!(failed, Err("offline"));

        let first = cached_remote_read(&cache, key(), max_age, now, || {
            fetches.set(fetches.get() + 1);
            Ok::<u32, &str>(7)
        })
        .unwrap();
        assert_eq!(first, 7);
        assert_eq!(fetches.get(), 2, "a failure is never cached");

        let second = cached_remote_read(
            &cache,
            key(),
            max_age,
            now + Duration::from_secs(120),
            || {
                fetches.set(fetches.get() + 1);
                Ok::<u32, &str>(8)
            },
        )
        .unwrap();
        assert_eq!(
            second, 7,
            "the held PR is not viewed again within the max age"
        );
        assert_eq!(fetches.get(), 2);

        let fresh = cached_remote_read(&cache, key(), None, now, || {
            fetches.set(fetches.get() + 1);
            Ok::<u32, &str>(9)
        })
        .unwrap();
        assert_eq!(fresh, 9, "a fresh scan reads the PR again");
        assert_eq!(fetches.get(), 3);

        let expired = cached_remote_read(
            &cache,
            key(),
            max_age,
            now + SCHEDULER_PERIODIC_READ_MAX_AGE + Duration::from_secs(1),
            || {
                fetches.set(fetches.get() + 1);
                Ok::<u32, &str>(10)
            },
        )
        .unwrap();
        assert_eq!(expired, 10, "an expired entry is read again");
    }
}

#[cfg(test)]
mod live_readonly_stage_observation {
    use super::*;
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};

    /// Opt-in isolated readonly live-stage run; never executes scan effects.
    #[test]
    #[ignore = "requires GWT_LIVE_MONITOR_REPO, GWT_LIVE_MONITOR_SECONDS and GWT_LIVE_MONITOR_OUTPUT"]
    fn issue_6954_live_readonly_stages() {
        let repo_path = std::path::PathBuf::from(
            std::env::var_os("GWT_LIVE_MONITOR_REPO").expect("explicit live repository opt-in"),
        );
        let seconds: u64 = std::env::var("GWT_LIVE_MONITOR_SECONDS")
            .expect("explicit observation duration")
            .parse()
            .expect("duration in seconds");
        let output = std::path::PathBuf::from(
            std::env::var_os("GWT_LIVE_MONITOR_OUTPUT").expect("explicit output directory"),
        );
        assert!(repo_path.is_absolute() && repo_path.is_dir());
        assert!(output.is_absolute() && seconds > 0);
        let output = output.join(format!("run-{}", uuid::Uuid::new_v4()));
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Capture the real repository's settings before isolating all writes.
        let prefs =
            crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&repo_path))
                .expect("read source preferences");
        let (owner, repo) = github_remote_owner_and_repo(&repo_path).expect("GitHub repository");
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let _real = ScopedEnvOverride::set("GWT_ALLOW_REAL_GH", "1");
        let _markers: Vec<_> = ["GWT_TEST_GH", "GWT_TEST_GH_SANDBOX", "GWT_FAKE_GH_MODE"]
            .into_iter()
            .map(ScopedEnvOverride::unset)
            .collect();
        std::fs::create_dir_all(&output).unwrap();
        let trace = output.join("live-stage.jsonl");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&trace)
            .expect("use a fresh output directory");
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_max_level(tracing::Level::INFO)
            .with_writer(move || file.try_clone().unwrap())
            .finish();
        let _tracing = tracing::subscriber::set_default(subscriber);
        let cache_root = crate::issue_cache::issue_cache_root_for_repo_slug(&owner, &repo);
        let template = SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
        let started = Instant::now();
        let duration = Duration::from_secs(seconds);
        let mut iterations = 0;
        // test-hygiene: allow-wall-clock-deadline This opt-in probe measures an actual host observation window.
        while started.elapsed() < duration {
            let tick = Instant::now();
            {
                let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                    // test-hygiene: allow-wall-clock-deadline Match the production scan ceiling while measuring real GitHub reads.
                    Instant::now() + Duration::from_secs(60),
                );
                let _age = gwt_git::gh_rest::ScopedMonitorReadMaxAge::enter(
                    SCHEDULER_PERIODIC_READ_MAX_AGE,
                );
                let listing = gwt_git::issue::fetch_scheduler_listing(&owner, &repo);
                let _refresh = refresh_issue_cache_for_scan_if_stale(&repo_path, &cache_root);
                let issues = match listing {
                    Ok(listing) => {
                        scheduler_candidates_with_readiness_and_refresh_limit(
                            Some(&repo_path),
                            listing.issues,
                            &cache_root,
                            0,
                            |_| unreachable!(),
                        )
                        .0
                    }
                    Err(error) => {
                        record_scan_failure_ledger(
                            &repo_path,
                            "candidate-load",
                            &error.to_string(),
                            None,
                        );
                        Vec::new()
                    }
                };
                let (_, _, linked) = load_open_pr_launch_observations(
                    &repo_path,
                    &owner,
                    &repo,
                    &issues,
                    &prefs,
                    &mut |_| {},
                );
                // These domain methods only update this clone. No effect executor,
                // settlement, pruning, claims, launch or persisted Monitor is used.
                let mut monitor = template.clone();
                for issue in issues {
                    monitor.record_candidate(issue);
                }
                let merged = observe_optional_readback(
                    &repo_path,
                    "merge-reconciliation",
                    run_budgeted_readback_stage(SchedulerScanStage::MergeReconciliation, || {
                        reconcile_scheduler_merges(&mut monitor, &repo_path, &owner, &repo, &linked)
                    }),
                );
                if let Err(error) = merged {
                    record_scan_failure_ledger(
                        &repo_path,
                        error.stage.as_str(),
                        &error.to_string(),
                        Some(SchedulerScanContinuation::PreviousCandidates.as_str()),
                    );
                }
                if let Err(error) = ensure_scan_deadline(SchedulerScanStage::ProposalReturn) {
                    record_scan_failure_ledger(
                        &repo_path,
                        "readonly-stage-window",
                        &error.to_string(),
                        None,
                    );
                }
            }
            iterations += 1;
            println!("isolated readonly live-stage run: iteration={iterations} elapsed_s={:.1} full_hour={}",
                started.elapsed().as_secs_f64(), seconds >= 3600);
            // test-hygiene: allow-wall-clock-deadline Live sampling cadence is deliberate; this does not order fixture assertions.
            std::thread::sleep(
                Duration::from_secs(30)
                    .saturating_sub(tick.elapsed())
                    .min(duration.saturating_sub(started.elapsed())),
            );
        }
        let errors = gwt_core::error_ledger::list_since(None).unwrap();
        let failures = errors
            .iter()
            .filter(|row| {
                matches!(
                    row.kind,
                    gwt_core::error_ledger::ErrorKind::ScanFailure
                        | gwt_core::error_ledger::ErrorKind::CacheRefreshFailure
                )
            })
            .count();
        std::fs::write(
            output.join("errors.json"),
            serde_json::to_vec_pretty(&errors).unwrap(),
        )
        .unwrap();
        let mut samples: Vec<(f64, bool)> = std::fs::read_to_string(&trace)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("valid trace JSON"))
            .filter(|row| {
                row["fields"]["message"] == "Issues readback stage"
                    && row["fields"]["stage"] == "open-pr-readback"
            })
            .map(|row| {
                (
                    row["fields"]["duration_ms"].as_f64().unwrap(),
                    row["fields"]["success"].as_bool().unwrap(),
                )
            })
            .collect();
        samples.sort_by(|left, right| left.0.total_cmp(&right.0));
        let failed = samples.iter().filter(|sample| !sample.1).count();
        let p95 = (!samples.is_empty()).then(|| samples[(samples.len() * 95).div_ceil(100) - 1].0);
        let max = samples.last().map(|sample| sample.0);
        std::fs::write(
            output.join("observation.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "kind": "isolated readonly live-stage run", "requested_seconds": seconds,
                "source_commit": env!("GWT_BUILD_COMMIT"), "repository": repo_path,
                "elapsed_seconds": started.elapsed().as_secs_f64(), "full_hour": seconds >= 3600,
                "iterations": iterations, "scan_cache_failures": failures,
                "open_pr_readback": {"samples": samples.len(), "failed": failed,
                    "p95_ms": p95, "max_ms": max}
            }))
            .unwrap(),
        )
        .unwrap();
        println!("isolated readonly live-stage run: elapsed_s={:.1} iterations={iterations} scan_cache_failures={failures} open_samples={} open_failed={failed} p95_ms={p95:?} max_ms={max:?} trace={}", started.elapsed().as_secs_f64(), samples.len(), trace.display());
        assert_eq!(
            failures, 0,
            "scan/cache failure evidence saved before verdict"
        );
        assert_eq!(failed, 0, "open PR readbacks must all succeed");
        if seconds >= 3600 {
            assert!(
                !samples.is_empty(),
                "full-hour run must observe open PR stages"
            );
            assert!(
                p95.is_some_and(|value| value < 3000.0),
                "open PR p95={p95:?} ms"
            );
        }
    }
}
