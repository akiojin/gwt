use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use gwt_core::{
    github_budget::{BudgetLedger, ThrottlePolicy},
    github_quota::GitHubQuota,
    paths::gwt_cache_dir,
    process_console::{capture_gh_blocking, SpawnOptions},
    repo_hash::{compute_repo_hash, RepoHash},
    timestamp::UtcTimestamp,
};
use gwt_github::{
    cache::write_atomic,
    client::{CommentId, CommentSnapshot, IssueSnapshot},
    Cache, IssueNumber, IssueState, UpdatedAt,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::scheduler_worker::LaunchEvidenceError;

const DETACHED_REPO_CACHE_DIR: &str = "__detached__";
const ISSUE_CACHE_REFRESH_META_FILE: &str = "refresh-meta.json";
#[cfg(test)]
const ISSUE_CACHE_REFRESH_LIMIT: &str = "1000";
pub const ISSUE_CACHE_TTL: Duration = Duration::from_secs(15 * 60);

/// Repository-wide label metadata shared by Settings and Kanban cards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryLabel {
    pub name: String,
    pub color: String,
}

#[derive(Debug, Default)]
pub struct RepositoryLabelsSnapshot {
    pub labels: Vec<RepositoryLabel>,
    pub loaded: bool,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct RepositoryLabelsCache {
    repository: String,
    labels: Vec<RepositoryLabel>,
}

// Recheck the file after entering the worker lane so concurrent first opens
// share the persisted catalog instead of duplicating the remote read.
/// Held while GitHub is asked, so there is one for each repository.
static REPOSITORY_LABELS: gwt_core::per_key::PerKey<PathBuf, ()> =
    gwt_core::per_key::PerKey::new(64);

pub fn load_repository_labels(repo_path: &Path, refresh: bool) -> RepositoryLabelsSnapshot {
    let repo_root = gh_repo_cwd(repo_path);
    let configured = gwt_core::repo_hash::configured_origin_url(&repo_root).and_then(|origin| {
        crate::scheduler_worker::parse_github_remote_url(&format!(
            "https://{}",
            gwt_core::repo_hash::normalize_origin_url(&origin)
        ))
    });
    let (owner, repo) = match configured
        .map(Ok)
        .unwrap_or_else(|| crate::scheduler_worker::github_remote_owner_and_repo(&repo_root))
    {
        Ok(repository) => repository,
        Err(error) => {
            return RepositoryLabelsSnapshot {
                error: Some(format!(
                    "Repository labels require a GitHub repository: {error}"
                )),
                ..Default::default()
            };
        }
    };
    let repository = format!("{owner}/{repo}").to_ascii_lowercase();
    let cache_root = issue_cache_root_for_repo_slug(&owner, &repo);
    load_repository_labels_with(&cache_root, &repository, refresh, |path| {
        run_gh_issue_command(
            &repo_root,
            &["api", path, "--hostname", "github.com", "--include"],
            "gh api repository labels",
        )
    })
}

fn valid_repository_labels(labels: &[RepositoryLabel]) -> bool {
    labels.iter().all(|label| {
        !label.name.trim().is_empty()
            && label.color.len() == 6
            && label.color.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

fn load_repository_labels_with(
    cache_root: &Path,
    repository: &str,
    refresh: bool,
    fetch: impl FnMut(&str) -> Result<String, String>,
) -> RepositoryLabelsSnapshot {
    let labels = REPOSITORY_LABELS.of(&cache_root.to_path_buf());
    let _guard = labels
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = cache_root.join("repository-labels.json");
    let cached = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<RepositoryLabelsCache>(&bytes).ok())
        .filter(|cached| cached.repository == repository && valid_repository_labels(&cached.labels))
        .map(|cached| cached.labels);
    if !refresh {
        if let Some(labels) = cached.as_ref() {
            return RepositoryLabelsSnapshot {
                labels: labels.clone(),
                loaded: true,
                error: None,
            };
        }
    }
    let result = (|| {
        let pages = gwt_git::gh_rest::read_complete_pages_with(
            &format!("repos/{repository}/labels"),
            fetch,
        )?;
        let mut labels: Vec<RepositoryLabel> = serde_json::from_value(Value::Array(pages.rows))
            .map_err(|error| format!("Invalid repository labels: {error}"))?;
        if !valid_repository_labels(&labels) {
            return Err("Invalid repository label name or color.".into());
        }
        labels.sort_by_cached_key(|label| label.name.to_lowercase());
        let cached = RepositoryLabelsCache {
            repository: repository.to_string(),
            labels,
        };
        fs::create_dir_all(cache_root).map_err(|error| error.to_string())?;
        write_atomic(
            &path,
            &serde_json::to_vec(&cached).map_err(|error| error.to_string())?,
        )
        .map_err(|error| format!("Cannot cache repository labels: {error}"))?;
        Ok(cached.labels)
    })();
    match result {
        Ok(labels) => RepositoryLabelsSnapshot {
            labels,
            loaded: true,
            error: None,
        },
        Err(error) => RepositoryLabelsSnapshot {
            loaded: cached.is_some(),
            labels: cached.unwrap_or_default(),
            error: Some(error),
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IssueCacheRefreshMeta {
    last_full_refresh: String,
    ttl_minutes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueCacheSourceFingerprint {
    pub fingerprint: String,
    pub document_count: usize,
    pub cache_refresh_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueCacheSyncOutcome {
    pub refreshed: bool,
    pub source_changed: bool,
    pub before: Option<IssueCacheSourceFingerprint>,
    pub after: Option<IssueCacheSourceFingerprint>,
}

/// Issue #4087 AC-1: the full-refresh cadence of one Issue cache, projected
/// for `issue.monitor.status`. A stopped refresh used to be visible only as
/// Issues that never arrived; this states it directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueCacheRefreshStatus {
    /// `refresh-meta.json`'s stamp, or `None` when no full refresh completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_full_refresh: Option<String>,
    pub ttl_minutes: u64,
    /// True when the next consumer would run a full refresh.
    pub stale: bool,
    /// Seconds elapsed past the TTL deadline; `None` when not stale or when
    /// no refresh ever completed (there is no deadline to measure from).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_by_secs: Option<u64>,
}

#[derive(Debug)]
struct IssueCacheSourceDocument {
    number: u64,
    title: String,
    body: String,
    state: String,
    labels: Vec<String>,
}

pub fn issue_cache_base_root() -> PathBuf {
    gwt_cache_dir().join("issues")
}

pub fn detached_issue_cache_root() -> PathBuf {
    issue_cache_base_root().join(DETACHED_REPO_CACHE_DIR)
}

pub fn issue_cache_root_for_repo_hash(repo_hash: &RepoHash) -> PathBuf {
    issue_cache_base_root().join(repo_hash.as_str())
}

pub fn issue_cache_root_for_repo_slug(owner: &str, repo: &str) -> PathBuf {
    let remote = format!("https://github.com/{owner}/{repo}.git");
    issue_cache_root_for_repo_hash(&compute_repo_hash(&remote))
}

pub fn issue_cache_root_for_repo_path(repo_path: &Path) -> Option<PathBuf> {
    crate::index_worker::detect_repo_hash(repo_path)
        .map(|repo_hash| issue_cache_root_for_repo_hash(&repo_hash))
}

pub fn issue_cache_root_for_repo_path_or_detached(repo_path: &Path) -> PathBuf {
    issue_cache_root_for_repo_path(repo_path).unwrap_or_else(detached_issue_cache_root)
}

/// SPEC-2359 Phase W-11 (US-58 / FR-344): read a cached Issue/SPEC title for
/// the linked-issue display fallback used by Agent window titles. Returns the
/// trimmed `title` from `<cache_root>/<issue_number>/meta.json`, or `None`
/// when the cache entry is missing, unreadable, or has an empty title.
pub fn load_issue_title_from_cache(cache_root: &Path, issue_number: u64) -> Option<String> {
    title_and_labels_in_cache(cache_root, issue_number).map(|(title, _)| title)
}

/// The same with the names of its labels.
pub(crate) fn title_and_labels_in_cache(
    cache_root: &Path,
    issue_number: u64,
) -> Option<(String, Vec<String>)> {
    let path = cache_root.join(issue_number.to_string()).join("meta.json");
    let bytes = fs::read(&path).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let title = value.get("title")?.as_str()?.trim();
    let labels = value.get("labels").and_then(Value::as_array);
    let labels = labels.into_iter().flatten().filter_map(Value::as_str);
    (!title.is_empty()).then(|| (title.to_string(), labels.map(str::to_string).collect()))
}

/// Whether `issue_number` is OPEN according to `<cache_root>/<n>/meta.json`.
///
/// `None` means the cache cannot answer — no entry, unreadable, or an
/// unrecognized `state`. Callers that use this to decide whether to *surface*
/// an Issue (Issue #4542's denial advisory) must treat `None` as "do not
/// surface": the cache is the only local source of Issue state, and reaching
/// GitHub to settle it is not available on a latency-bound path.
pub fn issue_is_open_in_cache(cache_root: &Path, issue_number: u64) -> Option<bool> {
    let path = cache_root.join(issue_number.to_string()).join("meta.json");
    let bytes = fs::read(&path).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    match value.get("state")?.as_str()?.trim() {
        "open" => Some(true),
        "closed" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    static ISSUE_SOURCE_FINGERPRINT_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_issue_source_fingerprint_scans() -> usize {
    ISSUE_SOURCE_FINGERPRINT_SCANS.with(|scans| scans.replace(0))
}

pub fn issue_cache_source_fingerprint(
    cache_root: &Path,
) -> Result<Option<IssueCacheSourceFingerprint>, String> {
    if !cache_root.is_dir() {
        return Ok(None);
    }

    #[cfg(test)]
    ISSUE_SOURCE_FINGERPRINT_SCANS.with(|scans| scans.set(scans.get() + 1));
    let mut docs = Vec::new();
    let entries = fs::read_dir(cache_root).map_err(|err| err.to_string())?;
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let Ok(number) = name.parse::<u64>() else {
            continue;
        };
        let issue_dir = entry.path();
        let meta_path = issue_dir.join("meta.json");
        if !meta_path.is_file() {
            continue;
        }
        let meta_bytes = match fs::read(&meta_path) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        let meta: Value = match serde_json::from_slice(&meta_bytes) {
            Ok(value) => value,
            Err(_) => continue,
        };
        // Match Python Path.read_text's universal-newline decoding before
        // truncation; otherwise a successful index of a CRLF body looks stale.
        let body = fs::read_to_string(issue_dir.join("body.md"))
            .unwrap_or_default()
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let mut labels = match meta.get("labels") {
            Some(Value::String(label)) => vec![label.clone()],
            Some(Value::Array(values)) => values
                .iter()
                .filter_map(|value| value.as_str().map(ToOwned::to_owned))
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        labels.sort();
        docs.push(IssueCacheSourceDocument {
            number,
            title: meta
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            body: body.chars().take(2000).collect(),
            state: meta
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            labels,
        });
    }

    docs.sort_by_key(|doc| doc.number);
    let document_count = docs.len();
    let canonical = docs
        .into_iter()
        .map(|doc| {
            let mut map = BTreeMap::new();
            map.insert("body", Value::String(doc.body));
            map.insert(
                "labels",
                Value::Array(doc.labels.into_iter().map(Value::String).collect()),
            );
            map.insert("number", Value::Number(doc.number.into()));
            map.insert("state", Value::String(doc.state));
            map.insert("title", Value::String(doc.title));
            map
        })
        .collect::<Vec<_>>();
    let bytes = serde_json::to_vec(&canonical).map_err(|err| err.to_string())?;
    let digest = Sha256::digest(&bytes);
    let fingerprint = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(Some(IssueCacheSourceFingerprint {
        fingerprint,
        document_count,
        cache_refresh_at: read_issue_cache_refresh_meta(cache_root)
            .map(|meta| meta.last_full_refresh),
    }))
}

pub fn issue_cache_source_changed(
    before: &Option<IssueCacheSourceFingerprint>,
    after: &Option<IssueCacheSourceFingerprint>,
) -> bool {
    before.as_ref().map(|value| &value.fingerprint)
        != after.as_ref().map(|value| &value.fingerprint)
}

pub fn sync_issue_cache_from_remote_if_missing(
    repo_path: &Path,
    cache_root: &Path,
) -> Result<(), String> {
    if issue_cache_has_entries(cache_root) {
        return Ok(());
    }
    if issue_cache_root_for_repo_path(repo_path).is_none() {
        return Ok(());
    }

    sync_issue_cache_from_remote(repo_path, cache_root)
}

pub fn sync_issue_cache_from_remote_if_stale(
    repo_path: &Path,
    cache_root: &Path,
    ttl: Duration,
) -> Result<bool, String> {
    if issue_cache_root_for_repo_path(repo_path).is_none() {
        return Ok(false);
    }
    if !issue_cache_refresh_is_stale(cache_root, ttl) {
        return Ok(false);
    }
    // Background retries share the Monitor's acquired pages. A failed full
    // refresh leaves its marker stale, but its successful pages remain usable.
    sync_issue_cache_from_remote_with_reuse(repo_path, cache_root, true)?;
    Ok(true)
}

pub fn sync_issue_cache_from_remote_if_stale_with_fingerprint(
    repo_path: &Path,
    cache_root: &Path,
    ttl: Duration,
) -> Result<IssueCacheSyncOutcome, String> {
    let before = issue_cache_source_fingerprint(cache_root)?;
    let refreshed = sync_issue_cache_from_remote_if_stale(repo_path, cache_root, ttl)?;
    let after = issue_cache_source_fingerprint(cache_root)?;
    Ok(IssueCacheSyncOutcome {
        refreshed,
        source_changed: refreshed && issue_cache_source_changed(&before, &after),
        before,
        after,
    })
}

pub fn sync_issue_cache_from_remote_with_fingerprint(
    repo_path: &Path,
    cache_root: &Path,
) -> Result<IssueCacheSyncOutcome, String> {
    let before = issue_cache_source_fingerprint(cache_root)?;
    sync_issue_cache_from_remote(repo_path, cache_root)?;
    let after = issue_cache_source_fingerprint(cache_root)?;
    Ok(IssueCacheSyncOutcome {
        refreshed: true,
        source_changed: issue_cache_source_changed(&before, &after),
        before,
        after,
    })
}

pub fn sync_issue_cache_from_remote(repo_path: &Path, cache_root: &Path) -> Result<(), String> {
    sync_issue_cache_from_remote_with_reuse(repo_path, cache_root, false)
}

fn sync_issue_cache_from_remote_with_reuse(
    repo_path: &Path,
    cache_root: &Path,
    reuse_pages: bool,
) -> Result<(), String> {
    sync_issue_cache_from_remote_with_page_cache(
        repo_path,
        cache_root,
        &mut std::thread::sleep,
        reuse_pages,
    )
    .map_err(|error| {
        // Issue #4087 AC-2: every full-refresh caller used to downgrade this
        // to a log line, so a refresh that had stopped for hours was only
        // discoverable through the Issues it failed to deliver.
        gwt_core::error_ledger::record_fail_open(
            gwt_core::error_ledger::ErrorKind::CacheRefreshFailure,
            format!("issue cache full refresh: {error}"),
            gwt_core::error_ledger::ErrorTarget {
                project_root: Some(repo_path.display().to_string()),
                ..gwt_core::error_ledger::ErrorTarget::default()
            },
        );
        error
    })
}

/// [`sync_issue_cache_from_remote`] with the pacing wait injected.
///
/// Issue #3928 AC-3: the full resync used to be one `gh issue list` plus one
/// `gh issue view` per SPEC Issue, fired back to back — gwt's largest GraphQL
/// burst and the one that tripped the secondary limit right after a restart.
/// Two things keep it under the per-minute burst limit now:
///
/// - a SPEC whose cached generation (`updated_at`) still matches the live list
///   is not viewed again, so a warm cache costs the general and queue label
///   REST lists without any SPEC views;
/// - every remaining view first asks the machine-local ledger how long to wait
///   for the shared window to free ([`BudgetLedger::burst_wait`]), so the
///   resync shares the budget with the Monitor scan instead of adding to it.
///
/// Progress is persisted per entry, so a resync cut short by a refusal resumes
/// from where it stopped once the backoff window ends.
#[cfg(test)]
pub fn sync_issue_cache_from_remote_with_wait(
    repo_path: &Path,
    cache_root: &Path,
    wait: &mut dyn FnMut(Duration),
) -> Result<(), String> {
    sync_issue_cache_from_remote_with_page_cache(repo_path, cache_root, wait, false)
}

/// Scan-owned retries reuse general pages without extending their freshness.
/// Explicit refreshes retain the live path above; queue pages always stay live.
pub fn sync_issue_cache_from_remote_for_monitor(
    repo_path: &Path,
    cache_root: &Path,
) -> Result<(), String> {
    sync_issue_cache_from_remote_with_page_cache(
        repo_path,
        cache_root,
        &mut std::thread::sleep,
        true,
    )
    .map_err(|error| {
        // The scan has a live list and can continue after this optional
        // refresh exhausts its budget. Its outer outcome records degradation;
        // an actual scan abort still records its own failure.
        if !crate::scheduler_worker::is_readback_budget_deferral(&error) {
            gwt_core::error_ledger::record_fail_open(
                gwt_core::error_ledger::ErrorKind::CacheRefreshFailure,
                format!("issue cache full refresh: {error}"),
                gwt_core::error_ledger::ErrorTarget {
                    project_root: Some(repo_path.display().to_string()),
                    ..gwt_core::error_ledger::ErrorTarget::default()
                },
            );
        }
        error
    })
}

fn sync_issue_cache_from_remote_with_page_cache(
    repo_path: &Path,
    cache_root: &Path,
    wait: &mut dyn FnMut(Duration),
    reuse_pages: bool,
) -> Result<(), String> {
    gwt_core::operation_deadline::ensure_remaining("Issue cache refresh")
        .map_err(|error| error.to_string())?;
    let _sync_time = crate::perf::path_budget::OperationTimer::start(
        crate::perf::path_budget::GITHUB_SYNC_OPERATION,
    );
    let (snapshots, fetched_at) = fetch_issue_list_snapshots(
        repo_path,
        reuse_pages
            .then(|| cache_root.join("refresh-list-pages"))
            .as_deref(),
    )?;
    fs::create_dir_all(cache_root).map_err(|err| err.to_string())?;
    let cache = Cache::new(cache_root.to_path_buf());
    let ledger = BudgetLedger::global();
    let policy = ThrottlePolicy::current();
    // Issue #8121: most listed Issues are unchanged. Decide that from the
    // metadata file and the shared summary list, without opening the body,
    // the comments, or the SPEC sections of every Issue on every scan.
    let cached_bodies = cache.list_summaries().map_err(|err| err.to_string())?;
    let cached_bodies = cached_bodies
        .iter()
        .map(|summary| (summary.number, summary.body.as_str()))
        .collect::<BTreeMap<_, _>>();
    // A row another process keeps rewriting must not cost the others theirs.
    // It is reported at the end, so the freshness mark still does not move.
    let mut contested = None;
    let closed_here = cache
        .close_intake_records()
        .into_iter()
        .map(|record| record.number)
        .collect::<BTreeSet<_>>();
    'listed: for listed_snapshot in &snapshots {
        gwt_core::operation_deadline::ensure_remaining("Issue cache entry")
            .map_err(|error| error.to_string())?;
        if listed_snapshot.state == IssueState::Closed && !is_spec_issue(listed_snapshot) {
            if !release_closed_issue(&cache, listed_snapshot, &closed_here)? {
                contested.get_or_insert_with(|| {
                    format!(
                        "cached Issue #{} changed during refresh",
                        listed_snapshot.number.0
                    )
                });
            }
            continue;
        }
        if listed_snapshot_needs_no_write(&cache, &cached_bodies, listed_snapshot, reuse_pages) {
            continue;
        }
        for _ in 0..CONTESTED_WRITE_ATTEMPTS {
            // A targeted read may be newer than a page retained by a failed scan,
            // and so may the note of an Issue closed since, which is no whole
            // entry. Bind the comparison to this generation so a concurrent
            // writer wins.
            let generation = cache
                .current_generation(listed_snapshot.number)
                .map_err(|error| error.to_string())?;
            let cached = cache.load_entry(listed_snapshot.number);
            if cache.load_meta(listed_snapshot.number).is_some_and(|meta| {
                UtcTimestamp::parse_from_rfc3339(&meta.updated_at)
                    .ok()
                    .zip(UtcTimestamp::parse_from_rfc3339(&listed_snapshot.updated_at.0).ok())
                    .is_some_and(|(cached, listed)| cached > listed)
            }) {
                continue 'listed;
            }
            let snapshot = if is_spec_issue(listed_snapshot) {
                if cached.is_some_and(|entry| {
                    entry.snapshot.updated_at == listed_snapshot.updated_at
                        && entry.snapshot.author_login.is_some()
                }) {
                    continue 'listed;
                }
                if let Some(delay) =
                    ledger.burst_wait(GitHubQuota::GraphQl, &policy, UtcTimestamp::now())
                {
                    if gwt_core::operation_deadline::ensure_remaining("issue cache pacing")
                        .map_err(|error| error.to_string())?
                        .is_some_and(|deadline| {
                            delay >= deadline.saturating_duration_since(std::time::Instant::now())
                        })
                    {
                        return Err("operation deadline expired during issue cache pacing".into());
                    }
                    wait(delay);
                    gwt_core::operation_deadline::ensure_remaining("Issue cache quota wait")
                        .map_err(|error| error.to_string())?;
                }
                fetch_issue_snapshot(repo_path, listed_snapshot.number)?
            } else {
                // The listing carries no comments. That says nothing about them,
                // so the ones a targeted read left here stay: a starting agent
                // reads the history of its Issue from this cache.
                let mut snapshot = listed_snapshot.clone();
                snapshot.comments = cached
                    .as_ref()
                    .map(|entry| entry.snapshot.comments.clone())
                    .unwrap_or_default();
                if reuse_pages
                    && generation.is_some()
                    && cached.is_some_and(|entry| entry.snapshot == snapshot)
                {
                    // The monitor may revisit the same page. An identical plain
                    // Issue needs no new generation or durable writes. The queue
                    // census and the original page freshness still apply below.
                    continue 'listed;
                }
                snapshot
            };
            if cache
                .write_snapshot_if_generation(&snapshot, generation.as_ref())
                .map_err(|err| format!("write issue cache: {err}"))?
                .is_some()
            {
                continue 'listed;
            }
        }
        contested.get_or_insert_with(|| {
            format!(
                "cached Issue #{} changed during refresh",
                listed_snapshot.number.0
            )
        });
    }
    // The complete queue census also synchronizes cached membership, including
    // generation-matched SPECs skipped above. Queue rows are open by contract.
    // Do this before freshness advances, even for an empty list.
    let queued_numbers = snapshots
        .iter()
        .filter(|snapshot| {
            snapshot.state == IssueState::Open
                && snapshot
                    .labels
                    .iter()
                    .any(|label| label.eq_ignore_ascii_case("gwt-queued"))
        })
        .map(|snapshot| snapshot.number)
        .collect::<BTreeSet<_>>();
    // The census reads state and labels only, so the summary list suffices.
    'queued: for entry in cache
        .list_summaries()
        .map_err(|err| err.to_string())?
        .iter()
    {
        let number = IssueNumber(entry.number);
        let queued = queued_numbers.contains(&number);
        let queue_labeled = entry
            .labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case("gwt-queued"));
        if queued {
            if entry.state == IssueState::Open && queue_labeled {
                continue;
            }
        } else if entry.state != IssueState::Open || !queue_labeled {
            continue;
        }
        for _ in 0..CONTESTED_WRITE_ATTEMPTS {
            // Read generation before reloading the entry. A writer between either
            // read and the conditional write must never lose its other labels.
            let generation = cache
                .current_generation(number)
                .map_err(|err| err.to_string())?;
            let mut snapshot = cache
                .load_entry(number)
                .ok_or_else(|| {
                    format!("read cached queue membership #{number}", number = number.0)
                })?
                .snapshot;
            let queue_labeled = snapshot
                .labels
                .iter()
                .any(|label| label.eq_ignore_ascii_case("gwt-queued"));
            if queued {
                if snapshot.state == IssueState::Open && queue_labeled {
                    continue 'queued;
                }
                snapshot.state = IssueState::Open;
                if !queue_labeled {
                    snapshot.labels.push("gwt-queued".into());
                }
            } else {
                if snapshot.state != IssueState::Open || !queue_labeled {
                    continue 'queued;
                }
                snapshot
                    .labels
                    .retain(|label| !label.eq_ignore_ascii_case("gwt-queued"));
            }
            if cache
                .write_snapshot_if_generation(&snapshot, generation.as_ref())
                .map_err(|err| {
                    format!(
                        "write cached queue membership #{number}: {err}",
                        number = number.0
                    )
                })?
                .is_some()
            {
                continue 'queued;
            }
        }
        contested.get_or_insert_with(|| {
            format!(
                "cached queue membership #{number} changed during refresh",
                number = number.0
            )
        });
    }
    if let Some(error) = contested {
        return Err(error);
    }
    write_issue_cache_refresh_meta_at(cache_root, ISSUE_CACHE_TTL, fetched_at)?;
    Ok(())
}

/// How often one row is read again after another process wrote it meanwhile.
pub(crate) const CONTESTED_WRITE_ATTEMPTS: usize = 3;

/// SPEC semantic-search-infrastructure FR-435 / FR-448: a closed Issue does not
/// stay in the cache. What GitHub lists as closed is kept as a note, enough to
/// tell it from an Issue nobody knows. `false` when other writers kept
/// changing it.
///
/// Two full copies stay for now. One was read within the TTL, so whoever reads
/// the Issue again costs no request. The other was closed before this cache
/// noted closes (`closed_here`): it is left as it is until GitHub changes it.
fn release_closed_issue(
    cache: &Cache,
    listed: &IssueSnapshot,
    closed_here: &BTreeSet<u64>,
) -> Result<bool, String> {
    let revision = |value: &str| UtcTimestamp::parse_from_rfc3339(value).ok();
    for _ in 0..CONTESTED_WRITE_ATTEMPTS {
        let generation = cache
            .current_generation(listed.number)
            .map_err(|error| error.to_string())?;
        if let Some(meta) = cache.load_meta(listed.number) {
            if revision(&meta.updated_at)
                .zip(revision(&listed.updated_at.0))
                .is_some_and(|(cached, listed)| cached > listed)
            {
                return Ok(true);
            }
            if meta.state == "closed" && meta.updated_at == listed.updated_at.0 {
                let stays = if meta.released {
                    meta.title == listed.title && meta.labels == listed.labels
                } else {
                    !closed_here.contains(&listed.number.0)
                        || matches!(
                            cache
                                .load_validated_entry(listed.number, ISSUE_CACHE_TTL)
                                .map_err(|error| error.to_string())?,
                            gwt_github::ValidatedCacheEntry::Fresh(_)
                        )
                };
                if stays {
                    return Ok(true);
                }
            }
        }
        let note = IssueSnapshot {
            body: closed_issue_note(&listed.body, listed.number.0),
            comments: Vec::new(),
            ..listed.clone()
        };
        if cache
            .release_closed_if_generation(&note, generation.as_ref())
            .map_err(|error| format!("write issue cache: {error}"))?
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The lines gwt still answers from once an Issue is closed: the SPEC it
/// belongs to, the criteria it took on, and what it was ordered with. Written
/// anew from what was read, so nothing else of the text is kept.
fn closed_issue_note(body: &str, number: u64) -> String {
    let mut lines = Vec::new();
    if let Some(spec) = crate::knowledge_bridge::parent_spec_from_body(body) {
        lines.push(format!("## Related SPECs\n\n- #{spec}\n"));
    }
    for (path, criteria) in crate::spec_assignments::spec_claims(body) {
        let criteria = criteria.into_iter().collect::<Vec<_>>().join(", ");
        lines.push(format!("Spec: {path} {criteria}"));
    }
    let order = crate::scheduler::parse_scheduler_dependencies(body, number);
    for (name, numbers) in [
        ("Blocked-by", order.blocked_by),
        ("Bundle-with", order.bundle_with),
    ] {
        if !numbers.is_empty() {
            let numbers = numbers.iter().map(|number| format!("#{number}"));
            lines.push(format!("{name}: {}", numbers.collect::<Vec<_>>().join(" ")));
        }
    }
    lines.join("\n")
}

/// Whether the refresh loop would leave this listed Issue untouched. Every
/// `true` mirrors one of the loop's own `continue` decisions; `false` falls
/// through to the full read, so an unreadable or racing entry stays correct.
fn listed_snapshot_needs_no_write(
    cache: &Cache,
    cached_bodies: &BTreeMap<u64, &str>,
    listed: &IssueSnapshot,
    reuse_pages: bool,
) -> bool {
    let Some(cached_body) = cached_bodies.get(&listed.number.0) else {
        return false;
    };
    let Some(meta) = cache.load_meta(listed.number).filter(|meta| !meta.released) else {
        return false;
    };
    if UtcTimestamp::parse_from_rfc3339(&meta.updated_at)
        .ok()
        .zip(UtcTimestamp::parse_from_rfc3339(&listed.updated_at.0).ok())
        .is_some_and(|(cached, listed)| cached > listed)
    {
        return true;
    }
    if meta.updated_at != listed.updated_at.0 {
        return false;
    }
    if is_spec_issue(listed) {
        return meta.author_login.is_some();
    }
    reuse_pages
        && meta.generation.is_some()
        && meta.number == listed.number.0
        && meta.author_login == listed.author_login
        && meta.title == listed.title
        && meta.labels == listed.labels
        && (meta.state == "closed") == (listed.state == IssueState::Closed)
        && *cached_body == listed.body
}

/// Refresh exactly one Issue snapshot, including comments required by
/// comment-resident SPEC sections. This deliberately leaves the full-cache
/// freshness marker untouched because no repository-wide enumeration occurred.
pub fn refresh_issue_cache_entry_from_remote(
    repo_path: &Path,
    cache_root: &Path,
    number: IssueNumber,
) -> Result<(), String> {
    let snapshot = fetch_issue_snapshot(repo_path, number)?;
    let cache = Cache::new(cache_root.to_path_buf());
    cache
        .write_snapshot(&snapshot)
        .map_err(|error| format!("write issue cache #{number}: {error}", number = number.0))?;
    cache.load_entry(number).ok_or_else(|| {
        format!(
            "parse issue cache #{number} after targeted refresh",
            number = number.0
        )
    })?;
    Ok(())
}

fn gh_repo_cwd(repo_path: &Path) -> PathBuf {
    crate::index_worker::resolve_project_index_repo_root(repo_path)
        .unwrap_or_else(|| repo_path.to_path_buf())
}

/// What a kept answer belongs to: the checkout, and the repository it reads.
fn gh_repo_scope(cwd: &Path) -> String {
    let checkout = cwd.to_string_lossy();
    match gwt_git::pr_status::origin_github_repository(cwd) {
        Some(repository) => format!("{checkout}\n{repository}"),
        None => checkout.into_owned(),
    }
}

/// Whether the indexed Issue source contains any document, without reading body payloads.
/// Match the fingerprint reader's admission rules so a UUID cannot bypass its empty-source guard.
pub(crate) fn issue_cache_has_source_documents(cache_root: &Path) -> Result<bool, String> {
    if !cache_root.is_dir() {
        return Ok(false);
    }
    for entry in fs::read_dir(cache_root)
        .map_err(|error| error.to_string())?
        .flatten()
    {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir())
            || !entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.parse::<u64>().is_ok())
        {
            continue;
        }
        let meta = entry.path().join("meta.json");
        if meta.is_file()
            && fs::read(meta)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn issue_cache_has_entries(cache_root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(cache_root) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .file_type()
            .map(|file_type| file_type.is_dir())
            .unwrap_or(false)
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.parse::<u64>().is_ok())
    })
}

/// Section-managed Issues require the full comment snapshot.
fn is_spec_issue(snapshot: &IssueSnapshot) -> bool {
    gwt_github::body::is_spec_body(&snapshot.body)
}

fn gh_executable() -> std::ffi::OsString {
    if let Some(path) = gwt_core::env::var_os("GWT_TEST_GH") {
        return path;
    }
    std::ffi::OsString::from("gh")
}

fn issue_cache_refresh_meta_path(cache_root: &Path) -> PathBuf {
    cache_root.join(ISSUE_CACHE_REFRESH_META_FILE)
}

fn read_issue_cache_refresh_meta(cache_root: &Path) -> Option<IssueCacheRefreshMeta> {
    let path = issue_cache_refresh_meta_path(cache_root);
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
fn write_issue_cache_refresh_meta(cache_root: &Path, ttl: Duration) -> Result<(), String> {
    write_issue_cache_refresh_meta_at(cache_root, ttl, gwt_core::timestamp::UtcTimestamp::now())
}

fn write_issue_cache_refresh_meta_at(
    cache_root: &Path,
    ttl: Duration,
    fetched_at: UtcTimestamp,
) -> Result<(), String> {
    fs::create_dir_all(cache_root).map_err(|err| err.to_string())?;
    let ttl_minutes = std::cmp::max(1, ttl.as_secs() / 60);
    let payload = IssueCacheRefreshMeta {
        last_full_refresh: fetched_at.to_rfc3339(),
        ttl_minutes,
    };
    let bytes = serde_json::to_vec_pretty(&payload).map_err(|err| err.to_string())?;
    write_atomic(&issue_cache_refresh_meta_path(cache_root), &bytes).map_err(|err| err.to_string())
}

pub(crate) fn issue_cache_refresh_is_stale(cache_root: &Path, ttl: Duration) -> bool {
    issue_cache_refresh_status(cache_root, ttl, gwt_core::timestamp::UtcTimestamp::now()).stale
}

/// Issue #4087 AC-1: the full-refresh cadence of `cache_root` at `now`. The
/// staleness decision every refresh caller makes and the projection the PM
/// reads are the same computation, so they cannot disagree.
pub fn issue_cache_refresh_status(
    cache_root: &Path,
    ttl: Duration,
    now: UtcTimestamp,
) -> IssueCacheRefreshStatus {
    let ttl_minutes = std::cmp::max(1, ttl.as_secs() / 60);
    let meta = read_issue_cache_refresh_meta(cache_root);
    let last_full_refresh = meta.as_ref().map(|meta| meta.last_full_refresh.clone());
    let deadline = meta
        .as_ref()
        .and_then(|meta| UtcTimestamp::parse_from_rfc3339(&meta.last_full_refresh).ok())
        .map(|last| last + time::Duration::try_from(ttl).unwrap_or(time::Duration::ZERO));
    let stale_by_secs = deadline.and_then(|deadline| {
        Duration::try_from(now.signed_duration_since(deadline))
            .ok()
            .map(|overrun| overrun.as_secs())
    });
    let stale =
        !issue_cache_has_entries(cache_root) || deadline.is_none() || stale_by_secs.is_some();
    IssueCacheRefreshStatus {
        last_full_refresh,
        ttl_minutes,
        stale,
        stale_by_secs,
    }
}

/// Run one `gh` read for the Issue cache under the shared GitHub quota gate.
///
/// This module owns quota accounting and reconciliation (Issue #3604).
/// The capture helper applies the ambient deadline to reads and quota probes
/// without counting the same call twice.
fn run_gh_issue_command(repo_path: &Path, args: &[&str], label: &str) -> Result<String, String> {
    run_gh_issue_command_with_gate(gwt_core::github_quota::global(), repo_path, args, label)
}

fn run_gh_issue_command_with_gate(
    gate: &gwt_core::github_quota::QuotaGate,
    repo_path: &Path,
    args: &[&str],
    label: &str,
) -> Result<String, String> {
    let reply = match args {
        // SPEC #4093 FR-003: a list page that did not change costs nothing.
        ["api", path, "--include"] => gwt_core::github_conditional::read_if_changed(
            &gwt_core::github_conditional::store_dir(),
            &gh_repo_scope(&gh_repo_cwd(repo_path)),
            path,
            |args| run_gh_issue_reply(gate, repo_path, args, label),
        )?,
        _ => run_gh_issue_reply(gate, repo_path, args, label)?,
    };
    if reply.success {
        Ok(reply.stdout)
    } else {
        Err(format!("{label}: {}", reply.stderr))
    }
}

/// One counted `gh` run. `stderr` of a failure is the detail to show.
fn run_gh_issue_reply(
    gate: &gwt_core::github_quota::QuotaGate,
    repo_path: &Path,
    args: &[&str],
    label: &str,
) -> Result<gwt_core::github_conditional::GhReply, String> {
    // Issue #3675 AC-2: deny unsandboxed gh before caller-owned quota
    // accounting, so a refusal never depends on (or pollutes) quota state.
    if let Some(detail) = gwt_core::process_console::unsandboxed_gh_denial(label) {
        return Err(format!("{label}: {detail}"));
    }
    gwt_core::operation_deadline::ensure_remaining(label)
        .map_err(|error| format!("{label}: {error}"))?;
    let now = UtcTimestamp::now();
    // Issue #3928 AC-1: the window another process persisted suppresses this
    // read too, so a restarted GUI cannot re-fire the resync into it.
    let ledger = BudgetLedger::global();
    if let Some(detail) = gwt_core::github_budget::suppressed_spawn_detail(gate, &ledger, args, now)
    {
        return Err(format!("{label}: {detail}"));
    }
    // Keep caller-owned quota accounting (Issue #3891 AC-3); the capture
    // wrapper applies the deadline without counting this spawn again.
    let quota = gwt_core::github_quota::classify_gh_args(args);
    let caller = if label == "gh api queued issues" {
        "issue-cache.queued-issues"
    } else if label == "gh api issues" {
        "issue-cache.refresh"
    } else {
        "issue-cache.issue"
    };
    ledger.record_gh_spawn(
        args,
        &gwt_core::github_budget::spawn_source_for_caller(args, caller),
        now,
    );

    let cwd = gh_repo_cwd(repo_path);
    let output = capture_gh_blocking(
        gh_executable(),
        args,
        // A checkout of a fork has the parent project as another remote, which
        // `gh` would read instead: the numbers there are other Issues.
        gwt_git::pr_status::project_gh_options(label, &cwd),
    )
    .map_err(|err| format!("{label}: {err}"))?;

    if output.success() {
        gate.record_success(quota);
        ledger.clear_block(quota);
        return Ok(gwt_core::github_conditional::GhReply {
            success: true,
            stdout: output.stdout,
            stderr: String::new(),
        });
    }

    let stderr = output.stderr;
    let detail =
        gwt_core::github_budget::observe_refusal(gate, &ledger, args, &stderr, now, || {
            probe_rate_limit_payload(&cwd)
        })
        .unwrap_or_else(|| stderr.trim().to_string());
    Ok(gwt_core::github_conditional::GhReply {
        success: false,
        stdout: output.stdout,
        stderr: detail,
    })
}

/// Ask GitHub for the authoritative reset window. `gh` never prints it, and the
/// `rate_limit` endpoint itself spends no budget.
fn probe_rate_limit_payload(cwd: &Path) -> Option<String> {
    // Issue #3675 AC-2: the probe is a gh spawn too; skip it when the test
    // guard forbids unsandboxed gh (the caller then records a short backoff).
    if gwt_core::process_console::unsandboxed_gh_denial("gh api rate_limit").is_some() {
        return None;
    }
    let output = capture_gh_blocking(
        gh_executable(),
        gwt_core::github_quota::RATE_LIMIT_PROBE_ARGS,
        SpawnOptions::new("gh api rate_limit").current_dir(cwd),
    )
    .ok()?;
    let payload = output.success().then_some(output.stdout)?;
    // Issue #3891: share the fresh primary window with every other process.
    if let Some(snapshot) =
        gwt_core::github_budget::parse_rate_limit_probe_all(&payload, UtcTimestamp::now())
    {
        gwt_core::github_budget::BudgetLedger::global().record_probe(&snapshot);
    }
    Some(payload)
}

/// The bounded general Issue enumeration (SPEC #4093 FR-002), overlaid with
/// the complete REST open queue label collection (#5080 AC-1). Only the label
/// read opts out of the ordinary page cap. Both lists use the `core` budget.
fn fetch_issue_list_snapshots(
    repo_path: &Path,
    page_cache: Option<&Path>,
) -> Result<(Vec<IssueSnapshot>, UtcTimestamp), String> {
    let mut oldest_page = gwt_core::timestamp::UtcTimestamp::now();
    let pages = gwt_git::gh_rest::read_pages_with(
        "repos/{owner}/{repo}/issues?state=all&sort=updated&direction=desc",
        |path| {
            let fetch =
                || run_gh_issue_command(repo_path, &["api", path, "--include"], "gh api issues");
            let Some(cache_dir) = page_cache else {
                return fetch();
            };
            let (fetched_at, stdout) = gwt_git::gh_rest::cached_list_response_at_with(
                cache_dir,
                path,
                gwt_core::timestamp::UtcTimestamp::now(),
                ISSUE_CACHE_TTL.as_secs() as i64,
                fetch,
            )?;
            oldest_page = oldest_page.min(fetched_at);
            Ok(stdout)
        },
    )?;
    let queued = gwt_git::issue::fetch_queued_issue_listing_with("{owner}", "{repo}", |path| {
        run_gh_issue_command(
            repo_path,
            &["api", path, "--include"],
            "gh api queued issues",
        )
    })
    .map_err(|error| error.to_string())?;
    let mut snapshots = issue_list_snapshots(&pages.rows)
        .into_iter()
        .map(|mut snapshot| {
            if snapshot.state == IssueState::Open {
                snapshot
                    .labels
                    .retain(|label| !label.eq_ignore_ascii_case("gwt-queued"));
            }
            (snapshot.number, snapshot)
        })
        .collect::<BTreeMap<_, _>>();
    snapshots.extend(queued.issues.into_iter().map(|issue| {
        let snapshot = IssueSnapshot {
            number: IssueNumber(issue.number),
            author_login: issue.author_login,
            title: issue.title,
            body: issue.body.unwrap_or_default(),
            labels: issue.labels,
            state: parse_issue_state(Some(&issue.state)),
            updated_at: UpdatedAt::new(
                issue
                    .updated_at
                    .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string()),
            ),
            comments: vec![],
        };
        (snapshot.number, snapshot)
    }));
    Ok((snapshots.into_values().collect(), oldest_page))
}

fn fetch_issue_snapshot(repo_path: &Path, number: IssueNumber) -> Result<IssueSnapshot, String> {
    let json = fetch_issue_json(repo_path, number)?;
    refuse_pull_request(&json, number)?;
    parse_issue_snapshot(&json, number)
}

const IS_A_PULL_REQUEST: &str = "is a pull request, not an Issue";

/// Issues and pull requests share their numbers, and `gh issue view` answers
/// for both.
fn refuse_pull_request(json: &str, number: IssueNumber) -> Result<(), String> {
    let fields: Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
    match fields["url"].as_str() {
        Some(url) if url.contains(&format!("/pull/{}", number.0)) => {
            Err(format!("#{} {IS_A_PULL_REQUEST}", number.0))
        }
        _ => Ok(()),
    }
}

pub(crate) fn is_pull_request_refusal(message: &str) -> bool {
    message.contains(IS_A_PULL_REQUEST)
}

pub(crate) fn fetch_monitor_snapshot(
    repo_path: &Path,
    number: IssueNumber,
) -> Result<IssueSnapshot, String> {
    let json = fetch_issue_json(repo_path, number)?;
    let fields: Value = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    // `gh issue view` also answers for a pull request. A merged one is no Issue
    // that anything can wait for.
    if fields["state"].as_str() == Some("MERGED") {
        return Err(format!(
            "could not resolve to an Issue: #{} is a merged pull request",
            number.0
        ));
    }
    if fields["number"].as_u64() != Some(number.0)
        || !matches!(fields["state"].as_str(), Some("OPEN" | "CLOSED"))
        || !fields["updatedAt"].is_string()
        || !fields["labels"].is_array()
        || !fields["title"].is_string()
        || !fields["body"].is_string()
    {
        return Err(format!("incomplete Issue #{}", number.0));
    }
    parse_issue_snapshot(&json, number)
}

fn fetch_issue_json(repo_path: &Path, number: IssueNumber) -> Result<String, String> {
    run_gh_issue_command(
        repo_path,
        &[
            "issue",
            "view",
            &number.0.to_string(),
            "--json",
            "number,title,body,labels,state,updatedAt,author,comments,url",
        ],
        &format!("gh issue view #{number}", number = number.0),
    )
}

/// How long a launch, on its worker, waits to hear that its Issue is still open.
/// On a busy Windows host this took over five seconds, and a refused launch
/// waits for the next scan, about a minute later.
const LAUNCH_READBACK_TIMEOUT: Duration = Duration::from_secs(20);

// api.github.com exposes the same Issue state and revision in REST.
// A transferred issue, a PR or a missing field cannot sponsor a launch.
fn parse_rest_launch_state(
    repository: &str,
    number: u64,
    response: &str,
) -> Result<(IssueState, String), String> {
    let issue: Value = serde_json::from_str(response).map_err(|e| e.to_string())?;
    let expected = format!("https://api.github.com/repos/{repository}");
    if issue["number"].as_u64() != Some(number)
        || issue.get("pull_request").is_some()
        || !issue["repository_url"]
            .as_str()
            .is_some_and(|url| url.eq_ignore_ascii_case(&expected))
    {
        return Err(format!("unconfirmed identity for {repository}#{number}"));
    }
    let state = match issue["state"].as_str() {
        Some("open") => IssueState::Open,
        Some("closed") => IssueState::Closed,
        _ => return Err("unexpected GitHub Issue state".into()),
    };
    let revision = issue["updated_at"]
        .as_str()
        .ok_or("missing Issue revision")?;
    UtcTimestamp::parse_from_rfc3339(revision).map_err(|error| error.to_string())?;
    Ok((state, revision.to_owned()))
}

/// Read only the Issue fields needed for launch admission. Unlike cache
/// ingestion, an absent or unrecognized state is insufficient to confirm Open.
pub(crate) fn fetch_issue_state_for_launch(
    repo_path: &Path,
    number: u64,
) -> Result<(IssueState, String), String> {
    fn parse(response: &str) -> Result<(IssueState, String), String> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct IssueRevision {
            state: String,
            updated_at: String,
        }
        let revision: IssueRevision = serde_json::from_str(response).map_err(|e| e.to_string())?;
        gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&revision.updated_at)
            .map_err(|error| error.to_string())?;
        let state = match revision.state.as_str() {
            "OPEN" => IssueState::Open,
            "CLOSED" => IssueState::Closed,
            _ => return Err("unexpected GitHub Issue state".into()),
        };
        Ok((state, revision.updated_at))
    }

    #[cfg(any(test, feature = "test-gh-guard"))]
    if let Some(response) = gwt_core::test_support::gwt_home_override().and_then(|_| {
        std::fs::read_to_string(issue_launch_readback_fixture_path(repo_path, number)).ok()
    }) {
        return parse(&response);
    }

    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        gwt_core::operation_deadline::now() + LAUNCH_READBACK_TIMEOUT,
    );
    let (owner, repo) = crate::scheduler_worker::github_remote_owner_and_repo(repo_path)
        .map_err(|error| error.to_string())?;
    // github-api-budget FR-5603-2. Share the deadline, refusal gate and
    // accounting. Select once, before spawning, never on an arbitrary error.
    let now = UtcTimestamp::now();
    let status = BudgetLedger::global().snapshot(now);
    let policy = ThrottlePolicy::current();
    let route = status.launch_read_quota(&policy, now);
    let repository = format!("{owner}/{repo}");
    let observed = match route {
        Some(GitHubQuota::Rest) => {
            let path = format!("repos/{repository}/issues/{number}");
            let response = run_gh_issue_command(
                repo_path,
                &["api", "--hostname", "github.com", &path],
                "gh api issue launch state",
            )?;
            parse_rest_launch_state(&repository, number, &response)?
        }
        Some(GitHubQuota::GraphQl) => {
            let response = run_gh_issue_command(
                repo_path,
                &[
                    "issue",
                    "view",
                    &number.to_string(),
                    "--repo",
                    &repository,
                    "--json",
                    "state,updatedAt",
                ],
                "gh issue launch state",
            )?;
            parse(&response)?
        }
        _ => return Err("GitHub launch confirmation paused by request limits".into()),
    };
    if observed.0 == IssueState::Open
        && [GitHubQuota::GraphQl, GitHubQuota::Rest]
            .into_iter()
            .any(|quota| {
                gwt_core::github_budget::throttle_reason(&status, quota, &policy, now).is_some()
            })
    {
        confirm_alternate_revision(repo_path, &repository, number, &observed.1)?;
    }
    Ok(observed)
}

// Both APIs must identify the revision that passed the queue gates when
// either budget is held. A current Open alone cannot replace a missing PR read.
fn confirm_alternate_revision(
    repo_path: &Path,
    repository: &str,
    number: u64,
    updated_at: &str,
) -> Result<(), String> {
    let (owner, repo) = repository.split_once('/').ok_or("invalid repository")?;
    let root = issue_cache_root_for_repo_path(repo_path)
        .unwrap_or_else(|| issue_cache_root_for_repo_slug(owner, repo));
    let set = load_monitor_working_set(&root, repository).ok_or("missing working set")?;
    let row = set.rows.get(&number).ok_or("missing launch evidence")?;
    let prefs = crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(repo_path))
        .map_err(|error| error.to_string())?;
    if !row.confirms_launch(number, updated_at, &prefs, UtcTimestamp::now()) {
        return Err(format!("launch evidence changed for Issue #{number}"));
    }
    Ok(())
}

/// Give owner fixtures a live readback independent of their cached Issue.
#[cfg(any(test, feature = "test-gh-guard"))]
#[doc(hidden)]
pub fn set_issue_launch_readback_fixture(root: &Path, number: u64, response: &str) {
    let path = issue_launch_readback_fixture_path(root, number);
    std::fs::create_dir_all(path.parent().expect("fixture parent")).unwrap();
    std::fs::write(path, response).unwrap();
}

#[cfg(any(test, feature = "test-gh-guard"))]
fn issue_launch_readback_fixture_path(root: &Path, number: u64) -> PathBuf {
    crate::scheduler_prefs_path_for_repo_path(root)
        .with_file_name(format!("fixture-issue-{number}-readback.json"))
}

fn parse_issue_state(value: Option<&str>) -> IssueState {
    match value {
        Some("CLOSED" | "closed") => IssueState::Closed,
        _ => IssueState::Open,
    }
}

fn parse_issue_labels(issue: &Value) -> Vec<String> {
    issue
        .get("labels")
        .and_then(|value| value.as_array())
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| {
                    label
                        .get("name")
                        .and_then(|value| value.as_str())
                        .map(str::to_string)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn parse_comment_id(comment: &Value) -> Option<u64> {
    if let Some(id) = comment
        .get("databaseId")
        .and_then(serde_json::Value::as_u64)
    {
        return Some(id);
    }
    if let Some(id) = comment.get("id").and_then(serde_json::Value::as_u64) {
        return Some(id);
    }
    let url = comment.get("url").and_then(|value| value.as_str())?;
    url.rsplit_once("issuecomment-")
        .and_then(|(_, raw)| raw.parse::<u64>().ok())
}

fn parse_issue_snapshot(json: &str, number: IssueNumber) -> Result<IssueSnapshot, String> {
    let issue: Value = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let actual_number = issue
        .get("number")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| format!("issue #{number} missing number field", number = number.0))?;
    let title = issue
        .get("title")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();
    let body = issue
        .get("body")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();
    let labels = parse_issue_labels(&issue);
    let state = parse_issue_state(issue.get("state").and_then(|value| value.as_str()));
    let issue_updated_at = issue
        .get("updatedAt")
        .and_then(|value| value.as_str())
        .unwrap_or("1970-01-01T00:00:00Z")
        .to_string();
    let comments = issue
        .get("comments")
        .and_then(|value| value.as_array())
        .map(|comments| {
            comments
                .iter()
                .filter_map(|comment| {
                    let id = parse_comment_id(comment)?;
                    let body = comment
                        .get("body")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let updated_at = comment
                        .get("updatedAt")
                        .or_else(|| comment.get("createdAt"))
                        .and_then(|value| value.as_str())
                        .unwrap_or(issue_updated_at.as_str())
                        .to_string();
                    Some(CommentSnapshot {
                        id: CommentId(id),
                        body,
                        updated_at: UpdatedAt::new(updated_at),
                        origin: gwt_github::client::CommentOrigin::from_json(comment),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Ok(IssueSnapshot {
        number: IssueNumber(actual_number),
        author_login: issue
            .pointer("/author/login")
            .and_then(Value::as_str)
            .filter(|login| !login.is_empty())
            .map(str::to_string),
        title,
        body,
        labels,
        state,
        updated_at: UpdatedAt::new(issue_updated_at),
        comments,
    })
}

#[cfg(test)]
fn parse_issue_list_snapshots(json: &str) -> Result<Vec<IssueSnapshot>, String> {
    let raw: Vec<Value> = serde_json::from_str(json).map_err(|err| err.to_string())?;
    Ok(issue_list_snapshots(&raw))
}

fn issue_list_snapshots(rows: &[Value]) -> Vec<IssueSnapshot> {
    gwt_git::gh_rest::parse_issue_rows(rows)
        .into_iter()
        .map(|row| IssueSnapshot {
            number: IssueNumber(row.number),
            author_login: row.author_login,
            title: row.title,
            body: row.body.unwrap_or_default(),
            labels: row.labels,
            state: parse_issue_state(Some(row.state.as_str())),
            updated_at: UpdatedAt::new(
                row.updated_at
                    .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string()),
            ),
            comments: vec![],
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Issue #8651 PR 2 (FR-8651-5..11): the Issues working set.
//
// The scheduler's background reader keeps the Issues that launch decisions
// need, read by change rather than by total count, apart from the search
// cache. Its only shared state is one generation-numbered file replaced by
// rename, so a reader never observes a half-written version.
// ---------------------------------------------------------------------------

/// How far each pass reaches back before its cursor, absorbing clock skew
/// between GitHub's `updated_at` and the previous pass (FR-8651-7).
pub const MONITOR_WORKING_SET_LOOKBACK: Duration = Duration::from_secs(5 * 60);
/// How long an on-demand (named) row outside the queue is kept.
const MONITOR_WORKING_SET_NAMED_RETENTION: Duration = Duration::from_secs(24 * 60 * 60);
const MONITOR_WORKING_SET_DIR: &str = "monitor-working-set";
const MONITOR_WORKING_SET_FILE: &str = "working-set.json";
const MONITOR_WORKING_SET_REQUESTS_DIR: &str = "requests";
const MONITOR_WORKING_SET_LOCK_FILE: &str = "reader.lock";
const MONITOR_WORKING_SET_SCHEMA_VERSION: u32 = 1;

/// Why a row is in the working set, in fill priority order (FR-8651-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorWorkingSetScope {
    /// One of the queue's first free-slot + 1 entries.
    Head,
    /// Launched or in flight on this terminal.
    Active,
    /// Requested by number outside the queue head.
    Named,
    /// Further down this terminal's queue; kept current by the delta only.
    Queued,
}

/// One Issue as the working set last read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorWorkingSetRow {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub open: bool,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_login: Option<String>,
    /// When the reader acquired this revision.
    pub fetched_at: String,
    pub scope: MonitorWorkingSetScope,
    /// Evidence for this revision; a new revision starts empty.
    #[serde(default)]
    pub evidence: MonitorWorkingSetEvidence,
}

impl MonitorWorkingSetRow {
    fn confirms_launch(
        &self,
        number: u64,
        revision: &str,
        prefs: &crate::SchedulerPrefs,
        now: UtcTimestamp,
    ) -> bool {
        self.open
            && self.updated_at == revision
            && crate::scheduler_worker::CandidateSnapshot::valid(self, number, prefs, now)
            && self
                .evidence
                .launch
                .as_ref()
                .is_some_and(|launch| !launch.value.completed && launch.value.hold.is_none())
    }

    fn keeps_launch_evidence(&self, prefs: &crate::SchedulerPrefs, now: UtcTimestamp) -> bool {
        self.evidence.launch.as_ref().is_some_and(|v| {
            v.keeps_until_next_pass(&self.updated_at, now)
                && v.value.queue_version
                    == crate::scheduler_worker::launch_evidence_version(prefs, self.number)
                && v.value.authority == prefs.effect_authority_epoch
        })
    }

    pub(crate) fn from_snapshot(
        snapshot: &IssueSnapshot,
        fetched_at: &str,
        scope: MonitorWorkingSetScope,
    ) -> Self {
        Self {
            number: snapshot.number.0,
            title: snapshot.title.clone(),
            body: snapshot.body.clone(),
            labels: snapshot.labels.clone(),
            open: snapshot.state == IssueState::Open,
            updated_at: snapshot.updated_at.0.clone(),
            author_login: snapshot.author_login.clone(),
            fetched_at: fetched_at.to_string(),
            scope,
            evidence: MonitorWorkingSetEvidence::default(),
        }
    }

    fn has_newer_snapshot(&self, snapshot: &IssueSnapshot) -> bool {
        snapshot.number.0 == self.number
            && UtcTimestamp::parse_from_rfc3339(&snapshot.updated_at.0)
                .ok()
                .zip(UtcTimestamp::parse_from_rfc3339(&self.updated_at).ok())
                .is_some_and(|(observed, held)| observed > held)
    }

    pub(crate) fn same_revision(&self, snapshot: &IssueSnapshot) -> bool {
        self.updated_at == snapshot.updated_at.0
            && self.open == (snapshot.state == IssueState::Open)
            && self.labels == snapshot.labels
            && self.title == snapshot.title
            && self.body == snapshot.body
    }
}

/// The delta boundary: every Issue updated before `through` has been read,
/// and so have `numbers_at_through` at exactly `through` (FR-8651-7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorWorkingSetCursor {
    pub through: String,
    #[serde(default)]
    pub numbers_at_through: BTreeSet<u64>,
}

/// Issue #8651 PR 3a: how long launch evidence stays current. A linked pull
/// request can change without the Issue's own revision changing.
pub const MONITOR_WORKING_SET_EVIDENCE_MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// The reader renews evidence one pass before it is too old, so that a waiting
/// Issue does not lose its permission to start between two passes.
const MONITOR_WORKING_SET_EVIDENCE_RENEW_AGE: Duration = Duration::from_secs(4 * 60);

/// One piece of evidence, bound to the Issue revision it was read for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorWorkingSetObserved<T> {
    pub value: T,
    pub fetched_at: String,
    /// The row's `updated_at` when this was read.
    pub for_revision: String,
}

impl<T> MonitorWorkingSetObserved<T> {
    /// Whether this still describes `row` as of `now`.
    pub fn is_current(&self, row_revision: &str, now: UtcTimestamp) -> bool {
        self.is_younger_than(MONITOR_WORKING_SET_EVIDENCE_MAX_AGE, row_revision, now)
    }

    /// Whether the reader can leave this for its next pass.
    fn keeps_until_next_pass(&self, row_revision: &str, now: UtcTimestamp) -> bool {
        self.is_younger_than(MONITOR_WORKING_SET_EVIDENCE_RENEW_AGE, row_revision, now)
    }

    fn is_younger_than(&self, age: Duration, row_revision: &str, now: UtcTimestamp) -> bool {
        self.for_revision == row_revision
            && UtcTimestamp::parse_from_rfc3339(row_revision).is_ok()
            && UtcTimestamp::parse_from_rfc3339(&self.fetched_at).is_ok_and(|fetched| {
                fetched <= now && now - fetched <= time::Duration::seconds(age.as_secs() as i64)
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorLaunchEvidence {
    #[serde(default)]
    pub delivery: Option<(String, crate::MergedIssueDelivery)>,
    pub issue: crate::SchedulerIssue,
    pub completed: bool,
    pub hold: Option<crate::scheduler::SchedulerOpenPrHold>,
    pub urgent: Option<gwt_github::client::LabelAssignment>,
    pub protection: Option<(String, gwt_git::branch_protection::BranchProtectionStatus)>,
    pub authority: u64,
    /// scheduler FR-8651-12. Older whole-queue fingerprints miss once.
    pub queue_version: String,
}

/// What a launch decision for a head or active row needs besides the row
/// itself. A missing piece is unobserved, never a default (PR 3a).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorWorkingSetEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<MonitorWorkingSetObserved<MonitorLaunchEvidence>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_prs: Option<MonitorWorkingSetObserved<Vec<crate::cli::LinkedPrSummary>>>,
}

/// One published version of the working set (FR-8651-8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorWorkingSet {
    pub schema_version: u32,
    /// Strictly increasing across publishes, including after a rebuild from a
    /// missing or unreadable file.
    pub generation: u64,
    /// `owner/repo`; a file written for another repository is never reused.
    pub repository: String,
    pub published_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<MonitorWorkingSetCursor>,
    /// This terminal's queue order as the reader last saw it (all entries).
    #[serde(default)]
    pub queue: Vec<u64>,
    #[serde(default)]
    pub rows: BTreeMap<u64, MonitorWorkingSetRow>,
    /// Numbers GitHub answered do not exist here (deleted or transferred
    /// Issues). Known absence, unlike a number nobody has read yet.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub absent: BTreeSet<u64>,
}

impl MonitorWorkingSet {
    fn empty(repository: &str) -> Self {
        Self {
            schema_version: MONITOR_WORKING_SET_SCHEMA_VERSION,
            generation: 0,
            repository: repository.to_string(),
            published_at: String::new(),
            cursor: None,
            queue: Vec::new(),
            rows: BTreeMap::new(),
            absent: BTreeSet::new(),
        }
    }
}

/// Whether a failed read says that the Issue does not exist. A plain 404 is
/// not enough: GitHub also answers it when the credentials lost access.
fn issue_read_found_none(error: &str) -> bool {
    error
        .to_ascii_lowercase()
        .contains("could not resolve to an issue")
}

/// The numbers GitHub names when it refuses to read them as Issues.
fn named_as_no_issue(error: &str) -> BTreeSet<u64> {
    error
        .to_ascii_lowercase()
        .split("with the number of ")
        .skip(1)
        .filter_map(|rest| {
            let digits = rest.find(|c: char| !c.is_ascii_digit());
            rest[..digits.unwrap_or(rest.len())].parse().ok()
        })
        .collect()
}

/// What the reader must hold this pass, in fill priority order (FR-8651-6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorWorkingSetTargets {
    /// This terminal's whole queue, in order.
    pub queue: Vec<u64>,
    /// The queue's first free-slot + 1 entries.
    pub head: Vec<u64>,
    /// Launched or in-flight Issues on this terminal.
    pub active: Vec<u64>,
}

/// What one reader pass did (FR-8651-11).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorWorkingSetPass {
    pub delta_requests: usize,
    pub delta_rows: usize,
    pub filled: Vec<u64>,
    /// Issues that changed while this pass read them. That is no failure: the
    /// next pass reads them, and need not wait its whole interval.
    pub changed_while_read: Vec<u64>,
    pub failures: Vec<String>,
    /// The last generation this pass published, if it published.
    pub published_generation: Option<u64>,
    /// Whether any published row changed, which wakes the scan.
    pub rows_changed: bool,
}

pub fn monitor_working_set_dir(cache_root: &Path) -> PathBuf {
    cache_root.join(MONITOR_WORKING_SET_DIR)
}

fn monitor_working_set_path(cache_root: &Path) -> PathBuf {
    monitor_working_set_dir(cache_root).join(MONITOR_WORKING_SET_FILE)
}

/// The last published working set for `repository`, without any network read
/// (FR-8651-10). `None` when absent, unreadable or written for another repo.
pub fn load_monitor_working_set(cache_root: &Path, repository: &str) -> Option<MonitorWorkingSet> {
    let bytes = fs::read(monitor_working_set_path(cache_root)).ok()?;
    let set: MonitorWorkingSet = serde_json::from_slice(&bytes).ok()?;
    (set.schema_version == MONITOR_WORKING_SET_SCHEMA_VERSION
        && set.repository.eq_ignore_ascii_case(repository))
    .then_some(set)
}

/// Ask the reader to hold `number` although it is outside the queue head
/// (FR-8651-6). One file per request, so concurrent requesters never race.
pub fn request_monitor_working_set_issue(cache_root: &Path, number: u64) -> std::io::Result<()> {
    let dir = monitor_working_set_dir(cache_root).join(MONITOR_WORKING_SET_REQUESTS_DIR);
    fs::create_dir_all(&dir)?;
    fs::write(dir.join(number.to_string()), b"")
}

fn pending_monitor_working_set_requests(cache_root: &Path) -> Vec<u64> {
    let dir = monitor_working_set_dir(cache_root).join(MONITOR_WORKING_SET_REQUESTS_DIR);
    let mut numbers = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u64>().ok())
        .collect::<Vec<_>>();
    numbers.sort_unstable();
    numbers
}

fn clear_monitor_working_set_request(cache_root: &Path, number: u64) {
    let _ = fs::remove_file(
        monitor_working_set_dir(cache_root)
            .join(MONITOR_WORKING_SET_REQUESTS_DIR)
            .join(number.to_string()),
    );
}

/// The lock that keeps two readers of one cache from running the same pass.
/// The scan never takes it (FR-8651-9).
pub fn monitor_working_set_lock_path(cache_root: &Path) -> PathBuf {
    monitor_working_set_dir(cache_root).join(MONITOR_WORKING_SET_LOCK_FILE)
}

/// Replace the published file with `set`, as the next generation.
fn publish_monitor_working_set(
    cache_root: &Path,
    set: &mut MonitorWorkingSet,
    now: UtcTimestamp,
) -> Result<u64, String> {
    // A rebuild must not reuse an older generation: the floor is the clock,
    // so a reader that saw generation N never sees N again (FR-8651-8).
    let floor = u64::try_from(now.timestamp_millis()).unwrap_or_default();
    set.generation = set.generation.saturating_add(1).max(floor);
    set.published_at = now.to_rfc3339_seconds();
    let bytes = serde_json::to_vec_pretty(set).map_err(|error| error.to_string())?;
    fs::create_dir_all(monitor_working_set_dir(cache_root)).map_err(|error| error.to_string())?;
    write_atomic(&monitor_working_set_path(cache_root), &bytes)
        .map_err(|error| format!("publish Issues working set: {error}"))?;
    Ok(set.generation)
}

type LinkedPrReader<'a> =
    dyn FnMut(&[u64]) -> Result<BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>, String> + 'a;

/// The reads one working-set pass may make, injected so tests fix them.
pub(crate) struct MonitorWorkingSetReaders<'a> {
    /// Answers one `gh api <path> --include`.
    pub page: &'a mut dyn FnMut(&str) -> Result<String, String>,
    /// Reads one Issue by number.
    pub issue: &'a mut dyn FnMut(u64) -> Result<IssueSnapshot, String>,
    /// Reads the linked pull requests of several Issues in one batch. Issues
    /// absent from the answer stay unobserved.
    pub linked_prs: &'a mut LinkedPrReader<'a>,
}

/// One reader pass over injected readers. `on_publish` sees every published
/// generation.
pub(crate) fn refresh_monitor_working_set_with(
    cache_root: &Path,
    repository: &str,
    targets: &MonitorWorkingSetTargets,
    now: UtcTimestamp,
    readers: MonitorWorkingSetReaders<'_>,
    on_publish: &mut dyn FnMut(u64),
) -> Result<MonitorWorkingSetPass, String> {
    let MonitorWorkingSetReaders {
        page: fetch_page,
        issue: fetch_issue,
        linked_prs: fetch_linked_prs,
    } = readers;
    let fetched_at = now.to_rfc3339_seconds();
    let mut pass = MonitorWorkingSetPass::default();
    let mut set = load_monitor_working_set(cache_root, repository)
        .unwrap_or_else(|| MonitorWorkingSet::empty(repository));
    let requests = pending_monitor_working_set_requests(cache_root);
    let target_scope = |number: u64| {
        if targets.head.contains(&number) {
            Some(MonitorWorkingSetScope::Head)
        } else if targets.active.contains(&number) {
            Some(MonitorWorkingSetScope::Active)
        } else if requests.contains(&number) {
            Some(MonitorWorkingSetScope::Named)
        } else if targets.queue.contains(&number) {
            Some(MonitorWorkingSetScope::Queued)
        } else {
            None
        }
    };
    // Unpublished changes: `dirty` covers any change, `rows_changed` only the
    // Issue content the scan reads.
    let mut dirty = false;
    if set.queue != targets.queue {
        set.queue = targets.queue.clone();
        dirty = true;
    }
    // Re-scope held rows; drop those no longer needed. A named row outlives
    // the queue for a bounded time so a repeated question does not re-read it.
    let named_cutoff =
        now - time::Duration::seconds(MONITOR_WORKING_SET_NAMED_RETENTION.as_secs() as i64);
    set.rows.retain(|number, row| {
        let scope = target_scope(*number).or_else(|| {
            (row.scope == MonitorWorkingSetScope::Named
                && UtcTimestamp::parse_from_rfc3339(&row.fetched_at)
                    .is_ok_and(|fetched| fetched >= named_cutoff))
            .then_some(MonitorWorkingSetScope::Named)
        });
        match scope {
            Some(scope) => {
                if row.scope != scope {
                    // Even a fresh Active observation predates re-admission.
                    // Invalidate before the first intermediate publication.
                    if scope == MonitorWorkingSetScope::Head {
                        row.evidence = Default::default();
                    }
                    pass.rows_changed = true;
                    row.scope = scope;
                    dirty = true;
                }
                true
            }
            None => {
                dirty = true;
                false
            }
        }
    });

    // Delta: Issues updated since the cursor, oldest first, one page at a
    // time. The cursor moves only through completed pages (FR-8651-7).
    match set.cursor.clone() {
        Some(mut cursor) => {
            let mut first = true;
            loop {
                if let Err(error) =
                    gwt_core::operation_deadline::ensure_remaining("Issues working set delta")
                {
                    pass.failures.push(format!("delta: {error}"));
                    break;
                }
                let Ok(through) = UtcTimestamp::parse_from_rfc3339(&cursor.through) else {
                    pass.failures
                        .push(format!("delta: unreadable cursor {}", cursor.through));
                    cursor = MonitorWorkingSetCursor {
                        through: fetched_at.clone(),
                        numbers_at_through: BTreeSet::new(),
                    };
                    dirty = true;
                    break;
                };
                let since = if first {
                    through - time::Duration::seconds(MONITOR_WORKING_SET_LOOKBACK.as_secs() as i64)
                } else {
                    through
                };
                let path = gwt_git::gh_rest::page_endpoint(
                    &format!(
                        "repos/{{owner}}/{{repo}}/issues?state=all&sort=updated&direction=asc&since={}",
                        since.to_rfc3339_seconds()
                    ),
                    1,
                );
                let rows = match fetch_page(&path)
                    .and_then(|stdout| gwt_git::gh_rest::parse_page_response(&path, &stdout))
                {
                    Ok((rows, _)) => rows,
                    Err(error) => {
                        pass.failures.push(format!("delta: {error}"));
                        break;
                    }
                };
                pass.delta_requests += 1;
                pass.delta_rows += rows.len();
                for snapshot in issue_list_snapshots(&rows) {
                    let number = snapshot.number.0;
                    // It is here, whatever an earlier read said.
                    dirty |= set.absent.remove(&number);
                    match set.rows.get_mut(&number) {
                        Some(held) => {
                            let newer = UtcTimestamp::parse_from_rfc3339(&snapshot.updated_at.0)
                                .ok()
                                .zip(UtcTimestamp::parse_from_rfc3339(&held.updated_at).ok())
                                .is_none_or(|(listed, held)| listed >= held);
                            if newer && !held.same_revision(&snapshot) {
                                *held = MonitorWorkingSetRow::from_snapshot(
                                    &snapshot,
                                    &fetched_at,
                                    held.scope,
                                );
                                dirty = true;
                                pass.rows_changed = true;
                            }
                        }
                        None => {
                            // The label tells the PM (scheduler FR-003), which
                            // nobody queued yet.
                            let urgent = snapshot.state == gwt_github::IssueState::Open
                                && has_label(&snapshot.labels, "urgent");
                            let scope = target_scope(number)
                                .or(urgent.then_some(MonitorWorkingSetScope::Named));
                            if let Some(scope) = scope {
                                set.rows.insert(
                                    number,
                                    MonitorWorkingSetRow::from_snapshot(
                                        &snapshot,
                                        &fetched_at,
                                        scope,
                                    ),
                                );
                                dirty = true;
                                pass.rows_changed = true;
                            }
                        }
                    }
                }
                // Pull requests share the endpoint; their rows still mark
                // how far this page reached.
                let reached = rows
                    .iter()
                    .filter_map(|row| {
                        let updated_at = row.get("updated_at")?.as_str()?;
                        Some((
                            UtcTimestamp::parse_from_rfc3339(updated_at).ok()?,
                            updated_at.to_string(),
                            row.get("number").and_then(Value::as_u64),
                        ))
                    })
                    .collect::<Vec<_>>();
                if let Some((latest, latest_text, _)) =
                    reached.iter().max_by_key(|(time, _, _)| *time).cloned()
                {
                    let at_latest = reached
                        .iter()
                        .filter(|(time, _, _)| *time == latest)
                        .filter_map(|(_, _, number)| *number);
                    if latest > through {
                        cursor = MonitorWorkingSetCursor {
                            through: latest_text,
                            numbers_at_through: at_latest.collect(),
                        };
                        dirty = true;
                    } else if latest == through {
                        let before = cursor.numbers_at_through.len();
                        cursor.numbers_at_through.extend(at_latest);
                        dirty |= cursor.numbers_at_through.len() != before;
                    }
                }
                if rows.len() < gwt_git::gh_rest::REST_PAGE_SIZE {
                    break;
                }
                if reached.iter().all(|(time, _, _)| *time <= since) {
                    pass.failures.push(format!(
                        "delta: a full page did not move past {}",
                        since.to_rfc3339_seconds()
                    ));
                    break;
                }
                first = false;
            }
            set.cursor = Some(cursor);
        }
        None => {
            // First pass: rows are read by number below, so everything that
            // changes from now on is the next pass's delta.
            set.cursor = Some(MonitorWorkingSetCursor {
                through: fetched_at.clone(),
                numbers_at_through: BTreeSet::new(),
            });
            dirty = true;
        }
    }
    if pass.rows_changed {
        publish_pass(cache_root, &mut set, now, &mut pass, on_publish)?;
        dirty = false;
    }

    // Fill: missing rows by number, the head first, publishing each one so a
    // ready head does not wait for the rest (FR-8651-6/8).
    let mut wanted = Vec::new();
    for number in targets
        .head
        .iter()
        .chain(&targets.active)
        .chain(&requests)
        .copied()
    {
        if !wanted.contains(&number) {
            wanted.push(number);
        }
    }
    for number in wanted {
        if set.rows.contains_key(&number) {
            if requests.contains(&number) {
                clear_monitor_working_set_request(cache_root, number);
            }
            continue;
        }
        if let Err(error) =
            gwt_core::operation_deadline::ensure_remaining("Issues working set fill")
        {
            pass.failures.push(format!("fill: {error}"));
            break;
        }
        match fetch_issue(number) {
            Ok(snapshot) => {
                let scope = target_scope(number).unwrap_or(MonitorWorkingSetScope::Named);
                set.rows.insert(
                    number,
                    MonitorWorkingSetRow::from_snapshot(&snapshot, &fetched_at, scope),
                );
                set.absent.remove(&number);
                pass.filled.push(number);
                pass.rows_changed = true;
                publish_pass(cache_root, &mut set, now, &mut pass, on_publish)?;
                dirty = false;
                if requests.contains(&number) {
                    clear_monitor_working_set_request(cache_root, number);
                }
            }
            Err(error) => {
                if issue_read_found_none(&error) {
                    let learned = set.absent.insert(number);
                    dirty |= learned;
                    pass.rows_changed |= learned;
                    if requests.contains(&number) {
                        clear_monitor_working_set_request(cache_root, number);
                    }
                }
                pass.failures.push(format!("fill #{number}: {error}"));
            }
        }
    }
    // Evidence: linked pull requests for head and active rows whose evidence
    // is missing, for an older revision, or too old — head first, one batch,
    // published together with the rows it belongs to (PR 3a).
    let stale = set
        .rows
        .values()
        .filter(|row| {
            matches!(
                row.scope,
                MonitorWorkingSetScope::Head
                    | MonitorWorkingSetScope::Active
                    | MonitorWorkingSetScope::Named
            ) && !row
                .evidence
                .linked_prs
                .as_ref()
                .is_some_and(|observed| observed.keeps_until_next_pass(&row.updated_at, now))
        })
        .map(|row| (row.scope, row.number))
        .collect::<BTreeSet<_>>();
    if !stale.is_empty() {
        let mut numbers = stale.iter().map(|(_, number)| *number).collect::<Vec<_>>();
        numbers.sort_by_key(|number| {
            targets
                .head
                .iter()
                .chain(&targets.active)
                .position(|target| target == number)
                .unwrap_or(usize::MAX)
        });
        let mut linked =
            gwt_core::operation_deadline::ensure_remaining("Issues working set evidence")
                .map_err(|error| error.to_string())
                .and_then(|_| fetch_linked_prs(&numbers));
        // GitHub refuses the whole batch for one Issue that is gone, so find
        // it and ask again for the others.
        if let Some(refused) = linked
            .as_ref()
            .err()
            .filter(|error| issue_read_found_none(error))
        {
            let named = named_as_no_issue(refused);
            let before = numbers.len();
            numbers.retain(|number| {
                let gone = matches!(fetch_issue(*number), Err(e) if issue_read_found_none(&e));
                // What reads fine and is refused all the same is a pull
                // request. As a blocker it stays, with no pull request of its
                // own. In the queue it is no Issue that could start.
                let pull_request = !gone && named.contains(number);
                if pull_request
                    && set
                        .rows
                        .get(number)
                        .is_some_and(|row| row.scope == MonitorWorkingSetScope::Named)
                {
                    if let Some(row) = set.rows.get_mut(number) {
                        row.evidence.linked_prs = Some(MonitorWorkingSetObserved {
                            value: Vec::new(),
                            fetched_at: fetched_at.clone(),
                            for_revision: row.updated_at.clone(),
                        });
                    }
                } else if gone || pull_request {
                    set.rows.remove(number);
                    set.absent.insert(*number);
                }
                !gone && !pull_request
            });
            if numbers.len() < before {
                dirty = true;
                pass.rows_changed = true;
                linked =
                    gwt_core::operation_deadline::ensure_remaining("Issues working set evidence")
                        .map_err(|error| error.to_string())
                        .and_then(|_| fetch_linked_prs(&numbers));
            }
        }
        match linked {
            Ok(mut linked) => {
                for number in &numbers {
                    let (Some(row), Some(prs)) = (set.rows.get_mut(number), linked.remove(number))
                    else {
                        pass.failures
                            .push(format!("linked PRs #{number}: unobserved"));
                        continue;
                    };
                    if !is_one_timeline(&prs) {
                        pass.failures
                            .push(format!("linked PRs #{number}: conflicting timeline"));
                        continue;
                    }
                    // The launch evidence was judged with these pull requests.
                    if row
                        .evidence
                        .linked_prs
                        .as_ref()
                        .is_none_or(|before| before.value != prs)
                    {
                        row.evidence.launch = None;
                    }
                    row.evidence.linked_prs = Some(MonitorWorkingSetObserved {
                        value: prs,
                        fetched_at: fetched_at.clone(),
                        for_revision: row.updated_at.clone(),
                    });
                    dirty = true;
                    pass.rows_changed = true;
                }
            }
            Err(error) => pass.failures.push(format!("linked PRs: {error}")),
        }
    }
    if dirty {
        publish_pass(cache_root, &mut set, now, &mut pass, on_publish)?;
    }
    Ok(pass)
}

/// Whether every linked pull request has one known state.
fn is_one_timeline(prs: &[crate::cli::LinkedPrSummary]) -> bool {
    let mut seen = BTreeMap::new();
    prs.iter().all(|pr| {
        matches!(pr.state.as_str(), "OPEN" | "MERGED" | "CLOSED")
            && seen.insert(pr.number, pr).is_none_or(|old| old == pr)
    })
}

fn publish_pass(
    cache_root: &Path,
    set: &mut MonitorWorkingSet,
    now: UtcTimestamp,
    pass: &mut MonitorWorkingSetPass,
    on_publish: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let generation = publish_monitor_working_set(cache_root, set, now)?;
    pass.published_generation = Some(generation);
    if pass.rows_changed {
        on_publish(generation);
    }
    Ok(())
}

fn has_label(labels: &[String], wanted: &str) -> bool {
    labels
        .iter()
        .any(|label| label.eq_ignore_ascii_case(wanted))
}

/// The Issues that start together with the one in `row`.
pub(crate) fn bundled_with(row: &MonitorWorkingSetRow) -> Vec<u64> {
    crate::scheduler::parse_scheduler_dependencies(&row.body, row.number).bundle_with
}

/// The Issues that decide about the held ones, or that the PM is told about.
/// They are observations, never admissions.
fn read_beside_the_targets(
    previous: Option<&MonitorWorkingSet>,
    targets: &MonitorWorkingSetTargets,
    prefs: &crate::SchedulerPrefs,
) -> Vec<u64> {
    let mut named = crate::scheduler_worker::saved_switch_blockers(prefs)
        .into_iter()
        .collect::<Vec<u64>>();
    let held = |number: &u64| previous.and_then(|set| set.rows.get(number));
    for row in targets.head.iter().filter_map(held) {
        named.extend(
            crate::scheduler::parse_scheduler_dependencies(&row.body, row.number).blocked_by,
        );
    }
    // The members of a bundle start with their primary (FR-089), which needs
    // their bodies and whether they are still open.
    for row in targets.head.iter().chain(&targets.active).filter_map(held) {
        named.extend(bundled_with(row));
    }
    // What was seen as urgent and is not queued is read on, so that the label
    // coming off, or the Issue closing, ends its wait for the PM.
    named.extend(prefs.urgent_issues_to_watch());
    named
}

/// One production reader pass for `repo_path` (FR-8651-5).
pub fn refresh_monitor_working_set(
    repo_path: &Path,
    cache_root: &Path,
    repository: &str,
    prefs: &crate::SchedulerPrefs,
    targets: &MonitorWorkingSetTargets,
    on_publish: &mut dyn FnMut(u64),
) -> Result<MonitorWorkingSetPass, String> {
    let previous = load_monitor_working_set(cache_root, repository);
    for number in read_beside_the_targets(previous.as_ref(), targets, prefs) {
        if !targets.head.contains(&number) && !targets.active.contains(&number) {
            request_monitor_working_set_issue(cache_root, number).map_err(|e| e.to_string())?;
        }
    }
    let mut pass = refresh_monitor_working_set_with(
        cache_root,
        repository,
        targets,
        UtcTimestamp::now(),
        MonitorWorkingSetReaders {
            page: &mut |path| {
                run_gh_issue_command(
                    repo_path,
                    &["api", path, "--include"],
                    "gh api issues since",
                )
            },
            issue: &mut |number| fetch_monitor_snapshot(repo_path, IssueNumber(number)),
            linked_prs: &mut |numbers| {
                crate::scheduler_worker::fetch_linked_prs_for_working_set(repository, numbers)
            },
        },
        on_publish,
    )?;
    let Some(mut set) = load_monitor_working_set(cache_root, repository) else {
        return Ok(pass);
    };
    let mut inventory = None;
    let mut merged = None;
    let named = set
        .rows
        .values()
        .filter(|r| r.scope == MonitorWorkingSetScope::Named)
        .map(|r| r.number)
        .collect::<Vec<_>>();
    for number in targets.head.iter().chain(&targets.active).chain(&named) {
        let Some(row) = set.rows.get_mut(number) else {
            continue;
        };
        let now = UtcTimestamp::now();
        let Some(linked) = row
            .evidence
            .linked_prs
            .as_ref()
            .filter(|p| p.is_current(&row.updated_at, now))
        else {
            continue;
        };
        if row.keeps_launch_evidence(prefs, now) {
            continue;
        }
        let branches = inventory.get_or_insert_with(|| {
            gwt_git::pr_status::try_fetch_open_pr_inventory_for_monitor(repo_path)
        });
        let (branches, snapshot) =
            match branches
                .as_ref()
                .map_err(ToString::to_string)
                .and_then(|branches| {
                    fetch_monitor_snapshot(repo_path, IssueNumber(*number))
                        .map(|snapshot| (branches, snapshot))
                }) {
                Ok(pair) => pair,
                Err(reason) => {
                    pass.failures
                        .push(format!("launch evidence #{number}: {reason}"));
                    continue;
                }
            };
        // A missed update can be older than the delta lookback. Reuse the
        // numbered read, but never bind the old timeline to the new revision.
        if row.has_newer_snapshot(&snapshot) {
            gwt_core::operation_deadline::ensure_remaining("Issues launch evidence")
                .map_err(|e| e.to_string())?;
            *row = MonitorWorkingSetRow::from_snapshot(
                &snapshot,
                &now.to_rfc3339_seconds(),
                row.scope,
            );
            pass.rows_changed = true;
            pass.changed_while_read.push(*number);
            publish_pass(
                cache_root,
                &mut set,
                UtcTimestamp::now(),
                &mut pass,
                on_publish,
            )?;
            continue;
        }
        if row.number != *number || !row.same_revision(&snapshot) {
            // GitHub's times have whole seconds, so a change in the same second
            // looks as old as the row.
            pass.changed_while_read.push(*number);
            continue;
        }
        let read = |prs: &[_], branches: &_| {
            crate::scheduler_worker::read_launch_evidence(
                repo_path,
                repository,
                snapshot.clone(),
                prs,
                prefs,
                branches,
            )
        };
        let mut result = read(&linked.value, branches);
        if matches!(result, Err(LaunchEvidenceError::Conflict(_))) {
            // A pull request was merged, closed or opened after these lists
            // were read, which is no failure. What GitHub says now decides,
            // and a list that still disagrees is one.
            let branches = gwt_git::pr_status::reread_open_pr_inventory_for_monitor(repo_path);
            let prs = crate::scheduler_worker::fetch_linked_prs_for_working_set(
                repository,
                std::slice::from_ref(number),
            )
            .and_then(|mut linked| {
                let prs = linked.remove(number).ok_or("linked PRs: unobserved")?;
                is_one_timeline(&prs)
                    .then_some(prs)
                    .ok_or_else(|| "linked PRs: conflicting timeline".to_owned())
            });
            result = match (&branches, prs) {
                (Ok(branches), Ok(prs)) => {
                    let result = read(&prs, branches);
                    // An older verdict was reached with the older ones.
                    row.evidence.launch = None;
                    row.evidence.linked_prs = Some(MonitorWorkingSetObserved {
                        value: prs,
                        fetched_at: now.to_rfc3339_seconds(),
                        for_revision: row.updated_at.clone(),
                    });
                    result
                }
                (Err(error), _) => Err(error.to_string().into()),
                (_, Err(error)) => Err(error.into()),
            };
            if result.is_ok() {
                merged = Some(gwt_git::pr_status::reread_merged_pr_deliveries_for_monitor(
                    repo_path,
                ));
            }
            inventory = Some(branches);
        }
        match result {
            Ok(mut value) => {
                let deliveries = merged.get_or_insert_with(|| {
                    gwt_git::pr_status::fetch_merged_pr_deliveries_for_monitor(repo_path)
                });
                match deliveries {
                    Ok(deliveries) => {
                        let branch =
                            crate::scheduler::scheduler_launch_plan(&value.issue).branch_name;
                        value.delivery = deliveries.deliveries.get(&branch).map(|d| {
                            (
                                branch,
                                crate::MergedIssueDelivery {
                                    pr_number: d.number,
                                    merge_sha: d.merge_sha.clone(),
                                    head_sha: d.head_sha.clone(),
                                    merged_at: d.merged_at.clone(),
                                },
                            )
                        });
                    }
                    Err(err) => {
                        pass.failures.push(format!("merged PRs #{number}: {err}"));
                        continue;
                    }
                }
                gwt_core::operation_deadline::ensure_remaining("Issues launch evidence")
                    .map_err(|e| e.to_string())?;
                row.evidence.launch = Some(MonitorWorkingSetObserved {
                    value,
                    fetched_at: now.to_rfc3339_seconds(),
                    for_revision: row.updated_at.clone(),
                });
                pass.rows_changed = true;
                publish_pass(
                    cache_root,
                    &mut set,
                    UtcTimestamp::now(),
                    &mut pass,
                    on_publish,
                )?;
            }
            Err(reason) => pass
                .failures
                .push(format!("launch evidence #{number}: {reason}")),
        }
    }
    Ok(pass)
}

#[cfg(all(test, unix))]
pub(crate) fn publish_test_set(root: &Path, set: &mut MonitorWorkingSet) {
    publish_monitor_working_set(root, set, UtcTimestamp::now()).unwrap();
}

#[cfg(all(test, unix))]
pub(crate) fn seed_launch_snapshot(root: &Path, prefs: &crate::SchedulerPrefs) {
    let now = UtcTimestamp::now();
    let stamp = now.to_rfc3339_seconds();
    let number = 44;
    let mut set = MonitorWorkingSet::empty("example/repo");
    set.queue = vec![44, 45, 46];
    let mut row = MonitorWorkingSetRow {
        number,
        title: "Queued issue".into(),
        body: "Queued body".into(),
        labels: vec!["bug".into(), "gwt-queued".into()],
        open: true,
        updated_at: stamp.clone(),
        author_login: Some("author".into()),
        fetched_at: stamp.clone(),
        scope: MonitorWorkingSetScope::Head,
        evidence: Default::default(),
    };
    let issue = crate::SchedulerIssue {
        number,
        title: row.title.clone(),
        body: Some(row.body.clone()),
        author_login: row.author_login.clone(),
        labels: row.labels.clone(),
        updated_at: Some(stamp.clone()),
        url: None,
        state: crate::SchedulerIssueState::Open,
        readiness: crate::SchedulerReadiness::NotApplicable,
    };
    row.evidence.linked_prs = Some(MonitorWorkingSetObserved {
        value: vec![],
        fetched_at: stamp.clone(),
        for_revision: stamp.clone(),
    });
    row.evidence.launch = Some(MonitorWorkingSetObserved {
        value: MonitorLaunchEvidence {
            issue,
            delivery: None,
            completed: false,
            hold: None,
            urgent: None,
            protection: None,
            authority: prefs.effect_authority_epoch,
            queue_version: crate::scheduler_worker::launch_evidence_version(prefs, number),
        },
        fetched_at: stamp.clone(),
        for_revision: stamp.clone(),
    });
    set.rows.insert(number, row);
    publish_monitor_working_set(root, &mut set, now).unwrap();
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use tempfile::tempdir;

    #[test]
    fn issue_9999_rest_readback_requires_the_exact_issue_and_a_live_revision() {
        let open = serde_json::json!({
            "number": 17, "state": "open", "updated_at": "2027-01-02T01:02:03Z",
            "repository_url": "https://api.github.com/repos/example/repo"
        });
        let read = |row: Value| parse_rest_launch_state("example/repo", 17, &row.to_string());
        assert_eq!(read(open.clone()).unwrap().0, IssueState::Open);
        let mut closed = open.clone();
        closed["state"] = serde_json::json!("closed");
        assert_eq!(read(closed).unwrap().0, IssueState::Closed);
        for (field, invalid) in [
            ("number", serde_json::json!(18)),
            ("state", serde_json::json!("unknown")),
            ("updated_at", serde_json::json!("yesterday")),
            (
                "repository_url",
                serde_json::json!("https://api.github.com/repos/other/repo"),
            ),
            ("pull_request", serde_json::json!({})),
        ] {
            let mut row = open.clone();
            row[field] = invalid;
            assert!(read(row).is_err(), "{field}");
        }
        assert!(read(serde_json::json!({"state": "open"})).is_err());
    }

    mod issue_8651_working_set {
        use super::*;

        const REPO: &str = "example/repo";
        const T0: &str = "2026-12-16T10:00:00Z";

        fn at(input: &str) -> UtcTimestamp {
            UtcTimestamp::parse_from_rfc3339(input).unwrap()
        }

        fn snapshot(number: u64, updated_at: &str, labels: &[&str]) -> IssueSnapshot {
            IssueSnapshot {
                author_login: Some("author".into()),
                number: IssueNumber(number),
                title: format!("Issue {number}"),
                body: "body".into(),
                labels: labels.iter().map(ToString::to_string).collect(),
                state: IssueState::Open,
                updated_at: UpdatedAt::new(updated_at),
                comments: vec![],
            }
        }

        fn rest_row(number: u64, updated_at: &str, labels: &[&str], pull_request: bool) -> Value {
            let mut row = serde_json::json!({
                "number": number,
                "title": format!("Issue {number}"),
                "body": "body",
                "state": "open",
                "user": {"login": "author"},
                "labels": labels.iter().map(|name| serde_json::json!({"name": name})).collect::<Vec<_>>(),
                "updated_at": updated_at,
            });
            if pull_request {
                row["pull_request"] = serde_json::json!({});
            }
            row
        }

        fn page(rows: Vec<Value>) -> String {
            format!("HTTP/2.0 200 OK\n\n{}", Value::Array(rows))
        }

        fn seed(cache_root: &Path, set: &mut MonitorWorkingSet, now: &str) -> u64 {
            publish_monitor_working_set(cache_root, set, at(now)).unwrap()
        }

        fn row(
            number: u64,
            updated_at: &str,
            scope: MonitorWorkingSetScope,
        ) -> MonitorWorkingSetRow {
            MonitorWorkingSetRow::from_snapshot(&snapshot(number, updated_at, &["bug"]), T0, scope)
        }

        fn none_linked(
            numbers: &[u64],
        ) -> Result<BTreeMap<u64, Vec<crate::cli::LinkedPrSummary>>, String> {
            Ok(numbers.iter().map(|number| (*number, Vec::new())).collect())
        }

        fn run_pass(
            cache_root: &Path,
            targets: &MonitorWorkingSetTargets,
            now: UtcTimestamp,
            page: &mut dyn FnMut(&str) -> Result<String, String>,
            issue: &mut dyn FnMut(u64) -> Result<IssueSnapshot, String>,
            on_publish: &mut dyn FnMut(u64),
        ) -> Result<MonitorWorkingSetPass, String> {
            refresh_monitor_working_set_with(
                cache_root,
                REPO,
                targets,
                now,
                MonitorWorkingSetReaders {
                    page,
                    issue,
                    linked_prs: &mut none_linked,
                },
                on_publish,
            )
        }

        fn no_issue_reads(number: u64) -> Result<IssueSnapshot, String> {
            panic!("a tracked row is kept current by the delta, not re-read: #{number}")
        }

        #[test]
        fn issue_8651_stale_head_ignores_older_ambiguous_or_unrelated_observations() {
            let head = row(44, T0, MonitorWorkingSetScope::Head);
            for observed in [
                snapshot(44, "2026-12-16T09:59:59Z", &[]),
                snapshot(44, T0, &["different"]),
                snapshot(44, "invalid", &[]),
                snapshot(45, "2026-12-16T10:01:00Z", &[]),
            ] {
                assert!(!head.has_newer_snapshot(&observed));
            }
        }

        /// FR-8651-7/9: with a cursor, a pass reads only what changed after it
        /// (reaching back 5 minutes), never the full list, and never touches
        /// the search cache or its freshness.
        #[test]
        fn reads_only_changes_after_its_cursor() {
            let temp = tempdir().unwrap();
            let cache_root = temp.path();
            let mut set = MonitorWorkingSet::empty(REPO);
            set.cursor = Some(MonitorWorkingSetCursor {
                through: T0.into(),
                numbers_at_through: BTreeSet::new(),
            });
            set.queue = vec![44, 45];
            set.rows.insert(
                44,
                row(44, "2026-12-16T09:00:00Z", MonitorWorkingSetScope::Head),
            );
            let previous = seed(cache_root, &mut set, T0);
            let targets = MonitorWorkingSetTargets {
                queue: vec![44, 45],
                head: vec![44],
                active: vec![],
            };
            let mut paths = Vec::new();
            let mut published = Vec::new();
            let pass = run_pass(
                cache_root,
                &targets,
                at("2026-12-16T10:10:00Z"),
                &mut |path| {
                    paths.push(path.to_string());
                    Ok(page(vec![
                        rest_row(44, "2026-12-16T10:01:00Z", &["bug", "gwt-queued"], false),
                        rest_row(99, "2026-12-16T10:02:00Z", &["bug"], false),
                        rest_row(500, "2026-12-16T10:03:00Z", &[], true),
                    ]))
                },
                &mut no_issue_reads,
                &mut |generation| published.push(generation),
            )
            .unwrap();

            assert_eq!(paths.len(), 1, "{paths:?}");
            assert!(
                paths[0].contains("sort=updated&direction=asc"),
                "{}",
                paths[0]
            );
            assert!(
                paths[0].contains("since=2026-12-16T09:55:00Z"),
                "{}",
                paths[0]
            );
            assert!(!paths[0].contains("direction=desc"), "never the full list");
            let current = load_monitor_working_set(cache_root, REPO).unwrap();
            assert!(current.generation > previous);
            assert_eq!(pass.published_generation, Some(current.generation));
            assert_eq!(published.last(), Some(&current.generation));
            assert!(pass.rows_changed);
            assert_eq!(pass.delta_requests, 1);
            assert_eq!(pass.delta_rows, 3);
            assert_eq!(current.rows[&44].updated_at, "2026-12-16T10:01:00Z");
            assert!(current.rows[&44].labels.contains(&"gwt-queued".to_string()));
            assert!(!current.rows.contains_key(&99), "outside the working set");
            assert_eq!(
                current.cursor.unwrap().through,
                "2026-12-16T10:03:00Z",
                "a pull request row still advances the cursor"
            );
            assert!(!cache_root.join(ISSUE_CACHE_REFRESH_META_FILE).exists());
            assert!(Cache::new(cache_root.to_path_buf())
                .load_entry(IssueNumber(44))
                .is_none());
        }

        /// FR-8651-7: the cursor advances only through completed pages; the
        /// next pass resumes from there.
        #[test]
        fn resumes_from_the_last_completed_page() {
            let temp = tempdir().unwrap();
            let cache_root = temp.path();
            let mut set = MonitorWorkingSet::empty(REPO);
            set.cursor = Some(MonitorWorkingSetCursor {
                through: T0.into(),
                numbers_at_through: BTreeSet::new(),
            });
            seed(cache_root, &mut set, T0);
            let full_page = (0..100u64)
                .map(|index| {
                    let updated_at =
                        format!("2026-12-16T10:{:02}:{:02}Z", 1 + index / 60, index % 60);
                    rest_row(1000 + index, &updated_at, &[], false)
                })
                .collect::<Vec<_>>();
            let last = "2026-12-16T10:02:39Z";
            let mut calls = 0;
            let pass = run_pass(
                cache_root,
                &MonitorWorkingSetTargets::default(),
                at("2026-12-16T10:10:00Z"),
                &mut |_| {
                    calls += 1;
                    if calls == 1 {
                        Ok(page(full_page.clone()))
                    } else {
                        Err("gh api: HTTP 502".into())
                    }
                },
                &mut no_issue_reads,
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(calls, 2, "a full page asks for the next one");
            assert!(
                pass.failures.iter().any(|failure| failure.contains("502")),
                "{pass:?}"
            );
            let cursor = load_monitor_working_set(cache_root, REPO)
                .unwrap()
                .cursor
                .unwrap();
            assert_eq!(cursor.through, last);
            assert_eq!(cursor.numbers_at_through, [1099].into());

            let mut paths = Vec::new();
            run_pass(
                cache_root,
                &MonitorWorkingSetTargets::default(),
                at("2026-12-16T10:20:00Z"),
                &mut |path| {
                    paths.push(path.to_string());
                    Ok(page(vec![]))
                },
                &mut no_issue_reads,
                &mut |_| {},
            )
            .unwrap();
            assert!(paths[0].contains("since=2026-12-16T09:57:39Z"), "{paths:?}");
        }

        /// FR-8651-7/8: re-reading the boundary is not a change, so it neither
        /// publishes nor wakes the scan.
        #[test]
        fn boundary_rows_read_again_are_not_changes() {
            let temp = tempdir().unwrap();
            let cache_root = temp.path();
            let mut set = MonitorWorkingSet::empty(REPO);
            set.cursor = Some(MonitorWorkingSetCursor {
                through: T0.into(),
                numbers_at_through: [44].into(),
            });
            set.queue = vec![44];
            let mut held = row(44, T0, MonitorWorkingSetScope::Head);
            held.evidence.linked_prs = Some(MonitorWorkingSetObserved {
                value: Vec::new(),
                fetched_at: "2026-12-16T10:09:00Z".into(),
                for_revision: T0.into(),
            });
            set.rows.insert(44, held);
            let previous = seed(cache_root, &mut set, T0);
            let pass = run_pass(
                cache_root,
                &MonitorWorkingSetTargets {
                    queue: vec![44],
                    head: vec![44],
                    active: vec![],
                },
                at("2026-12-16T10:10:00Z"),
                &mut |_| Ok(page(vec![rest_row(44, T0, &["bug"], false)])),
                &mut no_issue_reads,
                &mut |_| panic!("an unchanged pass must not publish"),
            )
            .unwrap();
            assert!(!pass.rows_changed);
            assert_eq!(pass.published_generation, None);
            assert_eq!(
                load_monitor_working_set(cache_root, REPO)
                    .unwrap()
                    .generation,
                previous
            );
        }

        /// FR-8651-6/8/10: an empty working set reads no list. It fills the
        /// head first, then active and named rows, publishing each as it lands;
        /// one failed read does not stop the rest.
        #[test]
        fn empty_working_set_fills_the_head_first_and_publishes_each() {
            let temp = tempdir().unwrap();
            let cache_root = temp.path();
            request_monitor_working_set_issue(cache_root, 12).unwrap();
            let targets = MonitorWorkingSetTargets {
                queue: vec![7, 5, 3],
                head: vec![7, 5],
                active: vec![9],
            };
            let mut reads = Vec::new();
            let mut published_rows = Vec::new();
            let now = "2026-12-16T10:10:00Z";
            let pass = run_pass(
                cache_root,
                &targets,
                at(now),
                &mut |path| panic!("no cursor, no list read: {path}"),
                &mut |number| {
                    reads.push(number);
                    if number == 5 {
                        Err("gh issue view #5: timeout".into())
                    } else {
                        Ok(snapshot(number, T0, &["bug"]))
                    }
                },
                &mut |_| {
                    let set = load_monitor_working_set(cache_root, REPO).unwrap();
                    published_rows.push(set.rows.keys().copied().collect::<Vec<_>>());
                },
            )
            .unwrap();
            assert_eq!(reads, vec![7, 5, 9, 12]);
            assert_eq!(
                published_rows[0],
                vec![7],
                "the head is visible before the rest"
            );
            assert_eq!(pass.filled, vec![7, 9, 12]);
            assert!(
                pass.failures.iter().any(|failure| failure.contains("#5")),
                "{pass:?}"
            );
            let set = load_monitor_working_set(cache_root, REPO).unwrap();
            assert_eq!(set.queue, vec![7, 5, 3]);
            assert_eq!(set.rows[&7].scope, MonitorWorkingSetScope::Head);
            assert_eq!(set.rows[&9].scope, MonitorWorkingSetScope::Active);
            assert_eq!(set.rows[&12].scope, MonitorWorkingSetScope::Named);
            assert_eq!(
                set.cursor.unwrap().through,
                now,
                "the first cursor is the pass start"
            );
            assert!(pending_monitor_working_set_requests(cache_root).is_empty());
        }

        const GONE: &str = "gh api graphql failed: gh: Could not resolve to an Issue with the \
                            number of 3.";

        /// The reader finds the Issue that is gone, also one it held before,
        /// and still reads the evidence of the others.
        #[test]
        fn an_issue_that_is_gone_does_not_take_the_others_evidence() {
            let cache = tempfile::TempDir::new().unwrap();
            let mut set = MonitorWorkingSet::empty(REPO);
            set.queue = vec![3, 7];
            for number in [3, 7] {
                set.rows
                    .insert(number, row(number, T0, MonitorWorkingSetScope::Head));
            }
            seed(cache.path(), &mut set, T0);
            let mut asked = Vec::new();
            let mut woken = 0;
            refresh_monitor_working_set_with(
                cache.path(),
                REPO,
                &MonitorWorkingSetTargets {
                    queue: vec![3, 7],
                    head: vec![3, 7],
                    active: Vec::new(),
                },
                at("2026-12-16T10:10:00Z"),
                MonitorWorkingSetReaders {
                    page: &mut |_| Ok(page(vec![])),
                    issue: &mut |number| match number {
                        3 => Err(GONE.into()),
                        _ => Ok(snapshot(number, T0, &["bug"])),
                    },
                    linked_prs: &mut |numbers| {
                        asked.push(numbers.to_vec());
                        if numbers.contains(&3) {
                            return Err(GONE.into());
                        }
                        none_linked(numbers)
                    },
                },
                &mut |_| woken += 1,
            )
            .unwrap();
            assert_eq!(asked, vec![vec![3, 7], vec![7]]);
            assert!(woken > 0, "the scan looks at the queue again");
            let set = load_monitor_working_set(cache.path(), REPO).unwrap();
            assert_eq!(set.absent, BTreeSet::from([3]));
            assert!(!set.rows.contains_key(&3));
            assert!(set.rows[&7].evidence.linked_prs.is_some());
        }

        /// `gh issue view` answers for a pull request too, so reading it proves
        /// nothing. GitHub's refusal names it.
        #[test]
        fn a_pull_request_does_not_take_the_issues_evidence() {
            let cache = tempfile::TempDir::new().unwrap();
            let mut set = MonitorWorkingSet::empty(REPO);
            set.queue = vec![3, 7];
            for (number, scope) in [
                (3, MonitorWorkingSetScope::Head),
                (5, MonitorWorkingSetScope::Named),
                (7, MonitorWorkingSetScope::Head),
            ] {
                set.rows.insert(number, row(number, T0, scope));
            }
            seed(cache.path(), &mut set, T0);
            let mut asked = Vec::new();
            for number in [3, 5] {
                request_monitor_working_set_issue(cache.path(), number).unwrap();
            }
            refresh_monitor_working_set_with(
                cache.path(),
                REPO,
                &MonitorWorkingSetTargets {
                    queue: vec![3, 7],
                    head: vec![3, 7],
                    active: Vec::new(),
                },
                at("2026-12-16T10:10:00Z"),
                MonitorWorkingSetReaders {
                    page: &mut |_| Ok(page(vec![])),
                    issue: &mut |number| Ok(snapshot(number, T0, &["bug"])),
                    linked_prs: &mut |numbers| {
                        asked.push(numbers.to_vec());
                        let refused = numbers
                            .iter()
                            .filter(|number| **number != 7)
                            .map(|number| {
                                format!(
                                    "Could not resolve to an Issue with the number of {number}."
                                )
                            })
                            .collect::<Vec<_>>();
                        if refused.is_empty() {
                            none_linked(numbers)
                        } else {
                            Err(format!("gh api graphql failed: {}", refused.join("\n")))
                        }
                    },
                },
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(asked.last(), Some(&vec![7]), "{asked:?}");
            let set = load_monitor_working_set(cache.path(), REPO).unwrap();
            assert!(set.rows[&7].evidence.linked_prs.is_some());
            assert!(set.absent.contains(&3) && !set.rows.contains_key(&3));
            let blocker = &set.rows[&5].evidence.linked_prs;
            assert_eq!(blocker.as_ref().map(|prs| prs.value.len()), Some(0));
        }

        #[test]
        fn a_deleted_issue_is_known_absent_and_not_asked_for_again() {
            let cache = tempfile::TempDir::new().unwrap();
            let cache_root = cache.path();
            let targets = MonitorWorkingSetTargets::default();
            let pass = |answer: Result<IssueSnapshot, String>| {
                request_monitor_working_set_issue(cache_root, 12).unwrap();
                run_pass(
                    cache_root,
                    &targets,
                    at("2026-12-16T10:10:00Z"),
                    &mut |_| Ok("HTTP/2.0 200 OK\r\n\r\n[]".into()),
                    &mut |_| answer.clone(),
                    &mut |_| {},
                )
                .unwrap();
                (
                    load_monitor_working_set(cache_root, REPO).unwrap().absent,
                    pending_monitor_working_set_requests(cache_root),
                )
            };
            assert_eq!(
                pass(Err("gh issue view #12: HTTP 404: Not Found".into())),
                (BTreeSet::new(), vec![12]),
                "lost access is not proof of absence"
            );
            assert_eq!(
                pass(Err(
                    "gh issue view #12: GraphQL: Could not resolve to an issue or pull request \
                     with the number of 12. (repository.issue)"
                        .into()
                )),
                (BTreeSet::from([12]), vec![])
            );
            assert_eq!(
                pass(Ok(snapshot(12, T0, &[]))),
                (BTreeSet::new(), vec![]),
                "a later successful read wins"
            );
        }

        fn linked_pr(number: u64, state: &str) -> crate::cli::LinkedPrSummary {
            serde_json::from_value(serde_json::json!({
                "number": number,
                "title": format!("PR {number}"),
                "state": state,
                "url": format!("https://example.test/pull/{number}"),
                "will_close_target": true,
            }))
            .unwrap()
        }

        fn held_set(cache_root: &Path) -> MonitorWorkingSet {
            let mut set = MonitorWorkingSet::empty(REPO);
            set.cursor = Some(MonitorWorkingSetCursor {
                through: T0.into(),
                numbers_at_through: BTreeSet::new(),
            });
            set.queue = vec![7, 3];
            set.rows.insert(7, row(7, T0, MonitorWorkingSetScope::Head));
            set.rows
                .insert(9, row(9, T0, MonitorWorkingSetScope::Active));
            set.rows
                .insert(3, row(3, T0, MonitorWorkingSetScope::Queued));
            seed(cache_root, &mut set, T0);
            set
        }

        fn held_targets() -> MonitorWorkingSetTargets {
            MonitorWorkingSetTargets {
                queue: vec![7, 3],
                head: vec![7],
                active: vec![9],
            }
        }

        /// PR 3a: head and active rows carry linked-PR evidence bound to
        /// their revision, read head first in one batch; a row further down
        /// the queue is not read ahead.
        #[test]
        fn head_and_active_rows_carry_linked_pr_evidence_for_their_revision() {
            let temp = tempdir().unwrap();
            let cache_root = temp.path();
            held_set(cache_root);
            let mut batches = Vec::new();
            let pass = refresh_monitor_working_set_with(
                cache_root,
                REPO,
                &held_targets(),
                at("2026-12-16T10:10:00Z"),
                MonitorWorkingSetReaders {
                    page: &mut |_| Ok(page(vec![])),
                    issue: &mut no_issue_reads,
                    linked_prs: &mut |numbers| {
                        batches.push(numbers.to_vec());
                        Ok([(7, vec![linked_pr(70, "OPEN")]), (9, vec![])].into())
                    },
                },
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(batches, vec![vec![7, 9]], "one batch, head first");
            assert!(pass.rows_changed);
            let set = load_monitor_working_set(cache_root, REPO).unwrap();
            let seven = set.rows[&7].evidence.linked_prs.as_ref().unwrap();
            assert_eq!(seven.value[0].number, 70);
            assert_eq!(seven.for_revision, T0);
            assert!(set.rows[&9].evidence.linked_prs.is_some());
            assert!(set.rows[&3].evidence.linked_prs.is_none(), "not read ahead");
        }

        #[test]
        fn issue_8651_promoted_head_discards_fresh_active_evidence_before_publication() {
            let temp = tempdir().unwrap();
            let root = temp.path();
            let mut set = held_set(root);
            let row = set.rows.get_mut(&7).unwrap();
            row.scope = MonitorWorkingSetScope::Active;
            row.evidence.linked_prs = Some(MonitorWorkingSetObserved {
                value: vec![],
                fetched_at: T0.into(),
                for_revision: T0.into(),
            });
            seed(root, &mut set, T0);
            let mut notices = vec![];
            let mut requested = vec![];
            refresh_monitor_working_set_with(
                root,
                REPO,
                &held_targets(),
                at(T0),
                MonitorWorkingSetReaders {
                    page: &mut |_| Ok(page(vec![])),
                    issue: &mut no_issue_reads,
                    linked_prs: &mut |numbers| {
                        requested.extend_from_slice(numbers);
                        Err("offline".into())
                    },
                },
                &mut |generation| notices.push(generation),
            )
            .unwrap();
            assert!(requested.contains(&7));
            assert!(!notices.is_empty());
            let after = load_monitor_working_set(root, REPO).unwrap();
            assert!(after.rows[&7].evidence.linked_prs.is_none());
        }

        fn launch_row(number: u64, prefs: &crate::SchedulerPrefs) -> MonitorWorkingSetRow {
            let mut row = row(number, T0, MonitorWorkingSetScope::Head);
            let issue = crate::SchedulerIssue {
                number,
                title: row.title.clone(),
                body: Some(row.body.clone()),
                author_login: row.author_login.clone(),
                labels: row.labels.clone(),
                updated_at: Some(T0.into()),
                url: None,
                state: crate::SchedulerIssueState::Open,
                readiness: crate::SchedulerReadiness::NotApplicable,
            };
            row.evidence.linked_prs = Some(MonitorWorkingSetObserved {
                value: vec![],
                fetched_at: T0.into(),
                for_revision: T0.into(),
            });
            row.evidence.launch = Some(MonitorWorkingSetObserved {
                value: MonitorLaunchEvidence {
                    issue,
                    delivery: None,
                    completed: false,
                    hold: None,
                    urgent: None,
                    protection: None,
                    authority: prefs.effect_authority_epoch,
                    queue_version: crate::scheduler_worker::launch_evidence_version(prefs, number),
                },
                fetched_at: T0.into(),
                for_revision: T0.into(),
            });
            row
        }

        #[test]
        fn issue_9999_alternate_read_rechecks_registration_revision_and_pr_evidence() {
            let prefs = crate::SchedulerPrefs::default();
            let mut row = launch_row(7, &prefs);
            let now = at(T0);
            assert!(row.confirms_launch(7, T0, &prefs, now));
            assert!(!row.confirms_launch(8, T0, &prefs, now));
            assert!(!row.confirms_launch(7, "2026-12-16T10:00:01Z", &prefs, now));
            assert!(!row.confirms_launch(7, T0, &prefs, now + time::Duration::minutes(6)));
            row.evidence.linked_prs = None;
            assert!(!row.confirms_launch(7, T0, &prefs, now));
            let mut row = launch_row(7, &prefs);
            row.evidence.launch.as_mut().unwrap().value.authority += 1;
            assert!(!row.confirms_launch(7, T0, &prefs, now));
        }

        // The scheduler makes at most one numbered launch read per failing row.
        #[test]
        fn issue_9999_launch_reads_follow_the_changed_row_and_keep_the_order_fence() {
            let now = at(T0);
            let mut prefs = crate::SchedulerPrefs {
                priority_order: vec![7, 3, 5],
                ..crate::SchedulerPrefs::default()
            };
            let tmp = tempdir().unwrap();
            let mut set = held_set(tmp.path());
            set.queue.clone_from(&prefs.priority_order);
            let mut targets = MonitorWorkingSetTargets {
                queue: set.queue.clone(),
                head: set.queue.clone(),
                active: vec![],
            };
            set.rows.clear();
            for &number in &targets.head {
                set.rows.insert(number, launch_row(number, &prefs));
            }
            let reads = |set: &MonitorWorkingSet, prefs: &crate::SchedulerPrefs, at| {
                set.rows
                    .values()
                    .filter(|row| !row.keeps_launch_evidence(prefs, at))
                    .map(|row| row.number)
                    .collect::<Vec<_>>()
            };
            assert!(reads(&set, &prefs, now).is_empty());
            let select = |set: &MonitorWorkingSet,
                          targets: &MonitorWorkingSetTargets,
                          prefs: &crate::SchedulerPrefs| {
                crate::scheduler_worker::CandidateSnapshot::select(Some(set), targets, prefs, now)
            };
            let pending = select(&set, &targets, &prefs);
            assert!(pending.current_for(&set, &prefs, 7, now));
            prefs.priority_order.swap(0, 1);
            assert!(!pending.current_for(&set, &prefs, 7, now));
            targets.head.swap(0, 1);
            targets.queue.swap(0, 1);
            set.queue.clone_from(&targets.queue);
            assert!(reads(&set, &prefs, now).is_empty());
            assert_eq!(select(&set, &targets, &prefs).confirmed.len(), 3);
            let changed = set.rows.get_mut(&7).unwrap();
            changed.updated_at = "2026-12-16T09:59:59Z".into();
            assert_eq!(reads(&set, &prefs, now), [7]);
            assert_eq!(select(&set, &targets, &prefs).deferred, Some(7));
            assert_eq!(reads(&set, &prefs, now + time::Duration::minutes(4)), [7]);
            set.rows.insert(7, launch_row(7, &prefs));
            prefs
                .terminal_queues
                .entry(crate::process::current_hostname())
                .or_default()
                .entries
                .push(crate::scheduler::SchedulerTerminalQueueEntry {
                    number: 7,
                    queued_at: T0.into(),
                    ..Default::default()
                });
            assert_eq!(reads(&set, &prefs, now), [7]);
            assert_eq!(
                reads(&set, &prefs, now + time::Duration::minutes(5)),
                [3, 5, 7]
            );
            assert_eq!(reads(&set, &prefs, now + time::Duration::minutes(3)), [7]);
            prefs.effect_authority_epoch += 1;
            assert_eq!(reads(&set, &prefs, now), [3, 5, 7]);
        }

        #[test]
        fn snapshot_holds_the_frontier_and_rechecks_only_the_claimed_revision() {
            let temp = tempdir().unwrap();
            let mut set = held_set(temp.path());
            let prefs = crate::SchedulerPrefs::default();
            let targets = MonitorWorkingSetTargets {
                queue: vec![7, 3],
                head: vec![7, 3],
                active: vec![],
            };
            let make = |number| launch_row(number, &prefs);
            set.rows.insert(3, make(3));
            let select = |set: &MonitorWorkingSet| {
                crate::scheduler_worker::CandidateSnapshot::select(
                    Some(set),
                    &targets,
                    &prefs,
                    at(T0),
                )
            };
            assert!(select(&set).confirmed.is_empty(), "no overtaking");
            set.rows.insert(7, make(7));
            let ready = select(&set);
            assert_eq!(ready.confirmed.len(), 2);
            // When a reconciliation ran out of time, the ones the last complete
            // one applied can still start, in the order of the queue.
            let mut monitor =
                crate::SchedulerState::with_prefs(crate::SchedulerConfig::default(), prefs.clone());
            let listed = |number: u64| set.rows[&number].evidence.launch.as_ref().unwrap();
            monitor.record_candidate(listed(3).value.issue.clone());
            assert!(
                ready.confirmed_as_reconciled(&monitor).is_empty(),
                "#3 waits behind #7, which nobody has reconciled"
            );
            monitor.record_candidate(listed(7).value.issue.clone());
            assert_eq!(
                ready.confirmed_as_reconciled(&monitor),
                BTreeSet::from([3, 7])
            );
            let mut newer = listed(3).value.issue.clone();
            newer.updated_at = Some("2026-12-16T09:00:00Z".into());
            monitor.record_candidate(newer);
            assert_eq!(ready.confirmed_as_reconciled(&monitor), BTreeSet::from([7]));
            let mut held = set.clone();
            held.rows
                .get_mut(&7)
                .unwrap()
                .evidence
                .launch
                .as_mut()
                .unwrap()
                .value
                .hold = Some(crate::scheduler::SchedulerOpenPrHold {
                pr_number: 70,
                lifecycle: "open".into(),
                auto_merge_enabled: None,
            });
            let proposal = select(&held);
            assert!(proposal.confirmed.contains(&3));
            assert!(proposal.current_for(&held, &prefs, 3, at(T0)));
            assert!(
                !proposal.current_for(&set, &prefs, 3, at(T0)),
                "a released predecessor needs a fresh plan"
            );
            let mut aged = held.clone();
            let evidence = &mut aged.rows.get_mut(&7).unwrap().evidence;
            for stamp in [
                &mut evidence.launch.as_mut().unwrap().fetched_at,
                &mut evidence.linked_prs.as_mut().unwrap().fetched_at,
            ] {
                *stamp = "2026-12-16T09:55:11Z".into();
            }
            let t = at("2026-12-16T10:00:10Z");
            let pending = crate::scheduler_worker::CandidateSnapshot::select(
                Some(&aged),
                &targets,
                &prefs,
                t,
            );
            assert!(!pending.unread.contains(&7));
            let later = crate::scheduler_worker::CandidateSnapshot::select(
                Some(&aged),
                &targets,
                &prefs,
                t + time::Duration::seconds(2),
            );
            assert!(
                later.unread.contains(&7),
                "still open, only its evidence is too old"
            );
            assert!(pending.current_for(&aged, &prefs, 3, t));
            assert!(!pending.current_for(&aged, &prefs, 3, t + time::Duration::seconds(2)));
            assert!(pending.current_for(&held, &prefs, 3, t + time::Duration::seconds(2)));
            set.rows.remove(&3);
            set.generation += 1;
            assert!(ready.current_for(&set, &prefs, 7, at(T0)));
            assert!(!ready.current_for(&set, &prefs, 7, at("2026-12-16T10:06:00Z")));
            set.queue.reverse();
            assert!(!ready.current_for(&set, &prefs, 7, at(T0)));
            set.queue.reverse();
            set.rows.get_mut(&7).unwrap().open = false;
            assert!(!ready.current_for(&set, &prefs, 7, at(T0)));
            assert!(select(&set).confirmed.is_empty());

            // FR-089: a primary does not start without the Issues of its
            // bundle, so it waits until each was read or is known to be gone.
            let mut primary = make(7);
            primary.body = "Bundle-with: #43 #44".into();
            let launch = primary.evidence.launch.as_mut().unwrap();
            launch.value.issue.body = Some(primary.body.clone());
            set.rows.insert(7, primary);
            set.absent.insert(44);
            assert_eq!(
                read_beside_the_targets(Some(&set), &targets, &prefs),
                vec![43, 44]
            );
            let waiting = select(&set);
            assert_eq!(waiting.deferred, Some(7));
            assert!(waiting.confirmed.is_empty(), "no overtaking");
            let mut member = make(43);
            member.scope = MonitorWorkingSetScope::Named;
            set.rows.insert(43, member);
            let read = select(&set);
            assert!(read.confirmed.contains(&7));
            assert!(read.rows.contains_key(&43), "the scan sees its body");
        }

        /// Scheduler FR-003: the label tells the PM about an Issue that nobody
        /// queued, and is read on until it comes off or the Issue closes.
        #[test]
        fn an_urgent_issue_that_is_not_queued_is_read_for_the_pm() {
            let temp = tempdir().unwrap();
            let cache_root = temp.path();
            held_set(cache_root);
            run_pass(
                cache_root,
                &held_targets(),
                at("2026-12-16T10:10:00Z"),
                &mut |_| {
                    Ok(page(vec![
                        rest_row(50, "2026-12-16T10:05:00Z", &["bug", "Urgent"], false),
                        rest_row(51, "2026-12-16T10:05:00Z", &["bug"], false),
                    ]))
                },
                &mut no_issue_reads,
                &mut |_| {},
            )
            .unwrap();
            let set = load_monitor_working_set(cache_root, REPO).unwrap();
            assert_eq!(set.rows[&50].scope, MonitorWorkingSetScope::Named);
            assert!(!set.rows.contains_key(&51));

            let mut monitor = crate::SchedulerState::with_prefs(
                crate::SchedulerConfig::default(),
                Default::default(),
            );
            let issue = crate::SchedulerIssue {
                author_login: None,
                number: 50,
                title: "Issue 50".into(),
                body: Some(String::new()),
                labels: vec!["urgent".into()],
                updated_at: Some(T0.into()),
                url: None,
                state: crate::SchedulerIssueState::Open,
                readiness: crate::SchedulerReadiness::NotApplicable,
            };
            monitor.observe_urgent_issue(&issue, T0);
            let watched = |monitor: &crate::SchedulerState| {
                read_beside_the_targets(None, &held_targets(), &monitor.prefs())
            };
            assert_eq!(watched(&monitor), vec![50]);
            monitor.terminal_queue_push(&[50], "pm", T0);
            assert!(watched(&monitor).is_empty(), "the queue reads it now");
        }

        #[test]
        fn evidence_requires_a_known_revision_and_nonnegative_age() {
            let observed = MonitorWorkingSetObserved {
                value: (),
                fetched_at: T0.into(),
                for_revision: T0.into(),
            };
            assert!(observed.is_current(T0, at("2026-12-16T10:04:59Z")));
            assert!(!observed.is_current(T0, at("2026-12-16T09:59:59Z")));
            assert!(!observed.is_current(T0, at("2026-12-16T10:05:01Z")));
            let unknown = MonitorWorkingSetObserved {
                for_revision: String::new(),
                ..observed
            };
            assert!(!unknown.is_current("", at(T0)));
        }

        #[test]
        fn contradictory_timeline_does_not_authorize_or_discard_an_independent_row() {
            let temp = tempdir().unwrap();
            held_set(temp.path());
            let pass = refresh_monitor_working_set_with(
                temp.path(),
                REPO,
                &held_targets(),
                at(T0),
                MonitorWorkingSetReaders {
                    page: &mut |_| Ok(page(vec![])),
                    issue: &mut no_issue_reads,
                    linked_prs: &mut |_| {
                        Ok([
                            (7, vec![linked_pr(70, "OPEN"), linked_pr(70, "MERGED")]),
                            (9, vec![]),
                        ]
                        .into())
                    },
                },
                &mut |_| {},
            )
            .unwrap();
            let set = load_monitor_working_set(temp.path(), REPO).unwrap();
            assert!(set.rows[&7].evidence.linked_prs.is_none());
            assert!(pass.failures.iter().any(|reason| reason.contains("#7")));
            assert!(set.rows[&9].evidence.linked_prs.is_some());
        }

        /// PR 3a: evidence is read again for a new revision or once it is
        /// older than its maximum age; current evidence is reused. An Issue
        /// the batch did not answer stays unobserved.
        #[test]
        fn evidence_follows_the_revision_and_its_age() {
            let temp = tempdir().unwrap();
            let cache_root = temp.path();
            held_set(cache_root);
            run_pass(
                cache_root,
                &held_targets(),
                at("2026-12-16T10:10:00Z"),
                &mut |_| Ok(page(vec![])),
                &mut no_issue_reads,
                &mut |_| {},
            )
            .unwrap();

            // #7 changes revision; #9 is untouched and still current.
            let mut batches = Vec::new();
            refresh_monitor_working_set_with(
                cache_root,
                REPO,
                &held_targets(),
                at("2026-12-16T10:12:00Z"),
                MonitorWorkingSetReaders {
                    page: &mut |_| {
                        Ok(page(vec![rest_row(
                            7,
                            "2026-12-16T10:11:00Z",
                            &["bug"],
                            false,
                        )]))
                    },
                    issue: &mut no_issue_reads,
                    linked_prs: &mut |numbers| {
                        batches.push(numbers.to_vec());
                        Ok(BTreeMap::new())
                    },
                },
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(batches, vec![vec![7]], "only the changed revision");
            let set = load_monitor_working_set(cache_root, REPO).unwrap();
            assert!(
                set.rows[&7].evidence.linked_prs.is_none(),
                "an unanswered Issue stays unobserved, never empty"
            );
            assert!(set.rows[&9].evidence.linked_prs.is_some());

            // Past the maximum age, #9 is read again as well.
            let mut batches = Vec::new();
            refresh_monitor_working_set_with(
                cache_root,
                REPO,
                &held_targets(),
                at("2026-12-16T10:16:00Z"),
                MonitorWorkingSetReaders {
                    page: &mut |_| Ok(page(vec![])),
                    issue: &mut no_issue_reads,
                    linked_prs: &mut |numbers| {
                        batches.push(numbers.to_vec());
                        Err("GraphQL: timeout".into())
                    },
                },
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(batches, vec![vec![7, 9]]);
            let set = load_monitor_working_set(cache_root, REPO).unwrap();
            assert!(
                set.rows[&9].evidence.linked_prs.is_some(),
                "a failed read keeps the last evidence; its age marks it stale"
            );
        }

        /// The reader passes once a minute. Evidence that would be too old
        /// before the next pass is renewed in this one, and the permission to
        /// start stays while the pull requests are the same.
        #[test]
        fn evidence_is_renewed_before_it_is_too_old() {
            for (changed, kept) in [(false, true), (true, false)] {
                let temp = tempdir().unwrap();
                let cache_root = temp.path();
                let mut set = held_set(cache_root);
                let mut head = row(7, T0, MonitorWorkingSetScope::Head);
                head.evidence.linked_prs = Some(MonitorWorkingSetObserved {
                    value: vec![linked_pr(70, "CLOSED")],
                    fetched_at: T0.into(),
                    for_revision: T0.into(),
                });
                head.evidence.launch = Some(MonitorWorkingSetObserved {
                    value: MonitorLaunchEvidence {
                        issue: crate::SchedulerIssue {
                            number: 7,
                            title: head.title.clone(),
                            body: Some(head.body.clone()),
                            author_login: head.author_login.clone(),
                            labels: head.labels.clone(),
                            updated_at: Some(T0.into()),
                            url: None,
                            state: crate::SchedulerIssueState::Open,
                            readiness: crate::SchedulerReadiness::NotApplicable,
                        },
                        delivery: None,
                        completed: false,
                        hold: None,
                        urgent: None,
                        protection: None,
                        authority: 0,
                        queue_version: "queue".into(),
                    },
                    fetched_at: T0.into(),
                    for_revision: T0.into(),
                });
                set.rows.insert(7, head);
                publish_monitor_working_set(cache_root, &mut set, at(T0)).unwrap();
                let read = |time: &str| {
                    let mut asked = Vec::new();
                    refresh_monitor_working_set_with(
                        cache_root,
                        REPO,
                        &held_targets(),
                        at(time),
                        MonitorWorkingSetReaders {
                            page: &mut |_| Ok(page(vec![])),
                            issue: &mut no_issue_reads,
                            linked_prs: &mut |numbers| {
                                asked.extend_from_slice(numbers);
                                let state = if changed { "OPEN" } else { "CLOSED" };
                                Ok(numbers
                                    .iter()
                                    .map(|number| (*number, vec![linked_pr(70, state)]))
                                    .collect())
                            },
                        },
                        &mut |_| {},
                    )
                    .unwrap();
                    asked.contains(&7)
                };
                assert!(!read("2026-12-16T10:03:00Z"), "still good for a pass");
                assert!(read("2026-12-16T10:04:30Z"), "too old at the next pass");
                let row = &load_monitor_working_set(cache_root, REPO).unwrap().rows[&7];
                assert_eq!(row.evidence.launch.is_some(), kept);
            }
        }

        /// FR-8651-8: generations never go back, even after the file is lost;
        /// a file written for another repository is never reused.
        #[test]
        fn generation_never_goes_back_after_a_rebuild() {
            let temp = tempdir().unwrap();
            let cache_root = temp.path();
            let mut set = MonitorWorkingSet::empty(REPO);
            set.rows.insert(7, row(7, T0, MonitorWorkingSetScope::Head));
            let first = seed(cache_root, &mut set, T0);
            fs::write(monitor_working_set_path(cache_root), b"{broken").unwrap();
            assert!(load_monitor_working_set(cache_root, REPO).is_none());
            let pass = run_pass(
                cache_root,
                &MonitorWorkingSetTargets {
                    queue: vec![7],
                    head: vec![7],
                    active: vec![],
                },
                at("2026-12-16T10:00:01Z"),
                &mut |path| panic!("no cursor, no list read: {path}"),
                &mut |number| Ok(snapshot(number, T0, &["bug"])),
                &mut |_| {},
            )
            .unwrap();
            assert!(pass.published_generation.unwrap() > first);
            assert!(load_monitor_working_set(cache_root, "other/repo").is_none());
        }
    }

    #[test]
    fn repository_labels_rejects_unbound_and_other_repository_cache() {
        let temp = tempdir().unwrap();
        for cached in [
            r#"[{"name":"wrong","color":"123abc"}]"#,
            r#"{"repository":"other/repo","labels":[{"name":"wrong","color":"123abc"}]}"#,
        ] {
            fs::write(temp.path().join("repository-labels.json"), cached).unwrap();
            let snapshot = load_repository_labels_with(temp.path(), "o/r", false, |path| {
                assert_eq!(path, "repos/o/r/labels?per_page=100&page=1");
                Ok("HTTP/2 200 OK\n\n[{\"name\":\"origin\",\"color\":\"123abc\"}]".into())
            });
            assert!(snapshot.loaded && snapshot.error.is_none(), "{snapshot:?}");
            assert_eq!(snapshot.labels[0].name, "origin");
        }
    }

    #[test]
    fn repository_labels_cache_reuses_complete_catalog_and_preserves_failed_refresh() {
        let temp = tempdir().unwrap();
        let mut calls = Vec::new();
        let first = load_repository_labels_with(temp.path(), "o/r", false, |path| {
            calls.push(path.to_string());
            Ok(if calls.len() == 1 {
                "HTTP/2 200 OK\nLink: <https://api.github.com/repos/o/r/labels?page=2>; rel=\"next\"\n\n[{\"name\":\"bug\",\"color\":\"d73a4a\"}]".into()
            } else {
                "HTTP/2 200 OK\n\n[{\"name\":\"backend\",\"color\":\"123abc\"}]".into()
            })
        });
        assert_eq!(calls.len(), 2, "all label pages must be collected");
        assert!(first.loaded && first.error.is_none());
        assert_eq!(first.labels.len(), 2);
        let cached = load_repository_labels_with(temp.path(), "o/r", false, |_| {
            panic!("opening settings again must not refetch a cached catalog")
        });
        assert_eq!(cached.labels, first.labels);
        let failed =
            load_repository_labels_with(temp.path(), "o/r", true, |_| Err("offline".into()));
        assert!(failed.loaded);
        assert_eq!(failed.error.as_deref(), Some("offline"));
        assert_eq!(failed.labels, first.labels);
        let retained = load_repository_labels_with(temp.path(), "o/r", false, |_| {
            panic!("failed refresh must leave the persisted catalog intact")
        });
        assert_eq!(retained.labels, first.labels);
    }

    /// Issue #9051: the labels of one repository are read while GitHub has not
    /// answered for another.
    #[test]
    fn labels_of_one_repository_do_not_wait_for_another() {
        let (one, two) = (tempdir().unwrap(), tempdir().unwrap());
        let label =
            |name: &str| format!("HTTP/2 200 OK\n\n[{{\"name\":\"{name}\",\"color\":\"123abc\"}}]");
        let first = load_repository_labels_with(one.path(), "o/one", false, |_| {
            let second =
                load_repository_labels_with(two.path(), "o/two", false, |_| Ok(label("two")));
            assert_eq!(second.labels[0].name, "two");
            Ok(label("one"))
        });
        assert_eq!(first.labels[0].name, "one");
    }

    #[test]
    fn repository_labels_distinguishes_empty_catalog_from_initial_failure() {
        let temp = tempdir().unwrap();
        let failed =
            load_repository_labels_with(temp.path(), "o/r", false, |_| Err("offline".into()));
        assert!(!failed.loaded);
        assert!(failed.labels.is_empty());
        let empty = load_repository_labels_with(temp.path(), "o/r", false, |_| {
            Ok("HTTP/2 200 OK\n\n[]".into())
        });
        assert!(empty.loaded && empty.labels.is_empty() && empty.error.is_none());
        let cached = load_repository_labels_with(temp.path(), "o/r", false, |_| {
            panic!("a successfully loaded empty catalog is cached")
        });
        assert!(cached.loaded && cached.error.is_none());
    }

    #[test]
    fn optional_monitor_refresh_budget_is_not_an_error_but_explicit_refresh_is() {
        let temp = tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let _expired = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::operation_deadline::now(),
        );
        let cache = temp.path().join("cache");
        let error = sync_issue_cache_from_remote_for_monitor(temp.path(), &cache).unwrap_err();
        assert!(error.contains("deadline expired"), "{error}");
        assert!(gwt_core::error_ledger::list_since(None).unwrap().is_empty());

        sync_issue_cache_from_remote(temp.path(), &cache).unwrap_err();
        let rows = gwt_core::error_ledger::list_since(None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].kind,
            gwt_core::error_ledger::ErrorKind::CacheRefreshFailure
        );
    }

    fn clear_gh_sandbox_markers() -> Vec<gwt_core::test_support::ScopedEnvOverride> {
        [
            "GWT_TEST_GH_SANDBOX",
            "GWT_TEST_GH",
            "GWT_FAKE_GH_MODE",
            "GWT_ALLOW_REAL_GH",
        ]
        .into_iter()
        .map(gwt_core::test_support::ScopedEnvOverride::unset)
        .collect()
    }

    // Issue #3675 AC-2: this module spawns `gh` directly (not through
    // `spawn_logged`), so it must apply the unsandboxed-gh test guard itself —
    // otherwise a test that forgets its fake silently reaches the real GitHub
    // API and, once rate-limited, poisons the process-global quota gate for
    // every other test in the binary.
    #[test]
    fn unsandboxed_gh_issue_command_is_refused_in_tests() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _markers = clear_gh_sandbox_markers();
        let temp = tempdir().expect("tempdir");

        let error = run_gh_issue_command(temp.path(), &["issue", "list"], "gh issue list")
            .expect_err("an unsandboxed gh read must be refused in test builds");

        assert!(
            error.contains(gwt_core::process_console::REAL_GH_BLOCKED_ERROR_CODE),
            "refusal must carry the machine-readable code: {error}"
        );
    }

    #[test]
    fn unsandboxed_issue_label_write_is_refused_in_tests() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _markers = clear_gh_sandbox_markers();
        let temp = tempdir().expect("tempdir");

        let error = run_gh_issue_command(
            temp.path(),
            &["issue", "edit", "42", "--add-label", "bug"],
            "label write",
        )
        .expect_err("an unsandboxed gh label write must be refused in test builds");

        assert!(
            error.contains(gwt_core::process_console::REAL_GH_BLOCKED_ERROR_CODE),
            "refusal must carry the machine-readable code: {error}"
        );
    }

    #[test]
    fn repo_slug_root_uses_repo_hash_subdirectory() {
        let root = issue_cache_root_for_repo_slug("example", "repo");
        let expected = compute_repo_hash("https://github.com/example/repo.git");
        assert!(root.ends_with(format!("issues/{}", expected.as_str())));
    }

    #[test]
    fn detached_root_uses_isolated_subdirectory() {
        assert!(detached_issue_cache_root().ends_with("issues/__detached__"));
    }

    #[test]
    fn parse_issue_list_snapshots_parses_list_payload() {
        let snapshots = parse_issue_list_snapshots(
            r#"[{
                "number": 1776,
                "title": "Launch Agent issue linkage",
                "author": {"login": "OriginalCreator"},
                "body": "Body",
                "labels": [{"name": "ux"}],
                "state": "OPEN",
                "url": "https://github.com/example/repo/issues/1776",
                "updatedAt": "2026-04-13T00:00:00Z"
            }]"#,
        )
        .expect("parse snapshots");
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].number.0, 1776);
        assert_eq!(
            snapshots[0].author_login.as_deref(),
            Some("OriginalCreator")
        );
        assert_eq!(snapshots[0].title, "Launch Agent issue linkage");
        assert_eq!(snapshots[0].body, "Body");
        assert_eq!(snapshots[0].labels, vec!["ux".to_string()]);
        assert_eq!(snapshots[0].updated_at.0, "2026-04-13T00:00:00Z");
    }

    #[test]
    fn cache_entry_detection_and_detached_sync_short_circuit_non_repo_paths() {
        let temp = tempdir().expect("tempdir");
        let cache_root = temp.path().join("issues");
        fs::create_dir_all(cache_root.join("not-an-issue")).expect("create cache dir");
        assert!(!issue_cache_has_entries(&cache_root));

        fs::create_dir_all(cache_root.join("1234")).expect("create numeric issue dir");
        assert!(issue_cache_has_entries(&cache_root));

        let repo_path = temp.path().join("plain-dir");
        fs::create_dir_all(&repo_path).expect("create repo path");
        assert_eq!(
            issue_cache_root_for_repo_path_or_detached(&repo_path),
            detached_issue_cache_root()
        );
        assert!(sync_issue_cache_from_remote_if_missing(&repo_path, &cache_root).is_ok());
    }

    #[test]
    fn parse_issue_list_snapshots_defaults_missing_fields_and_closed_state() {
        let snapshots = parse_issue_list_snapshots(
            r#"[{
                "number": 12,
                "title": "Closed issue",
                "state": "closed",
                "labels": [{}]
            }]"#,
        )
        .expect("parse snapshots");

        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].number.0, 12);
        assert_eq!(snapshots[0].body, "");
        assert!(snapshots[0].labels.is_empty());
        assert_eq!(snapshots[0].state, IssueState::Closed);
        assert_eq!(
            snapshots[0].updated_at,
            UpdatedAt::new("1970-01-01T00:00:00Z")
        );

        let err = parse_issue_list_snapshots("{not-json").unwrap_err();
        assert!(!err.is_empty());
    }

    #[test]
    fn issue_cache_refresh_limit_is_high_enough_for_large_repositories() {
        assert_eq!(ISSUE_CACHE_REFRESH_LIMIT, "1000");
        assert_eq!(
            ISSUE_CACHE_REFRESH_LIMIT.parse::<usize>().unwrap(),
            gwt_git::gh_rest::REST_MAX_PAGES_PER_READ * gwt_git::gh_rest::REST_PAGE_SIZE
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn issue_5730_failed_monitor_refresh_reuses_pages_but_queue_and_explicit_refresh_stay_live() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let temp = tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        for args in [
            vec!["init"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/example/cache-retry.git",
            ],
        ] {
            let output = gwt_core::process::hidden_command("git")
                .args(args)
                .current_dir(temp.path())
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        let cache_root = temp.path().join("cache");
        let log = temp.path().join("calls.txt");
        let fake = temp.path().join("gh.cmd");
        fs::write(
            &fake,
            r#"@echo off
if "%~2"=="repos/{owner}/{repo}/issues?state=open&labels=gwt-queued&sort=created&direction=desc&per_page=100&page=1" (
  echo queue>>"%GWT_5730_CALLS%"
  if "%GWT_5730_MODE%"=="fail" (
    echo HTTP/2.0 503 queue unavailable
    echo.
    echo []
    exit /b 0
  )
  echo HTTP/2.0 200 OK
  echo.
  echo [{"number":7,"title":"fresh queue","state":"open","labels":[{"name":"gwt-queued"}]}]
  exit /b 0
)
echo general>>"%GWT_5730_CALLS%"
echo HTTP/2.0 200 OK
echo.
echo [{"number":8,"title":"older open issue","state":"open","updated_at":"2026-10-18T00:00:00Z"}]
"#,
        )
        .unwrap();
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake);
        let _log = gwt_core::test_support::ScopedEnvOverride::set("GWT_5730_CALLS", &log);
        let _mode = gwt_core::test_support::ScopedEnvOverride::set("GWT_5730_MODE", "fail");
        for refresh in [
            sync_issue_cache_from_remote_for_monitor(temp.path(), &cache_root),
            sync_issue_cache_from_remote_if_stale(temp.path(), &cache_root, ISSUE_CACHE_TTL)
                .map(|_| ()),
        ] {
            let error = refresh.unwrap_err();
            assert!(error.contains("queue unavailable"), "{error}");
            assert!(!issue_cache_refresh_meta_path(&cache_root).exists());
        }
        let authoritative = IssueSnapshot {
            author_login: None,
            number: IssueNumber(8),
            title: "newer closed issue".into(),
            body: String::new(),
            labels: vec![],
            state: IssueState::Closed,
            updated_at: UpdatedAt::new("2026-10-18T01:00:00Z"),
            comments: vec![],
        };
        Cache::new(cache_root.clone())
            .write_snapshot(&authoritative)
            .unwrap();
        let _success = gwt_core::test_support::ScopedEnvOverride::set("GWT_5730_MODE", "ok");
        assert!(
            sync_issue_cache_from_remote_if_stale(temp.path(), &cache_root, ISSUE_CACHE_TTL)
                .unwrap()
        );
        let entry = Cache::new(cache_root.clone())
            .load_entry(IssueNumber(7))
            .unwrap();
        assert_eq!(entry.snapshot.title, "fresh queue");
        let retained = Cache::new(cache_root.clone())
            .load_entry(IssueNumber(8))
            .unwrap();
        assert_eq!(
            retained.snapshot, authoritative,
            "retry cannot roll back a newer targeted refresh"
        );
        assert_eq!(
            fs::read_to_string(&log)
                .unwrap()
                .lines()
                .filter(|line| *line == "general")
                .count(),
            1
        );
        assert_eq!(
            fs::read_to_string(&log)
                .unwrap()
                .lines()
                .filter(|line| *line == "queue")
                .count(),
            3
        );
        sync_issue_cache_from_remote(temp.path(), &cache_root).unwrap();
        assert_eq!(
            fs::read_to_string(&log)
                .unwrap()
                .lines()
                .filter(|line| *line == "general")
                .count(),
            2
        );
        let snapshot = BudgetLedger::global().snapshot(UtcTimestamp::now());
        let sources = &snapshot.local["core"].points_last_hour_by_source;
        for (caller, expected) in [("issue-cache.refresh", 2), ("issue-cache.queued-issues", 4)] {
            assert_eq!(
                sources
                    .iter()
                    .filter(|(source, _)| source.ends_with(&format!("[{caller}]")))
                    .map(|(_, count)| count)
                    .sum::<u64>(),
                expected
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn sync_issue_cache_from_remote_writes_entries_and_surfaces_gh_failures() {
        // `GWT_TEST_GH` is process-global and the daemon scan tests hold the
        // env lock while they point it at their own fake; hold both so neither
        // family sees the other's fake vanish mid-test.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let temp = tempdir().expect("tempdir");
        let repo_path = temp.path().join("repo");
        let cache_root = temp.path().join("cache");
        let empty_cache_root = temp.path().join("empty-cache");
        fs::create_dir_all(&repo_path).expect("create repo path");
        let fake_gh = repo_path.join("gh.cmd");
        fs::write(
            &fake_gh,
            "@echo off\r\n\
if /I \"%FAKE_GH_MODE%\"==\"fail\" (\r\n\
  >&2 echo gh api down\r\n\
  exit /b 1\r\n\
)\r\n\
echo HTTP/2.0 200 OK\r\n\
echo.\r\n\
if /I \"%FAKE_GH_MODE%\"==\"empty\" (\r\n\
  echo []\r\n\
  exit /b 0\r\n\
)\r\n\
echo [{\"number\":7,\"title\":\"Cached issue\",\"body\":\"Body\",\"labels\":[{\"name\":\"bug\"}],\"state\":\"OPEN\",\"url\":\"https://example.test/issues/7\",\"updatedAt\":\"2026-04-20T00:00:00Z\"}]\r\n\
exit /b 0\r\n",
        )
        .expect("write fake gh");
        gwt_core::process::hidden_command("git")
            .args(["init", "-b", "main"])
            .current_dir(&repo_path)
            .status()
            .expect("git init");

        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);

        let _mode = gwt_core::test_support::ScopedEnvOverride::set("FAKE_GH_MODE", "ok");
        sync_issue_cache_from_remote(&repo_path, &cache_root).expect("sync success");
        let cache = Cache::new(cache_root.clone());
        let entry = cache
            .load_entry(IssueNumber(7))
            .expect("cached issue entry should exist");
        assert_eq!(entry.snapshot.title, "Cached issue");
        assert_eq!(entry.snapshot.body, "Body");
        assert_eq!(entry.snapshot.labels, vec!["bug".to_string()]);

        let _mode = gwt_core::test_support::ScopedEnvOverride::set("FAKE_GH_MODE", "empty");
        sync_issue_cache_from_remote(&repo_path, &empty_cache_root).expect("empty sync succeeds");
        assert!(empty_cache_root.is_dir());
        let entries = fs::read_dir(&empty_cache_root)
            .expect("read empty cache")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect empty cache entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].file_name().to_string_lossy(),
            ISSUE_CACHE_REFRESH_META_FILE
        );

        let _mode = gwt_core::test_support::ScopedEnvOverride::set("FAKE_GH_MODE", "fail");
        let err = sync_issue_cache_from_remote(&repo_path, &cache_root).unwrap_err();
        assert!(err.contains("gh api issues: gh api down"), "{err}");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn sync_issue_cache_from_remote_fetches_full_spec_snapshots_with_comment_sections() {
        // `GWT_TEST_GH` is process-global and the daemon scan tests hold the
        // env lock while they point it at their own fake; hold both so neither
        // family sees the other's fake vanish mid-test.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let temp = tempdir().expect("tempdir");
        let repo_path = temp.path().join("repo");
        let cache_root = temp.path().join("cache");
        fs::create_dir_all(&repo_path).expect("create repo path");
        let fake_gh = repo_path.join("gh.cmd");
        fs::write(
            &fake_gh,
            "@echo off\r\n\
set \"gwt_arg1=%~1\"\r\n\
set \"gwt_arg2=%~2\"\r\n\
if /I \"%gwt_arg1%\"==\"api\" set \"GWT_FAKE_LIST=1\"\r\n\
if /I \"%gwt_arg1% %gwt_arg2%\"==\"issue list\" set \"GWT_FAKE_LIST=1\"\r\n\
if /I \"%GWT_FAKE_LIST%\"==\"1\" (\r\n\
  echo HTTP/2.0 200 OK\r\n\
  echo.\r\n\
  echo [{\"number\":7,\"title\":\"Cached spec\",\"body\":\"<!-- gwt-spec id=7 version=1 -->\\n<!-- sections:\\nplan=comment:700\\nspec=body\\ntasks=body\\n-->\\n\\n<!-- artifact:spec BEGIN -->\\nSpec body\\n<!-- artifact:spec END -->\\n\\n<!-- artifact:tasks BEGIN -->\\n- [ ] T-001\\n<!-- artifact:tasks END -->\",\"labels\":[{\"name\":\"gwt-spec\"}],\"state\":\"OPEN\",\"url\":\"https://example.test/issues/7\",\"updatedAt\":\"2026-04-20T00:00:00Z\"}]\r\n\
  exit /b 0\r\n\
)\r\n\
if /I \"%gwt_arg1% %gwt_arg2%\"==\"issue view\" (\r\n\
  echo {\"number\":7,\"title\":\"Cached spec\",\"body\":\"<!-- gwt-spec id=7 version=1 -->\\n<!-- sections:\\nplan=comment:700\\nspec=body\\ntasks=body\\n-->\\n\\n<!-- artifact:spec BEGIN -->\\nSpec body\\n<!-- artifact:spec END -->\\n\\n<!-- artifact:tasks BEGIN -->\\n- [ ] T-001\\n<!-- artifact:tasks END -->\",\"labels\":[{\"name\":\"gwt-spec\"}],\"state\":\"OPEN\",\"updatedAt\":\"2026-04-20T00:00:00Z\",\"comments\":[{\"id\":\"IC_kwDOExample\",\"url\":\"https://github.com/example/repo/issues/7#issuecomment-700\",\"body\":\"<!-- artifact:plan BEGIN -->\\nPlan body\\n<!-- artifact:plan END -->\",\"createdAt\":\"2026-04-20T00:00:00Z\"}]}\r\n\
  exit /b 0\r\n\
)\r\n\
>&2 echo unexpected gh invocation %*\r\n\
exit /b 1\r\n",
        )
        .expect("write fake gh");
        gwt_core::process::hidden_command("git")
            .args(["init", "-b", "main"])
            .current_dir(&repo_path)
            .status()
            .expect("git init");

        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);

        sync_issue_cache_from_remote(&repo_path, &cache_root).expect("sync success");
        let cache = Cache::new(cache_root);
        let entry = cache
            .load_entry(IssueNumber(7))
            .expect("cached spec entry should exist");
        assert_eq!(
            entry
                .spec_body
                .sections
                .get(&gwt_github::SectionName("plan".to_string())),
            Some(&"Plan body".to_string())
        );
        assert_eq!(entry.snapshot.comments.len(), 1);
        assert_eq!(entry.snapshot.comments[0].id, gwt_github::CommentId(700));
    }

    #[cfg(unix)]
    #[test]
    fn sync_remote_detects_spec_via_body_header_when_label_missing() {
        use std::os::unix::fs::PermissionsExt;

        // `GWT_TEST_GH` is process-global and the daemon scan tests hold the
        // env lock while they point it at their own fake; hold both so neither
        // family sees the other's fake vanish mid-test.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let temp = tempdir().expect("tempdir");
        let repo_path = temp.path().join("repo");
        let cache_root = temp.path().join("cache");
        fs::create_dir_all(&repo_path).expect("create repo path");

        let body_escaped = "<!-- gwt-spec id=42 version=1 -->\\n\
            <!-- sections:\\nplan=comment:777\\nspec=body\\ntasks=body\\n-->\\n\\n\
            <!-- artifact:spec BEGIN -->\\nSpec body\\n<!-- artifact:spec END -->\\n\\n\
            <!-- artifact:tasks BEGIN -->\\n- [ ] T-001\\n<!-- artifact:tasks END -->";
        let list_json = format!(
            r#"[{{"number":42,"title":"Stripped label spec","body":"{body_escaped}","labels":[],"state":"OPEN","url":"https://example.test/issues/42","updatedAt":"2026-05-20T00:00:00Z"}}]"#,
        );
        let view_json = format!(
            r#"{{"number":42,"title":"Stripped label spec","body":"{body_escaped}","labels":[],"state":"OPEN","updatedAt":"2026-05-20T00:00:00Z","comments":[{{"id":"IC_kwDOTest","url":"https://github.com/example/repo/issues/42#issuecomment-777","body":"<!-- artifact:plan BEGIN -->\nPlan body for stripped\n<!-- artifact:plan END -->","createdAt":"2026-05-20T00:00:00Z"}}]}}"#,
        );
        let fake_gh = repo_path.join("fake-gh");
        let script = format!(
            "#!/bin/sh\n\
echo \"$GH_REPO\" >> \"$0.repositories\"\n\
if [ \"$1 $2\" = \"issue list\" ] || [ \"$1\" = \"api\" ]; then\n\
  printf 'HTTP/2.0 200 OK\\n\\r\\n'\n\
  cat <<'JSON'\n\
{list_json}\n\
JSON\n\
  exit 0\n\
fi\n\
if [ \"$1 $2\" = \"issue view\" ]; then\n\
  cat <<'JSON'\n\
{view_json}\n\
JSON\n\
  exit 0\n\
fi\n\
echo \"unexpected gh invocation $*\" >&2\n\
exit 1\n",
        );
        fs::write(&fake_gh, script).expect("write fake gh");
        fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755)).expect("chmod fake gh");

        gwt_core::process::hidden_command("git")
            .args(["init", "-b", "main"])
            .current_dir(&repo_path)
            .status()
            .expect("git init");
        // `gh` alone would read the parent of a fork.
        for (name, repository) in [("upstream", "parent"), ("origin", "someone")] {
            let url = format!("https://github.com/{repository}/project.git");
            let added = gwt_core::process::hidden_command("git")
                .args(["remote", "add", name, &url])
                .current_dir(&repo_path)
                .status();
            assert!(added.expect("git remote").success());
        }

        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);

        let result = sync_issue_cache_from_remote(&repo_path, &cache_root);

        result.expect("sync should succeed when body header marks the issue as a spec");
        let read = fs::read_to_string(repo_path.join("fake-gh.repositories")).unwrap();
        assert!(read.lines().count() >= 3, "{read}");
        assert!(read.lines().all(|line| line == "someone/project"), "{read}");

        let cache = Cache::new(cache_root);
        let entry = cache
            .load_entry(IssueNumber(42))
            .expect("cached entry must exist");
        assert_eq!(
            entry
                .spec_body
                .sections
                .get(&gwt_github::SectionName("plan".to_string())),
            Some(&"Plan body for stripped".to_string()),
            "plan section content from comment must be present even without SPEC header"
        );
        assert_eq!(entry.snapshot.comments.len(), 1);
        assert_eq!(entry.snapshot.comments[0].id, gwt_github::CommentId(777));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn targeted_issue_refresh_writes_one_snapshot_without_marking_full_cache_fresh() {
        // `GWT_TEST_GH` is process-global and the daemon scan tests hold the
        // env lock while they point it at their own fake; hold both so neither
        // family sees the other's fake vanish mid-test.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let temp = tempdir().expect("tempdir");
        let repo_path = temp.path().join("repo");
        let cache_root = temp.path().join("cache");
        fs::create_dir_all(&repo_path).expect("create repo path");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "-b", "main"])
            .current_dir(&repo_path)
            .output()
            .expect("git init");
        assert!(init.status.success());

        write_issue_cache_refresh_meta(&cache_root, Duration::from_secs(60))
            .expect("write initial full refresh metadata");
        let meta_before = fs::read(issue_cache_refresh_meta_path(&cache_root))
            .expect("read initial refresh metadata");

        let body = "<!-- gwt-spec id=42 version=1 -->\\n\
            <!-- sections:\\nplan=comment:777\\nspec=body\\ntasks=body\\n-->\\n\\n\
            <!-- artifact:spec BEGIN -->\\nSpec body\\n<!-- artifact:spec END -->\\n\\n\
            <!-- artifact:tasks BEGIN -->\\n- [ ] T-001\\n<!-- artifact:tasks END -->";
        let view_json = format!(
            r#"{{"number":42,"title":"Targeted spec","body":"{body}","labels":[{{"name":"design"}}],"state":"OPEN","updatedAt":"2026-08-05T10:00:00Z","comments":[{{"id":"IC_kwDOTest","url":"https://github.com/example/repo/issues/42#issuecomment-777","body":"<!-- artifact:plan BEGIN -->\nPlan body\n<!-- artifact:plan END -->","createdAt":"2026-08-05T10:00:00Z"}}]}}"#,
        );
        let fake_gh = repo_path.join("gh.cmd");
        fs::write(
            &fake_gh,
            format!(
                "@echo off\r\n\
if /I \"%~1 %~2 %~3\"==\"issue view 42\" (\r\n\
  echo {view_json}\r\n\
  exit /b 0\r\n\
)\r\n\
>&2 echo unexpected gh invocation %*\r\n\
exit /b 1\r\n"
            ),
        )
        .expect("write fake gh");

        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        let result =
            refresh_issue_cache_entry_from_remote(&repo_path, &cache_root, IssueNumber(42));

        result.expect("targeted refresh succeeds");
        assert_eq!(
            fs::read(issue_cache_refresh_meta_path(&cache_root))
                .expect("read refresh metadata after target update"),
            meta_before,
            "one Issue refresh must not claim that the complete cache is fresh"
        );
        let entry = Cache::new(cache_root)
            .load_entry(IssueNumber(42))
            .expect("targeted snapshot parses");
        assert_eq!(entry.snapshot.updated_at.0, "2026-08-05T10:00:00Z");
        assert_eq!(entry.snapshot.comments.len(), 1);
        assert_eq!(entry.snapshot.comments[0].id, CommentId(777));
        assert_eq!(
            entry
                .spec_body
                .sections
                .get(&gwt_github::SectionName("plan".to_string()))
                .map(String::as_str),
            Some("Plan body")
        );
    }

    #[cfg(unix)]
    #[test]
    fn targeted_issue_refresh_writes_one_snapshot_without_marking_full_cache_fresh() {
        use std::os::unix::fs::PermissionsExt;

        // `GWT_TEST_GH` is process-global and the daemon scan tests hold the
        // env lock while they point it at their own fake; hold both so neither
        // family sees the other's fake vanish mid-test.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let temp = tempdir().expect("tempdir");
        let repo_path = temp.path().join("repo");
        let cache_root = temp.path().join("cache");
        let invocation_log = temp.path().join("gh-invocations.log");
        fs::create_dir_all(&repo_path).expect("create repo path");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "-b", "main"])
            .current_dir(&repo_path)
            .output()
            .expect("git init");
        assert!(init.status.success());

        write_issue_cache_refresh_meta(&cache_root, Duration::from_secs(60))
            .expect("write initial full refresh metadata");
        let meta_before = fs::read(issue_cache_refresh_meta_path(&cache_root))
            .expect("read initial refresh metadata");

        let body = "<!-- gwt-spec id=42 version=1 -->\\n\
            <!-- sections:\\nplan=comment:777\\nspec=body\\ntasks=body\\n-->\\n\\n\
            <!-- artifact:spec BEGIN -->\\nSpec body\\n<!-- artifact:spec END -->\\n\\n\
            <!-- artifact:tasks BEGIN -->\\n- [ ] T-001\\n<!-- artifact:tasks END -->";
        let view_json = format!(
            r#"{{"number":42,"title":"Targeted spec","body":"{body}","labels":[{{"name":"design"}}],"state":"OPEN","updatedAt":"2026-08-05T10:00:00Z","comments":[{{"id":"IC_kwDOTest","url":"https://github.com/example/repo/issues/42#issuecomment-777","body":"<!-- artifact:plan BEGIN -->\nPlan body\n<!-- artifact:plan END -->","createdAt":"2026-08-05T10:00:00Z"}}]}}"#,
        );
        let fake_gh = repo_path.join("fake-gh");
        fs::write(
            &fake_gh,
            format!(
                "#!/bin/sh\n\
printf '%s\\n' \"$*\" >> '{}'\n\
if [ \"$1 $2 $3\" = \"issue view 42\" ]; then\n\
  cat <<'JSON'\n\
{view_json}\n\
JSON\n\
  exit 0\n\
fi\n\
printf '%s\\n' \"unexpected gh invocation $*\" >&2\n\
exit 1\n",
                invocation_log.display()
            ),
        )
        .expect("write fake gh");
        fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755)).expect("chmod fake gh");

        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        let result =
            refresh_issue_cache_entry_from_remote(&repo_path, &cache_root, IssueNumber(42));

        result.expect("targeted refresh succeeds");
        assert_eq!(
            fs::read(issue_cache_refresh_meta_path(&cache_root))
                .expect("read refresh metadata after target update"),
            meta_before,
            "one Issue refresh must not claim that the complete cache is fresh"
        );
        assert_eq!(
            fs::read_to_string(&invocation_log).expect("read invocation log"),
            "issue view 42 --json number,title,body,labels,state,updatedAt,author,comments,url\n"
        );
        let entry = Cache::new(cache_root)
            .load_entry(IssueNumber(42))
            .expect("targeted snapshot parses");
        assert_eq!(entry.snapshot.updated_at.0, "2026-08-05T10:00:00Z");
        assert_eq!(entry.snapshot.comments.len(), 1);
        assert_eq!(entry.snapshot.comments[0].id, CommentId(777));
        assert_eq!(
            entry
                .spec_body
                .sections
                .get(&gwt_github::SectionName("plan".to_string()))
                .map(String::as_str),
            Some("Plan body")
        );
    }

    #[cfg(unix)]
    #[test]
    fn sync_remote_uses_child_bare_repo_cwd_for_workspace_home() {
        use std::os::unix::fs::PermissionsExt;

        // `GWT_TEST_GH` is process-global and the daemon scan tests hold the
        // env lock while they point it at their own fake; hold both so neither
        // family sees the other's fake vanish mid-test.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let temp = tempdir().expect("tempdir");
        let workspace_home = temp.path().join("workspace");
        let bare_repo = workspace_home.join("repo.git");
        let cache_root = temp.path().join("cache");
        fs::create_dir_all(&workspace_home).expect("create workspace home");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "--bare", bare_repo.to_str().unwrap()])
            .output()
            .expect("git init bare");
        assert!(
            init.status.success(),
            "git init bare failed: {}",
            String::from_utf8_lossy(&init.stderr)
        );
        let remote = gwt_core::process::hidden_command("git")
            .args([
                "-C",
                bare_repo.to_str().unwrap(),
                "remote",
                "add",
                "origin",
                "https://github.com/example/workspace-home.git",
            ])
            .output()
            .expect("git remote add");
        assert!(
            remote.status.success(),
            "git remote add failed: {}",
            String::from_utf8_lossy(&remote.stderr)
        );

        let expected_cwd = dunce::canonicalize(&bare_repo).expect("canonical bare repo");
        let cwd_log = temp.path().join("gh-cwd.log");
        let fake_gh = temp.path().join("fake-gh");
        fs::write(
            &fake_gh,
            format!(
                "#!/bin/sh\n\
printf '%s\\n' \"$PWD\" > '{}'\n\
if [ \"$PWD\" != '{}' ]; then\n\
  printf '%s\\n' \"wrong cwd: $PWD\" >&2\n\
  exit 1\n\
fi\n\
if [ \"$1 $2\" = \"issue list\" ] || [ \"$1\" = \"api\" ]; then\n\
  printf 'HTTP/2.0 200 OK\\n\\r\\n'\n\
  printf '%s\\n' '[{{\"number\":43,\"title\":\"Workspace issue\",\"body\":\"Body\",\"labels\":[{{\"name\":\"bug\"}}],\"state\":\"OPEN\",\"url\":\"https://example.test/issues/43\",\"updatedAt\":\"2026-05-23T00:00:00Z\"}}]'\n\
  exit 0\n\
fi\n\
printf '%s\\n' \"unexpected gh invocation $*\" >&2\n\
exit 1\n",
                cwd_log.display(),
                expected_cwd.display()
            ),
        )
        .expect("write fake gh");
        fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755)).expect("chmod fake gh");
        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);

        let result = sync_issue_cache_from_remote(&workspace_home, &cache_root);

        result.expect("workspace home sync should use child bare repo cwd");
        assert_eq!(
            fs::read_to_string(&cwd_log).expect("read cwd log").trim(),
            expected_cwd.display().to_string()
        );
        let entry = Cache::new(cache_root)
            .load_entry(IssueNumber(43))
            .expect("cached issue entry should exist");
        assert_eq!(entry.snapshot.title, "Workspace issue");
    }

    #[test]
    fn issue_cache_refresh_is_stale_tracks_cache_metadata() {
        let temp = tempdir().expect("tempdir");
        let cache_root = temp.path().join("cache");
        fs::create_dir_all(cache_root.join("7")).expect("create issue cache entry");

        assert!(
            issue_cache_refresh_is_stale(&cache_root, ISSUE_CACHE_TTL),
            "cache without refresh metadata should be stale",
        );

        write_issue_cache_refresh_meta(&cache_root, Duration::from_secs(60))
            .expect("write refresh meta");
        assert!(
            !issue_cache_refresh_is_stale(&cache_root, Duration::from_secs(60)),
            "fresh refresh metadata should suppress stale refresh",
        );

        take_issue_source_fingerprint_scans();
        let outcome = sync_issue_cache_from_remote_if_stale_with_fingerprint(
            temp.path(),
            &cache_root,
            Duration::from_secs(60),
        )
        .expect("public fingerprint outcome remains available");
        assert!(!outcome.refreshed && !outcome.source_changed);
        assert_eq!(outcome.before, outcome.after);
        assert_eq!(outcome.after.unwrap().document_count, 0);
        assert_eq!(
            take_issue_source_fingerprint_scans(),
            2,
            "explicit public fingerprint callers still receive complete before/after snapshots"
        );

        let stale_meta = IssueCacheRefreshMeta {
            last_full_refresh: (gwt_core::timestamp::UtcTimestamp::now()
                - time::Duration::minutes(30))
            .to_rfc3339(),
            ttl_minutes: 15,
        };
        let bytes = serde_json::to_vec_pretty(&stale_meta).expect("serialize stale meta");
        write_atomic(&issue_cache_refresh_meta_path(&cache_root), &bytes)
            .expect("write stale refresh meta");
        assert!(
            issue_cache_refresh_is_stale(&cache_root, ISSUE_CACHE_TTL),
            "expired refresh metadata should mark cache stale",
        );
    }

    /// Issue #4087 AC-1: the PM reads, from one projection, whether the full
    /// refresh has run and how far past its TTL it is.
    #[test]
    fn issue_cache_refresh_status_reports_ttl_overrun() {
        let temp = tempdir().expect("tempdir");
        let cache_root = temp.path().join("cache");
        fs::create_dir_all(cache_root.join("7")).expect("create issue cache entry");
        let now = gwt_core::timestamp::UtcTimestamp::now();

        let missing = issue_cache_refresh_status(&cache_root, ISSUE_CACHE_TTL, now);
        assert!(
            missing.stale,
            "a cache that never completed a full refresh is stale"
        );
        assert_eq!(missing.last_full_refresh, None);
        assert_eq!(missing.stale_by_secs, None);
        assert_eq!(missing.ttl_minutes, 15);

        let stale_meta = IssueCacheRefreshMeta {
            last_full_refresh: (now - time::Duration::minutes(65)).to_rfc3339(),
            ttl_minutes: 15,
        };
        let bytes = serde_json::to_vec_pretty(&stale_meta).expect("serialize stale meta");
        write_atomic(&issue_cache_refresh_meta_path(&cache_root), &bytes)
            .expect("write stale refresh meta");
        let stale = issue_cache_refresh_status(&cache_root, ISSUE_CACHE_TTL, now);
        assert!(stale.stale);
        assert_eq!(
            stale.last_full_refresh.as_deref(),
            Some(stale_meta.last_full_refresh.as_str())
        );
        assert_eq!(stale.stale_by_secs, Some(50 * 60));

        write_issue_cache_refresh_meta(&cache_root, ISSUE_CACHE_TTL).expect("write fresh meta");
        let fresh = issue_cache_refresh_status(
            &cache_root,
            ISSUE_CACHE_TTL,
            gwt_core::timestamp::UtcTimestamp::now(),
        );
        assert!(!fresh.stale);
        assert_eq!(fresh.stale_by_secs, None);
        assert!(fresh.last_full_refresh.is_some());
    }

    /// Issue #4087 AC-2: a failed full refresh used to be a `tracing::warn`
    /// nobody reads. It is now a ledger row `errors.list` returns, carrying the
    /// refusal text and the project it was refreshing.
    #[test]
    fn full_refresh_failure_is_recorded_in_the_error_ledger() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _gh_lock = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _markers = clear_gh_sandbox_markers();
        let temp = tempdir().expect("tempdir");
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo_path = temp.path().join("repo");
        let cache_root = temp.path().join("cache");
        fs::create_dir_all(&repo_path).expect("create repo path");

        let error = sync_issue_cache_from_remote(&repo_path, &cache_root)
            .expect_err("the unsandboxed gh guard refuses the list call");

        let rows = gwt_core::error_ledger::list_since(None).expect("read ledger");
        assert_eq!(rows.len(), 1, "one full refresh failure, one row: {rows:?}");
        assert_eq!(
            rows[0].kind,
            gwt_core::error_ledger::ErrorKind::CacheRefreshFailure
        );
        assert!(
            rows[0].message.contains("issue cache full refresh")
                && rows[0].message.contains("gh api issues"),
            "the row names the stage and carries the refusal: {}",
            rows[0].message
        );
        assert!(
            error.contains(gwt_core::process_console::REAL_GH_BLOCKED_ERROR_CODE)
                && rows[0]
                    .message
                    .contains(gwt_core::process_console::REAL_GH_BLOCKED_ERROR_CODE),
            "the ledger row carries the same cause the caller saw"
        );
        assert_eq!(
            rows[0].target.project_root.as_deref(),
            Some(repo_path.display().to_string().as_str())
        );
    }

    #[test]
    fn issue_cache_source_fingerprint_tracks_indexed_issue_fields_only() {
        let temp = tempdir().expect("tempdir");
        let cache_root = temp.path().join("cache");
        let snapshot = IssueSnapshot {
            author_login: None,
            number: IssueNumber(7),
            title: "Cache freshness".to_string(),
            body: "body".to_string(),
            labels: vec!["bug".to_string()],
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-05-23T00:00:00Z"),
            comments: vec![],
        };
        Cache::new(cache_root.clone())
            .write_snapshot(&snapshot)
            .expect("write snapshot");

        let initial = issue_cache_source_fingerprint(&cache_root)
            .expect("initial fingerprint")
            .expect("source snapshot");
        assert_eq!(initial.document_count, 1);
        assert_eq!(
            initial.fingerprint, "0c31a39b484318da3ec39b51fc5e073334bb3d64bba3886fb0ecff50b400d915",
            "Rust source fingerprint must match the Python runner metadata algorithm",
        );

        fs::write(cache_root.join("7").join("linked_prs.json"), "[]").expect("linked prs");
        let linked_prs = issue_cache_source_fingerprint(&cache_root)
            .expect("linked prs fingerprint")
            .expect("source snapshot");
        assert_eq!(
            linked_prs.fingerprint, initial.fingerprint,
            "linked PR cache is not part of the Issue search source",
        );

        let mut changed = snapshot.clone();
        changed.state = IssueState::Closed;
        Cache::new(cache_root.clone())
            .write_snapshot(&changed)
            .expect("write changed snapshot");
        let after_state = issue_cache_source_fingerprint(&cache_root)
            .expect("changed fingerprint")
            .expect("source snapshot");
        assert_ne!(
            after_state.fingerprint, initial.fingerprint,
            "indexed Issue state changes must invalidate the Issue search index",
        );
    }

    // ── Issue #3604: the GitHub quota gate reaches this module too ──
    //
    // `issue_cache` shells out to `gh` directly instead of through the process
    // console, so it would otherwise keep firing gwt's largest GraphQL burst —
    // a full issue enumeration plus one `issue view` per SPEC — against an
    // already-exhausted budget.

    fn exhausted_graphql_gate() -> gwt_core::github_quota::QuotaGate {
        let gate = gwt_core::github_quota::QuotaGate::default();
        gate.record_exhaustion(gwt_core::github_quota::RateLimitBlock {
            resource: "graphql".to_string(),
            limit: 5000,
            remaining: 0,
            reset_at: (gwt_core::timestamp::UtcTimestamp::now() + time::Duration::seconds(300)),
        });
        gate
    }

    #[test]
    fn issue_cache_gh_reads_are_refused_while_the_graphql_budget_is_exhausted() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The quota-gate refusal under test sits behind the unsandboxed-gh
        // guard (Issue #3675); mark a sandbox so the gate stays reachable.
        let _sandbox = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let temp = tempdir().expect("tempdir");
        let gate = exhausted_graphql_gate();

        let error = run_gh_issue_command_with_gate(
            &gate,
            temp.path(),
            &["issue", "list", "--state", "all"],
            "gh issue list",
        )
        .expect_err("an exhausted GraphQL budget must refuse the read");

        assert!(
            error.contains(gwt_core::github_quota::RATE_LIMITED_ERROR_CODE),
            "{error}"
        );
        assert!(error.contains("reset_at="), "{error}");
        assert!(error.contains("retry_after_secs="), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn issue_cache_identifies_a_rate_limited_gh_failure_and_records_its_reset_window() {
        use std::os::unix::fs::PermissionsExt;

        // `GWT_TEST_GH` is process-global and the daemon scan tests hold the
        // env lock while they point it at their own fake; hold both so neither
        // family sees the other's fake vanish mid-test.
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let temp = tempdir().expect("tempdir");
        // Issue #3928: the refusal is persisted in the machine-local ledger
        // and honoured by every later gh read; keep it in this test's home.
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo_path = temp.path().join("repo");
        fs::create_dir_all(&repo_path).expect("create repo path");
        let reset_at = gwt_core::timestamp::UtcTimestamp::now() + time::Duration::seconds(420);
        let fake_gh = repo_path.join("gh");
        fs::write(
            &fake_gh,
            format!(
                r###"#!/bin/sh
case "$*" in
  "api rate_limit")
    printf '%s\n' '{{"resources":{{"graphql":{{"limit":5000,"used":5000,"remaining":0,"reset":{reset}}}}}}}'
    exit 0
    ;;
esac
printf '%s\n' 'GraphQL: API rate limit already exceeded for user ID 965624.' >&2
exit 1
"###,
                reset = reset_at.timestamp()
            ),
        )
        .expect("write fake gh");
        fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755)).expect("chmod fake gh");

        let _gh = gwt_core::test_support::ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);

        let gate = gwt_core::github_quota::QuotaGate::default();
        let error = run_gh_issue_command_with_gate(
            &gate,
            &repo_path,
            &["issue", "list", "--state", "all"],
            "gh issue list",
        )
        .expect_err("a rate-limited gh call must fail");

        // AC-1: identified as rate limiting, not as an opaque transport error.
        assert!(
            error.contains(gwt_core::github_quota::RATE_LIMITED_ERROR_CODE),
            "{error}"
        );
        // AC-2: the probed reset window, not a guess.
        assert!(
            error.contains(&format!("reset_at={}", reset_at.to_rfc3339_seconds())),
            "{error}"
        );
        // The original GitHub wording survives for humans.
        assert!(error.contains("API rate limit already exceeded"), "{error}");
        // AC-3: the window is remembered, so the next call is suppressed.
        assert!(gate
            .active_block(
                gwt_core::github_quota::GitHubQuota::GraphQl,
                UtcTimestamp::now()
            )
            .is_some());
    }
}

#[cfg(all(test, unix))]
mod rate_limit_tests {
    //! Issue #3928: the GUI cache resync must honour a rate-limit window another
    //! process persisted (AC-1), skip `gh issue view` for SPEC entries whose
    //! cached generation still matches the live list, and pace the remaining
    //! views under the shared per-minute burst limit (AC-3).

    use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};

    use gwt_core::github_budget::{BudgetLedger, ThrottlePolicy};
    use gwt_core::github_quota::{GitHubQuota, QuotaGate, RateLimitBlock, RATE_LIMITED_ERROR_CODE};
    use gwt_core::test_support::{ScopedEnvOverride, ScopedGwtHome};
    use gwt_github::{Cache, IssueNumber};
    use tempfile::tempdir;

    use super::*;

    const UPDATED_V1: &str = "2026-08-01T00:00:00Z";
    const UPDATED_V2: &str = "2026-08-02T00:00:00Z";

    /// A fake `gh` that logs every invocation, lists one plain Issue and two
    /// SPEC Issues, and answers `issue view` for each SPEC. The `updatedAt` of
    /// #43 follows `FAKE_UPDATED_43` so a test can move the live generation.
    fn write_fake_gh(dir: &Path, log: &Path) -> std::path::PathBuf {
        let fake_gh = dir.join("fake-gh");
        fs::write(
            &fake_gh,
            format!(
                r###"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
updated_43="${{FAKE_UPDATED_43:-{v1}}}"
case "$1 $2" in
  "issue list" | "api repos/"*)
    if [ "$1" = "api" ]; then printf 'HTTP/2.0 200 OK\n\r\n'; fi
    printf '[{{"author":{{"login":"OriginalCreator"}},"number":7,"title":"Plain","body":"Body","labels":[{{"name":"bug"}}],"state":"OPEN","url":"https://example.test/issues/7","updatedAt":"{v1}"}},{{"author":{{"login":"OriginalCreator"}},"number":42,"title":"Spec 42","body":"<!-- gwt-spec id=42 version=1 -->Spec body 42","labels":[{{"name":"design"}}],"state":"OPEN","url":"https://example.test/issues/42","updatedAt":"{v1}"}},{{"author":{{"login":"OriginalCreator"}},"number":43,"title":"Spec 43","body":"<!-- gwt-spec id=43 version=1 -->Spec body 43","labels":[{{"name":"design"}}],"state":"OPEN","url":"https://example.test/issues/43","updatedAt":"%s"}}]\n' "$updated_43"
    exit 0
    ;;
  "issue view")
    if [ "$3" = "42" ]; then
      printf '{{"author":{{"login":"OriginalCreator"}},"number":42,"title":"Spec 42","body":"<!-- gwt-spec id=42 version=1 -->Spec body 42","labels":[{{"name":"design"}}],"state":"OPEN","updatedAt":"{v1}","comments":[]}}\n'
    else
      printf '{{"author":{{"login":"OriginalCreator"}},"number":43,"title":"Spec 43","body":"<!-- gwt-spec id=43 version=1 -->Spec body 43","labels":[{{"name":"design"}}],"state":"OPEN","updatedAt":"%s","comments":[]}}\n' "$updated_43"
    fi
    exit 0
    ;;
esac
printf '%s\n' "unexpected gh invocation $*" >&2
exit 1
"###,
                log = log.display(),
                v1 = UPDATED_V1,
            ),
        )
        .expect("write fake gh");
        fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755)).expect("chmod fake gh");
        fake_gh
    }

    /// Another process writes cached Issue #42 each time the refresh reads it.
    /// `times` is how often that happens before it stops.
    fn write_gh_with_a_rival_writer(dir: &Path, cache_root: &Path, times: u32) -> PathBuf {
        let inner = write_fake_gh(dir, &dir.join("gh.log"));
        let rival = dir.join("rival-gh");
        let meta = cache_root.join("42/meta.json");
        let script = format!(
            r###"#!/bin/sh
if [ "$1 $2 $3" = "issue view 42" ]; then
  printf 'x' >> '{count}'
  if [ "$(wc -c < '{count}')" -le {times} ]; then
    sed 's/"generation": *"[^"]*"/"generation":"rival-'"$$"'"/' '{meta}' > '{meta}.rival'
    mv '{meta}.rival' '{meta}'
  fi
fi
exec '{inner}' "$@"
"###,
            count = dir.join("views").display(),
            meta = meta.display(),
            inner = inner.display(),
        );
        gwt_core::test_support::write_executable_script(&rival, &script).unwrap();
        rival
    }

    #[test]
    fn a_row_rewritten_during_the_refresh_does_not_cost_the_others_theirs() {
        let _guards = gh_env_locks();
        for (times, settled) in [(1, true), (u32::MAX, false)] {
            let temp = tempdir().unwrap();
            let _home = ScopedGwtHome::set(temp.path().join("home"));
            let repo = temp.path().join("repo");
            git_init(&repo);
            let cache_root = temp.path().join("cache");
            let cache = Cache::new(cache_root.clone());
            cache
                .write_snapshot(&IssueSnapshot {
                    author_login: Some("OriginalCreator".into()),
                    number: IssueNumber(42),
                    title: "Before".into(),
                    body: "<!-- gwt-spec id=42 version=1 -->Before".into(),
                    state: IssueState::Open,
                    labels: vec!["design".into()],
                    updated_at: UpdatedAt::new("2026-07-01T00:00:00Z"),
                    comments: vec![],
                })
                .unwrap();
            let _gh = ScopedEnvOverride::set(
                "GWT_TEST_GH",
                write_gh_with_a_rival_writer(temp.path(), &cache_root, times),
            );

            let result = sync_issue_cache_from_remote(&repo, &cache_root);

            assert_eq!(result.is_ok(), settled, "{result:?}");
            assert_eq!(
                cache.load_entry(IssueNumber(42)).unwrap().snapshot.title == "Spec 42",
                settled
            );
            for number in [7, 43] {
                assert!(cache.load_entry(IssueNumber(number)).is_some(), "{number}");
            }
            // Without every row, the listing is not fresh.
            assert_eq!(
                issue_cache_refresh_status(&cache_root, ISSUE_CACHE_TTL, UtcTimestamp::now()).stale,
                !settled
            );
        }
    }

    fn git_init(repo_path: &Path) {
        fs::create_dir_all(repo_path).expect("create repo path");
        let init = gwt_core::process::hidden_command("git")
            .args(["init", "-b", "main"])
            .current_dir(repo_path)
            .output()
            .expect("git init");
        assert!(init.status.success());
    }

    /// The REST issue list as [`invocations`] journals it.
    const LIST_CALL: &str =
        "api repos/{owner}/{repo}/issues?state=all&sort=updated&direction=desc&per_page=100&page=1 --include";
    const QUEUED_LIST_CALL: &str =
        "api repos/{owner}/{repo}/issues?state=open&labels=gwt-queued&sort=created&direction=desc&per_page=100&page=1 --include";

    fn invocations(log: &Path) -> Vec<String> {
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                line.split_whitespace()
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    fn secondary_refusal(now: UtcTimestamp) -> RateLimitBlock {
        RateLimitBlock {
            resource: "graphql".to_string(),
            limit: 0,
            remaining: 0,
            reset_at: (now + time::Duration::seconds(60)),
        }
    }

    /// `GWT_TEST_GH` is process-global: hold the same lock as the daemon scan
    /// tests (and the fake-gh one) so neither family sees this test's fake
    /// disappear from under it.
    fn gh_env_locks() -> (
        gwt_core::test_support::EnvLockGuard,
        std::sync::MutexGuard<'static, ()>,
    ) {
        let env = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fake_gh = crate::cli::fake_gh_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (env, fake_gh)
    }

    fn write_queue_label_fake_gh(dir: &Path, fail_continuation: bool) -> PathBuf {
        let fake_gh = dir.join("queue-label-gh");
        let script = format!(
            r###"#!/bin/sh
case "$2" in
  *labels=gwt-queued*)
    page="${{2##*page=}}"
    if [ "{fail_continuation}" = "true" ] && [ "$page" = "2" ]; then
      printf '%s\n' 'HTTP 502 queued continuation' >&2
      exit 1
    fi
    printf 'HTTP/2.0 200 OK\n'
    if [ "$page" -lt 11 ]; then
      printf 'Link: <https://api.github.com/repos/o/r/issues?state=open&labels=gwt-queued&per_page=100&page=%s>; rel="next"\r\n\r\n[]' "$((page + 1))"
    else
      printf '\r\n[{{"number":42,"title":"Canonical queue row","state":"open","labels":[{{"name":"gwt-queued"}}],"updated_at":"{UPDATED_V2}"}},{{"number":99,"title":"Beyond general list","state":"open","body":"<!-- gwt-spec id=99 version=1 -->","labels":[{{"name":"design"}},{{"name":"gwt-queued"}}],"updated_at":"{UPDATED_V2}"}}]'
    fi
    ;;
  *)
    printf 'HTTP/2.0 200 OK\n\r\n[{{"number":7,"title":"Still open","state":"open","body":"<!-- gwt-spec id=7 version=1 -->","labels":[{{"name":"gwt-queued"}},{{"name":"bug"}},{{"name":"design"}}],"updated_at":"{UPDATED_V1}"}},{{"number":42,"title":"Stale general row","state":"open","labels":[{{"name":"gwt-queued"}}],"updated_at":"{UPDATED_V1}"}}]'
    ;;
esac
"###
        );
        gwt_core::test_support::write_executable_script(&fake_gh, &script).unwrap();
        fake_gh
    }

    #[test]
    fn queue_label_full_refresh_loads_complete_labels_and_retains_unqueued_open_rows() {
        let _guards = gh_env_locks();
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        git_init(&repo);
        let cache_root = temp.path().join("cache");
        let _gh =
            ScopedEnvOverride::set("GWT_TEST_GH", write_queue_label_fake_gh(temp.path(), false));
        let cache = Cache::new(cache_root.clone());
        for (number, labels, updated_at) in [
            (7, vec!["bug", "design", "gwt-queued"], UPDATED_V1),
            (99, vec!["bug", "design"], UPDATED_V2),
            (777, vec!["bug", "gwt-queued"], UPDATED_V1),
        ] {
            cache
                .write_snapshot(&IssueSnapshot {
                    author_login: Some("OriginalCreator".into()),
                    number: IssueNumber(number),
                    title: format!("Cached {number}"),
                    body: match number {
                        7 | 99 => {
                            format!("<!-- gwt-spec id={number} version=1 -->\nCached body {number}")
                        }
                        _ => format!("Cached body {number}"),
                    },
                    state: if number == 99 {
                        IssueState::Closed
                    } else {
                        IssueState::Open
                    },
                    labels: labels.into_iter().map(String::from).collect(),
                    updated_at: UpdatedAt::new(updated_at),
                    comments: vec![],
                })
                .unwrap();
        }

        sync_issue_cache_from_remote(&repo, &cache_root).unwrap();

        let queued = cache
            .load_entry(IssueNumber(99))
            .expect("11th label page reaches cache");
        assert_eq!(queued.snapshot.labels, ["bug", "design", "gwt-queued"]);
        assert_eq!(
            queued.snapshot.body,
            "<!-- gwt-spec id=99 version=1 -->\nCached body 99"
        );
        assert_eq!(queued.snapshot.title, "Cached 99");
        assert_eq!(queued.snapshot.updated_at.0, UPDATED_V2);
        assert_eq!(queued.snapshot.state, IssueState::Open);
        let current = cache.load_entry(IssueNumber(42)).unwrap();
        assert_eq!(current.snapshot.title, "Canonical queue row");
        let unqueued = cache.load_entry(IssueNumber(7)).unwrap();
        assert_eq!(unqueued.snapshot.state, IssueState::Open);
        assert_eq!(unqueued.snapshot.labels, ["bug", "design"]);
        assert_eq!(
            unqueued.snapshot.body, "<!-- gwt-spec id=7 version=1 -->\nCached body 7",
            "matching SPEC skips the body refresh"
        );
        let outside_general = cache.load_entry(IssueNumber(777)).unwrap();
        assert_eq!(outside_general.snapshot.labels, ["bug"]);
        assert_eq!(outside_general.snapshot.body, "Cached body 777");
        assert_eq!(outside_general.snapshot.title, "Cached 777");
        assert_eq!(outside_general.snapshot.updated_at.0, UPDATED_V1);
        assert_eq!(outside_general.snapshot.state, IssueState::Open);
        assert_eq!(cache.list_entries().unwrap().len(), 4);
        assert!(
            !issue_cache_refresh_status(
                &cache_root,
                ISSUE_CACHE_TTL,
                gwt_core::timestamp::UtcTimestamp::now()
            )
            .stale
        );
    }

    #[test]
    fn queue_label_full_refresh_failure_preserves_freshness() {
        let _guards = gh_env_locks();
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        git_init(&repo);
        let cache_root = temp.path().join("cache");
        fs::create_dir_all(&cache_root).unwrap();
        let cache = Cache::new(cache_root.clone());
        cache
            .write_snapshot(&IssueSnapshot {
                author_login: None,
                number: IssueNumber(777),
                title: "Cached".into(),
                body: "Keep body".into(),
                state: IssueState::Open,
                labels: vec!["bug".into(), "gwt-queued".into()],
                updated_at: UpdatedAt::new(UPDATED_V1),
                comments: vec![],
            })
            .unwrap();
        let entry_meta = cache_root.join("777/meta.json");
        let original_entry_meta = fs::read(&entry_meta).unwrap();
        let meta = cache_root.join(ISSUE_CACHE_REFRESH_META_FILE);
        let old = r#"{"last_full_refresh":"2020-01-01T00:00:00Z","ttl_minutes":15}"#;
        fs::write(&meta, old).unwrap();
        let _gh =
            ScopedEnvOverride::set("GWT_TEST_GH", write_queue_label_fake_gh(temp.path(), true));

        let error = sync_issue_cache_from_remote(&repo, &cache_root).unwrap_err();

        assert!(error.contains("HTTP 502"), "{error}");
        assert_eq!(fs::read_to_string(meta).unwrap(), old);
        assert_eq!(fs::read(entry_meta).unwrap(), original_entry_meta);
        assert_eq!(
            cache.load_entry(IssueNumber(777)).unwrap().snapshot.body,
            "Keep body"
        );
        assert_eq!(cache.list_entries().unwrap().len(), 1);
    }

    #[test]
    fn queue_label_empty_full_refresh_reconciles_cached_membership() {
        let _guards = gh_env_locks();
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        git_init(&repo);
        let cache_root = temp.path().join("cache");
        let cache = Cache::new(cache_root.clone());
        cache
            .write_snapshot(&IssueSnapshot {
                author_login: None,
                number: IssueNumber(777),
                title: "Cached".into(),
                body: "Keep body".into(),
                state: IssueState::Open,
                labels: vec!["bug".into(), "gwt-queued".into()],
                updated_at: UpdatedAt::new(UPDATED_V1),
                comments: vec![],
            })
            .unwrap();
        let fake_gh = temp.path().join("empty-gh");
        gwt_core::test_support::write_executable_script(
            &fake_gh,
            "#!/bin/sh\nprintf 'HTTP/2.0 200 OK\\n\\r\\n[]'\n",
        )
        .unwrap();
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);

        sync_issue_cache_from_remote(&repo, &cache_root).unwrap();

        let cached = cache.load_entry(IssueNumber(777)).unwrap();
        assert_eq!(cached.snapshot.labels, ["bug"]);
        assert_eq!(cached.snapshot.body, "Keep body");
    }

    #[test]
    fn a_closed_issue_note_answers_like_its_whole_text() {
        let text = "Long story.\n\n## Related SPECs\n\n- SPEC #2359, #7\n\n## Work\n\nSpec: specs/gui/home.md FR-002 to FR-004, AC-1\n- 仕様：specs/core/scheduler.md FR-10\nBlocked-by: #3 #4\nBundle-with: #5\n```\nBlocked-by: #99\n```\nSecret detail";
        let note = closed_issue_note(text, 42);
        use crate::{
            knowledge_bridge::parent_spec_from_body as parent,
            scheduler::parse_scheduler_dependencies as order, spec_assignments::spec_claims,
        };
        assert_eq!(parent(&note), Some(2359));
        assert_eq!(parent(&note), parent(text));
        assert_eq!(spec_claims(&note).len(), 2);
        assert_eq!(spec_claims(&note), spec_claims(text));
        assert_eq!(order(&note, 42).blocked_by, [3, 4]);
        assert_eq!(order(&note, 42), order(text, 42));
        assert!(
            !note.contains("story") && !note.contains("Secret"),
            "{note}"
        );
        assert_eq!(closed_issue_note("Only words", 42), "");
    }

    /// SPEC semantic-search-infrastructure FR-435 / FR-448 / AC-362.
    #[test]
    fn a_full_refresh_takes_closed_issues_out_of_the_cache() {
        let _guards = gh_env_locks();
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        git_init(&repo);
        let cache_root = temp.path().join("cache");
        let cache = Cache::new(cache_root.clone());
        let issue = |number: u64, state, updated_at: &str, body: &str| IssueSnapshot {
            author_login: Some("OriginalCreator".into()),
            number: IssueNumber(number),
            title: format!("Issue {number}"),
            body: body.into(),
            state,
            labels: vec![],
            updated_at: UpdatedAt::new(updated_at),
            comments: vec![gwt_github::CommentSnapshot {
                id: gwt_github::CommentId(number * 10),
                body: "said".into(),
                updated_at: UpdatedAt::new(updated_at),
                origin: None,
            }],
        };
        let spec = "<!-- gwt-spec id=5 version=1 -->Spec";
        // 1 closes on GitHub. 2 was closed by gwt here. 3 was closed before
        // gwt noted closes. 4 was read a moment ago. 5 is a closed SPEC. 6 was
        // never cached. 7 waits for 1.
        cache
            .write_snapshot(&issue(1, IssueState::Open, UPDATED_V1, "Blocked-by: #6"))
            .unwrap();
        for number in [2, 4] {
            cache
                .write_snapshot(&issue(number, IssueState::Open, UPDATED_V1, "text"))
                .unwrap();
        }
        cache
            .write_snapshot(&issue(2, IssueState::Closed, UPDATED_V2, "text"))
            .unwrap();
        cache
            .write_snapshot(&issue(3, IssueState::Closed, UPDATED_V2, "text"))
            .unwrap();
        cache
            .write_snapshot_with_receipt(&issue(4, IssueState::Closed, UPDATED_V2, "text"))
            .unwrap();
        cache
            .write_snapshot(&issue(5, IssueState::Closed, UPDATED_V2, spec))
            .unwrap();
        let rows = |state_of_one: &str, updated_at_one: &str| {
            let row = |number: u64, state: &str, updated_at: &str, body: &str| {
                serde_json::json!({
                    "user": {"login": "OriginalCreator"}, "number": number,
                    "title": format!("Issue {number}"), "body": body, "labels": [],
                    "state": state, "updated_at": updated_at,
                    "html_url": format!("https://example.test/issues/{number}"),
                })
            };
            serde_json::json!([
                row(1, state_of_one, updated_at_one, "Blocked-by: #6"),
                row(2, "closed", UPDATED_V2, "text"),
                row(3, "closed", UPDATED_V2, "text"),
                row(4, "closed", UPDATED_V2, "text"),
                row(5, "closed", UPDATED_V2, spec),
                row(6, "closed", UPDATED_V1, "text"),
                row(7, "open", UPDATED_V1, "Blocked-by: #1"),
            ])
            .to_string()
        };
        let list = temp.path().join("list.json");
        let gh = temp.path().join("gh");
        // Only the lists are answered: a read of a single Issue would fail.
        gwt_core::test_support::write_executable_script(
            &gh,
            &format!(
                "#!/bin/sh\ncase \"$2\" in\n  *state=all*) printf 'HTTP/2.0 200 OK\\n\\r\\n'; cat '{}' ;;\n  *labels=gwt-queued*) printf 'HTTP/2.0 200 OK\\n\\r\\n[]' ;;\n  *) exit 1 ;;\nesac\n",
                list.display()
            ),
        )
        .unwrap();
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &gh);
        fs::write(&list, rows("closed", UPDATED_V2)).unwrap();

        sync_issue_cache_from_remote(&repo, &cache_root).unwrap();

        let whole = |number| cache.load_entry(IssueNumber(number)).is_some();
        assert_eq!(
            (1..=7).filter(|number| whole(*number)).collect::<Vec<_>>(),
            [3, 4, 5, 7]
        );
        for number in [1, 2, 6] {
            assert_eq!(issue_is_open_in_cache(&cache_root, number), Some(false));
            assert_eq!(
                load_issue_title_from_cache(&cache_root, number),
                Some(format!("Issue {number}"))
            );
            assert!(!cache_root.join(format!("{number}/comments")).exists());
        }
        // Who waits for a closed Issue still learns that it is closed.
        let candidates =
            crate::scheduler_worker::load_cached_scheduler_candidates(&cache_root).unwrap();
        assert_eq!(candidates.len(), 7);
        let ordered = crate::scheduler_worker::load_cached_scheduler_dependency_candidates(
            &cache_root,
            7,
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(
            ordered
                .iter()
                .map(|issue| (issue.number, issue.state))
                .collect::<Vec<_>>(),
            [
                (7, crate::SchedulerIssueState::Open),
                (1, crate::SchedulerIssueState::Closed),
                (6, crate::SchedulerIssueState::Closed),
            ]
        );

        // Nothing changed on GitHub: no entry is written again.
        let generations = || {
            (1..=7)
                .map(|number| cache.current_generation(IssueNumber(number)).unwrap())
                .collect::<Vec<_>>()
        };
        let before = generations();
        sync_issue_cache_from_remote_for_monitor(&repo, &cache_root).unwrap();
        assert_eq!(before, generations());

        // Reopened, it is back with the next refresh.
        fs::write(&list, rows("open", "2026-08-03T00:00:00Z")).unwrap();
        sync_issue_cache_from_remote(&repo, &cache_root).unwrap();
        let back = cache.load_entry(IssueNumber(1)).unwrap().snapshot;
        assert_eq!(
            (back.state, back.body.as_str()),
            (IssueState::Open, "Blocked-by: #6")
        );
    }

    /// The list says nothing about comments. A refresh that finds the Issue in
    /// it must not take the history away from the next agent.
    #[test]
    fn full_refresh_keeps_the_comments_a_targeted_read_cached() {
        let _guards = gh_env_locks();
        let temp = tempdir().unwrap();
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        git_init(&repo);
        let cache_root = temp.path().join("cache");
        let cache = Cache::new(cache_root.clone());
        let comments = vec![gwt_github::CommentSnapshot {
            id: gwt_github::CommentId(9),
            body: "Use the second approach".into(),
            updated_at: UpdatedAt::new(UPDATED_V1),
            origin: None,
        }];
        cache
            .write_snapshot(&IssueSnapshot {
                author_login: None,
                number: IssueNumber(778),
                title: "Old title".into(),
                body: "Body".into(),
                state: IssueState::Open,
                labels: vec!["bug".into()],
                updated_at: UpdatedAt::new(UPDATED_V1),
                comments: comments.clone(),
            })
            .unwrap();
        let fake_gh = temp.path().join("one-issue-gh");
        gwt_core::test_support::write_executable_script(
            &fake_gh,
            &format!(
                "#!/bin/sh\ncase \"$*\" in\n  *gwt-queued*) printf 'HTTP/2.0 200 OK\\n\\r\\n[]' ;;\n  *) printf 'HTTP/2.0 200 OK\\n\\r\\n%s' '[{{\"number\":778,\"title\":\"New title\",\"body\":\"Body\",\"labels\":[{{\"name\":\"bug\"}}],\"state\":\"open\",\"html_url\":\"https://example.test/issues/778\",\"updated_at\":\"{UPDATED_V1}\"}}]' ;;\nesac\n"
            ),
        )
        .unwrap();
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);

        for _ in 0..2 {
            sync_issue_cache_from_remote(&repo, &cache_root).unwrap();
            let cached = cache.load_entry(IssueNumber(778)).unwrap().snapshot;
            assert_eq!(cached.title, "New title");
            assert_eq!(cached.comments, comments);
        }

        // The monitor's own pass over the same page writes nothing at all.
        let generation = cache.current_generation(IssueNumber(778)).unwrap();
        sync_issue_cache_from_remote_for_monitor(&repo, &cache_root).unwrap();
        assert_eq!(
            cache.current_generation(IssueNumber(778)).unwrap(),
            generation
        );
    }

    #[test]
    fn cache_pacing_rejects_a_wait_that_cannot_fit_the_scan_deadline() {
        let _guards = gh_env_locks();
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        git_init(&repo);
        let log = temp.path().join("gh.log");
        let fake_gh = write_fake_gh(temp.path(), &log);
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", fake_gh);
        let ledger = BudgetLedger::global();
        for _ in 0..ThrottlePolicy::default().burst_calls_per_minute {
            ledger.record_spawn(GitHubQuota::GraphQl, UtcTimestamp::now());
        }
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            // test-hygiene: allow-wall-clock-deadline Must end before the one-minute quota window it is compared with.
            std::time::Instant::now() + Duration::from_secs(30),
        );
        let mut waits = Vec::new();
        let result = sync_issue_cache_from_remote_with_wait(
            &repo,
            &temp.path().join("cache"),
            &mut |delay| waits.push(delay),
        );
        assert!(
            waits.is_empty(),
            "pacing must not exceed the remaining scan budget"
        );
        assert!(result.unwrap_err().contains("deadline expired"));
        assert_eq!(invocations(&log), vec![LIST_CALL, QUEUED_LIST_CALL]);
    }

    #[test]
    fn cache_refresh_deadline_kills_child_and_preserves_stale_generation() {
        let _guards = gh_env_locks();
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        git_init(&repo);
        let cache_root = temp.path().join("cache");
        fs::create_dir_all(&cache_root).expect("cache");
        let meta = cache_root.join(ISSUE_CACHE_REFRESH_META_FILE);
        let old = r#"{"last_full_refresh":"2020-01-01T00:00:00Z","ttl_minutes":15}"#;
        fs::write(&meta, old).expect("stale metadata");
        let pid_file = temp.path().join("child.pid");
        let release = temp.path().join("release");
        let fake_gh = temp.path().join("fake-gh");
        gwt_core::test_support::write_executable_script(&fake_gh, &format!(
            "#!/bin/sh\necho $$ > '{}' || exit 1\nwhile [ ! -f '{}' ]; do :; done\nprintf 'HTTP/2.0 200 OK\\n\\r\\n[]\\n'\n",
            pid_file.display(), release.display(),
        )).expect("fake child");
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        let _deadline =
            gwt_core::operation_deadline::ScopedOperationDeadline::enter(std::time::Instant::now());
        let ready_pid = pid_file.clone();
        let error = gwt_core::process_console::spawn::with_spawn_ready_for_tests(
            Duration::from_secs(1),
            move || {
                // Only bound fixture startup; the child deadline starts after
                // readiness, so a loaded host cannot consume its budget.
                let hang_guard = gwt_core::deadline_budget::HANG_GUARD;
                // test-hygiene: allow-wall-clock-deadline Hang guard only; the child's pid file decides readiness.
                let startup_deadline = std::time::Instant::now() + hang_guard;
                while fs::read_to_string(&ready_pid)
                    .ok()
                    .and_then(|pid| pid.trim().parse::<i32>().ok())
                    .is_none()
                {
                    assert!(
                        // test-hygiene: allow-wall-clock-deadline Hang guard only; the child's pid file decides readiness.
                        std::time::Instant::now() < startup_deadline,
                        "child startup"
                    );
                    std::thread::yield_now();
                }
            },
            || {
                capture_gh_blocking(
                    &fake_gh,
                    &[] as &[&str],
                    SpawnOptions::new("cache deadline"),
                )
            },
        )
        .expect_err("the hanging child must be cut off at its deadline");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        let pid: i32 = fs::read_to_string(pid_file)
            .expect("child started")
            .trim()
            .parse()
            .unwrap();
        // SAFETY: signal zero observes this fixture's exact child; it sends no signal.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "child must be reaped");
        let error = sync_issue_cache_from_remote(&repo, &cache_root)
            .expect_err("an expired scan must not publish a generation");
        assert!(error.contains("deadline expired"), "{error}");
        assert_eq!(fs::read_to_string(meta).unwrap(), old);
        assert!(
            issue_cache_refresh_status(
                &cache_root,
                ISSUE_CACHE_TTL,
                gwt_core::timestamp::UtcTimestamp::now()
            )
            .stale
        );
        assert!(
            !issue_cache_has_entries(&cache_root),
            "no partial enumeration was published"
        );
    }

    #[test]
    fn cache_gh_routes_reject_an_expired_operation_without_spawning() {
        let _guards = gh_env_locks();
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let log = temp.path().join("gh.log");
        let fake_gh = write_fake_gh(temp.path(), &log);
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        let _deadline =
            gwt_core::operation_deadline::ScopedOperationDeadline::enter(std::time::Instant::now());
        let read = run_gh_issue_command_with_gate(
            &QuotaGate::default(),
            temp.path(),
            &["issue", "view", "42"],
            "read",
        )
        .expect_err("expired read");
        assert!(read.contains("deadline expired"), "{read}");
        let write = run_gh_issue_command(
            temp.path(),
            &["issue", "edit", "42", "--add-label", "bug"],
            "label write",
        )
        .expect_err("expired label write");
        assert!(write.contains("deadline expired"), "{write}");
        assert!(probe_rate_limit_payload(temp.path()).is_none());
        assert!(
            invocations(&log).is_empty(),
            "no child may start after expiry"
        );
    }

    #[test]
    fn resync_skips_issue_view_for_spec_entries_whose_cached_generation_matches() {
        let _guards = gh_env_locks();
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo_path = temp.path().join("repo");
        let cache_root = temp.path().join("cache");
        let log = temp.path().join("gh.log");
        git_init(&repo_path);
        let fake_gh = write_fake_gh(temp.path(), &log);
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        let _updated = ScopedEnvOverride::unset("FAKE_UPDATED_43");

        sync_issue_cache_from_remote(&repo_path, &cache_root).expect("first sync");
        assert_eq!(
            invocations(&log),
            vec![
                LIST_CALL,
                QUEUED_LIST_CALL,
                "issue view 42",
                "issue view 43"
            ],
            "a cold cache views every SPEC once"
        );

        let cache = Cache::new(cache_root.clone());
        let plain_generation = cache.current_generation(IssueNumber(7)).unwrap().unwrap();
        fs::remove_file(&log).expect("reset log");
        sync_issue_cache_from_remote_for_monitor(&repo_path, &cache_root).expect("second sync");
        assert_eq!(
            cache.current_generation(IssueNumber(7)).unwrap(),
            Some(plain_generation),
            "a monitor refresh with identical plain Issue data preserves its generation"
        );
        assert_eq!(
            invocations(&log),
            vec![LIST_CALL, QUEUED_LIST_CALL],
            "unchanged SPECs cost two REST list calls and no views"
        );

        let meta_path = cache_root.join("7/meta.json");
        let mut meta: serde_json::Value =
            serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        meta.as_object_mut().unwrap().remove("generation");
        fs::write(&meta_path, serde_json::to_vec(&meta).unwrap()).unwrap();
        sync_issue_cache_from_remote_for_monitor(&repo_path, &cache_root)
            .expect("upgrade legacy plain Issue");
        assert!(cache.current_generation(IssueNumber(7)).unwrap().is_some());

        let mut legacy = cache.load_entry(IssueNumber(42)).unwrap().snapshot;
        legacy.author_login = None;
        cache.write_snapshot(&legacy).unwrap();
        fs::remove_file(&log).expect("reset log");
        sync_issue_cache_from_remote(&repo_path, &cache_root).expect("backfill legacy author");
        assert_eq!(
            invocations(&log),
            vec![LIST_CALL, QUEUED_LIST_CALL, "issue view 42"],
            "missing author forces one full SPEC read even at the same revision"
        );
        assert_eq!(
            cache
                .load_entry(IssueNumber(42))
                .unwrap()
                .snapshot
                .author_login
                .as_deref(),
            Some("OriginalCreator")
        );

        fs::remove_file(&log).expect("reset log");
        let _moved = ScopedEnvOverride::set("FAKE_UPDATED_43", UPDATED_V2);
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            gwt_core::test_support::hang_deadline(),
        );
        sync_issue_cache_from_remote(&repo_path, &cache_root).expect("third sync within a quantum");
        assert_eq!(
            invocations(&log),
            vec![LIST_CALL, QUEUED_LIST_CALL, "issue view 43"],
            "only the SPEC whose live generation moved is viewed again"
        );
        let entry = Cache::new(cache_root)
            .load_entry(IssueNumber(43))
            .expect("refreshed entry");
        assert_eq!(entry.snapshot.updated_at.0, UPDATED_V2);
    }

    #[test]
    fn resync_paces_spec_views_under_the_shared_burst_limit() {
        let _guards = gh_env_locks();
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo_path = temp.path().join("repo");
        let cache_root = temp.path().join("cache");
        let log = temp.path().join("gh.log");
        git_init(&repo_path);
        let fake_gh = write_fake_gh(temp.path(), &log);
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        let _updated = ScopedEnvOverride::unset("FAKE_UPDATED_43");
        // The Monitor scan (another process) just spent the whole per-minute
        // burst on the shared ledger.
        let ledger = BudgetLedger::global();
        let policy = ThrottlePolicy::default();
        let now = UtcTimestamp::now();
        for _ in 0..policy.burst_calls_per_minute {
            ledger.record_spawn(GitHubQuota::GraphQl, now);
        }

        let mut waits = Vec::new();
        sync_issue_cache_from_remote_with_wait(&repo_path, &cache_root, &mut |delay| {
            waits.push(delay)
        })
        .expect("paced sync");

        assert_eq!(
            invocations(&log),
            vec![
                LIST_CALL,
                QUEUED_LIST_CALL,
                "issue view 42",
                "issue view 43"
            ],
            "the resync still completes"
        );
        assert_eq!(
            waits.len(),
            2,
            "each SPEC view waited for the shared window to free: {waits:?}"
        );
        assert!(
            waits
                .iter()
                .all(|delay| *delay > Duration::ZERO && *delay <= Duration::from_secs(61)),
            "{waits:?}"
        );
    }

    #[test]
    fn ambient_deadline_refuses_issue_cache_read_before_spawning() {
        let _guards = gh_env_locks();
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let log = temp.path().join("gh.log");
        let fake_gh = write_fake_gh(temp.path(), &log);
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        let _deadline =
            gwt_core::operation_deadline::ScopedOperationDeadline::enter(std::time::Instant::now());

        let error = run_gh_issue_command_with_gate(
            &QuotaGate::default(),
            temp.path(),
            &["issue", "view", "42"],
            "gh issue view #42",
        )
        .expect_err("an exhausted refresh budget must not start another read");
        assert!(error.contains("deadline expired"), "{error}");
        assert!(invocations(&log).is_empty());
    }

    #[test]
    fn ambient_deadline_refuses_quota_wait_that_outlives_refresh_budget() {
        let _guards = gh_env_locks();
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let repo_path = temp.path().join("repo");
        let cache_root = temp.path().join("cache");
        let log = temp.path().join("gh.log");
        git_init(&repo_path);
        let fake_gh = write_fake_gh(temp.path(), &log);
        let _gh = ScopedEnvOverride::set("GWT_TEST_GH", &fake_gh);
        let ledger = BudgetLedger::global();
        let now = UtcTimestamp::now();
        for _ in 0..ThrottlePolicy::current().burst_calls_per_minute {
            ledger.record_spawn(GitHubQuota::GraphQl, now);
        }
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            // test-hygiene: allow-wall-clock-deadline Must end before the one-minute quota window it is compared with.
            std::time::Instant::now() + Duration::from_secs(30),
        );
        let mut waits = Vec::new();

        let error = sync_issue_cache_from_remote_with_wait(&repo_path, &cache_root, &mut |delay| {
            waits.push(delay)
        })
        .expect_err("a quota wait longer than the remaining quantum must defer the read");
        assert!(error.contains("deadline expired"), "{error}");
        assert!(waits.is_empty(), "do not sleep outside the refresh budget");
        assert_eq!(
            invocations(&log),
            vec![LIST_CALL, QUEUED_LIST_CALL],
            "both REST lists precede the refused GraphQL quota wait"
        );
        assert!(Cache::new(cache_root).load_entry(IssueNumber(42)).is_none());
    }

    #[test]
    fn issue_cache_gh_reads_honor_a_refusal_persisted_by_another_process() {
        let _env_lock = crate::env_test_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _sandbox = ScopedEnvOverride::set("GWT_TEST_GH_SANDBOX", "1");
        let temp = tempdir().expect("tempdir");
        let _home = ScopedGwtHome::set(temp.path().join("home"));
        let now = gwt_core::timestamp::UtcTimestamp::now();
        BudgetLedger::global().record_block(&secondary_refusal(now), now);

        // A fresh process: nothing in the in-memory gate.
        let error = run_gh_issue_command_with_gate(
            &QuotaGate::default(),
            temp.path(),
            &["issue", "list", "--state", "all"],
            "gh issue list",
        )
        .expect_err("the persisted window must refuse the read before spawning");

        assert!(error.contains(RATE_LIMITED_ERROR_CODE), "{error}");
        assert!(error.contains("reset_at="), "{error}");
        assert!(error.contains("retry_after_secs="), "{error}");
        BudgetLedger::global().clear_block(GitHubQuota::GraphQl);
    }
}
