//! Project-scoped Reports polling. Stable inputs do not decode stores or census.

use super::{project_dir, snapshot_from_inventory, status_path, PmCurrentSnapshot};
use crate::protocol::PmReportsVersion;
use gwt_core::timestamp::UtcTimestamp;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::SystemTime,
};

#[derive(Clone, Default)]
pub struct PmReportsData {
    pub current: Option<PmCurrentSnapshot>,
    /// The saved reports could not be read. They are not carried themselves:
    /// the journal never expires and no surface lists it (SPEC #5016 AC-016).
    pub error: Option<String>,
    /// A failed Current card never hides the independently readable queue.
    pub current_error: Option<String>,
    /// The gwtd decision queue (Issue #7742); `None` when it is unreadable.
    pub decisions: Option<gwt_core::decision_queue::QueueSnapshot>,
    refresh_at: Option<UtcTimestamp>,
    processes: Vec<(u32, u64)>,
    uncertain: bool,
    payload: Option<PathBuf>,
}

impl PmReportsData {
    fn refresh_stale(&mut self, now: UtcTimestamp) -> bool {
        let Some(current) = &mut self.current else {
            return false;
        };
        let stale = current
            .status
            .as_ref()
            .and_then(|status| status.stale_minutes(now));
        let changed = current.stale_minutes != stale;
        current.stale_minutes = stale;
        changed
    }

    fn same_content(&self, other: &Self) -> bool {
        self.error == other.error
            && self.current_error == other.current_error
            && self.decisions == other.decisions
            && match (&self.current, &other.current) {
                (Some(a), Some(b)) => {
                    a.status == b.status
                        && a.stale_minutes == b.stale_minutes
                        && a.unfinished_status_line == b.unfinished_status_line
                        && a.facts == b.facts
                        && a.request_tasks == b.request_tasks
                }
                (None, None) => true,
                _ => false,
            }
    }
}

#[derive(Clone, PartialEq)]
pub(super) enum SourceStamp {
    File(
        PathBuf,
        Option<(u64, Option<SystemTime>, Option<SystemTime>)>,
    ),
    Monitor(Value),
    Update(Value),
    Preferences(String),
    Trees(u64),
    #[cfg(unix)]
    SessionRoot(u64, u64),
}

/// Agents at work write their Session records all the time, also those of other
/// projects. What only that moves (a last activity, a seat that has just
/// started) is read again at most this often: one reading looks at every
/// Session sidecar and every process of the machine (Issue #8121).
const SESSION_ACTIVITY_INTERVAL: time::Duration = time::Duration::seconds(15);

/// Whether nothing but the Session and Issue trees changed.
fn only_trees_moved(before: &[SourceStamp], after: &[SourceStamp]) -> bool {
    before.len() == after.len()
        && before.iter().zip(after).all(|(before, after)| {
            before == after
                || matches!(
                    (before, after),
                    (SourceStamp::Trees(_), SourceStamp::Trees(_))
                )
        })
}

/// Shared by viewers of one Project and serialized on the blocking pool.
pub struct PmReportsReader {
    paths: Option<(Vec<PathBuf>, PathBuf)>,
    trees: Option<TreeWatch>,
    preferences: Option<(SourceStamp, SourceStamp)>,
    inputs: Option<Vec<SourceStamp>>,
    data: Option<PmReportsData>,
    loaded_at: Option<UtcTimestamp>,
    reports: Option<ReportsPart>,
    version: PmReportsVersion,
}

impl Default for PmReportsReader {
    fn default() -> Self {
        Self {
            paths: None,
            trees: None,
            preferences: None,
            inputs: None,
            data: None,
            loaded_at: None,
            reports: None,
            version: PmReportsVersion {
                epoch: uuid::Uuid::new_v4().to_string(),
                revision: 0,
            },
        }
    }
}

impl PmReportsReader {
    pub fn poll(
        &mut self,
        repo: &Path,
        update: Option<&gwt_core::update::UpdateState>,
        version: Option<&PmReportsVersion>,
    ) -> Option<(PmReportsVersion, PmReportsData)> {
        if self.paths.is_none() {
            let home = gwt_core::paths::gwt_home();
            self.paths = Some((
                vec![
                    gwt_core::pm_report::reports_path(repo),
                    gwt_core::decision_queue::queue_path(repo),
                    gwt_core::user_instruction::instructions_path(repo),
                    home.join("pm-peer-messages.json"),
                    status_path(repo),
                    gwt_core::coordination::coordination_escalations_path(repo),
                    project_dir(repo).join(gwt_git::PR_INVENTORY_CACHE_FILE),
                    home.join("config.toml"),
                    gwt_core::update::pending_update_manifest_path(),
                    project_dir(repo).join("project-state/request-tasks/state.json"),
                    project_dir(repo).join("project-state/request-tasks/state.initialized"),
                ],
                crate::scheduler_prefs_path_for_repo_path(repo),
            ));
            self.trees = Some(TreeWatch::new([
                gwt_core::paths::gwt_sessions_dir(),
                crate::issue_cache::issue_cache_root_for_repo_path_or_detached(repo),
            ]));
        }
        let paths = self.paths.as_ref()?;
        let mut inputs = Vec::new();
        let mut readable = paths.0.iter().all(|path| stamp(path, &mut inputs).is_ok());
        match preferences_input(&paths.1, &mut self.preferences) {
            Ok(input) => inputs.push(input),
            Err(_) => readable = false,
        }
        readable &= self.trees.as_mut()?.observe(&mut inputs);
        if let Some(data) = &self.data {
            if let Some(payload) = &data.payload {
                readable &= stamp(payload, &mut inputs).is_ok();
            }
            readable &= data.processes.iter().all(|(pid, started)| {
                crate::process::host_process_start_time(*pid) == Some(*started)
            });
        }
        // The daemon can publish without changing prefs. Observe only the small
        // fields this view uses; scan/heartbeat clocks do not invalidate it.
        // Issue #8121: the load below builds the Current card from this same
        // answer instead of asking the daemon a second time.
        let monitor_status = crate::daemon_publisher::read_scheduler_status(repo);
        let published = monitor_status.as_ref().ok().cloned();
        match monitor_status {
            Ok(status) => inputs.push(SourceStamp::Monitor(status.map(|status| serde_json::json!({
                "queue": status["queue"], "needs_human": status["needs_human"],
                "needs_human_count": status["needs_human_count"],
                "activity": status["inbox"].as_array().map(|rows| rows.iter().map(|row| (&row["issue_number"], &row["last_activity_at"])).collect::<Vec<_>>()),
            })).unwrap_or(Value::Null))),
            Err(_) => readable = false,
        }
        inputs.push(SourceStamp::Update(
            serde_json::to_value(update).unwrap_or(Value::Null),
        ));
        let mut reports = self.reports.take();
        let polled = self.poll_with(
            readable.then_some(inputs),
            version,
            gwt_core::timestamp::UtcTimestamp::now(),
            || load_with(repo, update, &mut reports, published),
        );
        self.reports = reports;
        polled
    }

    pub(super) fn poll_with(
        &mut self,
        inputs: Option<Vec<SourceStamp>>,
        version: Option<&PmReportsVersion>,
        now: UtcTimestamp,
        load: impl FnOnce() -> PmReportsData,
    ) -> Option<(PmReportsVersion, PmReportsData)> {
        let due = self
            .data
            .as_ref()
            .and_then(|data| data.refresh_at)
            .is_some_and(|at| now >= at);
        let recent = self.loaded_at.is_some_and(|at| {
            let age = now - at;
            !age.is_negative() && age < SESSION_ACTIVITY_INTERVAL
        });
        let moved = match (&self.inputs, &inputs) {
            (Some(before), Some(after)) => {
                before != after && !(recent && only_trees_moved(before, after))
            }
            _ => true,
        };
        // Evidence that could not be read may be readable by now.
        let uncertain = !recent && self.data.as_ref().is_some_and(|data| data.uncertain);
        let mut changed = false;
        if self.data.is_none() || moved || uncertain || due {
            self.loaded_at = Some(now);
            let mut next = load();
            next.refresh_stale(now);
            changed = self
                .data
                .as_ref()
                .is_none_or(|old| !old.same_content(&next));
            let task_failed = matches!(
                next.current
                    .as_ref()
                    .and_then(|current| current.request_tasks.as_ref()),
                Some(super::PmTaskOverview::Error { .. })
            );
            if task_failed {
                // Share the existing retry cadence across viewers instead of
                // rebuilding the whole projection on every failed Task poll.
                let retry_at = now + time::Duration::seconds(5);
                next.refresh_at = Some(
                    next.refresh_at
                        .map_or(retry_at, |deadline| deadline.min(retry_at)),
                );
            }
            self.inputs = if next.error.is_none() && next.current_error.is_none() {
                inputs
            } else {
                None
            };
            self.data = Some(next);
        }
        let data = self.data.as_mut()?;
        // Advancing the stale label does not require reading any file.
        changed |= data.refresh_stale(now);
        if changed {
            // Keep every revision exactly representable by JavaScript numbers.
            const MAX_SAFE_REVISION: u64 = (1_u64 << 53) - 1;
            if self.version.revision >= MAX_SAFE_REVISION {
                self.version.epoch = uuid::Uuid::new_v4().to_string();
                self.version.revision = 0;
            }
            self.version.revision += 1;
        }
        // Enqueueing is not an acknowledgement: a dropped response must be
        // retried until the client supplies the version it actually applied.
        (version != Some(&self.version)).then(|| (self.version.clone(), data.clone()))
    }
}

fn stamp(path: &Path, result: &mut Vec<SourceStamp>) -> io::Result<()> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    result.push(SourceStamp::File(
        path.to_owned(),
        metadata
            .as_ref()
            .map(|m| (m.len(), m.modified().ok(), m.created().ok())),
    ));
    Ok(())
}

fn preferences_input(
    path: &Path,
    cached: &mut Option<(SourceStamp, SourceStamp)>,
) -> io::Result<SourceStamp> {
    let mut stamps = Vec::new();
    stamp(path, &mut stamps)?;
    let stamp = stamps.remove(0);
    if let Some((old, semantic)) = cached {
        if *old == stamp {
            return Ok(semantic.clone());
        }
    }
    let semantic = match fs::read(path) {
        Ok(bytes) => {
            let mut value: Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            // These clocks never affect the Current card. Keep every other
            // preference, including runtime counts/windows and queue decisions.
            if let Some(object) = value.as_object_mut() {
                object.remove("last_scan_at");
                if let Some(hosts) = object
                    .get_mut("monitor_runtime_counts")
                    .and_then(Value::as_object_mut)
                {
                    for host in hosts.values_mut().filter_map(Value::as_object_mut) {
                        host.remove("observed_at");
                    }
                }
            }
            SourceStamp::Preferences(format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&value).map_err(io::Error::other)?)
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => stamp.clone(),
        Err(error) => return Err(error),
    };
    *cached = Some((stamp, semantic.clone()));
    Ok(semantic)
}

struct TreeWatch {
    roots: [PathBuf; 2],
    stamps: Vec<SourceStamp>,
    revision: Arc<AtomicU64>,
    healthy: Arc<AtomicBool>,
    watcher: Option<notify::RecommendedWatcher>,
}

impl TreeWatch {
    fn new(roots: [PathBuf; 2]) -> Self {
        Self {
            roots,
            stamps: Vec::new(),
            revision: Arc::new(AtomicU64::new(0)),
            healthy: Arc::new(AtomicBool::new(false)),
            watcher: None,
        }
    }

    fn root_stamps(&self) -> io::Result<Vec<SourceStamp>> {
        let [sessions, issues] = &self.roots;
        let mut stamps = Vec::with_capacity(2);
        // Creating a Session lock holder changes the directory mtime. Keep the
        // watcher installed on the same directory; replacing it needs a rearm.
        #[cfg(unix)]
        if sessions
            .canonicalize()
            .is_ok_and(|actual| actual == *sessions)
        {
            use std::os::unix::fs::MetadataExt;
            let directory = fs::metadata(sessions)?;
            stamps.push(SourceStamp::SessionRoot(directory.dev(), directory.ino()));
        } else {
            // A symlinked root can receive events in the target's spelling.
            // Preserve the existing metadata fallback there and on lookup errors.
            stamp(sessions, &mut stamps)?;
        }
        #[cfg(not(unix))]
        stamp(sessions, &mut stamps)?;
        stamp(issues, &mut stamps)?;
        Ok(stamps)
    }

    fn observe(&mut self, inputs: &mut Vec<SourceStamp>) -> bool {
        use notify::Watcher;
        let Ok(stamps) = self.root_stamps() else {
            return false;
        };
        if self.watcher.is_none() || !self.healthy.load(Ordering::SeqCst) || self.stamps != stamps {
            self.watcher = None;
            self.healthy.store(true, Ordering::SeqCst);
            let revision = Arc::clone(&self.revision);
            let healthy = Arc::clone(&self.healthy);
            let roots = self.roots.clone();
            let watcher =
                notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                    if match event {
                        Ok(event) => relevant_tree_change(&event, &roots),
                        Err(_) => {
                            healthy.store(false, Ordering::SeqCst);
                            true
                        }
                    } {
                        revision.fetch_add(1, Ordering::SeqCst);
                    }
                });
            let Ok(mut watcher) = watcher else {
                return false;
            };
            for root in &self.roots {
                // Watching the nearest existing ancestor also catches creation
                // of an initially absent cache and replacement of its root.
                let Some(parent) = root.ancestors().find(|path| path.is_dir()) else {
                    return false;
                };
                if watcher
                    .watch(parent, notify::RecursiveMode::Recursive)
                    .is_err()
                {
                    return false;
                }
            }
            self.watcher = Some(watcher);
            self.stamps = stamps;
            self.revision.fetch_add(1, Ordering::SeqCst);
        }
        inputs.push(SourceStamp::Trees(self.revision.load(Ordering::SeqCst)));
        self.healthy.load(Ordering::SeqCst)
    }
}

fn relevant_tree_change(event: &notify::Event, [sessions, issues]: &[PathBuf; 2]) -> bool {
    if event.need_rescan() {
        return true;
    }
    !event.kind.is_access()
        && (event.paths.is_empty()
            || event.paths.iter().any(|path| {
                if path.starts_with(issues) || issues.starts_with(path) {
                    return true;
                }
                // The lock holder is bookkeeping. A paired rename or another
                // path in the same notification can still affect the card.
                let holder = path.parent() == Some(sessions.as_path())
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| {
                            name.starts_with('.') && name.ends_with(".lock.holder.json")
                        });
                !holder && (path.starts_with(sessions) || sessions.starts_with(path))
            }))
}

/// Decisions the PM raised through its reports are bridged into the queue
/// first, so the snapshot never loses a decision that was already waiting.
pub fn load_decisions(repo: &Path) -> Option<gwt_core::decision_queue::QueueSnapshot> {
    load_decisions_with(repo, &Default::default())
}

/// [`load_decisions`] with the earlier answers that `search` asks for.
pub fn load_decisions_with(
    repo: &Path,
    search: &gwt_core::decision_queue::AnswerSearch,
) -> Option<gwt_core::decision_queue::QueueSnapshot> {
    sync_decisions(repo);
    decision_snapshot(repo, search)
}

/// The decisions that wait, and the sessions that wait for them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WaitingQueue {
    pub count: usize,
    pub sessions: std::collections::HashSet<String>,
    /// The tasks they are about.
    pub issues: std::collections::BTreeSet<u64>,
}

impl WaitingQueue {
    pub fn of(items: &[gwt_core::decision_queue::DecisionItem], count: usize) -> Self {
        use gwt_core::decision_queue::Waiter;
        let sessions = items.iter().flat_map(|item| &item.waiters);
        Self {
            count,
            issues: items.iter().filter_map(|item| item.issue).collect(),
            sessions: sessions
                .filter_map(|waiter| match waiter {
                    Waiter::Session { session_id } => Some(session_id.clone()),
                    Waiter::Pm => None,
                })
                .collect(),
        }
    }

    /// The agents that ask in their terminal. One that waits for a decision of
    /// this queue is counted there (decision-queue FR-019).
    pub fn without_its_own(
        &self,
        mut asking: Vec<crate::AskingAgentView>,
    ) -> Vec<crate::AskingAgentView> {
        asking.retain(|agent| {
            let session = agent.session_id.as_ref();
            session.is_none_or(|session| !self.sessions.contains(session))
        });
        asking
    }
}

/// The decisions of `repo` that wait for the user; `None` when its queue
/// cannot be read. Every page and the menu bar ask again and again, so the
/// queue is read only after it or the report journal changed.
pub fn waiting_queue(repo: &Path) -> Option<WaitingQueue> {
    type Counted = std::collections::HashMap<PathBuf, (Vec<SourceStamp>, WaitingQueue)>;
    static COUNTED: std::sync::OnceLock<std::sync::Mutex<Counted>> = std::sync::OnceLock::new();
    let counted = || {
        COUNTED
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let stamps = sync_decisions(repo);
    if let (Some(stamps), Some((seen, count))) = (&stamps, counted().get(repo)) {
        if stamps == seen {
            return Some(count.clone());
        }
    }
    let snapshot = decision_snapshot(repo, &Default::default())?;
    let count = WaitingQueue::of(&snapshot.items, snapshot.waiting_count);
    // Without stamps the bridge is tried again, so nothing is kept.
    if let Some(stamps) = stamps {
        counted().insert(repo.to_owned(), (stamps, count.clone()));
    }
    Some(count)
}

type BlockedTasks = std::collections::BTreeMap<u64, crate::task_state::BlockedPost>;

/// What the agents of `repo` said that they cannot go on without, by the task
/// it is about, as long as they did not report other work after it; `None` when
/// it cannot be read. Read only after it changed, like
/// [`waiting_queue`].
pub fn blocked_tasks(repo: &Path) -> Option<BlockedTasks> {
    type Read = std::collections::HashMap<PathBuf, (Vec<SourceStamp>, BlockedTasks)>;
    static READ: std::sync::OnceLock<std::sync::Mutex<Read>> = std::sync::OnceLock::new();
    let read = || {
        READ.get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let path = gwt_core::coordination::coordination_escalations_path(repo);
    // A read of a missing index makes one, and this only looks.
    if !path.exists() {
        return Some(BlockedTasks::new());
    }
    let mut stamps = Vec::new();
    // Before the read: a write during it is read by the next call.
    stamp(&path, &mut stamps).ok()?;
    if let Some((_, blocked)) = read().get(repo).filter(|(seen, _)| *seen == stamps) {
        return Some(blocked.clone());
    }
    let store = gwt_core::coordination::load_escalation_store(repo)
        .inspect_err(|error| tracing::warn!(%error, "the open blocked posts could not be read"))
        .ok()?;
    let mut blocked = BlockedTasks::new();
    for post in store.open().filter(|post| post.went_on_at.is_none()) {
        let reason = crate::task_state::BlockedPost {
            stuck: gwt_core::stuck_reason::StuckReason::from_blocked_body(&post.body),
            at_ms: u64::try_from(post.created_at.timestamp_millis()).unwrap_or(0),
        };
        for number in post.owner_issue_numbers() {
            blocked.insert(number, reason.clone());
        }
    }
    read().insert(repo.to_owned(), (stamps, blocked.clone()));
    Some(blocked)
}

/// Where the Issues of `repo` are kept. Finding it can start Git, and every
/// visible page has the notes read each few seconds.
fn issues_of(repo: &Path) -> Option<PathBuf> {
    type Known = std::collections::HashMap<PathBuf, PathBuf>;
    static KNOWN: std::sync::OnceLock<std::sync::Mutex<Known>> = std::sync::OnceLock::new();
    let known = || {
        KNOWN
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if let Some(cache) = known().get(repo) {
        return Some(cache.clone());
    }
    let cache = crate::issue_cache::issue_cache_root_for_repo_path(repo)?;
    known().insert(repo.to_owned(), cache.clone());
    Some(cache)
}

/// What is written about the tasks of `repo` beside its queue. A part that
/// cannot be read now is what it was `before`. `asked` are tasks out of the
/// queue that would ask for a look, unless their Issue is closed.
pub fn task_notes(
    repo: &Path,
    before: Option<&crate::task_state::TaskNotes>,
    asked: &std::collections::BTreeSet<u64>,
) -> crate::task_state::TaskNotes {
    let queue = waiting_queue(repo).map(|queue| queue.issues);
    let was = || before.cloned().unwrap_or_default();
    let mut notes = crate::task_state::TaskNotes {
        decisions: queue.unwrap_or_else(|| was().decisions),
        blocked: blocked_tasks(repo).unwrap_or_else(|| was().blocked),
        closed: Default::default(),
    };
    let named: std::collections::BTreeSet<_> = (asked.iter())
        .chain(&notes.decisions)
        .chain(notes.blocked.keys())
        .copied()
        .collect();
    if let Some(cache) = (!named.is_empty()).then(|| issues_of(repo)).flatten() {
        let is_open = |number| crate::issue_cache::issue_is_open_in_cache(&cache, number);
        notes.closed = named
            .into_iter()
            .filter(|it| is_open(*it) == Some(false))
            .collect();
    }
    notes
}

/// Issue #8121: the bridge decodes the whole report journal, and every page
/// asks for the decision counts each five seconds. Its outcome depends only
/// on the report journal and the queue, so it is skipped while both files are
/// the ones the last completed bridge left behind. The journal is stamped
/// before the bridge reads it and the queue after the bridge wrote it: a
/// report that lands during the bridge, or a queue write by anyone else, is
/// bridged by the next call. Returns the stamps of what is bridged, `None`
/// when the next call has to try again.
fn sync_decisions(repo: &Path) -> Option<Vec<SourceStamp>> {
    type Bridged = std::collections::HashMap<PathBuf, (i64, Vec<SourceStamp>)>;
    static BRIDGED: std::sync::OnceLock<std::sync::Mutex<Bridged>> = std::sync::OnceLock::new();
    // An old report is taken back by its age, so each day it is asked anew.
    let day = gwt_core::timestamp::UtcTimestamp::now().timestamp() / (24 * 60 * 60);
    let bridged = BRIDGED.get_or_init(Default::default);
    let queue = gwt_core::decision_queue::queue_path(repo);
    let mut stamps = Vec::new();
    let stamped = stamp(&gwt_core::pm_report::reports_path(repo), &mut stamps).is_ok()
        && stamp(&queue, &mut stamps).is_ok();
    if stamped
        && bridged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(repo)
            .is_some_and(|(then, seen)| *then == day && *seen == stamps)
    {
        return Some(stamps);
    }
    #[cfg(test)]
    tests::observe_decision_bridge();
    let result = gwt_core::decision_queue::sync_pm_report_decisions(repo);
    if let Err(error) = &result {
        tracing::warn!(
            error = %gwt_core::error_ledger::sanitize_error_message(&error.to_string()),
            "PM report decisions could not be bridged into the decision queue"
        );
    }
    let mut bridged = bridged
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let settled = match &result {
        Ok(()) => {
            stamps.truncate(1);
            stamped && stamp(&queue, &mut stamps).is_ok()
        }
        // Issue #8602: a journal whose content cannot be read fails the same
        // way until the journal or the queue changes, so the failure is warned
        // once per input instead of on every poll. The bridge failed before
        // writing the queue, so both stamps describe that input.
        // Any other failure (I/O, locking) and an unreadable stamp are retried
        // by the next call.
        Err(error) => stamped && unreadable_content(error),
    };
    if settled {
        bridged.insert(repo.to_owned(), (day, stamps.clone()));
        Some(stamps)
    } else {
        bridged.remove(repo);
        None
    }
}

/// Damaged or unsupported journal content, as opposed to a failure that may
/// pass on retry.
fn unreadable_content(error: &gwt_core::GwtError) -> bool {
    match error {
        gwt_core::GwtError::Config(_) => true,
        gwt_core::GwtError::Io(error) => error.kind() == io::ErrorKind::InvalidData,
        _ => false,
    }
}

fn decision_snapshot(
    repo: &Path,
    search: &gwt_core::decision_queue::AnswerSearch,
) -> Option<gwt_core::decision_queue::QueueSnapshot> {
    #[cfg(test)]
    tests::observe_decision_read();
    match gwt_core::decision_queue::snapshot_with_answers(repo, search) {
        Ok(snapshot) => Some(snapshot),
        Err(error) => {
            tracing::warn!(
                error = %gwt_core::error_ledger::sanitize_error_message(&error.to_string()),
                "decision queue is unreadable"
            );
            None
        }
    }
}

/// The saved reports' read result, decision queue and Board mirror: everything
/// `load` derives from the report stores alone. It is kept between loads so
/// a Current-card refresh (a session or Issue-cache change) does not decode the
/// report journal three times and the Board history once more.
#[derive(Clone)]
pub(super) struct ReportsPart {
    stamps: Vec<SourceStamp>,
    error: Option<String>,
    deadline: Option<UtcTimestamp>,
    decisions: Option<gwt_core::decision_queue::QueueSnapshot>,
    published: bool,
}

impl ReportsPart {
    /// A failed read or Board publish is retried by the next load, exactly as
    /// the unconditional reload retried it.
    fn reusable(&self, stamps: Option<&[SourceStamp]>, now: UtcTimestamp) -> bool {
        stamps == Some(self.stamps.as_slice())
            && self.error.is_none()
            && self.decisions.is_some()
            && self.published
            && self.deadline.is_none_or(|deadline| now < deadline)
    }

    fn load(repo: &Path) -> Self {
        #[cfg(test)]
        tests::observe_reports_part_load();
        // Stamp before reading: a write that lands during the read is decoded
        // now and once more by the next load, never missed.
        let mut stamps = Vec::new();
        let stamped = [
            gwt_core::pm_report::reports_path(repo),
            gwt_core::user_instruction::instructions_path(repo),
            gwt_core::paths::gwt_home().join("pm-peer-messages.json"),
        ]
        .iter()
        .all(|path| stamp(path, &mut stamps).is_ok());
        let (error, deadline) = match gwt_core::pm_report::load_reports_with_deadline(repo) {
            Ok((_, deadline)) => (None, deadline),
            Err(error) => (
                Some(format!("PM reports could not be loaded: {error}")),
                None,
            ),
        };
        let (decisions, queue_stamped) = load_decisions_stamped(repo, &mut stamps);
        let published = crate::pm_report_board::publish(repo)
            .inspect_err(|error| {
                tracing::warn!(
                    error = %gwt_core::error_ledger::sanitize_error_message(&error.to_string()),
                    "PM reports could not be recorded on the Board; the next publish retries"
                );
            })
            .is_ok();
        Self {
            stamps,
            error,
            deadline,
            decisions,
            // An unreadable stamp cannot prove the stores unchanged.
            published: published && stamped && queue_stamped,
        }
    }

    /// Stat the stores this part was read from; their paths are resolved once.
    fn restamp(&self) -> Option<Vec<SourceStamp>> {
        let mut stamps = Vec::new();
        self.stamps
            .iter()
            .all(|saved| match saved {
                SourceStamp::File(path, _) => stamp(path, &mut stamps).is_ok(),
                _ => false,
            })
            .then_some(stamps)
    }
}

/// [`load_decisions`], stamping the queue after the bridge wrote it and before
/// the snapshot reads it: our own bridge write is not mistaken for a change,
/// and a later write by anyone else still is.
fn load_decisions_stamped(
    repo: &Path,
    stamps: &mut Vec<SourceStamp>,
) -> (Option<gwt_core::decision_queue::QueueSnapshot>, bool) {
    sync_decisions(repo);
    let stamped = stamp(&gwt_core::decision_queue::queue_path(repo), stamps).is_ok();
    (decision_snapshot(repo, &Default::default()), stamped)
}

#[cfg(test)]
fn load(repo: &Path, update: Option<&gwt_core::update::UpdateState>) -> PmReportsData {
    load_with(repo, update, &mut None, None)
}

fn load_with(
    repo: &Path,
    update: Option<&gwt_core::update::UpdateState>,
    saved: &mut Option<ReportsPart>,
    published_monitor_status: Option<Option<Value>>,
) -> PmReportsData {
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let mut data = PmReportsData::default();
    if !saved
        .as_ref()
        .is_some_and(|part| part.reusable(part.restamp().as_deref(), now))
    {
        *saved = Some(ReportsPart::load(repo));
    }
    let part = saved.as_ref().expect("reports part was just loaded");
    data.error = part.error.clone();
    data.refresh_at = part.deadline;
    data.decisions = part.decisions.clone();
    let inventory =
        crate::session_inventory::observe_sessions(repo, &gwt_core::paths::gwt_sessions_dir());
    data.processes = inventory
        .sessions
        .iter()
        .map(|session| (session.child_pid, session.child_started_at))
        .collect();
    data.uncertain = !inventory.uncertainties.is_empty();
    let observation =
        snapshot_from_inventory(repo, update, now, &inventory, published_monitor_status);
    match observation.current {
        Ok(current) => data.current = Some(current),
        Err(error) => {
            // A broken PM explanation must not hide independently readable
            // request tracking or decisions (Issue #6950). The error fences
            // only the current card; its client keeps the last confirmed one.
            data.current = Some(PmCurrentSnapshot {
                observed_at: now,
                status: None,
                stale_minutes: None,
                unfinished_status_line: None,
                facts: super::PmMonitorFacts {
                    source: "unavailable".into(),
                    error: Some(error.clone()),
                    ..Default::default()
                },
                request_tasks: Some(super::tasks::load(repo)),
                standing_instructions: Vec::new(),
                standing_instruction_count: 0,
            });
            data.current_error = Some(error);
        }
    }
    let refresh = observation.pr_fetched_at.unwrap_or(now)
        + time::Duration::seconds(observation.pr_cache_ttl_secs.min(i64::MAX as u64) as i64);
    // Retry a failed/budget-denied refresh on the existing five-second cadence.
    let refresh = refresh.max(now + time::Duration::seconds(5));
    data.refresh_at = Some(
        data.refresh_at
            .map_or(refresh, |deadline| deadline.min(refresh)),
    );
    // Track the referenced path even while absent: its later creation must
    // invalidate the "no pending update" projection without a manifest rewrite.
    data.payload = fs::read(gwt_core::update::pending_update_manifest_path())
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice::<gwt_core::update::PendingUpdateManifest>(&bytes).ok()
        })
        .map(|manifest| match manifest.payload {
            gwt_core::update::PreparedPayload::PortableBinary { path }
            | gwt_core::update::PreparedPayload::Installer { path, .. } => path,
        });
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static REPORTS_PART_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn observe_reports_part_load() {
        REPORTS_PART_LOADS.with(|loads| loads.set(loads.get() + 1));
    }

    fn reports_part_loads() -> usize {
        REPORTS_PART_LOADS.with(std::cell::Cell::get)
    }

    thread_local! {
        static DECISION_BRIDGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static DECISION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn observe_decision_bridge() {
        DECISION_BRIDGES.with(|bridges| bridges.set(bridges.get() + 1));
    }

    pub(super) fn observe_decision_read() {
        DECISION_READS.with(|reads| reads.set(reads.get() + 1));
    }

    fn decision_reads() -> usize {
        DECISION_READS.with(std::cell::Cell::get)
    }

    fn decision_bridges() -> usize {
        DECISION_BRIDGES.with(std::cell::Cell::get)
    }

    /// Issue #8121: every page asks for the decision counts each five
    /// seconds. With no new report and no queue write, the answer comes from
    /// the queue alone; the report journal is not decoded again.
    #[test]
    fn decision_counts_poll_bridges_only_after_a_report_or_queue_write() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let post = |body: &str| {
            gwt_core::pm_report::post_report(
                &repo,
                gwt_core::pm_report::PmReportKind::Decision,
                body,
                None,
            )
            .unwrap();
        };
        post("first choice");

        let first = load_decisions(&repo).unwrap();
        assert_eq!(first.waiting_count, 1);
        let bridges = decision_bridges();
        assert_eq!(load_decisions(&repo).unwrap(), first);
        assert_eq!(
            decision_bridges(),
            bridges,
            "unchanged stores are not bridged"
        );

        post("second choice");
        let second = load_decisions(&repo).unwrap();
        assert_eq!(second.waiting_count, 2, "a new report is bridged");
        assert_eq!(decision_bridges(), bridges + 1);

        gwt_core::decision_queue::defer(&repo, &second.items[0].id).unwrap();
        let deferred = load_decisions(&repo).unwrap();
        assert_eq!(deferred.waiting_count, 2);
        assert_eq!(
            decision_bridges(),
            bridges + 2,
            "a queue write by anyone else is bridged again"
        );
        assert_eq!(load_decisions(&repo).unwrap(), deferred);
        assert_eq!(decision_bridges(), bridges + 2);
    }

    #[test]
    fn the_waiting_count_follows_the_queue_and_reads_it_once_per_change() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let raise = |body: &str| {
            let kind = gwt_core::pm_report::PmReportKind::Decision;
            gwt_core::pm_report::post_report(&repo, kind, body, None).unwrap();
        };
        let waiting = || waiting_queue(&repo).map(|queue| queue.count);
        assert_eq!(waiting(), Some(0));
        raise("first choice");
        assert_eq!(waiting(), Some(1));
        let reads = decision_reads();
        assert_eq!(waiting(), Some(1));
        assert_eq!(decision_reads(), reads, "an unchanged queue is not read");
        raise("second choice");
        assert_eq!(waiting(), Some(2));

        let id = load_decisions(&repo).unwrap().items[0].id.clone();
        let user = gwt_core::decision_queue::AnsweredBy::User;
        gwt_core::decision_queue::answer(&repo, &id, "1", user).unwrap();
        assert_eq!(waiting(), Some(1));

        fs::write(gwt_core::decision_queue::queue_path(&repo), "damaged").unwrap();
        assert_eq!(waiting(), None);
    }

    /// Issue #8602 AC-3: a journal the bridge cannot read fails the same way
    /// until it changes, so the failure is reported once per input instead of
    /// on every five-second poll. A changed journal is tried again.
    #[test]
    fn an_unreadable_journal_is_not_bridged_again_until_it_changes() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        gwt_core::pm_report::post_report(
            &repo,
            gwt_core::pm_report::PmReportKind::Decision,
            "choice",
            None,
        )
        .unwrap();
        let journal = gwt_core::pm_report::reports_path(&repo);
        // An unsupported schema stays unreadable (a digest mismatch alone is
        // skipped visibly, Issue #8602 ruling 54).
        let damaged = "{\"journal_schema\":3,\"payload\":\"{}\",\"payload_sha256\":\"00\"}\n";
        let mut bytes = fs::read(&journal).unwrap();
        bytes.extend_from_slice(damaged.as_bytes());
        fs::write(&journal, &bytes).unwrap();
        assert!(gwt_core::decision_queue::sync_pm_report_decisions(&repo).is_err());

        let bridges = decision_bridges();
        load_decisions(&repo);
        assert_eq!(
            decision_bridges(),
            bridges + 1,
            "the first poll tries the journal"
        );
        load_decisions(&repo);
        load_decisions(&repo);
        assert_eq!(
            decision_bridges(),
            bridges + 1,
            "an unchanged unreadable journal is not decoded again"
        );

        bytes.extend_from_slice(damaged.as_bytes());
        fs::write(&journal, &bytes).unwrap();
        load_decisions(&repo);
        assert_eq!(
            decision_bridges(),
            bridges + 2,
            "a changed journal is tried again"
        );
    }

    #[test]
    fn unchanged_report_stores_are_not_decoded_again() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let post = |body: &str| {
            gwt_core::pm_report::post_report(
                &repo,
                gwt_core::pm_report::PmReportKind::Decision,
                body,
                None,
            )
            .unwrap();
        };
        let waiting = |data: &PmReportsData| data.decisions.as_ref().unwrap().waiting_count;
        post("first");
        let mut saved = None;

        let data = load_with(&repo, None, &mut saved, None);
        assert_eq!(waiting(&data), 1);
        let loads = reports_part_loads();
        // A Current-card refresh (session or Issue-cache change) reloads the
        // card only: the report stores are untouched.
        let again = load_with(&repo, None, &mut saved, None);
        assert_eq!(again.decisions, data.decisions);
        assert_eq!(reports_part_loads(), loads, "unchanged stores are reused");

        post("second");
        let changed = load_with(&repo, None, &mut saved, None);
        assert_eq!(waiting(&changed), 2);
        assert_eq!(reports_part_loads(), loads + 1, "a new report is decoded");
    }

    /// SPEC #5016 AC-016: no surface lists the saved reports, so a report that
    /// changes neither the card nor the decision queue sends nothing. A
    /// decision report still reaches the client through the queue.
    #[test]
    fn a_progress_report_alone_is_not_resent_but_a_decision_is() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let post = |kind, body: &str| {
            gwt_core::pm_report::post_report(&repo, kind, body, None).unwrap();
        };
        let now = UtcTimestamp::now();
        let mut saved = None;
        let mut reader = PmReportsReader::default();
        let (version, _) = reader
            .poll_with(None, None, now, || load_with(&repo, None, &mut saved, None))
            .unwrap();
        post(gwt_core::pm_report::PmReportKind::Progress, "progress");
        assert!(reader
            .poll_with(None, Some(&version), now, || load_with(
                &repo, None, &mut saved, None
            ))
            .is_none());
        post(gwt_core::pm_report::PmReportKind::Decision, "choice");
        let (next, data) = reader
            .poll_with(None, Some(&version), now, || {
                load_with(&repo, None, &mut saved, None)
            })
            .unwrap();
        assert_eq!(next.revision, version.revision + 1);
        assert_eq!(data.decisions.unwrap().waiting_count, 1);
    }

    #[test]
    fn a_failed_publish_or_a_due_deadline_decodes_the_report_stores_again() {
        let now = UtcTimestamp::now();
        let part = ReportsPart {
            stamps: Vec::new(),
            error: None,
            deadline: Some(now + time::Duration::seconds(5)),
            decisions: Some(Default::default()),
            published: true,
        };
        assert!(part.reusable(Some(&[]), now));
        assert!(!part.reusable(None, now), "an unreadable stamp");
        assert!(!part.reusable(Some(&[SourceStamp::Trees(1)]), now));
        assert!(!part.reusable(Some(&[]), now + time::Duration::seconds(5)));
        let unpublished = ReportsPart {
            published: false,
            ..part.clone()
        };
        assert!(
            !unpublished.reusable(Some(&[]), now),
            "the next poll retries"
        );
        let failed = ReportsPart {
            error: Some("unreadable".into()),
            ..part.clone()
        };
        assert!(!failed.reusable(Some(&[]), now));
        let no_queue = ReportsPart {
            decisions: None,
            ..part
        };
        assert!(!no_queue.reusable(Some(&[]), now));
    }

    #[test]
    fn a_broken_current_status_does_not_hide_saved_decisions() {
        // Issue #6950: saved decisions must reach the view even when the PM's
        // current status is unreadable; only the current card is fenced.
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        gwt_core::pm_report::post_report(
            &repo,
            gwt_core::pm_report::PmReportKind::Decision,
            "choice",
            None,
        )
        .unwrap();
        fs::create_dir_all(status_path(&repo).parent().unwrap()).unwrap();
        fs::write(status_path(&repo), "not json\n").unwrap();
        let fetched_at = UtcTimestamp::now();
        gwt_git::pr_status::PrInventoryCache {
            fetched_at: Some(fetched_at),
            ..Default::default()
        }
        .save(&project_dir(&repo).join(gwt_git::PR_INVENTORY_CACHE_FILE))
        .unwrap();
        let data = load(&repo, None);
        let ttl = gwt_config::Settings::default().pr_inventory.cache_ttl_secs;
        assert_eq!(
            data.refresh_at,
            Some(fetched_at + time::Duration::seconds(ttl as i64))
        );
        assert_eq!(data.decisions.unwrap().waiting_count, 1);
        assert_eq!(data.error, None);
        assert!(data.current_error.is_some());
    }

    #[test]
    fn snapshots_are_resent_until_the_client_acknowledges_them() {
        let mut reader = PmReportsReader::default();
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let (version, _) = reader
            .poll_with(Some(vec![]), None, now, PmReportsData::default)
            .unwrap();
        let (retry_version, _) = reader
            .poll_with(Some(vec![]), None, now, || {
                panic!("an unacknowledged retry reuses the cached snapshot")
            })
            .expect("sending a snapshot does not acknowledge its application");
        assert_eq!(retry_version, version);
        assert!(reader
            .poll_with(Some(vec![]), Some(&version), now, || panic!(
                "an acknowledged poll reuses the cached snapshot"
            ))
            .is_none());
    }

    /// Issue #8121: agents at work move the Session tree at every step.
    #[test]
    fn session_activity_alone_is_read_again_every_fifteen_seconds() {
        let now = UtcTimestamp::now();
        let loads = std::cell::Cell::new(0);
        let mut reader = PmReportsReader::default();
        let mut poll = |second: i64, tree: u64, queue: &str, uncertain: bool| {
            let inputs = vec![
                SourceStamp::Preferences(queue.to_owned()),
                SourceStamp::Trees(tree),
            ];
            reader.poll_with(
                Some(inputs),
                None,
                now + time::Duration::seconds(second),
                || {
                    loads.set(loads.get() + 1);
                    PmReportsData {
                        uncertain,
                        ..PmReportsData::default()
                    }
                },
            );
            loads.get()
        };
        assert_eq!(poll(0, 1, "a", false), 1);
        assert_eq!(poll(5, 2, "a", false), 1);
        assert_eq!(poll(10, 3, "a", false), 1);
        assert_eq!(poll(15, 3, "a", false), 2, "what moved is not forgotten");
        assert_eq!(poll(30, 3, "a", false), 2, "nothing moved since");
        assert_eq!(
            poll(31, 4, "a", false),
            3,
            "a change after a rest is read at once"
        );
        assert_eq!(poll(32, 4, "b", true), 4, "any other input is read at once");
        assert_eq!(poll(37, 4, "b", true), 4);
        assert_eq!(poll(47, 4, "b", true), 5, "unclear evidence is tried again");
    }

    #[test]
    fn a_new_reader_or_revision_limit_starts_a_new_epoch() {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let (old, _) = PmReportsReader::default()
            .poll_with(Some(vec![]), None, now, PmReportsData::default)
            .unwrap();
        let mut reader = PmReportsReader::default();
        let (first, _) = reader
            .poll_with(Some(vec![]), Some(&old), now, PmReportsData::default)
            .unwrap();
        assert_ne!(first.epoch, old.epoch);
        assert_eq!(first.revision, 1);
        reader.version.revision = (1_u64 << 53) - 1;
        let (rotated, _) = reader
            .poll_with(None, Some(&first), now, || PmReportsData {
                error: Some("unavailable".to_owned()),
                ..Default::default()
            })
            .unwrap();
        assert_ne!(rotated.epoch, first.epoch);
        assert_eq!(rotated.revision, 1);
    }

    #[test]
    fn preferences_ignore_observation_clocks_but_track_counts_and_decisions() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("prefs.json");
        let mut value = serde_json::json!({"last_scan_at":"first", "priority_order":[1,2],
            "monitor_runtime_counts":{"42":{"observed_at":"first", "counts":{"1":1}, "windows":{"pane":1}}}});
        fs::write(&path, value.to_string()).unwrap();
        let first = preferences_input(&path, &mut None).unwrap();
        value["last_scan_at"] = serde_json::json!("second clock value");
        value["monitor_runtime_counts"]["42"]["observed_at"] = serde_json::json!("later");
        fs::write(&path, value.to_string()).unwrap();
        assert!(first == preferences_input(&path, &mut None).unwrap());
        value["monitor_runtime_counts"]["42"]["counts"]["1"] = serde_json::json!(2);
        fs::write(&path, value.to_string()).unwrap();
        assert!(first != preferences_input(&path, &mut None).unwrap());
        value["priority_order"] = serde_json::json!([2, 1]);
        fs::write(&path, value.to_string()).unwrap();
        assert!(first != preferences_input(&path, &mut None).unwrap());
    }

    #[test]
    fn tree_notifications_ignore_our_reads_and_notice_changes_below_roots() {
        let root = PathBuf::from("sessions");
        let roots = [root.clone(), PathBuf::from("issues")];
        let changed =
            notify::Event::new(notify::EventKind::Any).add_path(root.join("runtime/42/pane.json"));
        assert!(relevant_tree_change(&changed, &roots));
        let bookkeeping = notify::Event::new(notify::EventKind::Any)
            .add_path(root.join(".pane.lock.holder.json"));
        assert!(!relevant_tree_change(&bookkeeping, &roots));
        assert!(relevant_tree_change(
            &bookkeeping.clone().set_flag(notify::event::Flag::Rescan),
            &roots,
        ));
        let ledger_replaced = bookkeeping.clone().add_path(root.join("pane.toml"));
        assert!(relevant_tree_change(&ledger_replaced, &roots));
        let issue_changed = notify::Event::new(notify::EventKind::Any)
            .add_path(roots[1].join(".pane.lock.holder.json"));
        assert!(relevant_tree_change(&issue_changed, &roots));
        let read = notify::Event::new(notify::EventKind::Access(notify::event::AccessKind::Any))
            .add_path(root.join("pane.toml"));
        assert!(!relevant_tree_change(&read, &roots));
        let outside =
            notify::Event::new(notify::EventKind::Any).add_path(PathBuf::from("unrelated"));
        assert!(!relevant_tree_change(&outside, &roots));
    }

    #[cfg(unix)]
    #[test]
    fn session_root_stamp_ignores_holder_churn_and_detects_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let sessions = temp.path().canonicalize().unwrap().join("sessions");
        fs::create_dir(&sessions).unwrap();
        let watcher = TreeWatch::new([sessions.clone(), temp.path().join("issues")]);
        let before = watcher.root_stamps().unwrap();
        fs::write(sessions.join(".pane.lock.holder.json"), b"holder").unwrap();
        assert!(before == watcher.root_stamps().unwrap());
        fs::rename(&sessions, temp.path().join("old")).unwrap();
        assert!(before != watcher.root_stamps().unwrap());
        fs::create_dir(&sessions).unwrap();
        assert!(before != watcher.root_stamps().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_session_root_keeps_the_directory_metadata_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let sessions = dir.join("sessions");
        fs::create_dir(&sessions).unwrap();
        let alias = dir.join("alias");
        std::os::unix::fs::symlink(sessions, &alias).unwrap();
        let watcher = TreeWatch::new([alias, dir.join("issues")]);
        assert!(matches!(
            watcher.root_stamps().unwrap()[0],
            SourceStamp::File(_, Some(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn metadata_tracks_the_store_target_through_a_symlink() {
        let stores = tempfile::tempdir().unwrap();
        let targets = tempfile::tempdir().unwrap();
        let target = targets.path().join("reports.jsonl");
        fs::write(&target, "first").unwrap();
        std::os::unix::fs::symlink(&target, stores.path().join("reports.jsonl")).unwrap();
        let fingerprint = || {
            let mut inputs = Vec::new();
            stamp(&stores.path().join("reports.jsonl"), &mut inputs).unwrap();
            inputs
        };
        let first = fingerprint();
        fs::write(&target, "second report").unwrap();
        assert!(first != fingerprint());
    }

    #[test]
    fn clock_changes_refresh_deadlines_and_advance_stale_without_store_reads() {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let status = serde_json::from_value(serde_json::json!({
            "items": [{"kind":"waiting", "text":"CI", "started_at":now}],
            "next_trigger":"CI", "updated_at":now - time::Duration::minutes(15),
            "stale_after_minutes":15,
        }))
        .unwrap();
        let data = PmReportsData {
            current: Some(PmCurrentSnapshot {
                observed_at: now,
                status: Some(status),
                stale_minutes: Some(15),
                unfinished_status_line: None,
                facts: Default::default(),
                request_tasks: None,
                standing_instructions: Vec::new(),
                standing_instruction_count: 0,
            }),
            refresh_at: Some(now + time::Duration::minutes(2)),
            ..Default::default()
        };
        let mut reader = PmReportsReader::default();
        let (version, _) = reader
            .poll_with(Some(vec![]), None, now, || data.clone())
            .unwrap();
        let later = reader
            .poll_with(
                Some(vec![]),
                Some(&version),
                now + time::Duration::minutes(1),
                || panic!("stale clock uses cached status"),
            )
            .unwrap();
        assert_eq!(later.0.epoch, version.epoch);
        assert_eq!(later.0.revision, version.revision + 1);
        assert_eq!(later.1.current.unwrap().stale_minutes, Some(16));
        let mut refreshed = false;
        reader.poll_with(
            Some(vec![]),
            Some(&later.0),
            now + time::Duration::minutes(2),
            || {
                refreshed = true;
                data.clone()
            },
        );
        assert!(
            refreshed,
            "peer/PR expiry must reload even with stable file stamps"
        );
    }

    /// Issue #8121: one poll asks the daemon for its status once; the Current
    /// card is built from the answer the poll already holds.
    #[test]
    fn one_poll_reads_the_monitor_status_once() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path());
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let reads = crate::daemon_publisher::scheduler_status_reads_for_test;

        let before = reads();
        let polled = PmReportsReader::default().poll(&repo, None, None);
        assert!(polled.is_some(), "a first poll loads the card");
        assert_eq!(reads() - before, 1);
    }

    #[test]
    fn metadata_changes_reload_but_observation_time_alone_is_not_resent() {
        let now = gwt_core::timestamp::UtcTimestamp::now();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("runtime/host/session.json");
        let fingerprint = || {
            let mut inputs = vec![];
            stamp(&path, &mut inputs).unwrap();
            Some(inputs)
        };
        let mut reader = PmReportsReader::default();
        let data = PmReportsData {
            current: Some(PmCurrentSnapshot {
                observed_at: now,
                status: None,
                stale_minutes: None,
                unfinished_status_line: None,
                facts: Default::default(),
                request_tasks: None,
                standing_instructions: Vec::new(),
                standing_instruction_count: 0,
            }),
            ..Default::default()
        };
        let (version, _) = reader
            .poll_with(fingerprint(), None, now, || data.clone())
            .unwrap();
        assert!(reader
            .poll_with(fingerprint(), Some(&version), now, || panic!(
                "stable metadata must not decode files"
            ))
            .is_none());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "not parsed by the fingerprint").unwrap();
        let mut loaded = false;
        assert!(reader
            .poll_with(fingerprint(), Some(&version), now, || {
                loaded = true;
                let mut next = data.clone();
                next.current.as_mut().unwrap().observed_at = now + time::Duration::seconds(5);
                next
            })
            .is_none());
        assert!(loaded);
        fs::remove_file(&path).unwrap();
        let mut removed = false;
        reader.poll_with(fingerprint(), Some(&version), now, || {
            removed = true;
            data
        });
        assert!(removed);
    }
}
