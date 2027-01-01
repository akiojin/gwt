//! Host-wide Refresh Broker (SPEC #1939 Phase 71 FR-414 / FR-415 / FR-416,
//! Issue #3772 AC-3).
//!
//! Every refresh entrypoint (startup, FrontendReady, Agent launch, search,
//! manual rebuild, repair, a future watcher) submits a [`RefreshIntent`]
//! instead of spawning a runner. The broker keeps one durable
//! [`RefreshTargetState`] record per normalized target so an event storm
//! collapses into the latest desired epoch / snapshot:
//!
//! - background intents wait for a quiet period measured from the latest
//!   epoch; a delayed older epoch never resets the deadline (FR-415)
//! - interactive / manual intents promote the target into the runnable queue
//!   and join the same owner (FR-415)
//! - a running target keeps at most one coalesced follow-up (AS-29)
//! - queue depth is bounded by the number of distinct targets, never by the
//!   number of events (SC-064)
//! - `inspect` is read-only and never touches durable bytes (AS-32)
//! - one target has at most one owner across OS processes; the kernel lock
//!   on the owner file is the exclusion truth, the JSON record is diagnostics
//!
//! The broker sits in front of the Phase 70 [`crate::index_coordinator`]: the
//! claim owner still runs the actual build through the coordinator so the
//! host-wide heavy lease and same-target coalescing remain in force.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::index_coordinator::{coordinator_root, coordinator_root_from, JobPriority};

/// Wire/protocol version of [`RefreshIntent`]. Bumped only when the intent
/// shape changes incompatibly; a mismatching submission is refused.
pub const REFRESH_INTENT_PROTOCOL_VERSION: u32 = 1;

/// Durable record schema version.
pub const REFRESH_BROKER_SCHEMA_VERSION: u32 = 1;

/// Quiet period for background dirty intents (FR-415).
pub const DEFAULT_REFRESH_QUIET_PERIOD: Duration = Duration::from_secs(30);

/// One background refresh execution quantum (Issue #4840 AC-9). Together
/// with an equal elapsed-time rest this bounds host background occupation
/// to 50% + 30s / observation window (at most 55% over ten minutes).
pub const DEFAULT_REFRESH_CLAIM_TIMEOUT: Duration = Duration::from_secs(60);

/// How long an input that failed waits before gwt tries it once more by
/// itself: after the first failure, the second, and so on. The last one stands
/// for all later failures. A failure can pass (a slow disk, a lock) or be
/// fixed by a newer gwt, and nobody should have to notice and repair it.
const FAILED_INPUT_WAITS: [Duration; 4] = [
    Duration::from_secs(10 * 60),
    Duration::from_secs(60 * 60),
    Duration::from_secs(6 * 60 * 60),
    Duration::from_secs(24 * 60 * 60),
];

const BROKER_DIR_NAME: &str = "refresh-broker";
const TARGETS_DIR_NAME: &str = "targets";
const HOST_OWNER_LOCK_NAME: &str = "refresh.owner.lock";
const BACKGROUND_REST_NAME: &str = "background-rest.json";

/// Broker root under an explicit gwt home
/// (`<gwt_home>/runtime/index-coordinator/refresh-broker`).
pub fn refresh_broker_root_from(gwt_home: &Path) -> PathBuf {
    coordinator_root_from(gwt_home).join(BROKER_DIR_NAME)
}

/// Broker root for the current process
/// (`~/.gwt/runtime/index-coordinator/refresh-broker`).
pub fn refresh_broker_root() -> PathBuf {
    coordinator_root().join(BROKER_DIR_NAME)
}

/// Scopes covered by a refresh target. Base and overlay file targets always
/// carry both Files scopes so one View head switches them atomically
/// (AS-23). `Issues` (Issue #4086 AC-3) lets gwtd hand an Issue-cache change
/// to the broker's quiet window instead of rebuilding the index in-process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RefreshScope {
    Files,
    FilesDocs,
    Issues,
    Specs,
    Memory,
    Discussions,
    Board,
    Works,
    Reports,
}

impl RefreshScope {
    pub fn as_str(self) -> &'static str {
        match self {
            RefreshScope::Files => "files",
            RefreshScope::FilesDocs => "files-docs",
            RefreshScope::Issues => "issues",
            RefreshScope::Specs => "specs",
            RefreshScope::Memory => "memory",
            RefreshScope::Discussions => "discussions",
            RefreshScope::Board => "board",
            RefreshScope::Works => "works",
            RefreshScope::Reports => "reports",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RefreshTargetKind {
    /// Canonical repository base: `(repo_hash, scope set)`.
    Base,
    /// Worktree overlay: `(repo_hash, worktree_hash, scope set)`.
    Overlay,
}

/// Normalized refresh target key (FR-414). Source fingerprints are not part of
/// the key; the latest desired snapshot coalesces onto the same record.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RefreshTarget {
    kind: RefreshTargetKind,
    repo_hash: String,
    worktree_hash: Option<String>,
    scopes: Vec<RefreshScope>,
}

impl RefreshTarget {
    pub fn base(
        repo_hash: impl Into<String>,
        scopes: impl IntoIterator<Item = RefreshScope>,
    ) -> Self {
        Self {
            kind: RefreshTargetKind::Base,
            repo_hash: repo_hash.into(),
            worktree_hash: None,
            scopes: normalize_scopes(scopes),
        }
    }

    pub fn overlay(
        repo_hash: impl Into<String>,
        worktree_hash: impl Into<String>,
        scopes: impl IntoIterator<Item = RefreshScope>,
    ) -> Self {
        Self {
            kind: RefreshTargetKind::Overlay,
            repo_hash: repo_hash.into(),
            worktree_hash: Some(worktree_hash.into()),
            scopes: normalize_scopes(scopes),
        }
    }

    pub fn kind(&self) -> RefreshTargetKind {
        self.kind
    }

    pub fn repo_hash(&self) -> &str {
        &self.repo_hash
    }

    pub fn worktree_hash(&self) -> Option<&str> {
        self.worktree_hash.as_deref()
    }

    pub fn scopes(&self) -> &[RefreshScope] {
        &self.scopes
    }

    /// Stable, filesystem-safe record stem. Human readable for diagnostics
    /// with a digest suffix so sanitized identities cannot collide.
    fn file_stem(&self) -> String {
        let identity = self.identity_string();
        let digest = format!("{:x}", Sha256::digest(identity.as_bytes()));
        let mut stem = String::new();
        stem.push_str(match self.kind {
            RefreshTargetKind::Base => "base",
            RefreshTargetKind::Overlay => "overlay",
        });
        stem.push('-');
        stem.push_str(&sanitize_component(&self.repo_hash));
        if let Some(worktree) = &self.worktree_hash {
            stem.push('-');
            stem.push_str(&sanitize_component(worktree));
        }
        stem.push('-');
        stem.push_str(&self.scope_label());
        stem.push('-');
        stem.push_str(&digest[..12]);
        stem
    }

    fn scope_label(&self) -> String {
        self.scopes
            .iter()
            .map(|scope| scope.as_str())
            .collect::<Vec<_>>()
            .join("+")
    }

    fn identity_string(&self) -> String {
        format!(
            "{}\n{}\n{}\n{}",
            match self.kind {
                RefreshTargetKind::Base => "base",
                RefreshTargetKind::Overlay => "overlay",
            },
            self.repo_hash,
            self.worktree_hash.as_deref().unwrap_or(""),
            self.scope_label()
        )
    }
}

fn normalize_scopes(scopes: impl IntoIterator<Item = RefreshScope>) -> Vec<RefreshScope> {
    let mut scopes: Vec<RefreshScope> = scopes.into_iter().collect();
    scopes.sort();
    scopes.dedup();
    scopes
}

fn sanitize_component(value: &str) -> String {
    let mut sanitized: String = value
        .chars()
        .take(64)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        sanitized.push('_');
    }
    sanitized
}

/// Why an entrypoint asked for a refresh. Diagnostics only; it never changes
/// admission semantics beyond what `priority` already expresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RefreshReason {
    Startup,
    Launch,
    DirtyEvent,
    Search,
    Manual,
    Repair,
}

/// Resource class a refresh will consume once admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RefreshResourceClass {
    /// Model load / document encode; must go through the heavy lease.
    Embedding,
    /// Metadata-only maintenance without model work.
    Metadata,
}

/// One refresh request from an entrypoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshIntent {
    pub protocol_version: u32,
    pub target: RefreshTarget,
    /// Latest source event observed by the submitter. Older epochs never
    /// move a record backwards.
    pub desired_epoch: u64,
    /// Latest immutable identity once staged (canonical tree OID, source
    /// snapshot id, ...). Free-form for the broker.
    pub desired_snapshot: String,
    pub priority: JobPriority,
    pub reason: RefreshReason,
    pub resource_class: RefreshResourceClass,
}

/// Durable per-target state (data-model "Refresh Target State").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RefreshTargetState {
    /// Background intent waiting for its quiet deadline. No deadline means
    /// the input failed and rests for [`FAILED_INPUT_WAITS`], unless its
    /// source changes or an urgent request comes first.
    Quiet,
    /// Runnable now (promoted or quiet deadline reached).
    Queued,
    /// Claimed by one owner.
    Running,
    /// Claimed by one owner while a newer epoch arrived; exactly one
    /// follow-up is retained.
    DirtyDuringRun,
    /// Latest desired epoch has been completed.
    Ready,
}

/// Injectable clock so admission timing is deterministic under test.
pub trait RefreshBrokerClock: Send + Sync {
    fn now_millis(&self) -> u64;
}

#[derive(Debug, Default)]
struct SystemRefreshBrokerClock;

impl RefreshBrokerClock for SystemRefreshBrokerClock {
    fn now_millis(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RefreshBrokerError {
    #[error("refresh broker io error: {0}")]
    Io(#[from] io::Error),
    #[error("refresh broker protocol error: {0}")]
    Protocol(String),
    #[error("refresh broker record corrupt at {path}: {detail}")]
    Corrupt { path: PathBuf, detail: String },
    #[error("refresh broker record at {path} has unsupported schema version {version}")]
    UnsupportedSchema { path: PathBuf, version: u32 },
}

type BrokerResult<T> = Result<T, RefreshBrokerError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RunningJob {
    epoch: u64,
    snapshot: String,
    priority: JobPriority,
    reason: RefreshReason,
    resource_class: RefreshResourceClass,
    owner_pid: u32,
    claimed_at_millis: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TargetRecord {
    schema_version: u32,
    target: RefreshTarget,
    desired_epoch: u64,
    desired_snapshot: String,
    /// Pending admission priority (most urgent intent since the last claim).
    priority: JobPriority,
    state: RefreshTargetState,
    quiet_deadline_millis: Option<u64>,
    running: Option<RunningJob>,
    /// Single coalesced follow-up flag; never an event list (AS-29).
    follow_up_required: bool,
    last_reason: RefreshReason,
    resource_class: RefreshResourceClass,
    completed_epoch: Option<u64>,
    last_error: Option<String>,
    /// The failures in a row of this input. Records written by an older gwt
    /// have none, also for an input that had failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<FailedInput>,
    updated_at_millis: u64,
}

impl TargetRecord {
    /// Whether the input rests after a failure, see [`FAILED_INPUT_WAITS`].
    fn failed_last(&self) -> bool {
        self.state == RefreshTargetState::Quiet && self.quiet_deadline_millis.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct FailedInput {
    times: u32,
    at_millis: u64,
}

/// Read-only projection of one target record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshTargetSnapshot {
    record: TargetRecord,
}

impl RefreshTargetSnapshot {
    pub fn target(&self) -> &RefreshTarget {
        &self.record.target
    }

    pub fn desired_epoch(&self) -> u64 {
        self.record.desired_epoch
    }

    pub fn desired_snapshot(&self) -> &str {
        &self.record.desired_snapshot
    }

    pub fn priority(&self) -> JobPriority {
        self.record.priority
    }

    pub fn state(&self) -> RefreshTargetState {
        self.record.state
    }

    pub fn quiet_deadline_millis(&self) -> Option<u64> {
        self.record.quiet_deadline_millis
    }

    /// Number of retained follow-ups: always `0` or `1`.
    pub fn follow_up_count(&self) -> usize {
        usize::from(self.record.follow_up_required)
    }

    pub fn running_epoch(&self) -> Option<u64> {
        self.record.running.as_ref().map(|job| job.epoch)
    }

    pub fn reason(&self) -> RefreshReason {
        self.record.last_reason
    }

    pub fn completed_epoch(&self) -> Option<u64> {
        self.record.completed_epoch
    }

    pub fn last_error(&self) -> Option<&str> {
        self.record.last_error.as_deref()
    }

    fn is_running(&self) -> bool {
        matches!(
            self.record.state,
            RefreshTargetState::Running | RefreshTargetState::DirtyDuringRun
        )
    }
}

/// Read-only snapshot of every target record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshBrokerSnapshot {
    targets: Vec<RefreshTargetSnapshot>,
}

impl RefreshBrokerSnapshot {
    pub fn targets(&self) -> &[RefreshTargetSnapshot] {
        &self.targets
    }

    pub fn target(&self, target: &RefreshTarget) -> Option<&RefreshTargetSnapshot> {
        self.targets
            .iter()
            .find(|snapshot| snapshot.target() == target)
    }

    /// Distinct normalized targets known to the broker.
    pub fn target_count(&self) -> usize {
        self.targets.len()
    }

    /// Targets runnable right now. Bounded by [`Self::target_count`], never
    /// by the number of submitted events.
    pub fn queue_depth(&self) -> usize {
        self.targets
            .iter()
            .filter(|snapshot| snapshot.state() == RefreshTargetState::Queued)
            .count()
    }

    pub fn running_count(&self) -> usize {
        self.targets
            .iter()
            .filter(|snapshot| snapshot.is_running())
            .count()
    }
}

/// Host-wide broker handle rooted at a durable directory.
pub struct RefreshBroker {
    root: PathBuf,
    quiet_period: Duration,
    clock: Arc<dyn RefreshBrokerClock>,
    /// Records as last listed, by file stem. A record is only ever published
    /// by renaming a new file over it, so an unchanged stamp means unchanged
    /// bytes and the idle drain does not parse the whole queue every poll.
    listed: Mutex<ListedRecords>,
}

#[derive(Default)]
struct ListedRecords {
    records: HashMap<String, (RecordStamp, TargetRecord)>,
    /// The targets directory these are all the records of. Every publish and
    /// removal renames or unlinks an entry there, which moves its times.
    directory: Option<RecordStamp>,
}

/// A directory changed this recently can change again under the same stamp.
#[cfg(unix)]
const LISTED_DIRECTORY_SETTLE: Duration = Duration::from_secs(2);

/// Identity of one published record file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    inode: u64,
}

impl RecordStamp {
    fn of(metadata: &fs::Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
            #[cfg(unix)]
            inode: std::os::unix::fs::MetadataExt::ino(metadata),
        }
    }
}

impl std::fmt::Debug for RefreshBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RefreshBroker")
            .field("root", &self.root)
            .field("quiet_period", &self.quiet_period)
            .finish()
    }
}

impl RefreshBroker {
    /// Open (and create when missing) the broker directory with the system
    /// clock.
    pub fn open(root: impl Into<PathBuf>, quiet_period: Duration) -> BrokerResult<Self> {
        Self::open_with_clock(root, quiet_period, Arc::new(SystemRefreshBrokerClock))
    }

    /// Open the broker with an injected clock (deterministic tests).
    pub fn open_with_clock(
        root: impl Into<PathBuf>,
        quiet_period: Duration,
        clock: Arc<dyn RefreshBrokerClock>,
    ) -> BrokerResult<Self> {
        let root = root.into();
        fs::create_dir_all(root.join(TARGETS_DIR_NAME))?;
        Ok(Self {
            root,
            quiet_period,
            clock,
            listed: Mutex::new(ListedRecords::default()),
        })
    }

    /// Open the default host-wide broker with the production quiet period.
    pub fn open_default() -> BrokerResult<Self> {
        Self::open(refresh_broker_root(), DEFAULT_REFRESH_QUIET_PERIOD)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn quiet_period(&self) -> Duration {
        self.quiet_period
    }

    fn now_millis(&self) -> u64 {
        self.clock.now_millis()
    }

    fn quiet_millis(&self) -> u64 {
        u64::try_from(self.quiet_period.as_millis()).unwrap_or(u64::MAX)
    }

    fn targets_dir(&self) -> PathBuf {
        self.root.join(TARGETS_DIR_NAME)
    }

    fn record_path(&self, stem: &str) -> PathBuf {
        self.targets_dir().join(format!("{stem}.json"))
    }

    fn state_lock_path(&self, stem: &str) -> PathBuf {
        self.targets_dir().join(format!("{stem}.state.lock"))
    }

    fn owner_lock_path(&self, stem: &str) -> PathBuf {
        self.targets_dir().join(format!("{stem}.owner.lock"))
    }

    /// Submit one intent. Events coalesce onto the target record; the
    /// returned snapshot is the record after coalescing.
    pub fn submit(&self, intent: RefreshIntent) -> BrokerResult<RefreshTargetSnapshot> {
        if intent.protocol_version != REFRESH_INTENT_PROTOCOL_VERSION {
            return Err(RefreshBrokerError::Protocol(format!(
                "unsupported refresh intent protocol version {} (expected {})",
                intent.protocol_version, REFRESH_INTENT_PROTOCOL_VERSION
            )));
        }
        let stem = intent.target.file_stem();
        let _state_guard = StateLockGuard::acquire(&self.state_lock_path(&stem))?;
        let record_path = self.record_path(&stem);
        let now = self.now_millis();
        let record = match self.read_record(&record_path) {
            Ok(Some(existing)) => self.coalesce(existing, &intent, now),
            // The record only says what to refresh next, and this intent says
            // it again, so a damaged one is replaced.
            Ok(None) | Err(RefreshBrokerError::Corrupt { .. }) => self.new_record(&intent, now),
            Err(error) => return Err(error),
        };
        write_json_atomic(&record_path, &record)?;
        Ok(RefreshTargetSnapshot { record })
    }

    fn new_record(&self, intent: &RefreshIntent, now: u64) -> TargetRecord {
        let (state, deadline) = self.admission_for(intent.priority, now);
        TargetRecord {
            schema_version: REFRESH_BROKER_SCHEMA_VERSION,
            target: intent.target.clone(),
            desired_epoch: intent.desired_epoch,
            desired_snapshot: intent.desired_snapshot.clone(),
            priority: intent.priority,
            state,
            quiet_deadline_millis: deadline,
            running: None,
            follow_up_required: false,
            last_reason: intent.reason,
            resource_class: intent.resource_class,
            completed_epoch: None,
            last_error: None,
            failed: None,
            updated_at_millis: now,
        }
    }

    /// Admission state for a fresh (or completed) target receiving `priority`.
    fn admission_for(&self, priority: JobPriority, now: u64) -> (RefreshTargetState, Option<u64>) {
        if is_urgent(priority) {
            (RefreshTargetState::Queued, None)
        } else {
            (
                RefreshTargetState::Quiet,
                Some(now.saturating_add(self.quiet_millis())),
            )
        }
    }

    fn coalesce(&self, mut record: TargetRecord, intent: &RefreshIntent, now: u64) -> TargetRecord {
        let newer = intent.desired_epoch > record.desired_epoch;
        let source_changed = newer && record.desired_snapshot != intent.desired_snapshot;
        if newer {
            record.desired_epoch = intent.desired_epoch;
            record.desired_snapshot = intent.desired_snapshot.clone();
        }
        let urgent = is_urgent(intent.priority);
        record.priority = more_urgent(record.priority, intent.priority);
        record.last_reason = intent.reason;
        record.resource_class = intent.resource_class;
        match record.state {
            RefreshTargetState::Running | RefreshTargetState::DirtyDuringRun => {
                let running_epoch = record.running.as_ref().map(|job| job.epoch).unwrap_or(0);
                if record.desired_epoch > running_epoch || (urgent && !record.follow_up_required) {
                    // FR-415: running keeps exactly one coalesced follow-up.
                    record.follow_up_required = true;
                    record.state = RefreshTargetState::DirtyDuringRun;
                }
            }
            RefreshTargetState::Quiet => {
                if urgent {
                    record.state = RefreshTargetState::Queued;
                    record.quiet_deadline_millis = None;
                } else if newer && (record.quiet_deadline_millis.is_some() || source_changed) {
                    // Every later dirty event resets the full quiet period; a
                    // stopped input requires an actual source change, not a
                    // replay with a newer epoch.
                    record.quiet_deadline_millis = Some(now.saturating_add(self.quiet_millis()));
                    if source_changed {
                        record.failed = None;
                    }
                }
            }
            RefreshTargetState::Queued => {}
            RefreshTargetState::Ready => {
                if newer || urgent {
                    let (state, deadline) = self.admission_for(record.priority, now);
                    record.state = state;
                    record.quiet_deadline_millis = deadline;
                }
            }
        }
        record.updated_at_millis = now;
        record
    }

    /// Read-only projection of every target. Never creates, appends, or
    /// rewrites durable bytes (AS-32).
    pub fn inspect(&self) -> BrokerResult<RefreshBrokerSnapshot> {
        let mut targets = Vec::new();
        for (stem, mut record) in self.list_records()? {
            if record.running.is_some() {
                // Probe only existing files: inspect must not create even a
                // lock file. A missing owner lock cannot have a live holder.
                let owner = match OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(self.owner_lock_path(&stem))
                {
                    Ok(owner) => Some(owner),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(error.into()),
                };
                let abandoned = match owner.as_ref() {
                    None => true,
                    Some(owner) => match fs2::FileExt::try_lock_exclusive(owner) {
                        Ok(()) => true,
                        Err(error) if is_contended(&error) => false,
                        Err(error) => return Err(error.into()),
                    },
                };
                if abandoned {
                    recover_abandoned_record(&mut record, self.now_millis());
                }
            }
            targets.push(RefreshTargetSnapshot { record });
        }
        targets.sort_by(|left, right| {
            left.record
                .target
                .file_stem()
                .cmp(&right.record.target.file_stem())
        });
        Ok(RefreshBrokerSnapshot { targets })
    }

    /// Requeue crash residue without disturbing a live owner's kernel lock.
    /// Keep the latest desired epoch/snapshot, including a coalesced follow-up.
    pub fn scan(&self) -> BrokerResult<RefreshBrokerSnapshot> {
        for (stem, record) in self.list_records()? {
            if record.running.is_none() {
                continue;
            }
            let owner = open_lock_file(&self.owner_lock_path(&stem))?;
            match fs2::FileExt::try_lock_exclusive(&owner) {
                Ok(()) => {}
                Err(error) if is_contended(&error) => continue,
                Err(error) => return Err(error.into()),
            }
            // Same lock order as claim/complete; reread after acquiring both
            // locks so a concurrent submission or completion is never lost.
            let _state = StateLockGuard::acquire(&self.state_lock_path(&stem))?;
            let path = self.record_path(&stem);
            if let Some(mut record) = self.read_record(&path)? {
                if recover_abandoned_record(&mut record, self.now_millis()) {
                    write_json_atomic(&path, &record)?;
                }
            }
        }
        self.inspect()
    }

    /// Claim the most urgent runnable target, if any.
    pub fn claim_next(&self) -> BrokerResult<Option<RefreshClaim>> {
        self.claim_next_where(|_| true)
    }

    /// Claim the most urgent runnable target accepted by `accept`. A target
    /// this process cannot execute (unknown project root, foreign repo) is
    /// left for another claimant without being touched.
    pub fn claim_next_where(
        &self,
        mut accept: impl FnMut(&RefreshTarget) -> bool,
    ) -> BrokerResult<Option<RefreshClaim>> {
        // A claim covers maintenance as well as model work. The coordinator's
        // heavy lock alone cannot bound concurrent claims across repositories.
        let host_lock = open_lock_file(&self.root.join(HOST_OWNER_LOCK_NAME))?;
        match fs2::FileExt::try_lock_exclusive(&host_lock) {
            Ok(()) => {}
            Err(error) if is_contended(&error) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let mut host_lock = PendingHostLock {
            file: Some(host_lock),
        };
        #[cfg(test)]
        tests::observe_acquired_host_lock(host_lock.file.as_ref().expect("acquired host lock"));
        let now = self.now_millis();
        let background_not_before = read_background_rest(&self.root, now)?;
        let mut candidates: Vec<(String, TargetRecord)> = self
            .list_records()?
            .into_iter()
            .filter(|(_, record)| {
                is_claimable(record, now)
                    && (is_urgent(record.priority) || now >= background_not_before)
                    && accept(&record.target)
            })
            .collect();
        candidates.sort_by(|(left_stem, left), (right_stem, right)| {
            priority_rank(left.priority)
                .cmp(&priority_rank(right.priority))
                // An input that failed before goes after the others.
                .then_with(|| left.failed_last().cmp(&right.failed_last()))
                .then_with(|| {
                    left.quiet_deadline_millis
                        .unwrap_or(0)
                        .cmp(&right.quiet_deadline_millis.unwrap_or(0))
                })
                .then_with(|| left.updated_at_millis.cmp(&right.updated_at_millis))
                .then_with(|| left_stem.cmp(right_stem))
        });

        for (stem, _) in candidates {
            let owner_lock = open_lock_file(&self.owner_lock_path(&stem))?;
            match fs2::FileExt::try_lock_exclusive(&owner_lock) {
                Ok(()) => {}
                Err(error) if is_contended(&error) => continue,
                Err(error) => return Err(error.into()),
            }
            let claimed = {
                let _state_guard = StateLockGuard::acquire(&self.state_lock_path(&stem))?;
                let record_path = self.record_path(&stem);
                let mut record = self.read_record(&record_path)?;
                let now = self.now_millis();
                if let Some(record) = record.as_mut() {
                    if !is_claimable(record, now) {
                        None
                    } else {
                        let job = RunningJob {
                            epoch: record.desired_epoch,
                            snapshot: record.desired_snapshot.clone(),
                            priority: record.priority,
                            reason: record.last_reason,
                            resource_class: record.resource_class,
                            owner_pid: std::process::id(),
                            claimed_at_millis: now,
                        };
                        record.running = Some(job.clone());
                        record.state = RefreshTargetState::Running;
                        record.quiet_deadline_millis = None;
                        record.follow_up_required = false;
                        record.priority = JobPriority::Background;
                        record.updated_at_millis = now;
                        write_json_atomic(&record_path, record)?;
                        Some(RefreshIntent {
                            protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
                            target: record.target.clone(),
                            desired_epoch: job.epoch,
                            desired_snapshot: job.snapshot,
                            priority: job.priority,
                            reason: job.reason,
                            resource_class: job.resource_class,
                        })
                    }
                } else {
                    None
                }
            };
            match claimed {
                Some(intent) => {
                    return Ok(Some(RefreshClaim {
                        root: self.root.clone(),
                        quiet_period: self.quiet_period,
                        clock: self.clock.clone(),
                        stem,
                        intent,
                        owner_lock: Some(owner_lock),
                        host_lock: host_lock.file.take(),
                        claimed_at_millis: now,
                        settled: false,
                    }));
                }
                None => {
                    let _ = fs2::FileExt::unlock(&owner_lock);
                    continue;
                }
            }
        }
        Ok(None)
    }

    fn read_record(&self, path: &Path) -> BrokerResult<Option<TargetRecord>> {
        let raw = match fs::read(path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let record: TargetRecord =
            serde_json::from_slice(&raw).map_err(|error| RefreshBrokerError::Corrupt {
                path: path.to_path_buf(),
                detail: error.to_string(),
            })?;
        if record.schema_version != REFRESH_BROKER_SCHEMA_VERSION {
            return Err(RefreshBrokerError::UnsupportedSchema {
                path: path.to_path_buf(),
                version: record.schema_version,
            });
        }
        Ok(Some(record))
    }

    /// Whether a target `eligible` accepts is waiting for its quiet deadline.
    /// Its sources have to be looked at again before that deadline admits it.
    pub fn is_settling_where(
        &self,
        eligible: impl Fn(&RefreshTarget) -> bool,
    ) -> BrokerResult<bool> {
        Ok(self
            .list_records()?
            .iter()
            .any(|(_, record)| record.quiet_deadline_millis.is_some() && eligible(&record.target)))
    }

    fn list_records(&self) -> BrokerResult<Vec<(String, TargetRecord)>> {
        let targets_dir = self.targets_dir();
        let directory = settled_directory_stamp(&targets_dir);
        if directory.is_some() {
            let listed = self
                .listed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if listed.directory == directory {
                return Ok(sorted_records(&listed.records));
            }
        }
        let entries = match fs::read_dir(&targets_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut previous = std::mem::take(
            &mut *self
                .listed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .records;
        let mut listed = HashMap::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".json") else {
                continue;
            };
            if stem.starts_with('.') {
                continue;
            }
            // Stamp before reading: a publish in between is read now and
            // read once more next time, never missed.
            let stamp = match entry.metadata() {
                Ok(metadata) => RecordStamp::of(&metadata),
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let record = match previous.remove(stem) {
                Some((known, record)) if known == stamp => record,
                _ => {
                    #[cfg(test)]
                    tests::observe_listed_record_read();
                    match self.read_record(&entry.path()) {
                        Ok(Some(record)) => record,
                        Ok(None) => continue,
                        // One record that cannot be read must not stop the
                        // refresh of every other target on this machine.
                        Err(
                            error @ (RefreshBrokerError::Corrupt { .. }
                            | RefreshBrokerError::UnsupportedSchema { .. }),
                        ) => {
                            tracing::debug!(%error, "refresh record skipped");
                            continue;
                        }
                        Err(error) => return Err(error),
                    }
                }
            };
            listed.insert(stem.to_string(), (stamp, record));
        }
        let records = sorted_records(&listed);
        *self
            .listed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ListedRecords {
            records: listed,
            directory,
        };
        Ok(records)
    }
}

fn sorted_records(
    listed: &HashMap<String, (RecordStamp, TargetRecord)>,
) -> Vec<(String, TargetRecord)> {
    let mut records: Vec<_> = listed
        .iter()
        .map(|(stem, (_, record))| (stem.clone(), record.clone()))
        .collect();
    records.sort_by(|(left, _), (right, _)| left.cmp(right));
    records
}

/// The stamp under which a listing of `directory` stands until an entry
/// changes: read before the listing, and only once its time is old enough to
/// tell a later change apart. Windows may update a directory's time late.
fn settled_directory_stamp(directory: &Path) -> Option<RecordStamp> {
    #[cfg(unix)]
    {
        let metadata = fs::metadata(directory).ok()?;
        metadata
            .modified()
            .ok()?
            .elapsed()
            .is_ok_and(|age| age >= LISTED_DIRECTORY_SETTLE)
            .then(|| RecordStamp::of(&metadata))
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
        None
    }
}

fn recover_abandoned_record(record: &mut TargetRecord, now: u64) -> bool {
    let Some(running) = record.running.take() else {
        return false;
    };
    record.priority = more_urgent(record.priority, running.priority);
    record.state = RefreshTargetState::Queued;
    record.quiet_deadline_millis = None;
    record.follow_up_required = false;
    record.updated_at_millis = now;
    record.last_error = Some("refresh owner exited without settling".to_string());
    true
}

fn is_urgent(priority: JobPriority) -> bool {
    priority != JobPriority::Background
}

/// Lower rank claims first.
fn priority_rank(priority: JobPriority) -> u8 {
    match priority {
        JobPriority::InteractiveSearch => 0,
        JobPriority::ManualRebuild => 1,
        JobPriority::Background => 2,
    }
}

fn more_urgent(left: JobPriority, right: JobPriority) -> JobPriority {
    if priority_rank(right) < priority_rank(left) {
        right
    } else {
        left
    }
}

/// A record is claimable when it is queued, its quiet deadline has passed,
/// or it is marked running by an owner whose kernel lock has been released
/// (crash residue). The owner lock, not this predicate, is the exclusion
/// truth.
fn is_claimable(record: &TargetRecord, now: u64) -> bool {
    match record.state {
        RefreshTargetState::Queued => true,
        RefreshTargetState::Quiet => record
            .quiet_deadline_millis
            .unwrap_or_else(|| failed_input_rests_until(record))
            .le(&now),
        RefreshTargetState::Running | RefreshTargetState::DirtyDuringRun => true,
        RefreshTargetState::Ready => false,
    }
}

fn failed_input_rests_until(record: &TargetRecord) -> u64 {
    let failed = record.failed.unwrap_or(FailedInput {
        times: 1,
        at_millis: record.updated_at_millis,
    });
    let later = (failed.times.max(1) as usize - 1).min(FAILED_INPUT_WAITS.len() - 1);
    failed
        .at_millis
        .saturating_add(FAILED_INPUT_WAITS[later].as_millis() as u64)
}

/// When the next background claim may start. A rest is as long as the claim it
/// follows, so never longer than one claim: a machine that slept or whose clock
/// moved during a claim must not rest for that time too.
fn read_background_rest(root: &Path, now: u64) -> BrokerResult<u64> {
    let raw = match fs::read(root.join(BACKGROUND_REST_NAME)) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    let longest = DEFAULT_REFRESH_CLAIM_TIMEOUT.as_millis() as u64;
    // A damaged file costs one rest at most. The next claim writes it again.
    let not_before: u64 = serde_json::from_slice(&raw).unwrap_or(0);
    // Farther away than any rest: the clock was set back since.
    Ok(if not_before > now.saturating_add(longest) {
        0
    } else {
        not_before
    })
}

/// Owner handle for one claimed target. Dropping without
/// [`RefreshClaim::complete`] or [`RefreshClaim::fail`] re-queues the target
/// after a fresh quiet period so a crashed owner never wedges admission.
pub struct RefreshClaim {
    root: PathBuf,
    quiet_period: Duration,
    clock: Arc<dyn RefreshBrokerClock>,
    stem: String,
    intent: RefreshIntent,
    owner_lock: Option<File>,
    host_lock: Option<File>,
    claimed_at_millis: u64,
    settled: bool,
}

enum ClaimSettlement {
    Complete,
    Pending { error: Option<String>, retry: bool },
}

impl std::fmt::Debug for RefreshClaim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RefreshClaim")
            .field("stem", &self.stem)
            .field("intent", &self.intent)
            .finish()
    }
}

impl RefreshClaim {
    /// The coalesced intent this owner must execute.
    pub fn intent(&self) -> &RefreshIntent {
        &self.intent
    }

    pub fn target(&self) -> &RefreshTarget {
        &self.intent.target
    }

    /// The broker this claim is from, to queue other work while it is held.
    pub fn broker(&self) -> BrokerResult<RefreshBroker> {
        RefreshBroker::open_with_clock(&self.root, self.quiet_period, self.clock.clone())
    }

    /// Mark the claimed epoch complete. A newer epoch that arrived during
    /// the run becomes the single retained follow-up.
    pub fn complete(mut self) -> BrokerResult<()> {
        self.settle(ClaimSettlement::Complete)
    }

    /// Keep checkpointed work pending for the next quiet admission without
    /// completing its epoch or treating cooperative yield as a failure.
    pub fn defer(mut self) -> BrokerResult<()> {
        self.settle(ClaimSettlement::Pending {
            error: None,
            retry: true,
        })
    }

    /// Let this failed input rest for [`FAILED_INPUT_WAITS`], retaining the
    /// diagnostic. A changed source or explicit request restores admission at
    /// once. A newer input already submitted during this claim remains eligible.
    pub fn fail(mut self, message: impl Into<String>) -> BrokerResult<()> {
        self.settle(ClaimSettlement::Pending {
            error: Some(message.into()),
            retry: false,
        })
    }

    fn settle(&mut self, outcome: ClaimSettlement) -> BrokerResult<()> {
        let quiet_millis = u64::try_from(self.quiet_period.as_millis()).unwrap_or(u64::MAX);
        let record_path = self
            .root
            .join(TARGETS_DIR_NAME)
            .join(format!("{}.json", self.stem));
        let state_lock_path = self
            .root
            .join(TARGETS_DIR_NAME)
            .join(format!("{}.state.lock", self.stem));
        let result = (|| -> BrokerResult<()> {
            let _state_guard = StateLockGuard::acquire(&state_lock_path)?;
            let raw = fs::read(&record_path)?;
            let mut record: TargetRecord =
                serde_json::from_slice(&raw).map_err(|err| RefreshBrokerError::Corrupt {
                    path: record_path.clone(),
                    detail: err.to_string(),
                })?;
            let now = self.clock.now_millis();
            if self.intent.priority == JobPriority::Background {
                // The same host lock serializes this durable rest across all
                // repositories and OS processes. Urgent claims bypass the rest.
                let elapsed = now
                    .saturating_sub(self.claimed_at_millis)
                    .min(DEFAULT_REFRESH_CLAIM_TIMEOUT.as_millis() as u64);
                write_json_atomic(
                    &self.root.join(BACKGROUND_REST_NAME),
                    &now.saturating_add(elapsed),
                )?;
            }
            let running_epoch = record
                .running
                .as_ref()
                .map(|job| job.epoch)
                .unwrap_or(self.intent.desired_epoch);
            record.running = None;
            record.updated_at_millis = now;
            match outcome {
                ClaimSettlement::Complete => {
                    record.completed_epoch = Some(running_epoch);
                    record.last_error = None;
                    record.failed = None;
                    let follow_up =
                        record.follow_up_required || record.desired_epoch > running_epoch;
                    if follow_up {
                        record.follow_up_required = true;
                        if is_urgent(record.priority) {
                            record.state = RefreshTargetState::Queued;
                            record.quiet_deadline_millis = None;
                        } else {
                            record.state = RefreshTargetState::Quiet;
                            record.quiet_deadline_millis = Some(now.saturating_add(quiet_millis));
                        }
                    } else {
                        record.follow_up_required = false;
                        record.state = RefreshTargetState::Ready;
                        record.quiet_deadline_millis = None;
                        record.priority = JobPriority::Background;
                    }
                }
                ClaimSettlement::Pending { error, retry } => {
                    record.last_error = error;
                    let same_input = record.desired_snapshot == self.intent.desired_snapshot;
                    if !same_input {
                        record.failed = None;
                    } else if !retry {
                        record.failed = Some(FailedInput {
                            times: record
                                .failed
                                .map_or(1, |failed| failed.times.saturating_add(1)),
                            at_millis: now,
                        });
                    }
                    if is_urgent(record.priority) {
                        record.state = RefreshTargetState::Queued;
                        record.quiet_deadline_millis = None;
                    } else {
                        record.state = RefreshTargetState::Quiet;
                        record.quiet_deadline_millis =
                            (retry || !same_input).then_some(now.saturating_add(quiet_millis));
                    }
                }
            }
            write_json_atomic(&record_path, &record)?;
            Ok(())
        })();
        self.settled = true;
        if let Some(lock) = self.owner_lock.take() {
            let _ = fs2::FileExt::unlock(&lock);
        }
        if let Some(lock) = self.host_lock.take() {
            let _ = fs2::FileExt::unlock(&lock);
        }
        result
    }
}

impl Drop for RefreshClaim {
    fn drop(&mut self) {
        if !self.settled {
            let _ = self.settle(ClaimSettlement::Pending {
                error: Some("refresh owner released the claim without settling".to_string()),
                retry: true,
            });
        }
    }
}

/// An acquired host lock that has not been transferred into a claim.
struct PendingHostLock {
    file: Option<File>,
}

impl Drop for PendingHostLock {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            // Closing one handle does not retire a lock retained by an alias.
            let _ = fs2::FileExt::unlock(file);
        }
    }
}

/// Short-lived exclusive lock serializing read-modify-write of one record.
struct StateLockGuard {
    file: File,
}

impl StateLockGuard {
    fn acquire(path: &Path) -> io::Result<Self> {
        let file = open_lock_file(path)?;
        fs2::FileExt::lock_exclusive(&file)?;
        Ok(Self { file })
    }
}

impl Drop for StateLockGuard {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

fn open_lock_file(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
}

fn is_contended(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
        || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

/// Atomic JSON publish: sibling temp file then rename so readers never see a
/// torn record.
fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "record".to_string()),
        std::process::id()
    ));
    let payload = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    // Without the sync a power loss can leave the renamed file empty.
    let mut file = File::create(&tmp)?;
    file.write_all(&payload)?;
    file.sync_data()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    type AcquiredHostLockHook = Box<dyn FnOnce(&File)>;

    thread_local! {
        static ACQUIRED_HOST_LOCK_HOOK: std::cell::RefCell<Option<AcquiredHostLockHook>> =
            const { std::cell::RefCell::new(None) };
    }

    thread_local! {
        static LISTED_RECORD_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn observe_listed_record_read() {
        LISTED_RECORD_READS.with(|reads| reads.set(reads.get() + 1));
    }

    fn listed_record_reads() -> usize {
        LISTED_RECORD_READS.with(std::cell::Cell::get)
    }

    pub(super) fn observe_acquired_host_lock(file: &File) {
        let hook = ACQUIRED_HOST_LOCK_HOOK.with(|hook| hook.borrow_mut().take());
        if let Some(hook) = hook {
            hook(file);
        }
    }

    impl RefreshBrokerClock for AtomicU64 {
        fn now_millis(&self) -> u64 {
            self.load(Ordering::SeqCst)
        }
    }

    fn intent(target: RefreshTarget, epoch: u64, priority: JobPriority) -> RefreshIntent {
        RefreshIntent {
            protocol_version: REFRESH_INTENT_PROTOCOL_VERSION,
            target,
            desired_epoch: epoch,
            desired_snapshot: format!("snapshot-{epoch}"),
            priority,
            reason: RefreshReason::DirtyEvent,
            resource_class: RefreshResourceClass::Embedding,
        }
    }

    /// A file left damaged by a power loss concerns one target. The others are
    /// still served, and the next intent for that target writes it again.
    #[test]
    fn a_damaged_file_does_not_stop_the_refresh_of_other_targets() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let broker = RefreshBroker::open_with_clock(
            tmp.path().join("broker"),
            Duration::ZERO,
            clock.clone(),
        )
        .expect("open");
        let damaged = RefreshTarget::base("damaged", [RefreshScope::Files]);
        let whole = RefreshTarget::base("whole", [RefreshScope::Files]);
        let newer = RefreshTarget::base("newer", [RefreshScope::Files]);
        for target in [&damaged, &whole, &newer] {
            broker
                .submit(intent(target.clone(), 1, JobPriority::Background))
                .expect("submit");
        }
        fs::write(broker.record_path(&damaged.file_stem()), b"").expect("damage a record");
        let newer_path = broker.record_path(&newer.file_stem());
        let unsupported = fs::read_to_string(&newer_path)
            .expect("record")
            .replace("\"schema_version\":1", "\"schema_version\":99");
        fs::write(&newer_path, &unsupported).expect("a later gwt's record");
        fs::write(broker.root.join(BACKGROUND_REST_NAME), b"{").expect("damage the rest file");

        let claim = broker.claim_next().expect("claim").expect("a target");
        assert_eq!(claim.target(), &whole);
        claim.complete().expect("complete");

        let replaced = broker
            .submit(intent(damaged.clone(), 2, JobPriority::ManualRebuild))
            .expect("submit again");
        assert_eq!(replaced.desired_epoch(), 2);
        let claim = broker.claim_next().expect("claim").expect("a target");
        assert_eq!(claim.target(), &damaged);

        assert!(broker
            .submit(intent(newer, 2, JobPriority::ManualRebuild))
            .is_err());
        assert_eq!(
            fs::read_to_string(&newer_path).expect("record"),
            unsupported
        );
    }

    /// The clock runs on while the machine sleeps inside a claim.
    #[test]
    fn a_rest_is_never_longer_than_one_claim() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let broker = RefreshBroker::open_with_clock(
            tmp.path().join("broker"),
            Duration::ZERO,
            clock.clone(),
        )
        .expect("open");
        for name in ["first", "second"] {
            let target = RefreshTarget::base(name, [RefreshScope::Files]);
            broker
                .submit(intent(target, 1, JobPriority::Background))
                .expect("submit");
        }
        let claim = broker.claim_next().expect("claim").expect("a target");
        clock.fetch_add(8 * 60 * 60 * 1000, Ordering::SeqCst);
        claim.complete().expect("complete");
        assert!(broker.claim_next().expect("claim").is_none(), "it rests");

        clock.fetch_add(
            DEFAULT_REFRESH_CLAIM_TIMEOUT.as_millis() as u64,
            Ordering::SeqCst,
        );
        assert!(broker.claim_next().expect("claim").is_some());
    }

    /// Issue #8121: the idle drain lists every five seconds, and the records
    /// of every worktree the host ever had stay in the directory.
    #[cfg(unix)]
    #[test]
    fn an_unchanged_targets_directory_is_not_listed_again() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let broker =
            RefreshBroker::open_with_clock(tmp.path().join("broker"), Duration::ZERO, clock)
                .expect("open");
        let target = RefreshTarget::base("kept", [RefreshScope::Files]);
        broker
            .submit(intent(target.clone(), 1, JobPriority::Background))
            .expect("submit");
        let directory = broker.targets_dir();
        let settle = || {
            File::open(&directory)
                .and_then(|directory| {
                    directory.set_modified(std::time::SystemTime::now() - Duration::from_secs(60))
                })
                .expect("age the directory");
        };
        settle();
        let first = broker.list_records().expect("list");
        assert_eq!(first.len(), 1);
        let record = directory.join(format!("{}.json", first[0].0));
        let moved = tmp.path().join("moved.json");

        // Overwriting in place, which the broker never does, leaves the
        // directory as it was: the listing is not repeated.
        let bytes = fs::read(&record).expect("record");
        fs::write(&record, b"{").expect("overwrite");
        assert_eq!(broker.list_records().expect("list").len(), 1);
        fs::write(&record, bytes).expect("restore");

        fs::rename(&record, &moved).expect("take the record away");
        assert!(broker.list_records().expect("list").is_empty());
        fs::rename(&moved, &record).expect("publish by rename");
        assert_eq!(broker.list_records().expect("list").len(), 1);
    }

    #[test]
    fn a_target_settles_until_its_quiet_deadline_admits_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let broker = RefreshBroker::open_with_clock(
            tmp.path().join("broker"),
            Duration::from_secs(30),
            clock.clone(),
        )
        .expect("open");
        let settling = || broker.is_settling_where(|_| true).expect("list");
        assert!(!settling());
        let target = RefreshTarget::base("quiet", [RefreshScope::Files]);
        broker
            .submit(intent(target, 1, JobPriority::Background))
            .expect("submit");
        assert!(settling());
        assert!(!broker.is_settling_where(|_| false).expect("list"));
        clock.store(41_000, Ordering::SeqCst);
        let claim = broker.claim_next().expect("claim").expect("admitted");
        assert!(!settling(), "a claimed target no longer waits");
        drop(claim);
    }

    #[test]
    fn listing_rereads_only_the_records_whose_file_changed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let broker =
            RefreshBroker::open_with_clock(tmp.path().join("broker"), Duration::ZERO, clock)
                .expect("open");
        let kept = RefreshTarget::base("kept", [RefreshScope::Files]);
        let changed = RefreshTarget::base("changed", [RefreshScope::Files]);
        for target in [&kept, &changed] {
            broker
                .submit(intent(target.clone(), 1, JobPriority::Background))
                .expect("submit");
        }

        assert!(broker.claim_next_where(|_| false).expect("claim").is_none());
        let first = listed_record_reads();
        assert_eq!(first, 2);
        assert!(broker.claim_next_where(|_| false).expect("claim").is_none());
        assert_eq!(listed_record_reads(), first, "unchanged records are reused");

        // Another process publishes a new epoch for one target.
        RefreshBroker::open(tmp.path().join("broker"), Duration::ZERO)
            .expect("second broker")
            .submit(intent(changed.clone(), 2, JobPriority::Background))
            .expect("resubmit");
        let snapshot = broker.inspect().expect("inspect");
        assert_eq!(
            listed_record_reads(),
            first + 1,
            "only the rewritten record"
        );
        assert_eq!(
            snapshot.target(&changed).expect("changed").desired_epoch(),
            2
        );
        assert_eq!(snapshot.target(&kept).expect("kept").desired_epoch(), 1);

        // A removed record leaves the listing.
        fs::remove_file(broker.record_path(&kept.file_stem())).expect("remove record");
        let snapshot = broker.inspect().expect("inspect after removal");
        assert!(snapshot.target(&kept).is_none());
        assert_eq!(snapshot.target_count(), 1);
    }

    #[test]
    fn every_search_scope_can_be_a_refresh_target() {
        for name in [
            "files",
            "files-docs",
            "issues",
            "specs",
            "memory",
            "discussions",
            "board",
            "works",
        ] {
            let scope: RefreshScope = serde_json::from_value(serde_json::json!(name))
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(scope.as_str(), name);
        }
    }

    #[test]
    fn target_scope_order_normalizes_to_one_identity() {
        let left =
            RefreshTarget::overlay("repo", "wt", [RefreshScope::Files, RefreshScope::FilesDocs]);
        let right = RefreshTarget::overlay(
            "repo",
            "wt",
            [
                RefreshScope::FilesDocs,
                RefreshScope::Files,
                RefreshScope::Files,
            ],
        );
        assert_eq!(left, right);
        assert_eq!(left.file_stem(), right.file_stem());
        assert_ne!(
            RefreshTarget::base("repo", [RefreshScope::Files]).file_stem(),
            left.file_stem()
        );
    }

    #[test]
    fn unsupported_protocol_version_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let broker = RefreshBroker::open(tmp.path().join("broker"), Duration::ZERO).expect("open");
        let mut bad = intent(
            RefreshTarget::base("repo", [RefreshScope::Files]),
            1,
            JobPriority::Background,
        );
        bad.protocol_version = REFRESH_INTENT_PROTOCOL_VERSION + 1;
        assert!(matches!(
            broker.submit(bad),
            Err(RefreshBrokerError::Protocol(_))
        ));
    }

    #[test]
    fn failed_input_is_tried_again_after_longer_and_longer_waits() {
        const MINUTE: u64 = 60_000;
        const HOUR: u64 = 60 * MINUTE;
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let broker = RefreshBroker::open_with_clock(
            tmp.path().join("broker"),
            Duration::ZERO,
            clock.clone(),
        )
        .expect("open");
        let target = RefreshTarget::base("repo", [RefreshScope::Files, RefreshScope::FilesDocs]);
        broker
            .submit(intent(target.clone(), 1, JobPriority::Background))
            .expect("submit");
        let mut now = 10_000;
        for wait in [
            10 * MINUTE,
            HOUR,
            6 * HOUR,
            24 * HOUR,
            24 * HOUR, // never more often, and never given up
        ] {
            let claim = broker.claim_next().expect("claim").expect("claimable");
            claim.fail("no luck").expect("fail");
            clock.store(now + wait - 1, Ordering::SeqCst);
            assert!(broker.claim_next().expect("resting").is_none(), "{wait}");
            now += wait;
            clock.store(now, Ordering::SeqCst);
        }
        // Work that only stays pending does not: the input has not got through.
        let claim = broker.claim_next().expect("claim").expect("claimable");
        claim.defer().expect("defer");
        let claim = broker.claim_next().expect("claim").expect("claimable");
        claim.fail("no luck").expect("fail");
        clock.store(now + HOUR, Ordering::SeqCst);
        assert!(broker.claim_next().expect("resting").is_none());
        now += 24 * HOUR;
        clock.store(now, Ordering::SeqCst);
        // A success starts the count over.
        let claim = broker.claim_next().expect("claim").expect("claimable");
        claim.complete().expect("complete");
        broker
            .submit(intent(target, 2, JobPriority::Background))
            .expect("submit");
        let claim = broker.claim_next().expect("claim").expect("claimable");
        claim.fail("no luck").expect("fail");
        clock.store(now + 10 * MINUTE, Ordering::SeqCst);
        assert!(broker.claim_next().expect("claim").is_some());
    }

    #[test]
    fn input_that_failed_goes_after_the_others() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let broker = RefreshBroker::open_with_clock(
            tmp.path().join("broker"),
            Duration::ZERO,
            clock.clone(),
        )
        .expect("open");
        let failed = RefreshTarget::base("repo", [RefreshScope::Board]);
        broker
            .submit(intent(failed.clone(), 1, JobPriority::Background))
            .expect("submit");
        let claim = broker.claim_next().expect("claim").expect("claimable");
        claim.fail("no luck").expect("fail");
        clock.store(10_000 + 10 * 60_000, Ordering::SeqCst);
        let changed = RefreshTarget::base("repo", [RefreshScope::Works]);
        broker
            .submit(intent(changed.clone(), 2, JobPriority::Background))
            .expect("submit");
        for expected in [changed, failed] {
            let claim = broker.claim_next().expect("claim").expect("claimable");
            assert_eq!(claim.target(), &expected);
            claim.complete().expect("complete");
        }
    }

    #[test]
    fn input_an_older_gwt_gave_up_on_is_tried_again() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let root = tmp.path().join("broker");
        let broker =
            RefreshBroker::open_with_clock(&root, Duration::ZERO, clock.clone()).expect("open");
        let target = RefreshTarget::base("repo", [RefreshScope::Board]);
        broker
            .submit(intent(target.clone(), 1, JobPriority::Background))
            .expect("submit");
        let claim = broker.claim_next().expect("claim").expect("claimable");
        claim.fail("index could not be read").expect("fail");
        let path = broker.record_path(&target.file_stem());
        let mut record: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("record")).expect("json");
        record
            .as_object_mut()
            .expect("object")
            .remove("failed")
            .expect("the count is written");
        fs::write(&path, serde_json::to_vec(&record).expect("json")).expect("old record");
        clock.store(10_000 + 10 * 60_000, Ordering::SeqCst);
        let broker = RefreshBroker::open_with_clock(&root, Duration::ZERO, clock).expect("reopen");
        assert!(broker.claim_next().expect("claim").is_some());
    }

    #[test]
    fn failed_run_rests_unchanged_input_until_source_change_or_explicit_request() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let broker = RefreshBroker::open_with_clock(
            tmp.path().join("broker"),
            Duration::ZERO,
            clock.clone(),
        )
        .expect("open");
        let target = RefreshTarget::base("repo", [RefreshScope::Files, RefreshScope::FilesDocs]);
        broker
            .submit(intent(target.clone(), 1, JobPriority::Background))
            .expect("submit");
        let claim = broker.claim_next().expect("claim").expect("claimable");
        clock.store(11_000, Ordering::SeqCst);
        claim.fail("runner exploded").expect("fail");
        let snapshot = broker.inspect().expect("inspect");
        let state = snapshot.target(&target).expect("target");
        assert_eq!(state.state(), RefreshTargetState::Quiet);
        assert_eq!(state.desired_epoch(), 1);
        assert_eq!(state.completed_epoch(), None);
        assert_eq!(state.last_error(), Some("runner exploded"));
        assert!(broker.claim_next().expect("claim during rest").is_none());
        clock.store(600_000, Ordering::SeqCst);
        let broker =
            RefreshBroker::open_with_clock(tmp.path().join("broker"), Duration::ZERO, clock)
                .expect("reopen");
        assert!(broker.claim_next().expect("unchanged restart").is_none());
        let mut replay = intent(target.clone(), 2, JobPriority::Background);
        replay.desired_snapshot = "snapshot-1".to_string();
        broker.submit(replay).expect("same input with newer epoch");
        assert!(broker.claim_next().expect("unchanged replay").is_none());
        broker
            .submit(intent(target.clone(), 3, JobPriority::Background))
            .expect("changed source");
        broker
            .claim_next()
            .expect("claim")
            .expect("changed input resumes")
            .fail("failed again")
            .expect("fail");
        broker
            .submit(intent(target, 3, JobPriority::ManualRebuild))
            .expect("explicit request");
        assert!(broker.claim_next().expect("claim").is_some());
    }

    #[test]
    fn failure_preserves_a_new_input_received_during_the_run() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let broker = RefreshBroker::open_with_clock(
            tmp.path().to_path_buf(),
            Duration::ZERO,
            Arc::new(AtomicU64::new(10_000)),
        )
        .expect("broker");
        let target = RefreshTarget::base("repo", [RefreshScope::Issues]);
        broker
            .submit(intent(target.clone(), 1, JobPriority::Background))
            .expect("submit");
        let claim = broker.claim_next().expect("claim").expect("claimable");
        broker
            .submit(intent(target, 2, JobPriority::Background))
            .expect("new input");
        claim.fail("REPAIR_STOPPED").expect("fail");
        assert_eq!(
            broker
                .claim_next()
                .expect("claim")
                .expect("new input survives")
                .intent()
                .desired_epoch,
            2
        );
    }

    #[test]
    fn dropped_claim_is_reclaimable_after_quiet() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let broker = RefreshBroker::open_with_clock(
            tmp.path().join("broker"),
            Duration::ZERO,
            clock.clone(),
        )
        .expect("open");
        let target = RefreshTarget::base("repo", [RefreshScope::Files]);
        broker
            .submit(intent(target.clone(), 1, JobPriority::Background))
            .expect("submit");
        let claim = broker.claim_next().expect("claim").expect("claimable");
        clock.store(11_000, Ordering::SeqCst);
        drop(claim);
        let snapshot = broker.inspect().expect("inspect");
        assert_eq!(snapshot.running_count(), 0);
        let state = snapshot.target(&target).expect("target");
        assert_eq!(state.state(), RefreshTargetState::Quiet);
        assert_eq!(state.desired_epoch(), 1);
        assert_eq!(state.completed_epoch(), None);
        assert!(broker.claim_next().expect("reclaim during rest").is_none());
        clock.store(12_000, Ordering::SeqCst);
        assert!(broker.claim_next().expect("reclaim").is_some());
    }

    #[test]
    fn idle_claim_releases_host_lock_with_a_retained_alias() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let clock = Arc::new(AtomicU64::new(10_000));
        let broker = RefreshBroker::open_with_clock(
            tmp.path().join("broker"),
            Duration::ZERO,
            clock.clone(),
        )
        .expect("open broker");
        for repo in ["repo-a", "repo-b"] {
            broker
                .submit(intent(
                    RefreshTarget::base(repo, [RefreshScope::Files]),
                    1,
                    JobPriority::Background,
                ))
                .expect("submit repo");
        }
        let first = broker.claim_next().expect("claim").expect("first repo");
        clock.store(56_000, Ordering::SeqCst);
        first.complete().expect("complete first repo");

        let retained = std::rc::Rc::new(std::cell::RefCell::new(None));
        ACQUIRED_HOST_LOCK_HOOK.with(|hook| {
            let retained = std::rc::Rc::clone(&retained);
            *hook.borrow_mut() = Some(Box::new(move |file| {
                // Retain the actual acquisition's open file description without
                // assuming any historical child process inherited this handle.
                *retained.borrow_mut() = Some(file.try_clone().expect("clone host lock"));
            }));
        });
        assert!(broker.claim_next().expect("claim during rest").is_none());
        assert!(retained.borrow().is_some(), "the acquisition hook ran");
        let probe = open_lock_file(&broker.root.join(HOST_OWNER_LOCK_NAME)).expect("open probe");
        fs2::FileExt::try_lock_exclusive(&probe)
            .expect("idle return must retire the host lock even with a retained alias");
        fs2::FileExt::unlock(&probe).expect("unlock probe");

        clock.store(101_000, Ordering::SeqCst);
        assert!(broker.claim_next().expect("claim before rest").is_none());
        clock.store(102_000, Ordering::SeqCst);
        let successor = broker
            .claim_next()
            .expect("claim after rest")
            .expect("second repo");
        assert!(is_contended(
            &fs2::FileExt::try_lock_exclusive(&probe).expect_err("successor holds host lock")
        ));
        drop(retained.borrow_mut().take());
        assert!(is_contended(
            &fs2::FileExt::try_lock_exclusive(&probe)
                .expect_err("retired alias drop must preserve successor")
        ));
        successor.complete().expect("complete successor");
        fs2::FileExt::try_lock_exclusive(&probe).expect("settled successor releases host lock");
        fs2::FileExt::unlock(&probe).expect("unlock final probe");
    }

    #[test]
    fn claim_filter_leaves_foreign_targets_untouched() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let broker = RefreshBroker::open(tmp.path().join("broker"), Duration::ZERO).expect("open");
        let mine = RefreshTarget::base("repo-mine", [RefreshScope::Files]);
        let foreign = RefreshTarget::base("repo-foreign", [RefreshScope::Files]);
        broker
            .submit(intent(foreign.clone(), 1, JobPriority::InteractiveSearch))
            .expect("submit foreign");
        broker
            .submit(intent(mine.clone(), 1, JobPriority::Background))
            .expect("submit mine");
        let claim = broker
            .claim_next_where(|target| target.repo_hash() == "repo-mine")
            .expect("claim")
            .expect("own target claimable");
        assert_eq!(claim.target(), &mine);
        let snapshot = broker.inspect().expect("inspect");
        assert_eq!(
            snapshot.target(&foreign).expect("foreign").state(),
            RefreshTargetState::Queued
        );
        claim.complete().expect("complete");
    }
}
