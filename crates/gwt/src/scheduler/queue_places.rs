//! What the queue of this machine tells the other machines of a project, and
//! what theirs tell this one (specs/monitor/issue-auto-improve-monitor.md,
//! FR-162 to FR-166).
//!
//! Every machine keeps its own queue. The label `gwt-queued` says that some
//! machine has the Issue in it, and a claim comment says which one and until
//! when. The label comes with the list of Issues, so only labeled Issues cost
//! a read here, and every read is spaced out by the times below.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, PoisonError},
    time::{Duration, Instant},
};

use gwt_core::{operation_deadline::NamedFileLock, timestamp::UtcTimestamp};
use gwt_github::{
    issue_auto_claim::{
        has_queued_label, held_by_others, keep_queue_place, leave_queue_place, take_queue_places,
        ClaimComment, ClaimStatus, QueuePlaceOutcome, QUEUE_PLACE_SECS,
    },
    ApiError, Cache, FetchResult, IssueClient, IssueNumber,
};
use serde::{Deserialize, Serialize};

use super::{has_queue_label, SchedulerIssueState, SchedulerState};

const STORE_FILE: &str = "queue-reservations.json";
/// How often one project looks whether anything is due.
const PASS_INTERVAL: Duration = Duration::from_secs(300);
const PASS_BUDGET: Duration = Duration::from_secs(60);
/// How many Issues one pass asks GitHub about.
const MAX_STEPS: usize = 10;
/// A place is renewed once this little of it is left.
const RENEW_BELOW_SECS: i64 = 2 * 60 * 60;
/// How long an answer stands. Running work ends without a word here; a place
/// in a queue is good for hours.
const RECHECK_WORKING_SECS: i64 = 30 * 60;
const RECHECK_QUEUED_SECS: i64 = 2 * 60 * 60;
const RECHECK_FREE_SECS: i64 = 3 * 60 * 60;
const RECHECK_FAILED_SECS: i64 = 30 * 60;
/// How long a person who queues Issues waits for GitHub at most.
const PUSH_BUDGET: Duration = Duration::from_secs(10);

/// An Issue another machine has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedElsewhere {
    pub issue_number: u64,
    /// The name of the machine.
    pub machine: String,
    /// The Issue is free after this, unless the machine renews it.
    pub until: String,
    /// It already works on the Issue, instead of only having it in its queue.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub working: bool,
}

impl QueuedElsewhere {
    fn new(claim: &ClaimComment) -> Self {
        Self {
            issue_number: claim.issue_number,
            machine: crate::request_task_sharing::team::machine_of(&claim.owner),
            until: claim.expires_at.clone(),
            working: claim.status == ClaimStatus::Active,
        }
    }

    /// One English sentence for the screen and the agents.
    pub fn sentence(&self) -> String {
        if self.working {
            format!(
                "{} is working on Issue #{}.",
                self.machine, self.issue_number
            )
        } else {
            format!(
                "Issue #{} is in the queue of {}.",
                self.issue_number, self.machine
            )
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Store {
    /// The places of this machine by Issue, with when each runs out.
    places: BTreeMap<u64, String>,
    /// What the last read found on the other Issues.
    seen: BTreeMap<u64, Seen>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    checked_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    holder: Option<QueuedElsewhere>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    failed: bool,
}

impl Seen {
    fn is_due(&self, now: UtcTimestamp) -> bool {
        let wait = match &self.holder {
            Some(holder) if holder.working => RECHECK_WORKING_SECS,
            Some(holder) if has_passed(&holder.until, now) => 0,
            Some(_) => RECHECK_QUEUED_SECS,
            None if self.failed => RECHECK_FAILED_SECS,
            None => RECHECK_FREE_SECS,
        };
        self.checked_at
            .parse::<UtcTimestamp>()
            .map_or(true, |checked| now.whole_seconds_since(checked) >= wait)
    }
}

fn has_passed(at: &str, now: UtcTimestamp) -> bool {
    at.parse::<UtcTimestamp>()
        .map_or(true, |at| now.whole_seconds_since(at) >= 0)
}

impl SchedulerState {
    /// The other machine that has the Issue now, as the last scan knew it.
    pub(super) fn held_elsewhere(&self, number: u64, now: &str) -> Option<&QueuedElsewhere> {
        let now = now.parse::<UtcTimestamp>().ok()?;
        self.queued_elsewhere
            .iter()
            .find(|held| held.issue_number == number && !has_passed(&held.until, now))
    }
}

/// What the queue of this machine looks like in one scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Queues {
    /// Everything in the queue of this machine.
    here: BTreeSet<u64>,
    /// Those of them no agent works on yet.
    waiting: Vec<u64>,
    /// Open Issues with the label that are not in the queue of this machine.
    labeled: Vec<u64>,
}

impl Queues {
    fn of(monitor: &SchedulerState) -> Self {
        let here: BTreeSet<_> = monitor.local_terminal_queue_numbers().into_iter().collect();
        let running: BTreeSet<_> = monitor.active_launches.iter().copied().collect();
        let open = || {
            monitor
                .inbox
                .iter()
                .filter(|item| item.issue.state == SchedulerIssueState::Open)
        };
        Self {
            waiting: open()
                .map(|item| item.issue.number)
                .filter(|number| here.contains(number) && !running.contains(number))
                .collect(),
            labeled: open()
                .filter(|item| has_queue_label(&item.issue))
                .map(|item| item.issue.number)
                .filter(|number| !here.contains(number))
                .collect(),
            here,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Give up the place: the Issue left the queue.
    Leave(u64),
    /// Take a place for it or renew the one it has.
    Keep(u64),
    /// Read who has it.
    Look(u64),
}

impl Step {
    fn number(self) -> u64 {
        let (Self::Leave(number) | Self::Keep(number) | Self::Look(number)) = self;
        number
    }
}

/// What is due now, at most [`MAX_STEPS`] of it. The rest comes next time.
fn due(store: &Store, queues: &Queues, now: UtcTimestamp) -> Vec<Step> {
    let left = store
        .places
        .keys()
        .filter(|number| !queues.here.contains(number))
        .map(|number| Step::Leave(*number));
    let keep = queues
        .waiting
        .iter()
        .filter(|number| match store.places.get(number) {
            Some(until) => until.parse::<UtcTimestamp>().map_or(true, |until| {
                until.whole_seconds_since(now) < RENEW_BELOW_SECS
            }),
            None => store.seen.get(number).is_none_or(|seen| seen.is_due(now)),
        });
    let look = queues
        .labeled
        .iter()
        .filter(|number| store.seen.get(number).is_none_or(|seen| seen.is_due(now)));
    left.chain(keep.map(|number| Step::Keep(*number)))
        .chain(look.map(|number| Step::Look(*number)))
        .take(MAX_STEPS)
        .collect()
}

fn run_step<C: IssueClient + ?Sized>(
    client: &C,
    step: Step,
    owner: &str,
    now: UtcTimestamp,
) -> Result<QueuePlaceOutcome, ApiError> {
    let at = now.to_rfc3339_seconds();
    let number = IssueNumber(step.number());
    match step {
        Step::Leave(_) => {
            leave_queue_place(client, number, owner, &at).map(|()| QueuePlaceOutcome::NotNeeded)
        }
        Step::Keep(_) => keep_queue_place(
            client,
            number,
            owner,
            &uuid::Uuid::new_v4().to_string(),
            &at,
            &place_until(now),
        ),
        Step::Look(_) => Ok(match client.fetch(number, None)? {
            FetchResult::Updated(issue) => held_by_others(client, &issue.comments, owner, &at)
                .map_or(QueuePlaceOutcome::NotNeeded, QueuePlaceOutcome::HeldByOther),
            FetchResult::NotModified => QueuePlaceOutcome::NotNeeded,
        }),
    }
}

/// When a place taken or renewed at `now` runs out.
pub(crate) fn place_until(now: UtcTimestamp) -> String {
    (now + time::Duration::seconds(QUEUE_PLACE_SECS)).to_rfc3339_seconds()
}

/// Do what is due. Every answer is saved before the next step, so a pass that
/// is cut short loses nothing.
fn run<C: IssueClient + ?Sized>(
    client: &C,
    path: &Path,
    steps: &[Step],
    owner: &str,
    now: UtcTimestamp,
) -> io::Result<()> {
    let mut failures = 0;
    for step in steps {
        let number = step.number();
        let outcome = run_step(client, *step, owner, now);
        update(path, |store| {
            let mut seen = Seen {
                checked_at: now.to_rfc3339_seconds(),
                ..Seen::default()
            };
            match &outcome {
                Ok(QueuePlaceOutcome::Kept(place)) => {
                    store.places.insert(number, place.expires_at.clone());
                    store.seen.remove(&number);
                    return;
                }
                Ok(QueuePlaceOutcome::HeldByOther(claim)) => {
                    seen.holder = Some(QueuedElsewhere::new(claim));
                }
                Ok(QueuePlaceOutcome::NotNeeded) => {}
                Err(_) => {
                    let place = store.places.get(&number);
                    // One that ran out holds nothing any more.
                    if place.is_some_and(|until| !has_passed(until, now)) {
                        return;
                    }
                    seen.failed = true;
                }
            }
            store.places.remove(&number);
            if !matches!(step, Step::Leave(_)) {
                store.seen.insert(number, seen);
            }
        })?;
        if let Err(error) = outcome {
            tracing::info!(issue = number, %error, "the queues of the other machines were not read");
            failures += 1;
            // GitHub is down or refuses. The next pass tries again.
            if failures == 2 {
                break;
            }
        }
    }
    Ok(())
}

fn store_path(project_root: &Path) -> PathBuf {
    crate::scheduler_prefs_path_for_repo_path(project_root).with_file_name(STORE_FILE)
}

/// A file nobody can read counts as empty: GitHub has the places, and they are
/// taken again from there.
fn load(path: &Path) -> Store {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn update(path: &Path, change: impl FnOnce(&mut Store)) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock = NamedFileLock::acquire(&path.with_extension("lock"), "queue_reservations")?;
    let mut store = load(path);
    let before = store.clone();
    change(&mut store);
    let saved = if store == before {
        Ok(())
    } else {
        serde_json::to_vec(&store)
            .map_err(io::Error::other)
            .and_then(|bytes| gwt_core::atomic_file::write_atomic(path, &bytes))
    };
    lock.unlock().and(saved)
}

/// The Issues other machines have, as this machine last read it.
pub fn known(project_root: &Path, now: UtcTimestamp) -> Vec<QueuedElsewhere> {
    holders(&load(&store_path(project_root)), now)
}

fn holders(store: &Store, now: UtcTimestamp) -> Vec<QueuedElsewhere> {
    store
        .seen
        .values()
        .filter_map(|seen| seen.holder.clone())
        // The next read says whether running work still goes on.
        .filter(|holder| holder.working || !has_passed(&holder.until, now))
        .collect()
}

/// Remember a place `queue.push` took itself.
pub(crate) fn note_place(project_root: &Path, number: u64, until: &str) {
    let noted = update(&store_path(project_root), |store| {
        store.places.insert(number, until.to_string());
        store.seen.remove(&number);
    });
    if let Err(error) = noted {
        tracing::warn!(%error, "the place in the queue was not noted");
    }
}

/// Called by every Issues scan on its worker thread. It says what is known now
/// and does what is due on a thread of its own.
pub(crate) fn maintain(project_root: &Path, monitor: &mut SchedulerState) {
    let now = UtcTimestamp::now();
    let path = store_path(project_root);
    let store = load(&path);
    monitor.queued_elsewhere = holders(&store, now);
    let queues = Queues::of(monitor);
    let steps = due(&store, &queues, now);
    if steps.is_empty() || !begin_pass(project_root) {
        return;
    }
    let root = project_root.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("queue-places".into())
        .spawn(move || {
            let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
                gwt_core::operation_deadline::now() + PASS_BUDGET,
            );
            let done = client_for(&root).and_then(|client| {
                forget_the_rest(&path, &queues)
                    .and_then(|()| {
                        let owner = crate::process::current_claim_owner();
                        run(&client, &path, &steps, &owner, now)
                    })
                    .map_err(|error| error.to_string())
            });
            if let Err(error) = done {
                tracing::info!(%error, "the queues of the other machines were not read");
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "the reader of the other queues could not start");
    }
}

fn forget_the_rest(path: &Path, queues: &Queues) -> io::Result<()> {
    let asked: BTreeSet<_> = queues.waiting.iter().chain(&queues.labeled).collect();
    update(path, |store| {
        store.seen.retain(|number, _| asked.contains(number));
    })
}

/// Whether [`PASS_INTERVAL`] has gone by since the last pass of the project.
fn begin_pass(project_root: &Path) -> bool {
    static LAST: LazyLock<Mutex<HashMap<PathBuf, Instant>>> = LazyLock::new(Mutex::default);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let started = Instant::now();
    if last
        .get(project_root)
        .is_some_and(|last| started.duration_since(*last) < PASS_INTERVAL)
    {
        return false;
    }
    last.insert(project_root.to_path_buf(), started);
    true
}

fn client_for(project_root: &Path) -> Result<impl IssueClient, String> {
    let (owner, repo) = crate::scheduler_worker::github_remote_owner_and_repo(project_root)
        .map_err(|error| error.to_string())?;
    gwt_github::client::http::HttpIssueClient::from_runtime_environment(&owner, &repo)
        .map_err(|error| error.to_string())
}

/// Before Issues go into the queue of this machine: those another machine has,
/// which stay out of it. With `take` a person has seen that and takes them
/// anyway, so nothing is left out.
///
/// An Issue GitHub does not answer about is not held back.
pub fn held_before_push(project_root: &Path, numbers: &[u64], take: bool) -> Vec<QueuedElsewhere> {
    let labeled = labeled_among(project_root, numbers);
    if labeled.is_empty() {
        return Vec::new();
    }
    let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
        gwt_core::operation_deadline::now() + PUSH_BUDGET,
    );
    let client = match client_for(project_root) {
        Ok(client) => client,
        Err(error) => {
            tracing::info!(%error, "the queues of the other machines were not read");
            return Vec::new();
        }
    };
    let owner = crate::process::current_claim_owner();
    held(&client, &labeled, &owner, take, UtcTimestamp::now())
}

/// The Issues among `numbers` that carry the label in the copy of the list.
fn labeled_among(project_root: &Path, numbers: &[u64]) -> Vec<u64> {
    let cache =
        Cache::new(crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root));
    numbers
        .iter()
        .copied()
        .filter(|number| {
            cache
                .load_entry(IssueNumber(*number))
                .is_some_and(|entry| has_queued_label(&entry.snapshot))
        })
        .collect()
}

fn held<C: IssueClient + ?Sized>(
    client: &C,
    numbers: &[u64],
    owner: &str,
    take: bool,
    now: UtcTimestamp,
) -> Vec<QueuedElsewhere> {
    let at = now.to_rfc3339_seconds();
    let mut held = Vec::new();
    for &number in numbers {
        let answer = if take {
            take_queue_places(client, IssueNumber(number), owner, &at).map(|()| None)
        } else {
            client
                .fetch(IssueNumber(number), None)
                .map(|answer| match answer {
                    FetchResult::Updated(issue) => {
                        held_by_others(client, &issue.comments, owner, &at)
                    }
                    FetchResult::NotModified => None,
                })
        };
        match answer {
            Ok(claim) => held.extend(claim.as_ref().map(QueuedElsewhere::new)),
            Err(error) => {
                tracing::info!(issue = number, %error, "the queues of the other machines were not read");
                // The person is waiting, so the rest is not asked either.
                break;
            }
        }
    }
    held
}

#[cfg(test)]
mod tests;
