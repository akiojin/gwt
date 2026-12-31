//! Host-wide cross-process coordinator for Project Index heavy jobs
//! (SPEC #1939 Phase 70, Issue #3264).
//!
//! Kernel file locks under `~/.gwt/runtime/index-coordinator/` are the single
//! source of truth for exclusion (FR-380). JSON tickets and state files exist
//! only for diagnostics and queue visibility; a stale or corrupt ticket must
//! never block a claimant that can take the kernel lock. Lock order is fixed:
//! target job -> host-wide heavy -> active generation (FR-392). The heavy
//! lease can only be acquired through an owned [`TargetJobGuard`] so the
//! order is enforced by construction.
//!
//! Liveness never relies on PID probing: waiters and pending heavy claimants
//! keep a kernel shared lock on their registration file, so a crashed
//! process is detected by `try_lock_exclusive` succeeding on its file. This
//! makes PID reuse (FR-383) harmless by design.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Schema version stamped into every ticket / state JSON payload.
pub const COORDINATOR_SCHEMA_VERSION: u32 = 1;

/// Scope reserved for heavy verification runs (SPEC #3576 FR-2b). Verification
/// claims a host-wide heavy lease of its own lane
/// ([`verification_coordinator_root`], Issue #4285): the contended resource
/// is host CPU, not the model-loaded runner tree that searches and index
/// builds exclude on, so the two lanes never wait for each other.
pub const VERIFICATION_SCOPE: &str = "verification";
/// Issue #4086: how long a refused verification claimant stays pending as a
/// reservation with no live process behind it. The gwt-verify retry cadence
/// is 3 minutes, so a reservation only lapses once the agent has truly given
/// up; background index jobs defer to it the whole time (AC-1).
pub const VERIFICATION_RESERVATION_TTL: Duration = Duration::from_secs(10 * 60);
/// Keep retry priority briefly, then let resident verification work use idle
/// capacity without deleting the absent claimant's remembered FIFO position.
pub const VERIFICATION_RESERVATION_GRACE: Duration = Duration::from_secs(3 * 60);
/// Bound later shared backfill; older FIFO predecessors retain priority.
pub const VERIFICATION_EXCLUSIVE_BACKFILL_WINDOW: Duration = Duration::from_secs(60);
/// Issue #4086: TTL horizon on index-job heavy leases. The kernel lock still
/// decides exclusion; the TTL makes a runaway runner visible as `expired` in
/// status output instead of `expires_at_ms=unknown`.
pub const INDEX_HEAVY_LEASE_TTL: Duration = Duration::from_secs(2 * 60 * 60);
/// Scope reserved for interactive query encoding (SPEC #1939 Phase 71 FR-417).
/// `search-multi` loads the same model as a build, so it is an ordinary
/// claimant of the same host-wide heavy lease.
pub const SEARCH_SCOPE: &str = "search";
/// SC-065: how long an interactive search waits for the heavy lease before
/// its admission is treated as a stall. A running background build yields at
/// its next document checkpoint (Issue #5431). A single encode and runner
/// startup are non-interruptible, so this remains a bounded wait, not a
/// guarantee about model latency;
/// the search hard limit is 30 s, which leaves room for the query itself.
pub const INTERACTIVE_SEARCH_ADMISSION_DEADLINE: Duration = Duration::from_secs(10);
/// TTL horizon on an interactive search's heavy lease (FR-417). A query
/// encode is short; the TTL only bounds how long crash residue can matter.
pub const INTERACTIVE_SEARCH_HEAVY_TTL: Duration = Duration::from_secs(60);
/// FR-418: consecutive interactive grants before a queued background
/// continuation is let through. Without a cap, a busy search session would
/// starve background index work indefinitely, because interactive claimants
/// never defer.
pub const MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS: u32 = 8;
/// Issue #4169: how long a target keeps its place in the heavy queue after its
/// claimant stopped waiting. `verify.run` caps one in-process wait at 1500s and
/// answers `deferred`; the agent then reruns, and the rerun has to resume the
/// place the first attempt earned instead of joining at the back. Sized to
/// cover that gap — the gwt-verify retry cadence is 3 minutes — without letting
/// a worktree that walked away hold a place for the rest of the day.
pub const HEAVY_QUEUE_POSITION_TTL: Duration = Duration::from_secs(10 * 60);
const HEAVY_PROGRESS_FILE: &str = "heavy.progress.json";
const VERIFICATION_ALLOCATOR_LOCK: &str = "allocator.lock";
const VERIFICATION_CAPACITY_FILE: &str = "capacity.json";
const HEAVY_DISK_FILE: &str = "heavy.disk.json";
const INTERACTIVE_BURST_FILE: &str = "heavy.burst.json";
const RESERVATION_PREFIX: &str = "reservation-";

const COORDINATOR_DIR_NAME: &str = "index-coordinator";
const VERIFICATION_COORDINATOR_DIR_NAME: &str = "verification-coordinator";
const LEASE_EVENT_LOG_NAME: &str = "lease-events.jsonl";
/// Issue #4210: the arrival counter every heavy claimant draws from. It is
/// deliberately not a `.json` file, so the registration sweep never mistakes
/// it for a claimant of its own.
const HEAVY_QUEUE_SEQUENCE_FILE: &str = "queue.sequence";

const POLL_INTERVAL: Duration = Duration::from_millis(25);
/// How long a lockable registration file is treated as "still being
/// registered" rather than crash residue.
const REGISTRATION_RESIDUE_GRACE: Duration = Duration::from_secs(60);

/// Coordinator root under an explicit gwt home (`<gwt_home>/runtime/index-coordinator`).
pub fn coordinator_root_from(gwt_home: &Path) -> PathBuf {
    gwt_home.join("runtime").join(COORDINATOR_DIR_NAME)
}

/// Coordinator root for the current process (`~/.gwt/runtime/index-coordinator`).
pub fn coordinator_root() -> PathBuf {
    crate::paths::gwt_runtime_dir().join(COORDINATOR_DIR_NAME)
}

/// Verification lane root under an explicit gwt home
/// (`<gwt_home>/runtime/verification-coordinator`), see
/// [`verification_coordinator_root`].
pub fn verification_coordinator_root_from(gwt_home: &Path) -> PathBuf {
    gwt_home
        .join("runtime")
        .join(VERIFICATION_COORDINATOR_DIR_NAME)
}

/// Verification lane root for the current process
/// (`~/.gwt/runtime/verification-coordinator`), Issue #4285.
///
/// Canonical verification excludes on host CPU; searches and index builds
/// exclude on the model-loaded runner tree (FR-417 / AS-30). Sharing one
/// root made each lane wait for the other's resource: a 40-minute
/// verification stopped every semantic search, and a search reservation
/// queued in front of verification. A separate root gives the verification
/// lane its own kernel lock, FIFO, reservations, ticket, and ledger while
/// the model lane — and the Python runner that reads `heavy.pending` /
/// `heavy.progress.json` from it — stays exactly where it was.
pub fn verification_coordinator_root() -> PathBuf {
    crate::paths::gwt_runtime_dir().join(VERIFICATION_COORDINATOR_DIR_NAME)
}

/// Job target key (FR-382). Repo-shared scopes use `(repo_hash, scope)`;
/// worktree scopes add the worktree hash. Source fingerprints are not part
/// of the key: the owner re-reads the latest state after taking the lock so
/// same-target requests coalesce into one job.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TargetKey {
    repo_hash: String,
    scope: String,
    worktree_hash: Option<String>,
}

impl TargetKey {
    pub fn repo_shared(repo_hash: impl Into<String>, scope: impl Into<String>) -> Self {
        Self {
            repo_hash: repo_hash.into(),
            scope: scope.into(),
            worktree_hash: None,
        }
    }

    pub fn worktree(
        repo_hash: impl Into<String>,
        scope: impl Into<String>,
        worktree_hash: impl Into<String>,
    ) -> Self {
        Self {
            repo_hash: repo_hash.into(),
            scope: scope.into(),
            worktree_hash: Some(worktree_hash.into()),
        }
    }

    /// Target key for a heavy verification run on one worktree (SPEC #3576).
    /// The scope is fixed so every verification claimant lands on the same
    /// job namespace regardless of caller.
    pub fn verification(repo_hash: impl Into<String>, worktree_hash: impl Into<String>) -> Self {
        Self::worktree(repo_hash, VERIFICATION_SCOPE, worktree_hash)
    }

    pub fn is_verification(&self) -> bool {
        self.scope == VERIFICATION_SCOPE
    }

    /// Target key for an interactive query encode (FR-417). The scope is
    /// fixed so every search claimant is recognizable in the heavy ticket
    /// regardless of which caller issued it.
    pub fn search(repo_hash: impl Into<String>, worktree_hash: Option<&str>) -> Self {
        match worktree_hash {
            Some(worktree) => Self::worktree(repo_hash, SEARCH_SCOPE, worktree),
            None => Self::repo_shared(repo_hash, SEARCH_SCOPE),
        }
    }

    pub fn is_search(&self) -> bool {
        self.scope == SEARCH_SCOPE
    }

    pub fn repo_hash(&self) -> &str {
        &self.repo_hash
    }

    pub fn scope(&self) -> &str {
        &self.scope
    }

    pub fn worktree_hash(&self) -> Option<&str> {
        self.worktree_hash.as_deref()
    }

    /// Filesystem-safe stem used for lock / ticket / state file names.
    pub fn file_stem(&self) -> String {
        let mut stem = format!("{}--{}", sanitize(&self.repo_hash), sanitize(&self.scope));
        if let Some(worktree) = &self.worktree_hash {
            stem.push_str("--");
            stem.push_str(&sanitize(worktree));
        }
        stem
    }
}

fn sanitize(part: &str) -> String {
    part.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Job priority (FR-383): interactive search > manual rebuild > background
/// bootstrap / repair. Variant order defines the ranking (`Ord`: smaller is
/// higher priority). Same-priority claimants are served in poll order, which
/// approximates arrival order without a persistent queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobPriority {
    InteractiveSearch,
    ManualRebuild,
    Background,
}

impl JobPriority {
    pub fn as_str(self) -> &'static str {
        match self {
            JobPriority::InteractiveSearch => "interactive-search",
            JobPriority::ManualRebuild => "manual-rebuild",
            JobPriority::Background => "background",
        }
    }
}

/// Owner identity recorded in tickets. `start_id` is a per-process token so a
/// recycled PID (FR-383) can be told apart from the original owner. The
/// kernel lock stays the exclusion truth; this is diagnostics input only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerIdentity {
    pub pid: u32,
    pub start_id: String,
}

impl OwnerIdentity {
    pub fn current() -> Self {
        use std::sync::OnceLock;
        static START_ID: OnceLock<String> = OnceLock::new();
        let start_id = START_ID.get_or_init(|| uuid::Uuid::new_v4().to_string());
        Self {
            pid: std::process::id(),
            start_id: start_id.clone(),
        }
    }
}

/// Exact index runner arguments, published by the holder before model work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeavyHolderContext {
    pub project_root: PathBuf,
    pub action: String,
    pub qos: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Exact lock acquired by the holder; never resolve its command in a waiter's environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_lock: Option<PathBuf>,
}

/// Diagnostic ticket persisted next to each kernel lock.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ticket {
    pub schema_version: u32,
    pub target: String,
    pub priority: JobPriority,
    pub owner: OwnerIdentity,
    pub acquired_at_ms: u64,
    /// Lease identity, present on heavy leases only (SPEC #3576 FR-5). Absent
    /// on target-job tickets and on tickets written by older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_id: Option<String>,
    /// TTL deadline (SPEC #3576 FR-2). `None` means the lease lives exactly as
    /// long as its holder, which is how index jobs have always behaved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    /// Published atomically with the TTL. `None` on legacy tickets means
    /// renewal is unknown, not that the holder has never made progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_renewed: Option<bool>,
    /// Nice value of the holding process (Issue #4409 AC-4).
    ///
    /// A waiter reading the status needs this to tell a holder that is slow
    /// from a holder that is *starved*: a degraded holder will take far longer
    /// than its history suggests, and that changes whether waiting is the
    /// right call. `None` on platforms without nice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_nice: Option<i32>,
    /// Where the holder launches its verification commands — `daemon` when it
    /// escaped the agent process tree, `inherit` when it did not need to, and
    /// `refused` when it needed to and could not (Issue #4409 AC-4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_spawn_host: Option<String>,
    /// Exact runner context published by the lease owner before spawning
    /// model work. Missing on older tickets; never inferred from the waiter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_context: Option<HeavyHolderContext>,
}

impl Ticket {
    fn job(target: String, priority: JobPriority, owner: OwnerIdentity) -> Self {
        Self {
            schema_version: COORDINATOR_SCHEMA_VERSION,
            target,
            priority,
            owner,
            acquired_at_ms: now_ms(),
            lease_id: None,
            expires_at_ms: None,
            ttl_renewed: None,
            holder_nice: None,
            holder_spawn_host: None,
            holder_context: None,
        }
    }
}

/// Lifecycle transition of a verification lease (SPEC #3576 FR-5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LeaseEventKind {
    Acquired,
    Extended,
    Released,
    Expired,
    /// Issue #4633: someone other than the holder ended an orphaned holder
    /// to free the lease. Older readers skip the line; the ledger is parsed
    /// line by line.
    Reclaimed,
}

impl LeaseEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LeaseEventKind::Acquired => "acquired",
            LeaseEventKind::Extended => "extended",
            LeaseEventKind::Released => "released",
            LeaseEventKind::Expired => "expired",
            LeaseEventKind::Reclaimed => "reclaimed",
        }
    }
}

/// One appended line of `lease-events.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseEvent {
    pub schema_version: u32,
    pub at_ms: u64,
    pub lease_id: String,
    pub kind: LeaseEventKind,
    pub target: String,
    pub owner: OwnerIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Why a heavy-lease holder handed the host-wide lease back before its own
/// job finished (Issue #4140).
///
/// A long job that keeps the lease for its whole run starves every other
/// claimant, and heavy verification is the claimant that cannot route around
/// it: an agent that cannot verify cannot open a PR. Yielding trades the
/// exclusion guarantee for liveness, so it is a deliberate decision the
/// caller records rather than a silent release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeavyYieldReason {
    /// A claimant with strictly higher priority queued behind this holder.
    Preempted,
    /// The lease outlived its TTL while the job was still running.
    CapReached,
}

impl HeavyYieldReason {
    pub fn as_str(self) -> &'static str {
        match self {
            HeavyYieldReason::Preempted => "preempted",
            HeavyYieldReason::CapReached => "cap-reached",
        }
    }
}

/// Read-only view of the host-wide heavy lease (SPEC #3576 US-1). The kernel
/// lock decides whether the lock file is taken and the ticket enriches a lock
/// that is genuinely held, so crash residue can never be mistaken for a live
/// holder. `held` also requires the ticket's holder to still be there:
/// a locked file whose ticket names a finished or vanished holder is residue,
/// not a lease (Issue #4470).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeavyLeaseStatus {
    pub held: bool,
    pub lease_id: Option<String>,
    pub target: Option<String>,
    pub owner: Option<OwnerIdentity>,
    pub priority: Option<JobPriority>,
    pub acquired_at_ms: Option<u64>,
    pub expires_at_ms: Option<u64>,
    pub ttl_renewed: Option<bool>,
    /// Milliseconds left before the TTL lapses; `None` for leases without a
    /// TTL, `Some(0)` once an expired lease is still physically held.
    pub remaining_ms: Option<u64>,
    pub expired: bool,
    /// Live claimants queued behind the current holder, reservations included.
    pub pending: usize,
    /// Issue #4169 AC-2: those claimants in the order they will be served.
    pub queue: Vec<HeavyQueueEntry>,
    /// Issue #4086 AC-4: what kind of job holds the lease.
    pub holder_kind: Option<HeavyHolderKind>,
    /// Issue #4409 AC-4: the holder's nice value, and whether it launches
    /// verification inside or outside the agent process tree.
    pub holder_nice: Option<i32>,
    pub holder_spawn_host: Option<String>,
    pub holder_context: Option<HeavyHolderContext>,
    /// Units left according to the holder's published progress: batches for
    /// an index job, commands for a `verify.run` (Issue #4280 AC-2).
    pub remaining_batches: Option<u64>,
    /// Best-effort wait estimate: `remaining_batches × batch_ms`, or the TTL
    /// remainder for a verification holder that has not finished a command.
    pub estimated_remaining_ms: Option<u64>,
    /// Current runner model readiness, attributed only to this live lease.
    pub model_state: Option<String>,
    pub model_load_ms: Option<u64>,
    /// Issue #4470 AC-2: whether the ticket owner's process still exists.
    /// `None` when no ticket describes the lock.
    pub holder_alive: Option<bool>,
    /// Issue #4470 AC-1: the job status the ticket's owner last published for
    /// the target it holds the lease for. `None` when that target published
    /// nothing, or published it under a different owner.
    pub holder_job_status: Option<JobStatus>,
    /// The ticket describes a holder that is gone: its process no longer
    /// exists, or it published a terminal job status. Such a ticket is
    /// residue, so `held` is false and no TTL is worth waiting out.
    pub holder_stale: bool,
    /// Issue #7630 AC-2: the id of a held lock that no readable ticket
    /// describes, so it has no lease_id, project, owner or TTL of its own.
    /// [`IndexCoordinator::release_untracked_heavy_holder`] accepts it.
    pub untracked_lease_id: Option<String>,
}

/// Prefix of [`HeavyLeaseStatus::untracked_lease_id`].
pub const UNTRACKED_HEAVY_LEASE_PREFIX: &str = "untracked:";

impl HeavyLeaseStatus {
    /// What a claimant refused right now is waiting behind (Issue #8112
    /// AC-1); `None` while nothing holds the lease.
    pub fn wait_cause(&self) -> Option<HeavyWaitCause> {
        if !self.held {
            return None;
        }
        Some(match (&self.target, self.priority) {
            (Some(target), Some(priority)) => HeavyWaitCause::of_holder(
                target,
                priority,
                self.holder_context
                    .as_ref()
                    .map(|context| context.action.as_str()),
            ),
            _ => HeavyWaitCause::Other,
        })
    }

    /// Preserve an observed overrun before an external reclaim ends the holder.
    pub fn record_ttl_overrun(&self, holder_cpu_percent: Option<f64>) {
        if !self.held || !self.expired || self.holder_kind != Some(HeavyHolderKind::Verification) {
            return;
        }
        if let (Some(id), Some(deadline), Some(target), Some(owner)) = (
            self.lease_id.as_deref(),
            self.expires_at_ms,
            self.target.as_deref(),
            self.owner.as_ref(),
        ) {
            record_ttl_overrun(
                id,
                deadline,
                target,
                owner,
                self.holder_context.as_ref(),
                holder_cpu_percent,
                Some(self.pending),
            );
        }
    }
}

/// One verification slot, or the legacy exclusive root holder (`slot: None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeavySlotStatus {
    pub slot: Option<usize>,
    pub status: HeavyLeaseStatus,
}

/// Verification capacity and all holders, with one shared FIFO queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeavyPoolStatus {
    pub capacity: usize,
    pub used: usize,
    pub available: usize,
    pub slots: Vec<HeavySlotStatus>,
    pub queue: Vec<HeavyQueueEntry>,
}

/// Disk reservation required before admitting a verification command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationDiskBudget {
    pub volume: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub floor_bytes: u64,
}

/// A sampled disk gate for one resident verification request. Slot availability
/// alone does not establish that this request can be admitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationDiskAdmission {
    pub volume: String,
    pub path: PathBuf,
    pub free_bytes: u64,
    pub reserved_bytes: u64,
    pub reserve_bytes: u64,
    pub floor_bytes: u64,
    pub required_bytes: u128,
    pub shortfall_bytes: u128,
    pub blocked: bool,
}

#[derive(Serialize, Deserialize)]
struct VerificationCapacity {
    schema_version: u32,
    capacity: usize,
}

#[derive(Serialize, Deserialize)]
struct DiskReservation {
    volume: String,
    bytes: u64,
}

/// Outcome of a shared job, as observed by the owner or a joined waiter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum JobOutcome {
    Completed,
    Failed {
        message: String,
    },
    /// The owning process disappeared without publishing an outcome.
    OwnerGone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobStatus {
    Running,
    Completed,
    Failed,
    Abandoned,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::Running => "running",
            JobStatus::Completed => "completed",
            JobStatus::Failed => "failed",
            JobStatus::Abandoned => "abandoned",
        }
    }

    /// A job that will never publish anything again. Its holder cannot still
    /// be verifying, whatever its ticket's TTL says (Issue #4470).
    fn is_terminal(self) -> bool {
        !matches!(self, JobStatus::Running)
    }
}

/// Per-target job state, published atomically for waiters and diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct JobState {
    schema_version: u32,
    epoch: u64,
    status: JobStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    owner: OwnerIdentity,
    priority: JobPriority,
    updated_at_ms: u64,
}

impl JobState {
    fn admission_deferred(&self) -> bool {
        self.status == JobStatus::Failed
            && self.message.as_deref() == Some("host admission deferred")
    }
}

/// Whether a queued command needs one pool slot or excludes all pool slots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HeavyQueueMode {
    Shared,
    /// Missing mode metadata belongs to an older or unclassified claimant.
    #[default]
    Exclusive,
}

/// Waiter / pending-heavy registration payload. Liveness comes from the
/// kernel shared lock each registrant keeps on its file.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Registration {
    schema_version: u32,
    owner: OwnerIdentity,
    /// Cancellation authority is supplied by the caller, never inferred from
    /// this diagnostic identity or the holder's PID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attempt_id: Option<String>,
    /// The target job generation that created this claim. Missing on legacy
    /// entries, whose lifetime remains governed by the existing TTL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    job_epoch: Option<u64>,
    priority: JobPriority,
    #[serde(default)]
    mode: HeavyQueueMode,
    /// The current command's actual target/TEMP volumes. Old and deferred
    /// registrations have no usable current-command observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    disk_budgets: Option<Vec<VerificationDiskBudget>>,
    registered_at_ms: u64,
    /// Issue #4086: a reservation is a registration that stays live until
    /// this instant even though nobody holds its shared lock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reserved_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    /// Issue #4169: which target this claimant speaks for. The queue is
    /// ordered per target, not per attempt, so the same worktree retrying is
    /// one place in line rather than a new one each time. `None` on payloads
    /// written by older versions and on target-job waiter registrations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    /// Issue #4169: when this target first joined the heavy queue, carried
    /// forward across attempts. Ordering uses this, never `registered_at_ms`,
    /// which restarts on every attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queued_at_ms: Option<u64>,
    /// Issue #4210: this claimant's arrival as a strictly increasing number,
    /// handed out with `queued_at_ms` under one lock. Milliseconds tie; this
    /// does not. `None` on payloads written before Issue #4210 and whenever the
    /// counter could not be reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue_seq: Option<u64>,
    /// Issue #4169: how long the remembered place outlives the attempt that
    /// earned it. A remembered place never holds anybody up — it only decides
    /// where its own target rejoins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    position_until_ms: Option<u64>,
}

impl Registration {
    /// When this target joined the queue. Payloads written before Issue #4169
    /// only know when their attempt started, which is the same thing for a
    /// claimant that never retried.
    fn queued_at(&self) -> u64 {
        self.queued_at_ms.unwrap_or(self.registered_at_ms)
    }

    /// Issue #4086: this claimant still holds a turn between its retries, with
    /// no process of its own behind it.
    fn has_live_reservation(&self, now: u64) -> bool {
        self.reserved_until_ms.is_some_and(|at| at > now)
    }

    /// Anything still worth keeping on disk: a live reservation, or a place
    /// this target may still come back for.
    fn outlives(&self, now: u64) -> bool {
        [self.reserved_until_ms, self.position_until_ms]
            .into_iter()
            .flatten()
            .any(|at| at > now)
    }
}

/// One claimant queued for the host-wide heavy lease (Issue #4169 AC-2).
/// `pending` only ever said how many were waiting; an agent deciding whether
/// to keep waiting needs to know who is in front of it and for how long.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeavyQueueEntry {
    /// Coordinator target stem of the claimant, e.g. `repo--verification--wt`.
    /// `None` for a registration written before Issue #4169.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub priority: JobPriority,
    /// Older payloads conservatively describe an exclusive request.
    #[serde(default)]
    pub mode: HeavyQueueMode,
    /// When this target joined the queue, preserved across its retries.
    pub queued_at_ms: u64,
    /// How long it has been queued, as of the snapshot.
    pub waiting_ms: u64,
    /// Whether a live polling registration backs this queued target.
    #[serde(default)]
    pub resident: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    /// Only populated when owner and target generation match this claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_status: Option<JobStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bypass_reason: Option<String>,
    /// The bounded backfill or drain policy currently applied to this request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduling_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_admission: Option<Vec<VerificationDiskAdmission>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_admission_error: Option<String>,
}

/// A claimant as the queue sees it, before it is published.
#[derive(Debug, Clone)]
struct QueueRecord {
    target: Option<String>,
    priority: JobPriority,
    mode: HeavyQueueMode,
    disk_budgets: Option<Vec<VerificationDiskBudget>>,
    queued_at_ms: u64,
    /// Issue #4210: arrival as a number rather than a millisecond, so two
    /// claimants that joined inside the same millisecond still have an order.
    /// `None` sorts first: a claimant nobody numbered was already in line when
    /// numbering started.
    queue_seq: Option<u64>,
    /// This claimant wants a turn: a process is polling for it, or a
    /// reservation (Issue #4086) stands in for it between retries. A record
    /// that is not waiting only remembers a place.
    waiting: bool,
    /// A process is polling for the lease right now.
    present: bool,
    attempt_id: Option<String>,
    job_status: Option<JobStatus>,
    bypass_reason: Option<&'static str>,
}

impl QueueRecord {
    /// Service order: priority first, then arrival, then target so the answer
    /// is total and every claimant computes the same one.
    ///
    /// Issue #4210: arrival is the millisecond *and* the number behind it. The
    /// millisecond alone let two claimants that joined within the same one
    /// compare equal, and the name then decided — which is how a newcomer took
    /// a lease a queued waiter was owed whenever its target sorted earlier.
    fn rank(&self) -> (JobPriority, u64, Option<u64>, Option<&str>) {
        (
            self.priority,
            self.queued_at_ms,
            self.queue_seq,
            self.target.as_deref(),
        )
    }

    /// Whether `me` has to leave a free lease alone because of this claimant.
    ///
    /// Reservations retain their rank when an absent verification claimant
    /// yields idle capacity after its retry grace.
    fn blocks(&self, me: &QueueRecord) -> bool {
        self.waiting
            && self.bypass_reason.is_none()
            && self.rank().cmp(&me.rank()) == Ordering::Less
    }

    fn permits_shared_backfill(&self, me: &QueueRecord, now: u64) -> bool {
        me.mode == HeavyQueueMode::Shared
            && self.mode == HeavyQueueMode::Exclusive
            && self.present
            && now.saturating_sub(self.queued_at_ms)
                < VERIFICATION_EXCLUSIVE_BACKFILL_WINDOW.as_millis() as u64
    }

    fn published(
        &self,
        now: u64,
        verification_pool: bool,
        reservations: Option<Result<&[DiskReservation], &str>>,
    ) -> HeavyQueueEntry {
        let (disk_admission, disk_admission_error) = match (&self.disk_budgets, reservations) {
            (Some(budgets), Some(Ok(reservations))) if self.present => {
                let mut measured = Vec::with_capacity(budgets.len());
                let mut error = None;
                for budget in budgets {
                    match fs2::available_space(&budget.path) {
                        Ok(free) => measured.push(disk_admission(budget, reservations, free)),
                        Err(err) => {
                            error = Some(format!("{}: {err}", budget.path.display()));
                            break;
                        }
                    }
                }
                if error.is_some() {
                    (None, error)
                } else {
                    (Some(measured), None)
                }
            }
            (Some(_), Some(Err(error))) if self.present => (None, Some(error.to_string())),
            _ => (None, None),
        };
        HeavyQueueEntry {
            target: self.target.clone(),
            priority: self.priority,
            mode: self.mode,
            queued_at_ms: self.queued_at_ms,
            waiting_ms: now.saturating_sub(self.queued_at_ms),
            resident: self.present,
            attempt_id: self.attempt_id.clone(),
            job_status: self.job_status,
            bypass_reason: self.bypass_reason.map(str::to_string),
            scheduling_reason: (verification_pool
                && self.mode == HeavyQueueMode::Exclusive
                && self.present)
                .then(|| {
                    if now.saturating_sub(self.queued_at_ms)
                        < VERIFICATION_EXCLUSIVE_BACKFILL_WINDOW.as_millis() as u64
                    {
                        "later shared backfill allowed during the exclusive wait window"
                    } else {
                        "draining later shared requests; older FIFO predecessors retain priority"
                    }
                    .to_string()
                }),
            disk_admission,
            disk_admission_error,
        }
    }
}

/// Who holds the host-wide heavy lease (Issue #4086 AC-4), derived from the
/// ticket target: verification targets carry the [`VERIFICATION_SCOPE`],
/// every other coordinator target is an index build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HeavyHolderKind {
    Verification,
    Index,
    /// The lock is taken but no ticket describes the holder.
    Other,
}

impl HeavyHolderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            HeavyHolderKind::Verification => "verification",
            HeavyHolderKind::Index => "index",
            HeavyHolderKind::Other => "other",
        }
    }

    fn of_target(target: &str) -> Self {
        match target.split("--").nth(1) {
            Some(scope) if scope == VERIFICATION_SCOPE => HeavyHolderKind::Verification,
            Some(_) => HeavyHolderKind::Index,
            None => HeavyHolderKind::Other,
        }
    }
}

/// What a claimant of the index heavy lease waited behind (Issue #8112 AC-1).
///
/// Derived from the blocking holder's ticket: its priority and target are
/// written with the grant itself, so the cause is known even before the
/// holder publishes its runner context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeavyWaitCause {
    /// A user-initiated rebuild, which never yields the lease.
    ManualRebuild,
    /// The background Issue index (`issues` scope or `index-issues` action).
    BackgroundIssueIndex,
    /// Any other background index build.
    BackgroundIndex,
    /// Another interactive search.
    Search,
    /// No readable ticket, a verification holder, or queue fairness alone.
    Other,
}

impl HeavyWaitCause {
    /// Stable perf-log phase suffix.
    pub fn as_str(self) -> &'static str {
        match self {
            HeavyWaitCause::ManualRebuild => "manual_rebuild",
            HeavyWaitCause::BackgroundIssueIndex => "background_issue_index",
            HeavyWaitCause::BackgroundIndex => "background_index",
            HeavyWaitCause::Search => "search",
            HeavyWaitCause::Other => "other",
        }
    }

    fn of_holder(target: &str, priority: JobPriority, action: Option<&str>) -> Self {
        let scope = target.split("--").nth(1);
        if scope == Some(VERIFICATION_SCOPE) {
            return HeavyWaitCause::Other;
        }
        match priority {
            JobPriority::InteractiveSearch => HeavyWaitCause::Search,
            JobPriority::ManualRebuild => HeavyWaitCause::ManualRebuild,
            JobPriority::Background
                if scope == Some("issues") || action == Some("index-issues") =>
            {
                HeavyWaitCause::BackgroundIssueIndex
            }
            JobPriority::Background => HeavyWaitCause::BackgroundIndex,
        }
    }

    fn of_ticket(ticket: Option<&Ticket>) -> Self {
        ticket.map_or(HeavyWaitCause::Other, |ticket| {
            Self::of_holder(
                &ticket.target,
                ticket.priority,
                ticket
                    .holder_context
                    .as_ref()
                    .map(|context| context.action.as_str()),
            )
        })
    }
}

/// Batch progress an index runner publishes next to the heavy ticket
/// (Issue #4086 AC-4) so a refused claimant can estimate the wait.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeavyProgress {
    /// Coordinator target stem of the running job, e.g. `repo--issues`.
    pub target: String,
    pub done: u64,
    pub total: u64,
    pub batch_size: u64,
    /// Wall-clock milliseconds of the most recent batch.
    pub batch_ms: u64,
    pub updated_at_ms: u64,
    /// Optional for older runners and verification progress records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_load_ms: Option<u64>,
}

impl HeavyProgress {
    /// Batches still to run, rounding a partial batch up.
    pub fn remaining_batches(&self) -> u64 {
        let remaining = self.total.saturating_sub(self.done);
        let batch = self.batch_size.max(1);
        remaining.div_ceil(batch)
    }
}

/// A durable pending claim on the heavy lease (Issue #4086).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeavyReservation {
    pub target: String,
    pub priority: JobPriority,
    pub expires_at_ms: u64,
}

/// A verification attempt's cooperative cancellation authority. The caller
/// persists interruption before clearing its reservation. Checks run under
/// the queue metadata lock before enrollment, grant, or reservation refresh.
pub struct HeavyAttempt<'a> {
    pub id: &'a str,
    pub check_cancelled: &'a dyn Fn() -> Result<bool, CoordinatorError>,
}

#[derive(Debug, thiserror::Error)]
pub enum CoordinatorError {
    #[error("coordinator io error: {0}")]
    Io(#[from] io::Error),
    #[error("coordinator wait timed out after {waited_ms} ms")]
    Timeout { waited_ms: u64 },
    #[error("verification attempt {attempt_id} was cancelled")]
    Cancelled { attempt_id: String },
    #[error("coordinator unavailable: {0}")]
    Unavailable(String),
}

/// Admission result for [`IndexCoordinator::request_job`].
pub enum JobAdmission {
    /// This caller owns the target job and may run the work.
    Owner(TargetJobGuard),
    /// Another live owner already runs the same target; wait on the shared
    /// outcome instead of starting a duplicate build.
    Joined(JobWaiter),
}

/// Host-wide coordinator handle rooted at `~/.gwt/runtime/index-coordinator/`.
pub struct IndexCoordinator {
    root: PathBuf,
    verification_pool: bool,
}

impl IndexCoordinator {
    /// Open (and create when missing) the coordinator directory.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, CoordinatorError> {
        let root = root.into();
        fs::create_dir_all(root.join("targets"))?;
        fs::create_dir_all(root.join("heavy.pending"))?;
        Ok(Self {
            root,
            verification_pool: false,
        })
    }

    /// Publish verification capacity for this host. Existing handles read the
    /// projection on every admission, so lowering capacity never admits a
    /// new claimant using an older handle's limit.
    pub fn open_verification(
        root: impl Into<PathBuf>,
        capacity: usize,
    ) -> Result<Self, CoordinatorError> {
        if capacity == 0 {
            return Err(CoordinatorError::Unavailable(
                "verification capacity must be positive".into(),
            ));
        }
        let mut coordinator = Self::open(root)?;
        fs::create_dir_all(coordinator.root.join("slots"))?;
        let allocator = open_lock_file(&coordinator.root.join(VERIFICATION_ALLOCATOR_LOCK))?;
        fs2::FileExt::lock_exclusive(&allocator)?;
        // The process of every open project looks here every few seconds, and
        // the capacity follows a setting that hardly ever changes.
        if read_verification_capacity(&coordinator.root).ok() != Some(capacity) {
            write_json_atomic(
                &coordinator.root.join(VERIFICATION_CAPACITY_FILE),
                &VerificationCapacity {
                    schema_version: COORDINATOR_SCHEMA_VERSION,
                    capacity,
                },
            )?;
        }
        coordinator.verification_pool = true;
        Ok(coordinator)
    }

    /// Snapshot slot holders and the shared FIFO, including a legacy binary
    /// holding the root lock exclusively. Capacity counts physical locks;
    /// terminal or corrupt diagnostics cannot grant an extra slot.
    pub fn heavy_pool_status(&self) -> Result<HeavyPoolStatus, CoordinatorError> {
        self.heavy_pool_status_with_disk_budgets(&[])
            .map(|(status, _)| status)
    }

    /// Snapshot the same disk gate used by verification admission alongside
    /// slot availability. A deferred caller has no resident queue entry to
    /// carry its disk admission status.
    pub fn heavy_pool_status_with_disk_budgets(
        &self,
        budgets: &[VerificationDiskBudget],
    ) -> Result<(HeavyPoolStatus, Vec<VerificationDiskAdmission>), CoordinatorError> {
        struct ProbeLock<'a>(&'a File);
        impl Drop for ProbeLock<'_> {
            fn drop(&mut self) {
                let _ = fs2::FileExt::unlock(self.0);
            }
        }

        // Snapshot probes must not look like holders to another reader or mix
        // a released root holder with a successor admitted to a numbered slot.
        let allocator = open_lock_file(&self.root.join(VERIFICATION_ALLOCATOR_LOCK))?;
        fs2::FileExt::lock_exclusive(&allocator)?;
        let _allocator_lock = ProbeLock(&allocator);
        let capacity = if self.root.join(VERIFICATION_CAPACITY_FILE).exists() {
            read_verification_capacity(&self.root)?
        } else {
            1
        };
        let root_probe = open_lock_file(&self.heavy_lock_path())?;
        let (legacy_locked, _root_lock) = match fs2::FileExt::try_lock_exclusive(&root_probe) {
            Ok(()) => {
                let root_lock = ProbeLock(&root_probe);
                reconcile_orphaned_heavy_ticket(&self.root, &self.root);
                (false, Some(root_lock))
            }
            Err(err) if is_contended(&err) => match fs2::FileExt::try_lock_shared(&root_probe) {
                // Keep the probe through the slot scan to fence legacy grants.
                Ok(()) => (false, Some(ProbeLock(&root_probe))),
                Err(err) if is_contended(&err) => (true, None),
                Err(err) => return Err(err.into()),
            },
            Err(err) => return Err(err.into()),
        };
        let mut used = 0;
        let mut slots = Vec::new();
        let mut disk_reservations = Vec::new();
        let mut disk_reservation_error = None;
        let mut legacy_occupied = false;
        if legacy_locked {
            let status = self.heavy_storage_status(&self.root)?;
            legacy_occupied = status.held || status.holder_stale;
            used += usize::from(legacy_occupied);
            if legacy_occupied {
                match read_disk_reservations(&self.root) {
                    Some(reservations) => disk_reservations.extend(reservations),
                    None => disk_reservation_error = Some(self.root.display().to_string()),
                }
            }
            slots.push(HeavySlotStatus { slot: None, status });
        }
        #[cfg(test)]
        tests::after_pool_root_status(&allocator, &root_probe);
        for (slot, storage) in verification_slot_paths(&self.root)? {
            let status = self.heavy_storage_status(&storage)?;
            let occupied = status.held || status.holder_stale;
            used += usize::from(occupied);
            if occupied {
                match read_disk_reservations(&storage) {
                    Some(reservations) => disk_reservations.extend(reservations),
                    None => disk_reservation_error = Some(storage.display().to_string()),
                }
            }
            slots.push(HeavySlotStatus {
                slot: Some(slot),
                status,
            });
        }
        let disk_observation = match disk_reservation_error.as_deref() {
            Some(path) => Err(path),
            None => Ok(disk_reservations.as_slice()),
        };
        let queue =
            published_heavy_queue_with_disk(&self.heavy_pending_dir(), Some(disk_observation))?;
        let admission = if budgets.is_empty() {
            Vec::new()
        } else {
            if let Some(path) = disk_reservation_error {
                return Err(CoordinatorError::Unavailable(format!(
                    "verification disk reservations unavailable at {path}"
                )));
            }
            budgets
                .iter()
                .map(|budget| {
                    let free = fs2::available_space(&budget.path)?;
                    Ok(disk_admission(budget, &disk_reservations, free))
                })
                .collect::<Result<Vec<_>, CoordinatorError>>()?
        };
        Ok((
            HeavyPoolStatus {
                capacity,
                used,
                available: if legacy_occupied {
                    0
                } else {
                    capacity.saturating_sub(used)
                },
                queue,
                slots,
            },
            admission,
        ))
    }

    /// Locate a lease's ticket across the legacy root and numbered slots.
    pub fn heavy_ticket_path_for_lease(
        &self,
        lease_id: &str,
    ) -> Result<Option<PathBuf>, CoordinatorError> {
        let mut paths = vec![self.heavy_ticket_path()];
        paths.extend(
            verification_slot_paths(&self.root)?
                .into_iter()
                .map(|(_, storage)| storage.join("heavy.ticket.json")),
        );
        Ok(paths.into_iter().find(|path| {
            read_ticket(path).is_some_and(|ticket| ticket.lease_id.as_deref() == Some(lease_id))
        }))
    }

    /// Open the default host-wide coordinator root.
    pub fn open_default() -> Result<Self, CoordinatorError> {
        Self::open(coordinator_root())
    }

    /// Open the default verification lane root (Issue #4285). Same
    /// coordinator, different root: canonical verifications serialize among
    /// themselves here and never contend with the model lane.
    pub fn open_default_verification() -> Result<Self, CoordinatorError> {
        Self::open(verification_coordinator_root())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn target_lock_path(&self, key: &TargetKey) -> PathBuf {
        target_lock_path(&self.root, key)
    }

    pub fn target_ticket_path(&self, key: &TargetKey) -> PathBuf {
        target_ticket_path(&self.root, key)
    }

    pub fn target_state_path(&self, key: &TargetKey) -> PathBuf {
        target_state_path(&self.root, key)
    }

    pub fn target_waiters_dir(&self, key: &TargetKey) -> PathBuf {
        target_waiters_dir(&self.root, key)
    }

    pub fn heavy_lock_path(&self) -> PathBuf {
        self.root.join("heavy.lock")
    }

    pub fn heavy_ticket_path(&self) -> PathBuf {
        self.root.join("heavy.ticket.json")
    }

    pub fn heavy_pending_dir(&self) -> PathBuf {
        self.root.join("heavy.pending")
    }

    /// Request the job slot for `key`. Returns [`JobAdmission::Owner`] when
    /// this caller takes the target kernel lock, or [`JobAdmission::Joined`]
    /// when a live owner already holds it. Stale tickets (dead PID, recycled
    /// PID with a different start id, crash before spawn) never block
    /// admission: the kernel lock is the only truth.
    pub fn request_job(
        &self,
        key: &TargetKey,
        priority: JobPriority,
        timeout: Duration,
    ) -> Result<JobAdmission, CoordinatorError> {
        fs::create_dir_all(self.root.join("targets"))?;
        let started = Instant::now();
        let lock_path = self.target_lock_path(key);
        loop {
            let lock_file = open_lock_file(&lock_path)?;
            match fs2::FileExt::try_lock_exclusive(&lock_file) {
                Ok(()) => {
                    let state_path = self.target_state_path(key);
                    let epoch = read_state(&state_path).map(|s| s.epoch).unwrap_or(0) + 1;
                    if self.verification_pool && key.is_verification() {
                        // Sweep while the predecessor's epoch is still readable.
                        // Deferred retries survive; completed/failed work must
                        // not become unmatchable when this job publishes Running.
                        sweep_heavy_queue_entry(&self.heavy_reservation_path(key), now_ms())
                            .map_err(|error| match error {
                                CoordinatorError::Io(error) if is_contended(&error) => {
                                    CoordinatorError::Timeout {
                                        waited_ms: started.elapsed().as_millis() as u64,
                                    }
                                }
                                other => other,
                            })?;
                    }
                    let owner = OwnerIdentity::current();
                    write_json_atomic(
                        &self.target_ticket_path(key),
                        &Ticket::job(key.file_stem(), priority, owner.clone()),
                    )?;
                    write_json_atomic(
                        &state_path,
                        &JobState {
                            schema_version: COORDINATOR_SCHEMA_VERSION,
                            epoch,
                            status: JobStatus::Running,
                            message: None,
                            owner,
                            priority,
                            updated_at_ms: now_ms(),
                        },
                    )?;
                    return Ok(JobAdmission::Owner(TargetJobGuard {
                        root: self.root.clone(),
                        verification_pool: self.verification_pool && key.is_verification(),
                        key: key.clone(),
                        priority,
                        epoch,
                        _lock_file: lock_file,
                        completed: false,
                    }));
                }
                Err(err) if is_contended(&err) => {
                    // A live owner holds the target: join as a waiter. The
                    // owner may release between our probe and the join; the
                    // waiter's wait loop resolves that through the same
                    // kernel-lock probe.
                    let state = read_state(&self.target_state_path(key));
                    let joined_epoch = match &state {
                        Some(s) if s.status == JobStatus::Running => s.epoch,
                        Some(s) => s.epoch + 1,
                        None => 1,
                    };
                    let waiters_dir = self.target_waiters_dir(key);
                    fs::create_dir_all(&waiters_dir)?;
                    let waiter_path = waiters_dir.join(format!("{}.json", uuid::Uuid::new_v4()));
                    let registration = Registration {
                        schema_version: COORDINATOR_SCHEMA_VERSION,
                        owner: OwnerIdentity::current(),
                        attempt_id: None,
                        job_epoch: None,
                        priority,
                        mode: HeavyQueueMode::Exclusive,
                        disk_budgets: None,
                        registered_at_ms: now_ms(),
                        reserved_until_ms: None,
                        reason: None,
                        // A target-job waiter queues for one target's build,
                        // not for the host-wide heavy lease.
                        target: None,
                        queued_at_ms: None,
                        queue_seq: None,
                        position_until_ms: None,
                    };
                    let waiter_file = publish_live_registration(&waiter_path, &registration)?;
                    return Ok(JobAdmission::Joined(JobWaiter {
                        state_path: self.target_state_path(key),
                        lock_path,
                        waiter_path,
                        _waiter_file: waiter_file,
                        key: key.clone(),
                        joined_epoch,
                    }));
                }
                Err(err) => {
                    if started.elapsed() >= timeout {
                        return Err(CoordinatorError::Io(err));
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
            }
        }
    }

    /// True when any live caller with priority strictly higher than `than`
    /// is waiting for the heavy lease (FR-389: background claimants must not
    /// re-acquire while higher-priority tickets remain).
    pub fn pending_higher_priority(&self, than: JobPriority) -> Result<bool, CoordinatorError> {
        waiting_above(&self.heavy_pending_dir(), than)
    }

    /// Snapshot the host-wide heavy lease without joining the queue
    /// (SPEC #3576 US-1). Probing the kernel lock — not the ticket — decides
    /// whether the lock file is taken, so a ticket left behind by a crashed
    /// holder reads as free and is reconciled while the probe owns the lock.
    ///
    /// A locked file is not by itself a live lease: an inherited descriptor
    /// outlives the process it was forked from, and the ticket beside it then
    /// reports a full TTL to every waiter (Issue #4470). So a taken lock is
    /// only reported as `held` while its ticket's holder is still there —
    /// process alive, and no terminal status published for the target it took
    /// the lease for.
    /// Issue #5051: a registration being replaced or probed by another handle
    /// can briefly read as empty or locked. Reread a few times within a
    /// bounded budget instead of reporting the whole lease state unavailable.
    pub fn heavy_lease_status(&self) -> Result<HeavyLeaseStatus, CoordinatorError> {
        let mut delays = HEAVY_STATUS_REREAD_DELAYS.iter();
        loop {
            match self.read_heavy_lease_status() {
                Err(err) if is_transient_read_failure(&err) => {
                    let Some(delay) = delays.next() else {
                        return Err(err);
                    };
                    #[cfg(test)]
                    tests::before_status_retry();
                    std::thread::sleep(*delay);
                }
                result => return result,
            }
        }
    }

    fn read_heavy_lease_status(&self) -> Result<HeavyLeaseStatus, CoordinatorError> {
        if self.verification_pool || self.root.join("slots").is_dir() {
            let pool = self.heavy_pool_status()?;
            let mut status = pool
                .slots
                .iter()
                .find(|slot| slot.status.held)
                .or_else(|| pool.slots.iter().find(|slot| slot.status.holder_stale))
                .map(|slot| slot.status.clone())
                .unwrap_or_default();
            status.pending = pool.queue.len();
            status.queue = pool.queue;
            return Ok(status);
        }
        let queue = published_heavy_queue(&self.heavy_pending_dir())?;
        let mut status = self.heavy_storage_status(&self.root)?;
        status.pending = queue.len();
        status.queue = queue;
        Ok(status)
    }

    fn heavy_storage_status(&self, storage: &Path) -> Result<HeavyLeaseStatus, CoordinatorError> {
        let queue = Vec::new();
        let pending = queue.len();
        let probe = open_lock_file(&storage.join("heavy.lock"))?;
        match fs2::FileExt::try_lock_exclusive(&probe) {
            Ok(()) => {
                reconcile_orphaned_heavy_ticket(storage, &self.root);
                let _ = fs2::FileExt::unlock(&probe);
                return Ok(HeavyLeaseStatus {
                    pending,
                    queue,
                    ..HeavyLeaseStatus::default()
                });
            }
            Err(err) if is_contended(&err) => {}
            Err(err) => return Err(CoordinatorError::Io(err)),
        }
        let Some(ticket) = read_ticket(&storage.join("heavy.ticket.json")) else {
            return Ok(HeavyLeaseStatus {
                held: true,
                pending,
                queue,
                untracked_lease_id: Some(self.untracked_heavy_lease_id(storage)),
                ..HeavyLeaseStatus::default()
            });
        };
        let now = now_ms();
        let holder_kind = HeavyHolderKind::of_target(&ticket.target);
        // Issue #4470: the kernel lock says the file is locked, not that a
        // verification is running. A descriptor forked out of a holder keeps
        // the `flock` alive past its owner, and the ticket left next to it
        // then counts its full TTL down at every waiter. Ask the holder
        // itself: a process that no longer exists, or one that already
        // published a terminal status for the target it took the lease for,
        // is not holding anything.
        let holder_alive = Some(process_is_alive(ticket.owner.pid));
        let holder_job_status = read_state(&target_state_path_for(&self.root, &ticket.target))
            .filter(|state| state.owner == ticket.owner)
            .map(|state| state.status);
        let holder_stale =
            holder_alive == Some(false) || holder_job_status.is_some_and(JobStatus::is_terminal);
        if holder_stale {
            return Ok(HeavyLeaseStatus {
                held: false,
                lease_id: ticket.lease_id,
                target: Some(ticket.target),
                owner: Some(ticket.owner),
                priority: Some(ticket.priority),
                acquired_at_ms: Some(ticket.acquired_at_ms),
                // No live holder means no honest deadline: a TTL remainder
                // here is exactly the number that told waiters to sit still.
                expires_at_ms: None,
                ttl_renewed: ticket.ttl_renewed,
                remaining_ms: None,
                expired: false,
                pending,
                queue,
                holder_kind: Some(holder_kind),
                holder_nice: ticket.holder_nice,
                holder_spawn_host: ticket.holder_spawn_host,
                holder_context: ticket.holder_context,
                remaining_batches: None,
                estimated_remaining_ms: None,
                model_state: None,
                model_load_ms: None,
                holder_alive,
                holder_job_status,
                holder_stale,
                untracked_lease_id: None,
            });
        }
        let remaining_ms = ticket.expires_at_ms.map(|at| at.saturating_sub(now));
        let progress = match holder_kind {
            HeavyHolderKind::Other => None,
            _ => self.read_heavy_progress(storage).filter(|progress| {
                progress.target == ticket.target && progress.updated_at_ms >= ticket.acquired_at_ms
            }),
        };
        let remaining_batches = progress.as_ref().map(HeavyProgress::remaining_batches);
        let estimated_remaining_ms = match holder_kind {
            // Issue #4280 AC-2: once a command has finished its pace prices
            // the rest; before that only the TTL bounds the wait.
            HeavyHolderKind::Verification => progress
                .as_ref()
                .filter(|progress| progress.done > 0)
                .map(|progress| {
                    progress
                        .remaining_batches()
                        .saturating_mul(progress.batch_ms)
                })
                .or(remaining_ms),
            HeavyHolderKind::Index => progress.as_ref().map(|progress| {
                progress
                    .remaining_batches()
                    .saturating_mul(progress.batch_ms)
            }),
            HeavyHolderKind::Other => None,
        };
        Ok(HeavyLeaseStatus {
            held: true,
            lease_id: ticket.lease_id,
            target: Some(ticket.target),
            owner: Some(ticket.owner),
            priority: Some(ticket.priority),
            acquired_at_ms: Some(ticket.acquired_at_ms),
            expires_at_ms: ticket.expires_at_ms,
            ttl_renewed: ticket.ttl_renewed,
            remaining_ms,
            expired: ticket.expires_at_ms.is_some_and(|at| now >= at),
            pending,
            queue,
            holder_kind: Some(holder_kind),
            holder_nice: ticket.holder_nice,
            holder_spawn_host: ticket.holder_spawn_host,
            holder_context: ticket.holder_context,
            remaining_batches,
            estimated_remaining_ms,
            model_state: progress.as_ref().and_then(|progress| {
                progress
                    .model_state
                    .clone()
                    .filter(|state| matches!(state.as_str(), "warming" | "warm"))
            }),
            model_load_ms: progress
                .as_ref()
                .and_then(|progress| progress.model_load_ms),
            holder_alive,
            holder_job_status,
            holder_stale,
            untracked_lease_id: None,
        })
    }

    /// Acquire the host-wide heavy lease for an interactive query encode
    /// (FR-417). `search-multi` loads the same model as a build, so it must
    /// not be an exception to the "at most one model-loaded runner tree"
    /// rule (AS-30).
    ///
    /// Unlike a build, a search owns no target job: there is nothing to
    /// coalesce two concurrent searches into, and each needs its own result.
    /// It therefore takes only the heavy lease, which cannot violate the
    /// target -> heavy lock order because it never takes a target lock.
    ///
    /// Registering as a pending interactive claimant is also what makes a
    /// running background build hand the lease back at its next checkpoint.
    pub fn acquire_interactive_search_heavy(
        &self,
        key: &TargetKey,
        timeout: Duration,
    ) -> Result<HeavyLease, CoordinatorError> {
        acquire_heavy_at(
            &self.root,
            key,
            JobPriority::InteractiveSearch,
            timeout,
            Some(INTERACTIVE_SEARCH_HEAVY_TTL),
            false,
            None,
            None,
        )
    }

    /// True when the interactive exemption is spent, so the next interactive
    /// claimant stands aside for whoever is already queued (FR-418).
    pub fn interactive_burst_exhausted(&self) -> Result<bool, CoordinatorError> {
        Ok(read_interactive_burst(&self.root) >= MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS)
    }

    /// Reservation file for `key` under `heavy.pending/` (Issue #4086). One
    /// per claimant target, so a retry refreshes rather than duplicates it.
    pub fn heavy_reservation_path(&self, key: &TargetKey) -> PathBuf {
        heavy_queue_entry_path(&self.heavy_pending_dir(), &key.file_stem())
    }

    /// Leave a durable pending claim for `key` (Issue #4086 AC-1). Unlike a
    /// live registration it needs no process to stay behind it: background
    /// claimants defer to it until `ttl` lapses or the reserving target is
    /// granted the lease, whichever comes first.
    pub fn reserve_heavy(
        &self,
        key: &TargetKey,
        priority: JobPriority,
        ttl: Duration,
        reason: Option<&str>,
    ) -> Result<HeavyReservation, CoordinatorError> {
        self.reserve_heavy_inner(key, priority, ttl, reason, None)
    }

    pub fn reserve_heavy_for_attempt(
        &self,
        key: &TargetKey,
        priority: JobPriority,
        ttl: Duration,
        reason: Option<&str>,
        attempt: &HeavyAttempt<'_>,
    ) -> Result<HeavyReservation, CoordinatorError> {
        self.reserve_heavy_inner(key, priority, ttl, reason, Some(attempt))
    }

    fn reserve_heavy_inner(
        &self,
        key: &TargetKey,
        priority: JobPriority,
        ttl: Duration,
        reason: Option<&str>,
        attempt: Option<&HeavyAttempt<'_>>,
    ) -> Result<HeavyReservation, CoordinatorError> {
        let expires_at_ms = now_ms().saturating_add(ttl.as_millis() as u64);
        let path = self.heavy_reservation_path(key);
        let _queue_state = lock_heavy_queue_entries(&self.heavy_pending_dir())?;
        check_heavy_attempt_locked(&self.heavy_pending_dir(), &key.file_stem(), attempt)?;
        // Issue #4169: reserving is the same claimant coming back, so it keeps
        // the place its earlier attempt earned rather than rejoining at the
        // back. Reserving never opens a remembered place of its own — that is
        // the enrolling claimant's business — so a reservation with nothing
        // behind it still lapses the moment its own TTL does.
        let mut registration =
            heavy_queue_entry(&self.heavy_pending_dir(), &key.file_stem(), priority)?;
        registration.attempt_id = attempt.map(|attempt| attempt.id.to_string());
        registration.reserved_until_ms = Some(expires_at_ms);
        registration.reason = reason.map(str::to_string).or(registration.reason);
        write_json_atomic(&path, &registration)?;
        Ok(HeavyReservation {
            target: key.file_stem(),
            priority,
            expires_at_ms,
        })
    }

    /// Drop the reservation for `key`. Returns whether one existed.
    pub fn clear_heavy_reservation(&self, key: &TargetKey) -> Result<bool, CoordinatorError> {
        let _queue_state = lock_heavy_queue_entries(&self.heavy_pending_dir())?;
        match fs::remove_file(self.heavy_reservation_path(key)) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(CoordinatorError::Io(err)),
        }
    }

    /// Clear only entries belonging to this exact attempt. A delayed cancel
    /// cannot remove a successor's durable or live registration.
    pub fn clear_heavy_reservation_for_attempt(
        &self,
        key: &TargetKey,
        attempt_id: &str,
    ) -> Result<bool, CoordinatorError> {
        let pending = self.heavy_pending_dir();
        let _queue_state = lock_heavy_queue_entries(&pending)?;
        clear_heavy_attempt_entries(&pending, &key.file_stem(), attempt_id)
    }

    /// Publish (or refresh) the running index job's batch progress
    /// (Issue #4086 AC-4). The Python runner writes the same file directly.
    pub fn write_heavy_progress(&self, progress: &HeavyProgress) -> Result<(), CoordinatorError> {
        write_json_atomic(&self.root.join(HEAVY_PROGRESS_FILE), progress)?;
        Ok(())
    }

    fn read_heavy_progress(&self, storage: &Path) -> Option<HeavyProgress> {
        let raw = fs::read(storage.join(HEAVY_PROGRESS_FILE)).ok()?;
        serde_json::from_slice(&raw).ok()
    }

    /// Every recorded verification lease transition, oldest first
    /// (SPEC #3576 FR-5). Unparsable lines are skipped so one torn append can
    /// never hide the rest of the ledger.
    pub fn lease_events(&self) -> Result<Vec<LeaseEvent>, CoordinatorError> {
        let raw = match fs::read_to_string(self.lease_event_log_path()) {
            Ok(raw) => raw,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(CoordinatorError::Io(err)),
        };
        Ok(raw
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect())
    }

    pub fn lease_event_log_path(&self) -> PathBuf {
        self.root.join(LEASE_EVENT_LOG_NAME)
    }

    fn untracked_heavy_lease_id(&self, storage: &Path) -> String {
        match storage
            .strip_prefix(self.root.join("slots"))
            .ok()
            .and_then(Path::to_str)
        {
            Some(slot) => format!("{UNTRACKED_HEAVY_LEASE_PREFIX}slot-{slot}"),
            None => format!("{UNTRACKED_HEAVY_LEASE_PREFIX}root"),
        }
    }

    fn untracked_heavy_storage(&self, lease_id: &str) -> Option<PathBuf> {
        let slot = lease_id.strip_prefix(UNTRACKED_HEAVY_LEASE_PREFIX)?;
        if slot == "root" {
            return Some(self.root.clone());
        }
        let slot: usize = slot.strip_prefix("slot-")?.parse().ok()?;
        Some(self.root.join("slots").join(slot.to_string()))
    }

    /// Whether `lease_id` still names a held lock that no ticket describes.
    pub fn untracked_heavy_holder_present(&self, lease_id: &str) -> Result<bool, CoordinatorError> {
        let Some(storage) = self.untracked_heavy_storage(lease_id) else {
            return Ok(false);
        };
        if !storage.join("heavy.lock").exists() {
            return Ok(false);
        }
        Ok(self
            .heavy_storage_status(&storage)?
            .untracked_lease_id
            .as_deref()
            == Some(lease_id))
    }

    /// Issue #7630 AC-2: detach a held lock that no ticket describes.
    ///
    /// Without a ticket there is no owner to observe or end, so the lock file
    /// itself is moved aside under the allocator lock: the unknown holder
    /// keeps its descriptor on the old file, and the next claimant locks a
    /// fresh one. Returns `false` when the slot no longer holds an untracked
    /// lock (it settled, or a ticketed holder took it). The release is
    /// recorded in the lease ledger with `reason`.
    pub fn release_untracked_heavy_holder(
        &self,
        lease_id: &str,
        reason: &str,
    ) -> Result<bool, CoordinatorError> {
        let Some(storage) = self.untracked_heavy_storage(lease_id) else {
            return Ok(false);
        };
        let allocator = open_lock_file(&self.root.join(VERIFICATION_ALLOCATOR_LOCK))?;
        fs2::FileExt::lock_exclusive(&allocator)?;
        let result = (|| {
            if !self.untracked_heavy_holder_present(lease_id)? {
                return Ok(false);
            }
            let lock = storage.join("heavy.lock");
            let detached = storage.join(format!("heavy.lock.untracked-{}", now_ms()));
            fs::rename(&lock, &detached)?;
            let _ = fs::remove_file(&detached);
            self.record_lease_reclaimed(
                lease_id,
                "unknown",
                OwnerIdentity::current(),
                &format!(
                    "untracked holder detached by pid {}: {reason}",
                    std::process::id()
                ),
            );
            Ok(true)
        })();
        let _ = fs2::FileExt::unlock(&allocator);
        result
    }

    /// Record that the lease `lease_id`, held by `owner` for `target`, was
    /// reclaimed from outside its holder (Issue #4633 AC-2). `reason` says
    /// who reclaimed it and why; a holder cannot record its own end when it
    /// is terminated, so the reclaimer writes the line.
    pub fn record_lease_reclaimed(
        &self,
        lease_id: &str,
        target: &str,
        owner: OwnerIdentity,
        reason: &str,
    ) {
        let holder_pid = owner.pid;
        append_lease_event(
            &self.root,
            &LeaseEvent {
                schema_version: COORDINATOR_SCHEMA_VERSION,
                at_ms: now_ms(),
                lease_id: lease_id.to_string(),
                kind: LeaseEventKind::Reclaimed,
                target: target.to_string(),
                owner,
                reason: Some(reason.to_string()),
            },
        );
        let record = crate::error_ledger::ErrorRecord::new_host(
            crate::error_ledger::ErrorKind::VerificationLeaseReclaimed,
            reason,
        )
        .with_context(
            [
                ("lease_id".to_string(), lease_id.to_string()),
                ("target".to_string(), target.to_string()),
                ("holder_pid".to_string(), holder_pid.to_string()),
                ("reason".to_string(), reason.to_string()),
            ]
            .into(),
        );
        if let Err(error) = crate::error_ledger::record(record) {
            tracing::warn!(%error, "verification reclaim diagnostic failed");
        }
    }
}

/// Exclusive owner of one target job (kernel target lock held).
pub struct TargetJobGuard {
    root: PathBuf,
    verification_pool: bool,
    key: TargetKey,
    priority: JobPriority,
    epoch: u64,
    _lock_file: File,
    completed: bool,
}

impl TargetJobGuard {
    pub fn key(&self) -> &TargetKey {
        &self.key
    }

    pub fn priority(&self) -> JobPriority {
        self.priority
    }

    /// Transfer only an existing reservation to this owned target generation
    /// before artifact waiting. Arrival, retry grace and expiry are unchanged.
    pub fn inherit_heavy_reservation_for_attempt(
        &self,
        attempt: &HeavyAttempt<'_>,
    ) -> Result<(), CoordinatorError> {
        let dir = self.root.join("heavy.pending");
        let _queue_state = lock_heavy_queue_entries(&dir)?;
        let target = self.key.file_stem();
        check_heavy_attempt_locked(&dir, &target, Some(attempt))?;
        let path = heavy_queue_entry_path(&dir, &target);
        let registration = read_durable_registration(&path).map_err(|error| match error {
            CoordinatorError::Io(error) if is_contended(&error) => {
                CoordinatorError::Timeout { waited_ms: 0 }
            }
            other => other,
        })?;
        if let Some(mut entry) = registration {
            entry.owner = OwnerIdentity::current();
            entry.job_epoch = Some(self.epoch);
            entry.attempt_id = Some(attempt.id.to_string());
            write_json_atomic(&path, &entry)?;
        }
        Ok(())
    }

    /// Acquire the host-wide heavy lease (model-loading runner slot). Only
    /// reachable through an owned target guard, enforcing the fixed lock
    /// order target job -> heavy (FR-392). Non-interactive claimants defer
    /// while live higher-priority claimants are pending (FR-383).
    pub fn acquire_heavy(&self, timeout: Duration) -> Result<HeavyLease, CoordinatorError> {
        self.acquire_heavy_inner(timeout, None)
    }

    /// Acquire the heavy lease with a TTL (SPEC #3576 FR-2). The TTL bounds
    /// how long crash residue can matter; it never interrupts a running
    /// holder, which keeps AC-Y3 (finish the command, then release) true.
    pub fn acquire_heavy_with_ttl(
        &self,
        timeout: Duration,
        ttl: Duration,
    ) -> Result<HeavyLease, CoordinatorError> {
        self.acquire_heavy_inner(timeout, Some(ttl))
    }

    /// Acquire a verification slot after reserving space on one volume.
    pub fn acquire_heavy_with_disk_budget(
        &self,
        timeout: Duration,
        ttl: Duration,
        budget: &VerificationDiskBudget,
    ) -> Result<HeavyLease, CoordinatorError> {
        self.acquire_heavy_with_disk_budgets(timeout, ttl, std::slice::from_ref(budget))
    }

    /// Check and reserve every required volume in the same allocator grant.
    pub fn acquire_heavy_with_disk_budgets(
        &self,
        timeout: Duration,
        ttl: Duration,
        budgets: &[VerificationDiskBudget],
    ) -> Result<HeavyLease, CoordinatorError> {
        self.acquire_heavy_with_disk_budgets_inner(timeout, ttl, budgets, None)
    }

    pub fn acquire_heavy_with_disk_budgets_for_attempt(
        &self,
        timeout: Duration,
        ttl: Duration,
        budgets: &[VerificationDiskBudget],
        attempt: &HeavyAttempt<'_>,
    ) -> Result<HeavyLease, CoordinatorError> {
        self.acquire_heavy_with_disk_budgets_inner(timeout, ttl, budgets, Some(attempt))
    }

    fn acquire_heavy_with_disk_budgets_inner(
        &self,
        timeout: Duration,
        ttl: Duration,
        budgets: &[VerificationDiskBudget],
        attempt: Option<&HeavyAttempt<'_>>,
    ) -> Result<HeavyLease, CoordinatorError> {
        if !self.verification_pool {
            return Err(CoordinatorError::Unavailable(
                "disk budgets require a verification pool".into(),
            ));
        }
        acquire_heavy_at(
            &self.root,
            &self.key,
            self.priority,
            timeout,
            Some(ttl),
            true,
            Some(budgets),
            attempt,
        )
    }

    /// Exclude the whole pool when a command's shared resources are unknown.
    /// The exclusive root lock also fences old binaries while disk floors
    /// are checked and the command runs.
    pub fn acquire_exclusive_heavy_with_disk_budget(
        &self,
        timeout: Duration,
        ttl: Duration,
        budgets: &[VerificationDiskBudget],
    ) -> Result<HeavyLease, CoordinatorError> {
        acquire_heavy_at(
            &self.root,
            &self.key,
            self.priority,
            timeout,
            Some(ttl),
            false,
            Some(budgets),
            None,
        )
    }

    pub fn acquire_exclusive_heavy_with_disk_budget_for_attempt(
        &self,
        timeout: Duration,
        ttl: Duration,
        budgets: &[VerificationDiskBudget],
        attempt: &HeavyAttempt<'_>,
    ) -> Result<HeavyLease, CoordinatorError> {
        acquire_heavy_at(
            &self.root,
            &self.key,
            self.priority,
            timeout,
            Some(ttl),
            false,
            Some(budgets),
            Some(attempt),
        )
    }

    fn acquire_heavy_inner(
        &self,
        timeout: Duration,
        ttl: Option<Duration>,
    ) -> Result<HeavyLease, CoordinatorError> {
        acquire_heavy_at(
            &self.root,
            &self.key,
            self.priority,
            timeout,
            ttl,
            self.verification_pool,
            None,
            None,
        )
    }

    /// Number of live waiters currently joined to this target job. Stale
    /// registrations (crashed waiters) are swept while counting.
    pub fn waiter_count(&self) -> Result<usize, CoordinatorError> {
        let waiters_dir = target_waiters_dir(&self.root, &self.key);
        Ok(sweep_live_registrations(&waiters_dir)?.len())
    }

    /// Publish the shared outcome and release the target job slot.
    pub fn complete(mut self, outcome: JobOutcome) -> Result<(), CoordinatorError> {
        let (status, message) = match outcome {
            JobOutcome::Completed => (JobStatus::Completed, None),
            JobOutcome::Failed { message } => (JobStatus::Failed, Some(message)),
            JobOutcome::OwnerGone => (JobStatus::Abandoned, None),
        };
        self.publish_state(status, message)?;
        let _ = fs::remove_file(target_ticket_path(&self.root, &self.key));
        self.completed = true;
        Ok(())
    }

    fn publish_state(
        &self,
        status: JobStatus,
        message: Option<String>,
    ) -> Result<(), CoordinatorError> {
        write_json_atomic(
            &target_state_path(&self.root, &self.key),
            &JobState {
                schema_version: COORDINATOR_SCHEMA_VERSION,
                epoch: self.epoch,
                status,
                message,
                owner: OwnerIdentity::current(),
                priority: self.priority,
                updated_at_ms: now_ms(),
            },
        )?;
        Ok(())
    }
}

/// Take the host-wide heavy lease for `key` at `priority`.
///
/// Shared by the two kinds of claimant: a build, which reaches it through an
/// owned [`TargetJobGuard`] so the target -> heavy lock order holds, and an
/// interactive search, which owns no build target and takes only this lease
/// (FR-417).
///
/// An interactive claimant is exempt from deferral so a queued background
/// build cannot delay a query encode — but the exemption is bounded
/// ([`MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS`]): once it is spent, the next
/// interactive claimant stands aside for a queued lower-priority claimant, so
/// a busy search session cannot starve a background continuation forever.
#[allow(clippy::too_many_arguments)]
fn acquire_heavy_at(
    root: &Path,
    key: &TargetKey,
    priority: JobPriority,
    timeout: Duration,
    ttl: Option<Duration>,
    shared_pool_request: bool,
    disk_budgets: Option<&[VerificationDiskBudget]>,
    attempt: Option<&HeavyAttempt<'_>>,
) -> Result<HeavyLease, CoordinatorError> {
    // Waiting cannot make a volume larger than its reservation plus floor.
    if let Some(budgets) = disk_budgets {
        for budget in budgets {
            let total = fs2::total_space(&budget.path)?;
            if total
                .checked_sub(budget.floor_bytes)
                .is_none_or(|remaining| remaining < budget.bytes)
            {
                let free = fs2::available_space(&budget.path)?;
                return Err(CoordinatorError::Unavailable(format!(
                    "verification disk admission impossible: volume={} path={} reserve={} floor={} total={} free={}; move the target or TMPDIR to a filesystem with enough capacity",
                    budget.volume,
                    budget.path.display(),
                    budget.bytes,
                    budget.floor_bytes,
                    total,
                    free
                )));
            }
        }
    }
    let pending_dir = root.join("heavy.pending");
    fs::create_dir_all(&pending_dir)?;
    // Preserve the target's FIFO position across deferred attempts (#4169).
    // Enrollment precedes the lock probe so a newcomer cannot skip the queue.
    let target = key.file_stem();
    let mode = if shared_pool_request {
        HeavyQueueMode::Shared
    } else {
        HeavyQueueMode::Exclusive
    };
    let started = Instant::now();
    let (queued_at_ms, queue_seq) = loop {
        match enroll_in_heavy_queue_for_attempt(&pending_dir, &target, priority, mode, attempt) {
            Ok(arrival) => break arrival,
            Err(err)
                if attempt.is_some()
                    && !matches!(&err, CoordinatorError::Io(err) if is_contended(err)) =>
            {
                return Err(err);
            }
            // A temporarily unreadable reservation is not a new arrival.
            Err(_) if started.elapsed() < timeout => std::thread::sleep(POLL_INTERVAL),
            Err(_) => {
                return Err(CoordinatorError::Timeout {
                    waited_ms: started.elapsed().as_millis() as u64,
                });
            }
        }
    };
    let me = QueueRecord {
        target: Some(target.clone()),
        priority,
        mode,
        disk_budgets: disk_budgets.map(<[_]>::to_vec),
        queued_at_ms,
        queue_seq,
        waiting: true,
        present: true,
        attempt_id: attempt.map(|attempt| attempt.id.to_string()),
        job_status: Some(JobStatus::Running),
        bypass_reason: None,
    };
    let pending_path = pending_dir.join(format!("{}.json", uuid::Uuid::new_v4()));
    let registration = Registration {
        schema_version: COORDINATOR_SCHEMA_VERSION,
        owner: OwnerIdentity::current(),
        attempt_id: attempt.map(|attempt| attempt.id.to_string()),
        job_epoch: current_heavy_job_epoch(&pending_dir, &target),
        priority,
        mode,
        disk_budgets: disk_budgets.map(<[_]>::to_vec),
        registered_at_ms: now_ms(),
        reserved_until_ms: None,
        reason: None,
        target: Some(target.clone()),
        queued_at_ms: Some(queued_at_ms),
        queue_seq,
        position_until_ms: None,
    };
    let pending_file = if attempt.is_some() {
        let _queue_state = lock_heavy_queue_entries(&pending_dir)?;
        check_heavy_attempt_locked(&pending_dir, &target, attempt)?;
        publish_live_registration(&pending_path, &registration)?
    } else {
        publish_live_registration(&pending_path, &registration)?
    };
    let cleanup_pending = |file: File, path: &Path| {
        drop(file);
        let _ = fs::remove_file(path);
    };

    // Issue #8112 AC-1: who held the index lease at the first refused probe.
    // One ticket read per blocked acquisition, never one per poll.
    let mut waited_behind: Option<HeavyWaitCause> = None;
    let result = (|| {
        loop {
            if attempt.is_some() {
                let _queue_state = lock_heavy_queue_entries(&pending_dir)?;
                check_heavy_attempt_locked(&pending_dir, &target, attempt)?;
            }
            match try_acquire_heavy_storage(root, &me, shared_pool_request, disk_budgets) {
                Ok(Some(mut locks)) => {
                    // Cancellation may have arrived while probing or creating a
                    // slot. Never publish a grant or consume a successor claim
                    // without rechecking under the reservation writer lock.
                    let _queue_state = lock_heavy_queue_entries(&pending_dir)?;
                    check_heavy_attempt_locked(&pending_dir, &target, attempt)?;
                    let acquired_at_ms = now_ms();
                    if key.is_verification() {
                        // A reused slot starts with this command's progress even
                        // when two acquisitions share the same clock millisecond.
                        let _ = fs::remove_file(locks.storage.join(HEAVY_PROGRESS_FILE));
                    }
                    let ticket = Ticket {
                        schema_version: COORDINATOR_SCHEMA_VERSION,
                        target: target.clone(),
                        priority,
                        owner: OwnerIdentity::current(),
                        acquired_at_ms,
                        lease_id: Some(uuid::Uuid::new_v4().to_string()),
                        expires_at_ms: ttl
                            .map(|ttl| acquired_at_ms.saturating_add(ttl.as_millis() as u64)),
                        ttl_renewed: ttl.map(|_| false),
                        holder_nice: crate::verification_priority::LauncherPriority::current().nice,
                        // Filled in by the holder once it knows: the
                        // coordinator has no opinion about daemons.
                        holder_spawn_host: None,
                        holder_context: None,
                    };
                    let _ = write_json_atomic(&locks.storage.join("heavy.ticket.json"), &ticket);
                    // Consume both the reservation (#4086) and remembered
                    // queue position (#4169) once the claimant gets its turn.
                    if let Some(attempt) = attempt {
                        clear_heavy_attempt_entries(&pending_dir, &target, attempt.id)?;
                    } else {
                        let _ = fs::remove_file(heavy_queue_entry_path(&pending_dir, &target));
                    }
                    record_interactive_burst_grant(root, priority);
                    let lease = HeavyLease {
                        queue_wait_ms: acquired_at_ms.saturating_sub(queued_at_ms),
                        waited_behind,
                        _lock_file: locks.lock_file.take().expect("acquired heavy lock"),
                        _compatibility_file: locks.compatibility_file.take(),
                        root: root.to_path_buf(),
                        ticket_path: locks.storage.join("heavy.ticket.json"),
                        storage: std::mem::take(&mut locks.storage),
                        // Only verification leases keep a ledger: index
                        // jobs run on the hot search path and gain
                        // nothing from an extra append per acquisition.
                        records_events: key.is_verification(),
                        ticket,
                        released: false,
                    };
                    lease.record_event(LeaseEventKind::Acquired, None);
                    drop(locks);
                    return Ok(lease);
                }
                Ok(None) => {
                    if waited_behind.is_none() && !key.is_verification() {
                        waited_behind = Some(HeavyWaitCause::of_ticket(
                            read_ticket(&root.join("heavy.ticket.json")).as_ref(),
                        ));
                        #[cfg(test)]
                        tests::after_first_blocked_probe();
                    }
                }
                Err(err) => {
                    return Err(err);
                }
            }
            if started.elapsed() >= timeout {
                let refreshed = if key.is_verification() {
                    // The live waiter still owns its arrival even if its
                    // durable entry expired while it was polling.
                    let _queue_state = lock_heavy_queue_entries(&pending_dir)?;
                    check_heavy_attempt_locked(&pending_dir, &target, attempt)?;
                    let now = now_ms();
                    let mut entry = registration;
                    entry.registered_at_ms = now;
                    entry.disk_budgets = None;
                    entry.position_until_ms =
                        Some(now.saturating_add(HEAVY_QUEUE_POSITION_TTL.as_millis() as u64));
                    entry.reserved_until_ms =
                        Some(now.saturating_add(VERIFICATION_RESERVATION_TTL.as_millis() as u64));
                    let path = heavy_queue_entry_path(&pending_dir, &target);
                    // A contended reservation may still belong to a live
                    // claimant. Refresh it only after a successful read.
                    read_durable_registration(&path).and_then(|existing| {
                        entry.reason = existing.and_then(|existing| existing.reason);
                        write_json_atomic(&path, &entry).map_err(CoordinatorError::Io)
                    })
                } else {
                    enroll_in_heavy_queue_for_attempt(
                        &pending_dir,
                        &target,
                        priority,
                        mode,
                        attempt,
                    )
                    .map(|_| ())
                };
                match refreshed {
                    Err(CoordinatorError::Io(err)) if is_contended(&err) => {}
                    Err(err) if attempt.is_some() => return Err(err),
                    _ => {}
                }
                return Err(CoordinatorError::Timeout {
                    waited_ms: started.elapsed().as_millis() as u64,
                });
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    })();
    cleanup_pending(pending_file, &pending_path);
    result
}

/// Files owned while a grant is published. Pool grants retain the allocator
/// until their queue entry is consumed, so the next claimant observes the
/// predecessor's completed admission rather than racing its ticket publish.
struct HeavyLockFiles {
    lock_file: Option<File>,
    compatibility_file: Option<File>,
    allocator_file: Option<File>,
    storage: PathBuf,
}

impl Drop for HeavyLockFiles {
    fn drop(&mut self) {
        // A cancelled/failed grant never reaches HeavyLease::drop. Explicitly
        // unlock before closing, even if a process spawn retained an alias.
        for file in [
            self.lock_file.as_ref(),
            self.compatibility_file.as_ref(),
            self.allocator_file.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            let _ = fs2::FileExt::unlock(file);
        }
    }
}

fn heavy_claim_must_defer(root: &Path, me: &QueueRecord) -> bool {
    let queued = heavy_queue(&root.join("heavy.pending"));
    // Pool membership differs from this command's shared/exclusive mode.
    // Legacy and model lanes retain their original FIFO behavior.
    let verification_pool = read_verification_capacity(root).is_ok();
    let now = now_ms();
    let burst_spent = read_interactive_burst(root) >= MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS;
    // An incomplete scan cannot establish that it is this claimant's turn.
    queued.as_ref().map_or(true, |queued| {
        queued.iter().any(|other| {
            if other.target == me.target {
                return false;
            }
            if burst_spent {
                if me.priority == JobPriority::InteractiveSearch
                    && other.priority > JobPriority::InteractiveSearch
                {
                    // A live waiter blocked by an absent reservation cannot use
                    // the free slot; it must not stall interactive search too.
                    return other.present
                        && !queued.iter().any(|ahead| {
                            ahead.target != other.target
                                && ahead.priority > JobPriority::InteractiveSearch
                                && ahead.blocks(other)
                        });
                }
                if me.priority != JobPriority::InteractiveSearch
                    && other.priority == JobPriority::InteractiveSearch
                {
                    return false;
                }
            }
            other.blocks(me) && !(verification_pool && other.permits_shared_backfill(me, now))
        })
    })
}

fn read_verification_capacity(root: &Path) -> Result<usize, CoordinatorError> {
    let raw = fs::read(root.join(VERIFICATION_CAPACITY_FILE))?;
    let projection: VerificationCapacity = serde_json::from_slice(&raw).map_err(|err| {
        CoordinatorError::Unavailable(format!("invalid verification capacity: {err}"))
    })?;
    if projection.schema_version != COORDINATOR_SCHEMA_VERSION || projection.capacity == 0 {
        return Err(CoordinatorError::Unavailable(
            "invalid verification capacity".into(),
        ));
    }
    Ok(projection.capacity)
}

fn verification_slot_paths(root: &Path) -> Result<Vec<(usize, PathBuf)>, CoordinatorError> {
    let entries = match fs::read_dir(root.join("slots")) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        if let Some(slot) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        {
            if entry.file_type()?.is_dir() {
                paths.push((slot, entry.path()));
            }
        }
    }
    paths.sort_by_key(|(slot, _)| *slot);
    Ok(paths)
}

fn try_acquire_heavy_storage(
    root: &Path,
    me: &QueueRecord,
    verification_pool: bool,
    disk_budgets: Option<&[VerificationDiskBudget]>,
) -> Result<Option<HeavyLockFiles>, CoordinatorError> {
    let allocator_file = if verification_pool {
        let file = open_lock_file(&root.join(VERIFICATION_ALLOCATOR_LOCK))?;
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => Some(file),
            Err(err) if is_contended(&err) => return Ok(None),
            Err(err) => return Err(err.into()),
        }
    } else {
        None
    };
    if verification_pool && heavy_claim_must_defer(root, me) {
        return Ok(None);
    }
    let root_file = open_lock_file(&root.join("heavy.lock"))?;
    if !verification_pool {
        return match fs2::FileExt::try_lock_exclusive(&root_file) {
            Ok(()) => {
                // A busy exclusive slot cannot grant anyone a turn. Inspect
                // the queue only once it is free, avoiding a full registration
                // scan on every poll by every waiting search. Enrollment has
                // already happened, and the existing fairness rules still run
                // under the physical lock before publishing any grant.
                if heavy_claim_must_defer(root, me) {
                    return Ok(None);
                }
                reconcile_orphaned_heavy_ticket(root, root);
                if let Some(budgets) = disk_budgets {
                    if !disk_budgets_fit(budgets, &[])? {
                        return Ok(None);
                    }
                }
                publish_disk_reservations(root, disk_budgets)?;
                Ok(Some(HeavyLockFiles {
                    lock_file: Some(root_file),
                    compatibility_file: None,
                    allocator_file: None,
                    storage: root.to_path_buf(),
                }))
            }
            Err(err) if is_contended(&err) => Ok(None),
            Err(err) => Err(err.into()),
        };
    }
    // Only the exclusive root probe may reconcile a legacy ticket. Every
    // admitted pool holder then keeps a shared root lock so an old binary
    // can never overlap any of the new slots.
    match fs2::FileExt::try_lock_exclusive(&root_file) {
        Ok(()) => {
            reconcile_orphaned_heavy_ticket(root, root);
            fs2::FileExt::unlock(&root_file)?;
        }
        Err(err) if is_contended(&err) => {}
        Err(err) => return Err(err.into()),
    }
    match fs2::FileExt::try_lock_shared(&root_file) {
        Ok(()) => {}
        Err(err) if is_contended(&err) => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    let capacity = read_verification_capacity(root)?;
    let mut used = 0;
    let mut reservations = Vec::new();
    let mut candidate = None;
    let paths = verification_slot_paths(root)?;
    for (slot, storage) in &paths {
        let file = open_lock_file(&storage.join("heavy.lock"))?;
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                if *slot < capacity && candidate.is_none() {
                    candidate = Some((storage.clone(), file));
                }
            }
            Err(err) if is_contended(&err) => {
                used += 1;
                if disk_budgets.is_some() {
                    let slot_reservations = read_disk_reservations(storage);
                    let Some(slot_reservations) = slot_reservations else {
                        return Ok(None);
                    };
                    reservations.extend(slot_reservations);
                }
            }
            Err(err) => return Err(err.into()),
        }
    }
    // Slots outside a lowered limit remain counted until their holders exit.
    if used >= capacity {
        return Ok(None);
    }
    if let Some(budgets) = disk_budgets {
        if !disk_budgets_fit(budgets, &reservations)? {
            return Ok(None);
        }
    }
    let (storage, lock_file) = match candidate {
        Some(candidate) => candidate,
        None => {
            let slot = (0..capacity)
                .find(|slot| !paths.iter().any(|(existing, _)| existing == slot))
                .ok_or_else(|| CoordinatorError::Unavailable("no free verification slot".into()))?;
            let storage = root.join("slots").join(slot.to_string());
            fs::create_dir_all(&storage)?;
            let file = open_lock_file(&storage.join("heavy.lock"))?;
            #[cfg(test)]
            tests::after_new_slot_created(&storage, &file, &root_file);
            match fs2::FileExt::try_lock_exclusive(&file) {
                Ok(()) => {}
                Err(err) if is_contended(&err) => return Ok(None),
                Err(err) => return Err(err.into()),
            }
            (storage, file)
        }
    };
    reconcile_orphaned_heavy_ticket(&storage, root);
    publish_disk_reservations(&storage, disk_budgets)?;
    Ok(Some(HeavyLockFiles {
        lock_file: Some(lock_file),
        compatibility_file: Some(root_file),
        allocator_file,
        storage,
    }))
}

fn disk_budgets_fit(
    budgets: &[VerificationDiskBudget],
    reservations: &[DiskReservation],
) -> Result<bool, CoordinatorError> {
    for budget in budgets {
        let available = fs2::available_space(&budget.path)?;
        if disk_admission(budget, reservations, available).blocked {
            return Ok(false);
        }
    }
    Ok(true)
}

fn read_disk_reservations(storage: &Path) -> Option<Vec<DiskReservation>> {
    fs::read(storage.join(HEAVY_DISK_FILE))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
}

fn disk_admission(
    budget: &VerificationDiskBudget,
    reservations: &[DiskReservation],
    free_bytes: u64,
) -> VerificationDiskAdmission {
    let reserved_bytes = reservations
        .iter()
        .filter(|reservation| reservation.volume == budget.volume)
        .fold(0_u64, |bytes, reservation| {
            bytes.saturating_add(reservation.bytes)
        });
    let required_bytes =
        u128::from(reserved_bytes) + u128::from(budget.bytes) + u128::from(budget.floor_bytes);
    let shortfall_bytes = required_bytes.saturating_sub(u128::from(free_bytes));
    VerificationDiskAdmission {
        volume: budget.volume.clone(),
        path: budget.path.clone(),
        free_bytes,
        reserved_bytes,
        reserve_bytes: budget.bytes,
        floor_bytes: budget.floor_bytes,
        required_bytes,
        shortfall_bytes,
        blocked: shortfall_bytes > 0,
    }
}

fn publish_disk_reservations(
    storage: &Path,
    budgets: Option<&[VerificationDiskBudget]>,
) -> Result<(), CoordinatorError> {
    if let Some(budgets) = budgets {
        let reservations: Vec<_> = budgets
            .iter()
            .map(|budget| DiskReservation {
                volume: budget.volume.clone(),
                bytes: budget.bytes,
            })
            .collect();
        write_json_atomic(&storage.join(HEAVY_DISK_FILE), &reservations)?;
    } else {
        let _ = fs::remove_file(storage.join(HEAVY_DISK_FILE));
    }
    Ok(())
}

/// Consecutive interactive heavy grants since the last non-interactive one.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct InteractiveBurst {
    schema_version: u32,
    consecutive_grants: u32,
    updated_at_ms: u64,
}

fn read_interactive_burst(root: &Path) -> u32 {
    fs::read(root.join(INTERACTIVE_BURST_FILE))
        .ok()
        .and_then(|raw| serde_json::from_slice::<InteractiveBurst>(&raw).ok())
        .map(|burst| burst.consecutive_grants)
        .unwrap_or(0)
}

/// Best effort: the burst budget is a fairness heuristic, so a write failure
/// must never fail an acquisition that already holds the kernel lock.
fn record_interactive_burst_grant(root: &Path, priority: JobPriority) {
    let consecutive_grants = if priority == JobPriority::InteractiveSearch {
        read_interactive_burst(root).saturating_add(1)
    } else {
        0
    };
    let _ = write_json_atomic(
        &root.join(INTERACTIVE_BURST_FILE),
        &InteractiveBurst {
            schema_version: COORDINATOR_SCHEMA_VERSION,
            consecutive_grants,
            updated_at_ms: now_ms(),
        },
    );
}

impl Drop for TargetJobGuard {
    fn drop(&mut self) {
        if !self.completed {
            let _ = self.publish_state(JobStatus::Abandoned, None);
            let _ = fs::remove_file(target_ticket_path(&self.root, &self.key));
        }
        // Kernel target lock releases when `_lock_file` drops.
    }
}

/// Host-wide heavy lease. Dropping releases the kernel heavy lock, so a
/// crashed or killed holder never blocks the next claimant regardless of TTL
/// (T-IDX-383 / SPEC #3576 T-006).
pub struct HeavyLease {
    queue_wait_ms: u64,
    waited_behind: Option<HeavyWaitCause>,
    _lock_file: File,
    _compatibility_file: Option<File>,
    root: PathBuf,
    storage: PathBuf,
    ticket_path: PathBuf,
    ticket: Ticket,
    records_events: bool,
    released: bool,
}

impl HeavyLease {
    /// Time since this target first enrolled, including deferred retries.
    pub fn queue_wait_ms(&self) -> u64 {
        self.queue_wait_ms
    }

    /// The holder this index claimant found at its first refused probe
    /// (Issue #8112 AC-1); `None` when the lease was granted without waiting.
    pub fn waited_behind(&self) -> Option<HeavyWaitCause> {
        self.waited_behind
    }

    /// Lease identity carried in the ticket and in every recorded event.
    pub fn id(&self) -> &str {
        self.ticket.lease_id.as_deref().unwrap_or_default()
    }

    pub fn target(&self) -> &str {
        &self.ticket.target
    }

    /// The published diagnostic ticket.
    pub fn ticket(&self) -> &Ticket {
        &self.ticket
    }

    /// Publish where this holder launches its verification commands from
    /// (Issue #4409 AC-4).
    ///
    /// Set by the holder rather than at acquisition because the coordinator
    /// has no notion of daemons or process trees, and a lease is taken by
    /// index jobs too. A failed rewrite is not fatal: the ticket is
    /// diagnostics, and losing a diagnostic field must not cost a lease that
    /// was legitimately granted.
    pub fn record_spawn_host(&mut self, spawn_host: impl Into<String>) {
        self.ticket.holder_spawn_host = Some(spawn_host.into());
        let _ = write_json_atomic(&self.ticket_path, &self.ticket);
    }

    /// Publish exact runner arguments on this lease's existing diagnostic
    /// ticket. Like `record_spawn_host`, a failed write does not cost the
    /// legitimately acquired kernel lease, and its identity stays unchanged.
    pub fn record_runner_context(&mut self, project_root: &Path, action: &str, qos: &str) {
        self.ticket.holder_context = Some(HeavyHolderContext {
            project_root: project_root.to_path_buf(),
            action: action.to_string(),
            qos: qos.to_string(),
            session_id: crate::env::var("GWT_SESSION_ID")
                .ok()
                .filter(|session| !session.is_empty()),
            artifact_lock: None,
        });
        let _ = write_json_atomic(&self.ticket_path, &self.ticket);
    }

    pub fn record_artifact_lock(&mut self, lock: &Path) {
        if let Some(context) = &mut self.ticket.holder_context {
            context.artifact_lock = Some(lock.to_path_buf());
            let _ = write_json_atomic(&self.ticket_path, &self.ticket);
        }
    }

    pub fn acquired_at_ms(&self) -> u64 {
        self.ticket.acquired_at_ms
    }

    pub fn expires_at_ms(&self) -> Option<u64> {
        self.ticket.expires_at_ms
    }

    /// Time left before the TTL lapses, saturating at zero. `None` for leases
    /// taken without a TTL.
    pub fn remaining(&self) -> Option<Duration> {
        self.ticket
            .expires_at_ms
            .map(|at| Duration::from_millis(at.saturating_sub(now_ms())))
    }

    pub fn is_expired(&self) -> bool {
        self.ticket.expires_at_ms.is_some_and(|at| now_ms() >= at)
    }

    /// Record once per exceeded deadline, before renewal can hide it. Unknown
    /// CPU or queue observations stay unknown rather than becoming zero.
    pub fn record_ttl_overrun(&self, holder_cpu_percent: Option<f64>) {
        if !self.records_events || !self.is_expired() {
            return;
        }
        let pending = published_heavy_queue(&self.root.join("heavy.pending"))
            .ok()
            .map(|queue| queue.len());
        if let Some(deadline) = self.expires_at_ms() {
            record_ttl_overrun(
                self.id(),
                deadline,
                self.target(),
                &self.ticket.owner,
                self.ticket.holder_context.as_ref(),
                holder_cpu_percent,
                pending,
            );
        }
    }

    /// Publish this holder's progress, `done` of `total` units finished at
    /// `unit_ms` each (Issue #4280 AC-2). A `verify.run` holder reports its
    /// command matrix this way, so a refused claimant sees how many commands
    /// are left and a paced estimate instead of only the TTL remainder.
    pub fn publish_progress(
        &self,
        done: u64,
        total: u64,
        unit_ms: u64,
    ) -> Result<(), CoordinatorError> {
        write_json_atomic(
            &self.storage.join(HEAVY_PROGRESS_FILE),
            &HeavyProgress {
                target: self.ticket.target.clone(),
                done,
                total,
                batch_size: 1,
                batch_ms: unit_ms,
                updated_at_ms: now_ms(),
                model_state: None,
                model_load_ms: None,
            },
        )?;
        Ok(())
    }

    /// Push the TTL deadline out by `ttl` from now (FR-2). The republished
    /// ticket is what other processes read through
    /// [`IndexCoordinator::heavy_lease_status`].
    pub fn extend(&mut self, ttl: Duration) -> Result<(), CoordinatorError> {
        self.extend_until(now_ms().saturating_add(ttl.as_millis() as u64))
    }

    /// Move the TTL deadline to an absolute epoch-millisecond instant. The
    /// holder is the only writer of its own ticket, so out-of-process extend
    /// requests are applied through this method rather than by rewriting the
    /// ticket behind the holder's back.
    pub fn extend_until(&mut self, expires_at_ms: u64) -> Result<(), CoordinatorError> {
        self.ticket.expires_at_ms = Some(expires_at_ms);
        self.ticket.ttl_renewed = Some(true);
        write_json_atomic(&self.ticket_path, &self.ticket)?;
        self.record_event(LeaseEventKind::Extended, None);
        Ok(())
    }

    /// Hold this lease for as long as `job_running` stays true, handing it
    /// back early when the TTL lapses or a strictly higher-priority claimant
    /// queues behind it (Issue #4140).
    ///
    /// `acquire_heavy_inner`'s priority check only runs *before* the lock is
    /// taken, so a holder that parks on a long child process is invisible to
    /// it — that is how a background index job kept heavy verification out for
    /// half an hour. This is the holding-side half of the same rule, and it
    /// mirrors the cooperative `BuildStep::Yielded` loop that in-process index
    /// builds already use.
    ///
    /// The lease is always released by the time this returns: `None` means the
    /// job finished first, `Some(reason)` means the job is still running
    /// without the lease. Nothing here interrupts the job — AC-Y3 (finish the
    /// command, then release) stays true, and yielding only gives up the
    /// exclusion, not the work.
    pub fn hold_while(
        self,
        poll: Duration,
        job_running: impl Fn() -> bool,
    ) -> Option<HeavyYieldReason> {
        let pending_dir = self.root.join("heavy.pending");
        let priority = self.ticket.priority;
        loop {
            if !job_running() {
                return None;
            }
            if self.is_expired() {
                return Some(HeavyYieldReason::CapReached);
            }
            if waiting_above(&pending_dir, priority).unwrap_or(false) {
                return Some(HeavyYieldReason::Preempted);
            }
            std::thread::sleep(poll);
        }
    }

    /// Release the lease explicitly, recording whether it ran past its TTL.
    /// Dropping does the same thing; this form surfaces I/O errors.
    pub fn release(mut self) -> Result<(), CoordinatorError> {
        self.settle();
        Ok(())
    }

    fn settle(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if self.is_expired() {
            self.record_ttl_overrun(None);
            self.record_event(LeaseEventKind::Expired, Some("ttl elapsed"));
        } else {
            self.record_event(LeaseEventKind::Released, None);
        }
        let _ = fs::remove_file(&self.ticket_path);
        let _ = fs::remove_file(self.storage.join(HEAVY_DISK_FILE));
    }

    fn record_event(&self, kind: LeaseEventKind, reason: Option<&str>) {
        if !self.records_events {
            return;
        }
        append_lease_event(
            &self.root,
            &LeaseEvent {
                schema_version: COORDINATOR_SCHEMA_VERSION,
                at_ms: now_ms(),
                lease_id: self.id().to_string(),
                kind,
                target: self.ticket.target.clone(),
                owner: self.ticket.owner.clone(),
                reason: reason.map(str::to_string),
            },
        );
    }
}

impl Drop for HeavyLease {
    fn drop(&mut self) {
        self.settle();
        // Close alone can leave a forked/duplicated handle holding the lock.
        // Retire our slot before its legacy compatibility barrier, while other
        // holders and successors keep their independently opened locks.
        let _ = fs2::FileExt::unlock(&self._lock_file);
        if let Some(file) = &self._compatibility_file {
            let _ = fs2::FileExt::unlock(file);
        }
    }
}

/// Waiter joined to another owner's target job. Dropping deregisters the
/// waiter; the shared job keeps running while other waiters remain (AS-8).
pub struct JobWaiter {
    state_path: PathBuf,
    lock_path: PathBuf,
    waiter_path: PathBuf,
    _waiter_file: File,
    key: TargetKey,
    joined_epoch: u64,
}

impl JobWaiter {
    pub fn key(&self) -> &TargetKey {
        &self.key
    }

    /// Wait for the shared outcome: `Completed` / `Failed` published by the
    /// owner, or `OwnerGone` when the owner vanished without publishing.
    pub fn wait(self, timeout: Duration) -> Result<JobOutcome, CoordinatorError> {
        let started = Instant::now();
        loop {
            if let Some(outcome) = self.published_outcome() {
                return Ok(outcome);
            }
            // Kernel-lock probe: if the target lock is free the owner either
            // finished (state re-read resolves it) or died without
            // publishing.
            let probe = open_lock_file(&self.lock_path)?;
            if fs2::FileExt::try_lock_exclusive(&probe).is_ok() {
                let outcome = self.published_outcome().unwrap_or(JobOutcome::OwnerGone);
                drop(probe);
                return Ok(outcome);
            }
            if started.elapsed() >= timeout {
                return Err(CoordinatorError::Timeout {
                    waited_ms: started.elapsed().as_millis() as u64,
                });
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    fn published_outcome(&self) -> Option<JobOutcome> {
        let state = read_state(&self.state_path)?;
        if state.epoch < self.joined_epoch {
            return None;
        }
        match state.status {
            JobStatus::Running => None,
            JobStatus::Completed => Some(JobOutcome::Completed),
            JobStatus::Failed => Some(JobOutcome::Failed {
                message: state.message.unwrap_or_default(),
            }),
            JobStatus::Abandoned => Some(JobOutcome::OwnerGone),
        }
    }
}

impl Drop for JobWaiter {
    fn drop(&mut self) {
        // Shared lock releases when `_waiter_file` drops; remove the
        // registration so owners stop counting this caller.
        let _ = fs::remove_file(&self.waiter_path);
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn target_lock_path(root: &Path, key: &TargetKey) -> PathBuf {
    root.join("targets")
        .join(format!("{}.lock", key.file_stem()))
}

fn target_ticket_path(root: &Path, key: &TargetKey) -> PathBuf {
    root.join("targets")
        .join(format!("{}.ticket.json", key.file_stem()))
}

fn target_state_path(root: &Path, key: &TargetKey) -> PathBuf {
    target_state_path_for(root, &key.file_stem())
}

/// The state path of a target named by its file stem. A heavy ticket carries
/// the stem rather than the key it was built from, so reading the holder's
/// own published status needs this form (Issue #4470).
fn target_state_path_for(root: &Path, stem: &str) -> PathBuf {
    root.join("targets").join(format!("{stem}.state.json"))
}

/// Whether `pid` still names a process on this host.
///
/// Diagnostics only, exactly like [`OwnerIdentity`]: a recycled PID reads as
/// alive, which keeps the answer on the safe side — residue is only ever
/// declared when the process is definitely gone.
fn process_is_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        if pid == 0 {
            return false;
        }
        // Signal 0 performs the existence and permission checks without
        // delivering anything. `EPERM` means the process exists under
        // another user.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: OpenProcess returns a new owned handle for the exact PID.
        let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return false;
        };
        let mut code = 0u32;
        // SAFETY: `handle` is open and `code` outlives the call.
        let alive = unsafe { GetExitCodeProcess(handle, &mut code) }.is_ok()
            && code == STILL_ACTIVE.0 as u32;
        // SAFETY: the handle was opened above and is not used afterwards.
        let _ = unsafe { CloseHandle(handle) };
        alive
    }
}

fn target_waiters_dir(root: &Path, key: &TargetKey) -> PathBuf {
    root.join("targets")
        .join(format!("{}.waiters", key.file_stem()))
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

/// Rereads after an empty/torn payload or a lock held by another handle
/// (Windows os error 33). Three reads in total, well under one second.
const HEAVY_STATUS_REREAD_DELAYS: [Duration; 2] =
    [Duration::from_millis(150), Duration::from_millis(300)];

fn is_transient_read_failure(err: &CoordinatorError) -> bool {
    match err {
        CoordinatorError::Io(err) => {
            is_contended(err)
                || matches!(
                    err.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                )
        }
        _ => false,
    }
}

fn is_contended(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::WouldBlock
        || err.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

fn io_invalid(err: serde_json::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, err)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Atomic JSON publish: write a sibling temp file, then rename over the
/// destination so readers never observe a torn payload.
fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "state".to_string()),
        std::process::id()
    ));
    let payload = serde_json::to_vec(value).map_err(io_invalid)?;
    fs::write(&tmp, payload)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn read_state(path: &Path) -> Option<JobState> {
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn read_ticket(path: &Path) -> Option<Ticket> {
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// The caller must own `heavy.lock` exclusively. A remaining ticket then
/// describes an unsettled former holder, regardless of PID or TTL. Keeping
/// the lock through ledger append and removal prevents status/acquire races
/// from deleting a successor's ticket.
fn reconcile_orphaned_heavy_ticket(storage: &Path, root: &Path) {
    let path = storage.join("heavy.ticket.json");
    if let Some(ticket) = read_ticket(&path) {
        if let Some(lease_id) = ticket
            .lease_id
            .as_ref()
            .filter(|_| HeavyHolderKind::of_target(&ticket.target) == HeavyHolderKind::Verification)
        {
            // Settlement may have appended its event before the process died
            // or ticket removal failed. Do not record that transition twice.
            let already_settled = fs::read_to_string(root.join(LEASE_EVENT_LOG_NAME))
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<LeaseEvent>(line).ok())
                .any(|event| {
                    event.lease_id == *lease_id
                        && matches!(
                            event.kind,
                            LeaseEventKind::Released | LeaseEventKind::Expired
                        )
                });
            if !already_settled {
                append_lease_event(
                    root,
                    &LeaseEvent {
                        schema_version: COORDINATOR_SCHEMA_VERSION,
                        at_ms: now_ms(),
                        lease_id: lease_id.clone(),
                        kind: LeaseEventKind::Released,
                        target: ticket.target,
                        owner: ticket.owner,
                        reason: Some("holder lock released without settlement".to_string()),
                    },
                );
            }
        }
    }
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(storage.join(HEAVY_DISK_FILE));
}

/// Append one lease transition to `lease-events.jsonl` under an exclusive
/// kernel lock so concurrent holders never interleave a line. Recording is
/// diagnostics: a failure here must not fail the lease operation itself.
fn append_lease_event(root: &Path, event: &LeaseEvent) {
    let Ok(mut line) = serde_json::to_vec(event) else {
        return;
    };
    line.push(b'\n');
    // `read(true)` is not for reading: Windows `LockFileEx` refuses a handle
    // that only carries `FILE_APPEND_DATA` (ERROR_ACCESS_DENIED), so an
    // append-only ledger never recorded a single line there (Issue #4105).
    let Ok(file) = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(root.join(LEASE_EVENT_LOG_NAME))
    else {
        return;
    };
    if fs2::FileExt::lock_exclusive(&file).is_err() {
        return;
    }
    let mut handle = &file;
    let _ = handle.write_all(&line);
    let _ = handle.flush();
    let _ = fs2::FileExt::unlock(&file);
}

fn record_ttl_overrun(
    lease_id: &str,
    deadline: u64,
    target: &str,
    owner: &OwnerIdentity,
    holder_context: Option<&HeavyHolderContext>,
    holder_cpu_percent: Option<f64>,
    pending: Option<usize>,
) {
    use crate::error_ledger::{self, ErrorKind, ErrorRecord, ErrorTarget};

    let message = "verification lease exceeded its TTL";
    let mut record = if let Some(context) = holder_context {
        ErrorRecord::new(
            ErrorKind::VerificationLeaseExpired,
            message,
            ErrorTarget {
                project_root: Some(context.project_root.display().to_string()),
                ..Default::default()
            },
        )
    } else {
        ErrorRecord::new_host(ErrorKind::VerificationLeaseExpired, message)
    }
    .with_context(
        [
            ("lease_id".to_string(), lease_id.to_string()),
            ("target".to_string(), target.to_string()),
            ("holder_pid".to_string(), owner.pid.to_string()),
            ("expires_at_ms".to_string(), deadline.to_string()),
            ("ttl_overrun_count".to_string(), "1".to_string()),
            (
                "holder_cpu_percent".to_string(),
                holder_cpu_percent.map_or_else(|| "unavailable".to_string(), |cpu| cpu.to_string()),
            ),
            (
                "pending".to_string(),
                pending.map_or_else(|| "unavailable".to_string(), |count| count.to_string()),
            ),
            (
                "queue_len".to_string(),
                pending.map_or_else(|| "unavailable".to_string(), |count| count.to_string()),
            ),
        ]
        .into(),
    );
    record.id = format!("verification-lease-expired:{lease_id}:{deadline}");
    if let Err(error) = error_ledger::record_once(record) {
        tracing::warn!(%error, "verification expiry diagnostic failed");
    }
}

/// Path of a target's heavy queue entry: one file per claimant target, so a
/// retry refreshes the same place instead of adding another one.
fn heavy_queue_entry_path(dir: &Path, target: &str) -> PathBuf {
    dir.join(format!("{RESERVATION_PREFIX}{target}.json"))
}

/// Hand out an arrival: the millisecond it happened and the number that orders
/// it (Issue #4210).
///
/// A millisecond is not an order. Two claimants that join inside the same one
/// compare equal on `queued_at_ms`, and the tie then falls through to the
/// target name — so whichever name sorted earlier took a lease the other one
/// had already queued for, however much earlier that one actually arrived.
/// The number is drawn under an exclusive lock, and the timestamp is read
/// inside that same critical section, so "joined first" ranks first no matter
/// how coarse the clock is or how close together two claimants land.
///
/// A host that cannot reach the counter still gets a timestamp. An arrival
/// nobody could number orders exactly as it did before this existed, which is
/// worse than a number and far better than refusing to queue at all.
fn allocate_queue_arrival(dir: &Path) -> (u64, Option<u64>) {
    let path = dir.join(HEAVY_QUEUE_SEQUENCE_FILE);
    let Ok(file) = open_lock_file(&path) else {
        return (now_ms(), None);
    };
    if fs2::FileExt::lock_exclusive(&file).is_err() {
        return (now_ms(), None);
    }
    let mut handle = &file;
    let mut raw = String::new();
    let arrival = handle
        .read_to_string(&mut raw)
        .ok()
        .and_then(|_| raw.trim().parse::<u64>().ok())
        .unwrap_or(0)
        .saturating_add(1);
    // Read the clock while the counter is still held, so the two halves of an
    // arrival can never disagree about who came first.
    let stamped_at_ms = now_ms();
    let rendered = arrival.to_string();
    let stored = handle
        .seek(SeekFrom::Start(0))
        .and_then(|_| handle.write_all(rendered.as_bytes()))
        .and_then(|()| file.set_len(rendered.len() as u64))
        .and_then(|()| handle.flush())
        .is_ok();
    let _ = fs2::FileExt::unlock(&file);
    // A number the counter did not keep would be handed out twice, so an
    // unwritten counter answers with no number rather than a duplicate one.
    (stamped_at_ms, stored.then_some(arrival))
}

fn current_heavy_job_epoch(dir: &Path, target: &str) -> Option<u64> {
    read_state(&target_state_path_for(dir.parent()?, target))
        .filter(|state| {
            state.owner == OwnerIdentity::current() && state.status == JobStatus::Running
        })
        .map(|state| state.epoch)
}

fn matching_heavy_job_state(dir: &Path, registration: &Registration) -> Option<JobState> {
    let target = registration.target.as_deref()?;
    let epoch = registration.job_epoch?;
    read_state(&target_state_path_for(dir.parent()?, target))
        .filter(|state| state.owner == registration.owner && state.epoch == epoch)
}

fn heavy_registration_finished(dir: &Path, registration: &Registration) -> bool {
    matching_heavy_job_state(dir, registration)
        .is_some_and(|state| state.status.is_terminal() && !state.admission_deferred())
}

/// The caller owns queue-state.lock. The cancellation callback must not take
/// a trusted write lease or mutate coordinator state itself.
fn check_heavy_attempt_locked(
    dir: &Path,
    target: &str,
    attempt: Option<&HeavyAttempt<'_>>,
) -> Result<(), CoordinatorError> {
    let Some(attempt) = attempt else {
        return Ok(());
    };
    if (attempt.check_cancelled)()? {
        clear_heavy_attempt_entries(dir, target, attempt.id)?;
        return Err(CoordinatorError::Cancelled {
            attempt_id: attempt.id.to_string(),
        });
    }
    Ok(())
}

/// The caller owns queue-state.lock. Durable unlink failures are surfaced;
/// live entries are best effort because Windows may forbid unlink while the
/// polling owner still has its shared liveness lock. That owner clears its
/// own entry when the cooperative cancellation check ends its wait.
fn clear_heavy_attempt_entries(
    dir: &Path,
    target: &str,
    attempt_id: &str,
) -> Result<bool, CoordinatorError> {
    let durable = heavy_queue_entry_path(dir, target);
    let matches = |entry: &Registration| {
        entry.target.as_deref() == Some(target) && entry.attempt_id.as_deref() == Some(attempt_id)
    };
    let mut cleared = false;
    if read_durable_registration(&durable)?
        .as_ref()
        .is_some_and(matches)
    {
        fs::remove_file(&durable)?;
        cleared = true;
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path == durable || path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        if read_registration(&path)
            .ok()
            .flatten()
            .as_ref()
            .is_some_and(matches)
            && fs::remove_file(&path).is_ok()
        {
            cleared = true;
        }
    }
    Ok(cleared)
}

/// This target's queue entry, or a fresh one. An entry that outlived both its
/// windows is residue, so a place is never revived from a claimant that walked
/// away long ago.
fn heavy_queue_entry(
    dir: &Path,
    target: &str,
    priority: JobPriority,
) -> Result<Registration, CoordinatorError> {
    let now = now_ms();
    let path = heavy_queue_entry_path(dir, target);
    let existing = read_durable_registration(&path)?.filter(|entry| {
        entry.outlives(now)
            || entry
                .reserved_until_ms
                .or(entry.position_until_ms)
                .is_none()
    });
    // A place already earned keeps the arrival it was earned with, number
    // included; only a claimant joining for the first time draws a new one.
    let (queued_at_ms, queue_seq) = match &existing {
        // A place earned before arrivals were numbered cannot be ordered
        // against anything sharing its millisecond, so it draws a number the
        // first time its claimant comes back for it.
        Some(entry) => (
            entry.queued_at(),
            entry.queue_seq.or_else(|| allocate_queue_arrival(dir).1),
        ),
        None => allocate_queue_arrival(dir),
    };
    Ok(Registration {
        schema_version: COORDINATOR_SCHEMA_VERSION,
        owner: OwnerIdentity::current(),
        attempt_id: None,
        job_epoch: current_heavy_job_epoch(dir, target),
        priority,
        mode: existing
            .as_ref()
            .map(|entry| entry.mode)
            .unwrap_or_default(),
        disk_budgets: None,
        registered_at_ms: now,
        reserved_until_ms: existing.as_ref().and_then(|entry| entry.reserved_until_ms),
        reason: existing.as_ref().and_then(|entry| entry.reason.clone()),
        target: Some(target.to_string()),
        queued_at_ms: Some(queued_at_ms),
        queue_seq,
        position_until_ms: existing.as_ref().and_then(|entry| entry.position_until_ms),
    })
}

/// Join the heavy queue for `target` (Issue #4169) and answer with the arrival
/// every claimant orders by. Joining twice keeps the first arrival: the queue
/// is per target, so a `deferred` rerun continues where it left off.
#[cfg(test)]
fn enroll_in_heavy_queue(
    dir: &Path,
    target: &str,
    priority: JobPriority,
) -> Result<(u64, Option<u64>), CoordinatorError> {
    enroll_in_heavy_queue_for_attempt(dir, target, priority, HeavyQueueMode::Exclusive, None)
}

fn enroll_in_heavy_queue_for_attempt(
    dir: &Path,
    target: &str,
    priority: JobPriority,
    mode: HeavyQueueMode,
    attempt: Option<&HeavyAttempt<'_>>,
) -> Result<(u64, Option<u64>), CoordinatorError> {
    let _queue_state = lock_heavy_queue_entries(dir)?;
    check_heavy_attempt_locked(dir, target, attempt)?;
    let mut entry = heavy_queue_entry(dir, target, priority)?;
    entry.mode = mode;
    entry.attempt_id = attempt.map(|attempt| attempt.id.to_string());
    entry.position_until_ms =
        Some(now_ms().saturating_add(HEAVY_QUEUE_POSITION_TTL.as_millis() as u64));
    let arrival = (entry.queued_at(), entry.queue_seq);
    write_json_atomic(&heavy_queue_entry_path(dir, target), &entry)?;
    Ok(arrival)
}

/// The heavy queue in service order, one record per claimant target.
fn heavy_queue(dir: &Path) -> Result<Vec<QueueRecord>, CoordinatorError> {
    let now = now_ms();
    // This is the lane's capacity, not the command's shared/exclusive mode:
    // unknown commands in the verification lane must make progress too.
    let verification_pool = dir
        .parent()
        .is_some_and(|root| read_verification_capacity(root).is_ok());
    let mut by_target: BTreeMap<String, QueueRecord> = BTreeMap::new();
    let mut untargeted: Vec<QueueRecord> = Vec::new();
    for live in sweep_live_registrations(dir)? {
        let Some(registration) = live.registration else {
            // A locked file nobody can parse is still a claimant; it just
            // cannot say who it is, so it takes the lowest standing.
            untargeted.push(QueueRecord {
                target: None,
                priority: JobPriority::Background,
                mode: HeavyQueueMode::Exclusive,
                disk_budgets: None,
                queued_at_ms: now,
                queue_seq: None,
                waiting: true,
                present: true,
                attempt_id: None,
                job_status: None,
                bypass_reason: None,
            });
            continue;
        };
        let job = matching_heavy_job_state(dir, &registration);
        // A returned deferred caller retains its FIFO arrival, but cannot use
        // idle capacity until it comes back. Active and unproven reservations
        // retain their existing grace; resident pollers always keep priority.
        let bypass_reason =
            if verification_pool && !live.locked && registration.has_live_reservation(now) {
                if job.as_ref().is_some_and(JobState::admission_deferred) {
                    Some("non-resident admission-deferred reservation")
                } else if now.saturating_sub(registration.registered_at_ms)
                    >= VERIFICATION_RESERVATION_GRACE.as_millis() as u64
                {
                    Some("non-resident reservation grace elapsed")
                } else {
                    None
                }
            } else {
                None
            };
        let record = QueueRecord {
            target: registration.target.clone(),
            priority: registration.priority,
            mode: registration.mode,
            disk_budgets: registration.disk_budgets.clone(),
            queued_at_ms: registration.queued_at(),
            queue_seq: registration.queue_seq,
            waiting: live.locked || registration.has_live_reservation(now),
            present: live.locked,
            attempt_id: registration.attempt_id.clone(),
            job_status: job.map(|state| state.status),
            bypass_reason,
        };
        match record.target.clone() {
            // The same target can show up twice — its own attempt and the
            // entry that remembers its place — and that is one claimant.
            Some(target) => {
                by_target
                    .entry(target)
                    .and_modify(|kept| {
                        kept.queued_at_ms = kept.queued_at_ms.min(record.queued_at_ms);
                        kept.queue_seq = kept.queue_seq.min(record.queue_seq);
                        kept.priority = kept.priority.min(record.priority);
                        kept.waiting |= record.waiting;
                        kept.present |= record.present;
                        // A resident claimant knows its current command mode;
                        // its durable reservation may predate classification.
                        if record.present {
                            kept.mode = record.mode;
                            kept.disk_budgets = record.disk_budgets.clone();
                        }
                        if kept.present {
                            kept.bypass_reason = None;
                        } else if record.waiting {
                            kept.bypass_reason = record.bypass_reason;
                        }
                        if record.present {
                            kept.attempt_id = record.attempt_id.clone();
                            kept.job_status = record.job_status;
                        }
                    })
                    .or_insert(record);
            }
            None => untargeted.push(record),
        }
    }
    let mut queue: Vec<QueueRecord> = by_target.into_values().chain(untargeted).collect();
    queue.sort_by(|left, right| left.rank().cmp(&right.rank()));
    Ok(queue)
}

/// The claimants actually waiting for a turn, as published in status output.
fn published_heavy_queue(dir: &Path) -> Result<Vec<HeavyQueueEntry>, CoordinatorError> {
    published_heavy_queue_with_disk(dir, None)
}

fn published_heavy_queue_with_disk(
    dir: &Path,
    reservations: Option<Result<&[DiskReservation], &str>>,
) -> Result<Vec<HeavyQueueEntry>, CoordinatorError> {
    let now = now_ms();
    let verification_pool = dir
        .parent()
        .is_some_and(|root| read_verification_capacity(root).is_ok());
    Ok(heavy_queue(dir)?
        .iter()
        .filter(|record| record.waiting)
        .map(|record| record.published(now, verification_pool, reservations))
        .collect())
}

/// True when a live claimant of strictly higher priority than `than` waits.
fn waiting_above(dir: &Path, than: JobPriority) -> Result<bool, CoordinatorError> {
    Ok(heavy_queue(dir)?
        .iter()
        .any(|record| record.waiting && record.priority < than))
}

/// One registration file that survived the sweep.
struct LiveRegistration {
    /// `None` when the payload could not be parsed.
    registration: Option<Registration>,
    /// A process holds the kernel shared lock on this file right now.
    locked: bool,
}

/// Publish only after both the payload and its liveness lock are ready. The
/// temporary name is invisible to sweeps; Windows shared locks forbid writes,
/// so writing must finish before taking the lock and renaming the file.
fn publish_live_registration(path: &Path, registration: &Registration) -> io::Result<File> {
    let temporary = path.with_extension("tmp");
    let file = open_lock_file(&temporary)?;
    let result = (|| {
        let mut handle = &file;
        handle.write_all(&serde_json::to_vec(registration).map_err(io_invalid)?)?;
        handle.flush()?;
        fs2::FileExt::lock_shared(&file)?;
        fs::rename(&temporary, path)
    })();
    if let Err(err) = result {
        drop(file);
        let _ = fs::remove_file(&temporary);
        return Err(err);
    }
    Ok(file)
}

/// Scan a registration dir, sweep entries nothing keeps alive, and return what
/// remains. Liveness is the kernel shared lock its claimant holds, or — for a
/// heavy queue entry, which has no process behind it by design — a window that
/// has not lapsed.
fn sweep_live_registrations(dir: &Path) -> Result<Vec<LiveRegistration>, CoordinatorError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(CoordinatorError::Io(err)),
    };
    let now = now_ms();
    let mut live = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let is_reservation = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(RESERVATION_PREFIX));
        if is_reservation {
            let snapshot = match read_registration(&path) {
                // Decided below, under the lock this entry's writers take.
                Err(CoordinatorError::Io(error)) if error.kind() == io::ErrorKind::InvalidData => {
                    None
                }
                snapshot => snapshot?,
            };
            #[cfg(test)]
            tests::after_registration_snapshot(&path);
            // Durable reservations have an expiry, not a process liveness
            // lock. Keep an already-live snapshot visible through a concurrent
            // probe, and recheck expired entries under the same metadata lock
            // their writers hold before deleting them.
            let registration = match snapshot {
                Some(entry) if entry.outlives(now) && !heavy_registration_finished(dir, &entry) => {
                    Some(entry)
                }
                _ => sweep_heavy_queue_entry(&path, now)?,
            };
            if let Some(registration) = registration {
                live.push(LiveRegistration {
                    registration: Some(registration),
                    locked: false,
                });
            }
            continue;
        }
        // A claimant may remove this entry after read_dir. Never recreate it
        // as an empty registration that cannot establish its expiry.
        let mut file = match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(err) if registration_is_gone(&path, &err) => continue,
            Err(err) => return Err(CoordinatorError::Io(err)),
        };
        // UUID registrations stay on this inode. Reservations replace their
        // fixed path, so snapshot its current inode under a shared read lock.
        let registration = if is_reservation {
            read_registration(&path)?
        } else {
            match fs2::FileExt::try_lock_shared(&file) {
                Ok(()) => {}
                Err(err) if is_contended(&err) => {
                    live.push(LiveRegistration {
                        registration: None,
                        locked: true,
                    });
                    continue;
                }
                Err(err) => return Err(CoordinatorError::Io(err)),
            }
            let mut raw = Vec::new();
            file.read_to_end(&mut raw)?;
            fs2::FileExt::unlock(&file)?;
            serde_json::from_slice::<Registration>(&raw).ok()
        };
        #[cfg(test)]
        tests::after_registration_snapshot(&path);

        // Reservations have no liveness lock: their deadline keeps them live.
        // Probing an active one exclusively creates unnecessary Windows read
        // contention between concurrent status readers and admissions.
        if is_reservation
            && registration
                .as_ref()
                .is_some_and(|entry| entry.outlives(now))
        {
            live.push(LiveRegistration {
                registration,
                locked: false,
            });
            continue;
        }

        // A waiter's snapshot does not establish current liveness. Probe
        // afterward and keep its lock through cleanup so it cannot become
        // live between the probe and removal.
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                let registration = if is_reservation {
                    // Windows forbids reading through a second handle while
                    // this one owns the range. Preserve the reservation's
                    // path read so a completed atomic refresh is observed.
                    fs2::FileExt::unlock(&file)?;
                    read_registration(&path)?
                } else {
                    registration
                };
                if let Some(entry) = &registration {
                    if entry.outlives(now)
                        || (is_reservation
                            && entry
                                .reserved_until_ms
                                .or(entry.position_until_ms)
                                .is_none())
                    {
                        live.push(LiveRegistration {
                            registration,
                            locked: false,
                        });
                        continue;
                    }
                    if entry
                        .reserved_until_ms
                        .or(entry.position_until_ms)
                        .is_some()
                    {
                        drop(file);
                        if let Some(registration) = sweep_heavy_queue_entry(&path, now)? {
                            live.push(LiveRegistration {
                                registration: Some(registration),
                                locked: false,
                            });
                        }
                        continue;
                    }
                }
                // Older registrants can still publish before locking. Leave
                // their grace-period file alone; only an old, unlocked
                // registration is crash residue.
                let age = file
                    .metadata()
                    .ok()
                    .and_then(|meta| meta.modified().ok())
                    .and_then(|modified| modified.elapsed().ok())
                    .unwrap_or_default();
                if age > REGISTRATION_RESIDUE_GRACE {
                    let _ = fs::remove_file(&path);
                }
            }
            Err(err) if is_contended(&err) => {
                live.push(LiveRegistration {
                    registration: if is_reservation {
                        read_registration(&path)?
                    } else {
                        registration
                    },
                    locked: true,
                });
            }
            Err(err) => return Err(CoordinatorError::Io(err)),
        }
    }
    Ok(live)
}

/// Serialize durable-entry updates with the expiry check and physical delete.
/// The lock file is separate from the atomically replaced JSON payload.
fn lock_heavy_queue_entries(dir: &Path) -> Result<File, CoordinatorError> {
    let file = open_lock_file(&dir.join("queue-state.lock"))?;
    fs2::FileExt::lock_exclusive(&file)?;
    Ok(file)
}

fn sweep_heavy_queue_entry(
    path: &Path,
    now: u64,
) -> Result<Option<Registration>, CoordinatorError> {
    let _queue_state = lock_heavy_queue_entries(path.parent().expect("registration directory"))?;
    // The snapshot that chose this entry may predate a successful renewal.
    // Re-read under the same lock every durable-entry writer takes; another
    // renewal cannot interleave between this check and the delete.
    if let Some(entry) = read_durable_registration(path)? {
        if heavy_registration_finished(path.parent().expect("registration directory"), &entry) {
            fs::remove_file(path)?;
            return Ok(None);
        }
        if entry.outlives(now)
            || entry
                .reserved_until_ms
                .or(entry.position_until_ms)
                .is_none()
        {
            // The current scan must also publish the renewed claimant, so an
            // admission using this snapshot cannot treat its turn as absent.
            return Ok(Some(entry));
        }
        let _ = fs::remove_file(path);
    }
    Ok(None)
}

/// [`read_registration`] for a caller that owns queue-state.lock. Reservations
/// are replaced atomically, so one that no longer parses is damage, not a
/// write in progress. Nobody can renew or expire it, and it would hold back
/// every claimant of this device, so it is removed once it is old enough.
fn read_durable_registration(path: &Path) -> Result<Option<Registration>, CoordinatorError> {
    match read_registration(path) {
        Err(CoordinatorError::Io(error))
            if error.kind() == io::ErrorKind::InvalidData
                && fs::metadata(path)
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|age| age > REGISTRATION_RESIDUE_GRACE) =>
        {
            tracing::warn!(path = %path.display(), %error, "removed an unreadable reservation");
            fs::remove_file(path)?;
            Ok(None)
        }
        registration => registration,
    }
}

fn read_registration(path: &Path) -> Result<Option<Registration>, CoordinatorError> {
    // Atomic reservation replacement can briefly reject opens on Windows.
    // Keep gone entries immediate and range-lock contention nonblocking.
    let Some(mut file) =
        crate::atomic_file::retry_on_sharing_violation(|| match File::open(path) {
            Ok(file) => Ok(Some(file)),
            Err(err) if registration_is_gone(path, &err) => Ok(None),
            Err(err) => {
                #[cfg(all(test, windows))]
                tests::before_status_retry();
                Err(err)
            }
        })?
    else {
        return Ok(None);
    };
    // Preserve nonblocking admission budgets when a concurrent cleanup probe
    // owns this inode. The caller keeps the unreadable arrival for its retry.
    fs2::FileExt::try_lock_shared(&file)?;
    let mut raw = Vec::new();
    file.read_to_end(&mut raw)?;
    serde_json::from_slice(&raw)
        .map(Some)
        .map_err(|err| CoordinatorError::Io(io_invalid(err)))
}

fn registration_is_gone(path: &Path, error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::NotFound {
        return true;
    }
    #[cfg(windows)]
    if error.raw_os_error() == Some(5) {
        return windows_registration_is_gone(path);
    }
    #[cfg(not(windows))]
    let _ = path;
    false
}

#[cfg(windows)]
fn windows_registration_is_gone(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Wdk::Foundation::{NtClose, OBJECT_ATTRIBUTES};
    use windows::Wdk::Storage::FileSystem::{
        NtOpenFile, RtlDosPathNameToNtPathName_U_WithStatus, FILE_SYNCHRONOUS_IO_NONALERT,
    };
    use windows::Win32::Foundation::{
        HANDLE, OBJ_CASE_INSENSITIVE, STATUS_DELETE_PENDING, STATUS_OBJECT_NAME_NOT_FOUND,
        STATUS_OBJECT_PATH_NOT_FOUND, UNICODE_STRING,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, SYNCHRONIZE,
    };
    use windows::Win32::System::{WindowsProgramming::RtlFreeUnicodeString, IO::IO_STATUS_BLOCK};

    // Win32 maps both DELETE_PENDING and real access denial to error 5.
    // Probe the native status rather than hiding every PermissionDenied error.
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return false;
    }
    wide.push(0);
    let mut name = UNICODE_STRING::default();
    // SAFETY: wide is NUL terminated and outlives the call; name is writable.
    let converted = unsafe {
        RtlDosPathNameToNtPathName_U_WithStatus(PCWSTR(wide.as_ptr()), &mut name, None, None)
    };
    if converted.0 < 0 {
        return false;
    }
    let attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let mut handle = HANDLE::default();
    let mut status_block = IO_STATUS_BLOCK::default();
    // SAFETY: all pointers reference live, correctly sized values. The name
    // buffer belongs to Rtl and is released below after the synchronous call.
    let status = unsafe {
        NtOpenFile(
            &mut handle,
            (FILE_READ_ATTRIBUTES | SYNCHRONIZE).0,
            &attributes,
            &mut status_block,
            (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0,
            FILE_SYNCHRONOUS_IO_NONALERT.0,
        )
    };
    // SAFETY: successful conversion allocated name; successful open owns handle.
    unsafe {
        RtlFreeUnicodeString(&mut name);
        if status.0 >= 0 {
            let _ = NtClose(handle);
        }
    }
    // The final deletion handle may close between the Win32 error and probe.
    matches!(
        status,
        STATUS_DELETE_PENDING | STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deadline_budget::HANG_GUARD;

    type RegistrationSnapshotHook = Box<dyn FnOnce(&Path)>;
    type NewSlotCreatedHook = Box<dyn FnOnce(&Path, &File, &File)>;
    type PoolRootStatusHook = Box<dyn FnOnce(&File, &File)>;

    thread_local! {
        static REGISTRATION_SNAPSHOT_HOOK: std::cell::RefCell<Option<RegistrationSnapshotHook>> =
            const { std::cell::RefCell::new(None) };
        static NEW_SLOT_CREATED_HOOK: std::cell::RefCell<Option<NewSlotCreatedHook>> =
            const { std::cell::RefCell::new(None) };
        static STATUS_RETRY_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
        static POOL_ROOT_STATUS_HOOK: std::cell::RefCell<Option<PoolRootStatusHook>> =
            const { std::cell::RefCell::new(None) };
    }

    thread_local! {
        static FIRST_BLOCKED_PROBE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
    }

    pub(super) fn after_first_blocked_probe() {
        let hook = FIRST_BLOCKED_PROBE_HOOK.with(|hook| hook.borrow_mut().take());
        if let Some(hook) = hook {
            hook();
        }
    }

    #[test]
    fn a_blocked_index_claimant_reports_the_holder_it_waited_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let search = TargetKey::search("repo-a", None);

        let unblocked = coordinator
            .acquire_interactive_search_heavy(&search, Duration::ZERO)
            .unwrap();
        assert_eq!(unblocked.waited_behind(), None);
        unblocked.release().unwrap();
        assert_eq!(coordinator.heavy_lease_status().unwrap().wait_cause(), None);

        let rebuild_key = TargetKey::repo_shared("repo-a", "files");
        let rebuild = own(&coordinator, &rebuild_key, JobPriority::ManualRebuild);
        let held = rebuild.acquire_heavy(Duration::ZERO).unwrap();
        // A refused claimant reads the same cause from the status.
        assert!(matches!(
            coordinator.acquire_interactive_search_heavy(&search, Duration::ZERO),
            Err(CoordinatorError::Timeout { .. })
        ));
        assert_eq!(
            coordinator.heavy_lease_status().unwrap().wait_cause(),
            Some(HeavyWaitCause::ManualRebuild)
        );

        // The holder releases only after the waiter observed it, so the
        // order does not depend on scheduling.
        let (observed_tx, observed_rx) = std::sync::mpsc::channel();
        let root = tmp.path().to_path_buf();
        let waiter = std::thread::spawn(move || {
            FIRST_BLOCKED_PROBE_HOOK.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || observed_tx.send(()).unwrap()));
            });
            open(&root)
                .acquire_interactive_search_heavy(&TargetKey::search("repo-a", None), HANG_GUARD)
                .map(|lease| lease.waited_behind())
        });
        // A waiter that ends early drops the sender, so this cannot hang.
        observed_rx.recv().unwrap();
        drop(held);
        assert_eq!(
            waiter.join().unwrap().unwrap(),
            Some(HeavyWaitCause::ManualRebuild)
        );
        rebuild.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn heavy_wait_causes_separate_manual_rebuild_from_the_background_issue_index() {
        use HeavyWaitCause::*;
        let cause = HeavyWaitCause::of_holder;
        assert_eq!(
            cause("r--files--w", JobPriority::ManualRebuild, None),
            ManualRebuild
        );
        assert_eq!(
            cause("r--issues", JobPriority::ManualRebuild, None),
            ManualRebuild
        );
        assert_eq!(
            cause("r--issues", JobPriority::Background, None),
            BackgroundIssueIndex
        );
        assert_eq!(
            cause("r--search", JobPriority::Background, Some("index-issues")),
            BackgroundIssueIndex
        );
        assert_eq!(
            cause("r--files--w", JobPriority::Background, None),
            BackgroundIndex
        );
        assert_eq!(
            cause("r--search", JobPriority::InteractiveSearch, None),
            Search
        );
        assert_eq!(
            cause("r--verification--w", JobPriority::ManualRebuild, None),
            Other
        );
        assert_eq!(HeavyWaitCause::of_ticket(None), Other);
        assert_eq!(BackgroundIssueIndex.as_str(), "background_issue_index");
    }

    pub(super) fn after_pool_root_status(allocator: &File, root_probe: &File) {
        let hook = POOL_ROOT_STATUS_HOOK.with(|hook| hook.borrow_mut().take());
        if let Some(hook) = hook {
            hook(allocator, root_probe);
        }
    }

    #[test]
    fn free_verification_slots_do_not_override_the_disk_floor() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 3).unwrap();
        let mut budget = VerificationDiskBudget {
            volume: "test-volume".into(),
            path: tmp.path().to_path_buf(),
            bytes: 0,
            floor_bytes: u64::MAX,
        };
        let (pool, disks) = coordinator
            .heavy_pool_status_with_disk_budgets(&[budget.clone()])
            .unwrap();
        assert_eq!(pool.available, 3);
        assert_eq!(disks.len(), 1);
        assert!(disks[0].blocked);
        assert_eq!(disks[0].floor_bytes, budget.floor_bytes);

        budget.floor_bytes = 0;
        let (_, disks) = coordinator
            .heavy_pool_status_with_disk_budgets(&[budget])
            .unwrap();
        assert!(!disks[0].blocked);
    }

    #[test]
    fn verification_pool_drop_releases_locks_with_retained_handle_aliases() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 2).unwrap();
        let first = own(
            &coordinator,
            &TargetKey::verification("repo", "first"),
            JobPriority::ManualRebuild,
        );
        let second = own(
            &coordinator,
            &TargetKey::verification("repo", "second"),
            JobPriority::ManualRebuild,
        );
        let first_lease = first.acquire_heavy(Duration::ZERO).unwrap();
        let second_lease = second.acquire_heavy(Duration::ZERO).unwrap();
        // Model a fork/duplicate retaining the same open file description.
        let slot_alias = first_lease._lock_file.try_clone().unwrap();
        let root_alias = first_lease
            ._compatibility_file
            .as_ref()
            .unwrap()
            .try_clone()
            .unwrap();
        let ticket = first_lease.ticket_path.clone();
        let probe = open_lock_file(&first_lease.storage.join("heavy.lock")).unwrap();
        assert!(is_contended(
            &fs2::FileExt::try_lock_exclusive(&probe).unwrap_err()
        ));
        drop(first_lease);
        assert!(!ticket.exists());
        let reduced = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let status = reduced.heavy_pool_status().unwrap();
        assert_eq!((status.used, status.available), (1, 0));
        fs2::FileExt::try_lock_exclusive(&probe).expect("released slot is physically free");
        fs2::FileExt::unlock(&probe).unwrap();
        let root_probe = open_lock_file(&coordinator.heavy_lock_path()).unwrap();
        assert!(is_contended(
            &fs2::FileExt::try_lock_exclusive(&root_probe).unwrap_err()
        ));
        drop(second_lease);
        fs2::FileExt::try_lock_exclusive(&root_probe)
            .expect("retained compatibility alias must not block legacy holders");
        fs2::FileExt::unlock(&root_probe).unwrap();
        let successor = first.acquire_heavy(Duration::ZERO).unwrap();
        drop((slot_alias, root_alias));
        assert!(is_contended(
            &fs2::FileExt::try_lock_exclusive(&probe).unwrap_err()
        ));
        drop(successor);
        fs2::FileExt::try_lock_exclusive(&probe).unwrap();
    }

    #[test]
    fn exclusive_heavy_release_unlocks_a_retained_handle_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let owner = own(
            &coordinator,
            &verification_key(),
            JobPriority::ManualRebuild,
        );
        let lease = owner.acquire_heavy(Duration::ZERO).unwrap();
        let alias = lease._lock_file.try_clone().unwrap();
        lease.release().unwrap();
        let probe = open_lock_file(&coordinator.heavy_lock_path()).unwrap();
        fs2::FileExt::try_lock_exclusive(&probe).expect("explicit release unlocks the root lease");
        fs2::FileExt::unlock(&probe).unwrap();
        let successor = owner.acquire_heavy(Duration::ZERO).unwrap();
        drop(alias);
        assert!(is_contended(
            &fs2::FileExt::try_lock_exclusive(&probe).unwrap_err()
        ));
        drop(successor);
    }

    #[test]
    fn verification_pool_status_does_not_mix_successive_root_and_slot_holders() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let root_owner = own(
            &coordinator,
            &TargetKey::verification("repo", "root"),
            JobPriority::ManualRebuild,
        );
        let root_lease = root_owner
            .acquire_exclusive_heavy_with_disk_budget(Duration::ZERO, HANG_GUARD, &[])
            .unwrap();
        let slot_owner = std::rc::Rc::new(own(
            &coordinator,
            &TargetKey::verification("repo", "slot"),
            JobPriority::ManualRebuild,
        ));
        let slot_lease = std::rc::Rc::new(std::cell::RefCell::new(None));
        POOL_ROOT_STATUS_HOOK.with(|hook| {
            let slot_owner = std::rc::Rc::clone(&slot_owner);
            let slot_lease = std::rc::Rc::clone(&slot_lease);
            *hook.borrow_mut() = Some(Box::new(move |_, _| {
                root_lease.release().unwrap();
                match slot_owner.acquire_heavy(Duration::ZERO) {
                    Ok(lease) => *slot_lease.borrow_mut() = Some(lease),
                    Err(CoordinatorError::Timeout { .. }) => {}
                    Err(error) => panic!("unexpected successor admission: {error}"),
                }
            }));
        });

        let status = coordinator.heavy_pool_status().unwrap();
        assert_eq!(
            status.used, 1,
            "one snapshot must not mix successive holders"
        );
        assert_eq!(status.available, 0);
    }

    #[test]
    fn verification_pool_status_keeps_its_root_probe_through_slot_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let owner = own(
            &coordinator,
            &verification_key(),
            JobPriority::ManualRebuild,
        );
        let lease = owner.acquire_heavy(Duration::ZERO).unwrap();
        let root_lock = open_lock_file(&coordinator.heavy_lock_path()).unwrap();
        POOL_ROOT_STATUS_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_, _| {
                lease.release().unwrap();
                let error = fs2::FileExt::try_lock_exclusive(&root_lock)
                    .expect_err("the status probe must fence legacy admission until its scan ends");
                assert!(is_contended(&error), "{error}");
            }));
        });

        let status = coordinator.heavy_pool_status().unwrap();
        assert_eq!((status.used, status.available), (0, 1));
    }

    pub(super) fn before_status_retry() {
        let hook = STATUS_RETRY_HOOK.with(|hook| hook.borrow_mut().take());
        if let Some(hook) = hook {
            hook();
        }
    }

    pub(super) fn after_registration_snapshot(path: &Path) {
        let hook = REGISTRATION_SNAPSHOT_HOOK.with(|hook| hook.borrow_mut().take());
        if let Some(hook) = hook {
            hook(path);
        }
    }

    pub(super) fn after_new_slot_created(storage: &Path, file: &File, root_file: &File) {
        let hook = NEW_SLOT_CREATED_HOOK.with(|hook| hook.borrow_mut().take());
        if let Some(hook) = hook {
            hook(storage, file, root_file);
        }
    }

    #[test]
    fn new_slot_status_probe_defers_without_changing_fifo_arrival() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let key = verification_key();
        let guard = own(&coordinator, &key, JobPriority::ManualRebuild);
        let arrival = enroll_in_heavy_queue(
            &coordinator.heavy_pending_dir(),
            &key.file_stem(),
            JobPriority::ManualRebuild,
        )
        .unwrap();
        let probe = std::rc::Rc::new(std::cell::RefCell::new(None));
        NEW_SLOT_CREATED_HOOK.with(|hook| {
            let probe = std::rc::Rc::clone(&probe);
            *hook.borrow_mut() = Some(Box::new(move |storage, _, _| {
                let file = open_lock_file(&storage.join("heavy.lock")).unwrap();
                fs2::FileExt::try_lock_exclusive(&file).unwrap();
                *probe.borrow_mut() = Some(file);
            }));
        });
        match guard.acquire_heavy_with_ttl(Duration::ZERO, HANG_GUARD) {
            Err(CoordinatorError::Timeout { .. }) => {}
            Err(error) => panic!("expected deferred Timeout, got {error}"),
            Ok(_) => panic!("the status probe must defer the new slot grant"),
        }
        let queued = read_registration(&coordinator.heavy_reservation_path(&key))
            .unwrap()
            .unwrap();
        assert_eq!((queued.queued_at(), queued.queue_seq), arrival);

        drop(probe.borrow_mut().take());
        let lease = guard
            .acquire_heavy_with_ttl(Duration::ZERO, HANG_GUARD)
            .expect("releasing the probe admits the same claimant immediately");
        assert!(!coordinator.heavy_reservation_path(&key).exists());
        lease.release().unwrap();
        guard.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn live_waiter_registered_after_snapshot_survives_sweep() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = TargetKey::verification("repo", "waiter");
        let dir = coordinator.target_waiters_dir(&key);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("waiter.json");
        let registration = heavy_queue_entry(&dir, "waiter", JobPriority::Background).unwrap();
        fs::write(&path, serde_json::to_vec(&registration).unwrap()).unwrap();
        open_lock_file(&path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();

        let waiter = std::rc::Rc::new(std::cell::RefCell::new(None));
        REGISTRATION_SNAPSHOT_HOOK.with(|hook| {
            let waiter = std::rc::Rc::clone(&waiter);
            *hook.borrow_mut() = Some(Box::new(move |path| {
                let file = open_lock_file(path).unwrap();
                fs2::FileExt::try_lock_shared(&file).unwrap();
                *waiter.borrow_mut() = Some(file);
            }));
        });

        let live = sweep_live_registrations(&dir).unwrap();
        assert_eq!(
            live.len(),
            1,
            "the snapshot must not drop a now-live waiter"
        );
        assert!(live[0].locked);
        assert!(path.exists(), "a live waiter's registration must survive");
    }

    #[test]
    fn concurrent_registration_probe_keeps_the_waiter_visible() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("waiter.json");
        let probe = open_lock_file(&path).unwrap();
        fs2::FileExt::lock_exclusive(&probe).unwrap();
        let live = sweep_live_registrations(tmp.path()).unwrap();
        assert_eq!(live.len(), 1);
        assert!(live[0].locked);
        assert!(path.exists());
    }

    #[cfg(windows)]
    #[test]
    fn live_reservation_snapshot_survives_a_concurrent_probe() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = verification_key();
        coordinator
            .reserve_heavy(&key, JobPriority::ManualRebuild, HANG_GUARD, None)
            .unwrap();
        let probe = std::rc::Rc::new(std::cell::RefCell::new(None));
        REGISTRATION_SNAPSHOT_HOOK.with(|hook| {
            let probe = std::rc::Rc::clone(&probe);
            *hook.borrow_mut() = Some(Box::new(move |path| {
                let file = open_lock_file(path).unwrap();
                fs2::FileExt::try_lock_exclusive(&file).unwrap();
                *probe.borrow_mut() = Some(file);
            }));
        });
        let queue = coordinator.heavy_lease_status().unwrap().queue;
        assert_eq!(queue[0].target.as_deref(), Some(key.file_stem().as_str()));
        assert_eq!(queue[0].priority, JobPriority::ManualRebuild);
    }

    #[test]
    fn lease_status_rereads_a_reservation_another_handle_has_locked() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = verification_key();
        coordinator
            .reserve_heavy(&key, JobPriority::ManualRebuild, HANG_GUARD, None)
            .unwrap();
        let probe = open_lock_file(&coordinator.heavy_reservation_path(&key)).unwrap();
        fs2::FileExt::lock_exclusive(&probe).unwrap();
        STATUS_RETRY_HOOK.with(|hook| *hook.borrow_mut() = Some(Box::new(move || drop(probe))));

        let queue = coordinator
            .heavy_lease_status()
            .expect("a transient lock conflict must be reread, not reported")
            .queue;
        assert_eq!(queue[0].target.as_deref(), Some(key.file_stem().as_str()));
    }

    #[test]
    fn lease_status_rereads_an_empty_reservation_payload() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = verification_key();
        let path = coordinator.heavy_reservation_path(&key);
        let registration = heavy_queue_entry(
            &coordinator.heavy_pending_dir(),
            &key.file_stem(),
            JobPriority::ManualRebuild,
        )
        .unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"").unwrap();
        STATUS_RETRY_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let mut registration = registration;
                registration.reserved_until_ms = Some(now_ms() + 60_000);
                write_json_atomic(&path, &registration).unwrap();
            }))
        });

        let queue = coordinator
            .heavy_lease_status()
            .expect("an empty payload must be reread, not reported as EOF")
            .queue;
        assert_eq!(queue[0].target.as_deref(), Some(key.file_stem().as_str()));
    }

    #[test]
    fn lease_status_never_fails_while_a_writer_refreshes_reservations() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let key = verification_key();
        let writer = std::thread::spawn({
            let root = root.clone();
            let key = key.clone();
            move || {
                let coordinator = open(&root);
                for _ in 0..200 {
                    coordinator
                        .reserve_heavy(&key, JobPriority::ManualRebuild, HANG_GUARD, None)
                        .unwrap();
                }
            }
        });
        let coordinator = open(&root);
        while !writer.is_finished() {
            coordinator
                .heavy_lease_status()
                .expect("a reader must never observe a torn reservation");
        }
        writer.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn lease_status_rereads_a_reservation_during_a_sharing_conflict() {
        use std::os::windows::fs::OpenOptionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = verification_key();
        coordinator
            .reserve_heavy(&key, JobPriority::ManualRebuild, HANG_GUARD, None)
            .unwrap();
        let path = coordinator.heavy_reservation_path(&key);
        let blocker = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        STATUS_RETRY_HOOK.with(|hook| *hook.borrow_mut() = Some(Box::new(move || drop(blocker))));

        let result = coordinator.heavy_lease_status();
        STATUS_RETRY_HOOK.with(|hook| hook.borrow_mut().take());
        let queue = result
            .unwrap_or_else(|error| {
                panic!(
                    "reservation open at {} must recover: {error}",
                    path.display()
                )
            })
            .queue;
        assert_eq!(queue[0].target.as_deref(), Some(key.file_stem().as_str()));
    }

    #[test]
    fn reservation_refreshed_after_snapshot_survives_sweep() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = TargetKey::verification("repo", "reservation");
        let path = coordinator.heavy_reservation_path(&key);
        let mut registration = heavy_queue_entry(
            &coordinator.heavy_pending_dir(),
            &key.file_stem(),
            JobPriority::Background,
        )
        .unwrap();
        registration.reserved_until_ms = Some(0);
        write_json_atomic(&path, &registration).unwrap();
        REGISTRATION_SNAPSHOT_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                coordinator
                    .reserve_heavy(&key, JobPriority::Background, HANG_GUARD, None)
                    .unwrap();
            }));
        });

        let live = sweep_live_registrations(path.parent().unwrap()).unwrap();
        assert_eq!(live.len(), 1, "a refreshed reservation must remain live");
        assert!(path.exists(), "the refresh must survive the sweep");
    }

    fn open(root: &Path) -> IndexCoordinator {
        IndexCoordinator::open(root).expect("open coordinator")
    }

    fn own(
        coordinator: &IndexCoordinator,
        key: &TargetKey,
        priority: JobPriority,
    ) -> TargetJobGuard {
        // Completion can be published before the owner's kernel lock is released.
        // Reuse the waiter's outcome/lock probe, then retry actual admission:
        // observing completion alone does not establish ownership (issue #3339).
        loop {
            match coordinator
                .request_job(key, priority, HANG_GUARD)
                .expect("request job")
            {
                JobAdmission::Owner(guard) => return guard,
                JobAdmission::Joined(waiter) => {
                    // test-hygiene: allow-wall-clock-deadline Kernel locks have no release notification; published outcomes may precede unlock.
                    waiter
                        .wait(HANG_GUARD)
                        .unwrap_or_else(|err| panic!("waiting to own {}: {err}", key.file_stem()));
                }
            }
        }
    }

    #[test]
    fn target_key_accessors_and_file_stem_are_sanitized() {
        let repo = TargetKey::repo_shared("repo/hash", "issues");
        assert_eq!(repo.repo_hash(), "repo/hash");
        assert_eq!(repo.scope(), "issues");
        assert_eq!(repo.worktree_hash(), None);
        assert_eq!(repo.file_stem(), "repo_hash--issues");

        let worktree = TargetKey::worktree("repo", "files-docs", "wt:1");
        assert_eq!(worktree.worktree_hash(), Some("wt:1"));
        assert_eq!(worktree.file_stem(), "repo--files-docs--wt_1");
    }

    #[test]
    fn priority_labels_and_ranking() {
        assert_eq!(
            JobPriority::InteractiveSearch.as_str(),
            "interactive-search"
        );
        assert_eq!(JobPriority::ManualRebuild.as_str(), "manual-rebuild");
        assert_eq!(JobPriority::Background.as_str(), "background");
        assert!(JobPriority::InteractiveSearch < JobPriority::Background);
    }

    #[test]
    fn owner_identity_is_stable_within_a_process() {
        let first = OwnerIdentity::current();
        let second = OwnerIdentity::current();
        assert_eq!(first, second);
        assert_eq!(first.pid, std::process::id());
    }

    #[test]
    fn open_default_creates_the_coordinator_root() {
        let coordinator = IndexCoordinator::open_default().expect("open default");
        assert!(coordinator.root().is_dir());
    }

    /// Issue #4285: verification excludes on host CPU, search and index
    /// builds on the model-loaded runner tree. Two resources, two roots — so
    /// the lock, FIFO, reservations, ticket, and ledger are all disjoint.
    #[test]
    fn verification_coordinator_root_is_disjoint_from_the_index_root() {
        let home = Path::new("/home/gwt/.gwt");
        let index = coordinator_root_from(home);
        let verification = verification_coordinator_root_from(home);
        assert_ne!(index, verification);
        assert!(verification.starts_with(home.join("runtime")));
        assert!(!verification.starts_with(&index));
        assert!(!index.starts_with(&verification));

        let tmp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(tmp.path());
        let verification = IndexCoordinator::open_default_verification().unwrap();
        let index = IndexCoordinator::open_default().unwrap();
        assert_eq!(verification.root(), verification_coordinator_root());
        assert_ne!(verification.heavy_lock_path(), index.heavy_lock_path());
        assert_ne!(verification.heavy_pending_dir(), index.heavy_pending_dir());
    }

    #[test]
    fn busy_exclusive_heavy_probe_does_not_scan_pending_queue() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = TargetKey::search("repo", None);
        enroll_in_heavy_queue(
            &coordinator.heavy_pending_dir(),
            &key.file_stem(),
            JobPriority::InteractiveSearch,
        )
        .unwrap();
        let me = heavy_queue(&coordinator.heavy_pending_dir())
            .unwrap()
            .pop()
            .unwrap();
        let held = open_lock_file(&coordinator.heavy_lock_path()).unwrap();
        fs2::FileExt::try_lock_exclusive(&held).unwrap();
        REGISTRATION_SNAPSHOT_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(|_| panic!("busy slot must not scan the queue")));
        });

        assert!(
            try_acquire_heavy_storage(coordinator.root(), &me, false, None)
                .unwrap()
                .is_none()
        );
        assert!(REGISTRATION_SNAPSHOT_HOOK.with(|hook| hook.borrow_mut().take().is_some()));
    }

    #[test]
    fn heavy_acquisition_times_out_while_another_owner_holds_it() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let holder = own(
            &coordinator,
            &TargetKey::repo_shared("repo-a", "issues"),
            JobPriority::Background,
        );
        let _heavy = holder.acquire_heavy(Duration::from_secs(5)).unwrap();

        let other = own(
            &coordinator,
            &TargetKey::repo_shared("repo-b", "specs"),
            JobPriority::Background,
        );
        match other.acquire_heavy(Duration::from_millis(120)) {
            Ok(_) => panic!("heavy lease must stay exclusive"),
            Err(CoordinatorError::Timeout { waited_ms }) => assert!(waited_ms >= 100),
            Err(other) => panic!("expected timeout, got {other:?}"),
        }
        other.complete(JobOutcome::Completed).unwrap();
        holder.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn background_defers_while_higher_priority_claimant_is_pending() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let holder = own(
            &coordinator,
            &TargetKey::repo_shared("repo-a", "issues"),
            JobPriority::Background,
        );
        let heavy = holder.acquire_heavy(Duration::from_secs(5)).unwrap();

        // Own the live pending claimant before observing its priority (FR-383).
        let key = TargetKey::repo_shared("repo-b", "files");
        let interactive = own(&coordinator, &key, JobPriority::InteractiveSearch);
        let pending_dir = coordinator.heavy_pending_dir();
        let target = key.file_stem();
        enroll_in_heavy_queue(&pending_dir, &target, JobPriority::InteractiveSearch).unwrap();
        let registration =
            heavy_queue_entry(&pending_dir, &target, JobPriority::InteractiveSearch).unwrap();
        let pending_path = pending_dir.join(format!("{}.json", uuid::Uuid::new_v4()));
        let pending_file = publish_live_registration(&pending_path, &registration).unwrap();
        assert!(coordinator
            .heavy_lease_status()
            .unwrap()
            .queue
            .iter()
            .any(|entry| entry.target.as_deref() == Some(target.as_str())
                && entry.priority == JobPriority::InteractiveSearch
                && entry.resident));
        assert!(coordinator
            .pending_higher_priority(JobPriority::Background)
            .unwrap());
        assert!(!coordinator
            .pending_higher_priority(JobPriority::InteractiveSearch)
            .unwrap());

        drop(heavy);
        holder.complete(JobOutcome::Completed).unwrap();
        interactive
            .acquire_heavy(Duration::ZERO)
            .expect("interactive acquires after the holder releases")
            .release()
            .unwrap();
        drop(pending_file);
        fs::remove_file(pending_path).unwrap();
        interactive.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn verification_target_key_fixes_the_scope() {
        let key = TargetKey::verification("repo/hash", "wt:1");
        assert_eq!(key.scope(), VERIFICATION_SCOPE);
        assert_eq!(key.worktree_hash(), Some("wt:1"));
        assert!(key.is_verification());
        assert!(!TargetKey::repo_shared("repo", "issues").is_verification());
    }

    #[test]
    fn reclaimed_lease_reason_is_readable_in_the_error_ledger() {
        let tmp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(tmp.path());
        let coordinator = open(tmp.path());
        let reason = "orphaned holder pid 123 reclaimed by pid 456: no workload remains";
        coordinator.record_lease_reclaimed("fixture", "target", OwnerIdentity::current(), reason);
        let records = crate::error_ledger::list_since(None).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].context["lease_id"], "fixture");
        assert_eq!(records[0].context["reason"], reason);
        assert_eq!(
            coordinator.lease_events().unwrap()[0].reason.as_deref(),
            Some(reason)
        );
    }

    #[test]
    fn lease_ttl_expires_and_records_the_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let _home = crate::test_support::ScopedGwtHome::set(tmp.path());
        let coordinator = open(tmp.path());
        let key = TargetKey::verification("repo-a", "wt-1");
        let guard = own(&coordinator, &key, JobPriority::ManualRebuild);
        let mut lease = guard
            .acquire_heavy_with_ttl(Duration::from_secs(5), Duration::from_secs(600))
            .unwrap();
        assert!(!lease.is_expired());
        assert!(lease.remaining().is_some());

        // Move the deadline into the past instead of sleeping up to a short
        // TTL: expiry is a plain `now >= expires_at` comparison either way,
        // and a wall-clock wait would make this test fail under exactly the
        // CPU contention the lease exists to prevent.
        lease.extend_until(lease.acquired_at_ms()).unwrap();
        assert!(
            lease.is_expired(),
            "the lease must expire once its deadline passes"
        );
        assert_eq!(lease.remaining(), Some(Duration::ZERO));

        let status = coordinator.heavy_lease_status().unwrap();
        assert!(status.held, "an expired lease is still physically held");
        assert!(status.expired, "status must surface the TTL expiry");
        assert_eq!(status.remaining_ms, Some(0));

        let lease_id = lease.id().to_string();
        lease.release().unwrap();
        guard.complete(JobOutcome::Completed).unwrap();

        let events = coordinator.lease_events().unwrap();
        let expiry = events
            .iter()
            .find(|event| event.kind == LeaseEventKind::Expired)
            .expect("TTL expiry must be recorded as an event");
        assert_eq!(expiry.lease_id, lease_id);
        assert_eq!(
            expiry.reason.as_deref(),
            Some("ttl elapsed"),
            "the expiry event must record why the lease lapsed"
        );
        let records = crate::error_ledger::list_since(None).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].context["lease_id"], lease_id);
        assert_eq!(records[0].context["ttl_overrun_count"], "1");
        assert_eq!(records[0].context["holder_cpu_percent"], "unavailable");
        assert_eq!(records[0].context["pending"], "0");
    }

    #[test]
    fn lease_extension_pushes_the_expiry_out() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = TargetKey::verification("repo-a", "wt-1");
        let guard = own(&coordinator, &key, JobPriority::ManualRebuild);
        let mut lease = guard
            .acquire_heavy_with_ttl(Duration::from_secs(5), Duration::from_secs(1))
            .unwrap();
        let first = lease.expires_at_ms().expect("ttl lease has an expiry");

        lease.extend(Duration::from_secs(120)).unwrap();
        let extended = lease.expires_at_ms().expect("extended lease has an expiry");
        assert!(
            extended > first,
            "extend must move the expiry forward ({first} -> {extended})"
        );

        // Issue #4210 AC-4: this used to sleep out the original 50ms TTL.
        // Expiry is a `now >= expires_at` comparison — `lease_ttl_expires_and_
        // records_the_reason` proves that by moving the deadline instead of
        // waiting for one — so sleeping past a deadline that has already been
        // pushed 120s out checked nothing the assertions below do not, and
        // spent wall-clock time to do it.
        assert!(!lease.is_expired(), "an extended lease must not expire");
        assert_eq!(
            coordinator.heavy_lease_status().unwrap().expires_at_ms,
            Some(extended),
            "the published ticket must carry the extended expiry"
        );

        lease.release().unwrap();
        guard.complete(JobOutcome::Completed).unwrap();
        let events = coordinator.lease_events().unwrap();
        assert!(events
            .iter()
            .any(|event| event.kind == LeaseEventKind::Extended));
    }

    #[test]
    fn status_is_free_when_no_claimant_holds_the_lease() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let status = coordinator.heavy_lease_status().unwrap();
        assert!(!status.held);
        assert_eq!(status.lease_id, None);
        assert_eq!(status.remaining_ms, None);
        assert!(!status.expired);
    }

    #[test]
    fn leases_without_a_ttl_never_expire() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let guard = own(
            &coordinator,
            &TargetKey::repo_shared("repo-a", "issues"),
            JobPriority::Background,
        );
        let lease = guard.acquire_heavy(Duration::from_secs(5)).unwrap();
        assert_eq!(lease.expires_at_ms(), None);
        assert_eq!(lease.remaining(), None);
        assert!(!lease.is_expired());
        assert!(!coordinator.heavy_lease_status().unwrap().expired);
        drop(lease);
        guard.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn departed_waiter_with_a_retained_handle_is_not_counted() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = TargetKey::repo_shared("repo-a", "issues");
        let owner = own(&coordinator, &key, JobPriority::Background);
        let waiter = match coordinator
            .request_job(&key, JobPriority::Background, Duration::from_secs(5))
            .unwrap()
        {
            JobAdmission::Joined(waiter) => waiter,
            JobAdmission::Owner(_) => panic!("owner already holds the target"),
        };
        let path = waiter.waiter_path.clone();
        assert_eq!(owner.waiter_count().unwrap(), 1);
        #[cfg(not(windows))]
        let retained = waiter._waiter_file.try_clone().unwrap();
        #[cfg(windows)]
        let retained = {
            use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
            use windows::Win32::Foundation::{GENERIC_READ, HANDLE};
            use windows::Win32::Storage::FileSystem::{
                FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
                FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };

            let retained = OpenOptions::new()
                .access_mode(DELETE.0 | GENERIC_READ.0)
                .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
                .open(&path)
                .unwrap();
            // Explicitly retain the name in delete-pending state. Modern Rust
            // remove_file may use POSIX deletion and unlink the name immediately.
            let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: retained owns the live handle with DELETE access, and
            // disposition has the exact layout and size required by this API.
            unsafe {
                SetFileInformationByHandle(
                    HANDLE(retained.as_raw_handle()),
                    FileDispositionInfo,
                    std::ptr::from_ref(&disposition).cast(),
                    std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            }
            .unwrap();
            retained
        };
        drop(waiter);

        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::HANDLE;
            use windows::Win32::Storage::FileSystem::{
                FileStandardInfo, GetFileInformationByHandleEx, FILE_STANDARD_INFO,
            };

            let mut info = FILE_STANDARD_INFO::default();
            // SAFETY: retained owns the live handle, and info has the exact
            // layout and buffer size required by FileStandardInfo.
            unsafe {
                GetFileInformationByHandleEx(
                    HANDLE(retained.as_raw_handle()),
                    FileStandardInfo,
                    (&mut info as *mut FILE_STANDARD_INFO).cast(),
                    std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
                )
            }
            .unwrap();
            assert!(info.DeletePending);
            let error = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap_err();
            assert_eq!(error.raw_os_error(), Some(5));
            eprintln!("#5030: departed registration DeletePending=true, open error={error}; parent read_dir succeeds={}", fs::read_dir(path.parent().unwrap()).is_ok());
        }

        assert_eq!(owner.waiter_count().unwrap(), 0);
        assert!(read_registration(&path).unwrap().is_none());
        drop(retained);
        owner.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    #[cfg(windows)]
    // Restores a Windows file attribute, without changing Unix permission bits.
    #[allow(clippy::permissions_set_readonly_false)]
    fn registration_permission_denied_is_still_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("read-only.json");
        fs::write(&path, b"{}").unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions.clone()).unwrap();
        let result = sweep_live_registrations(tmp.path());
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
        assert!(
            matches!(result, Err(CoordinatorError::Io(error)) if error.raw_os_error() == Some(5))
        );
    }

    #[test]
    fn waiter_times_out_when_owner_never_completes() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = TargetKey::repo_shared("repo-a", "issues");
        let owner = own(&coordinator, &key, JobPriority::Background);
        assert_eq!(owner.waiter_count().unwrap(), 0);
        assert_eq!(owner.priority(), JobPriority::Background);
        assert_eq!(owner.key().scope(), "issues");

        let waiter = match coordinator
            .request_job(&key, JobPriority::Background, Duration::from_secs(5))
            .unwrap()
        {
            JobAdmission::Joined(waiter) => waiter,
            JobAdmission::Owner(_) => panic!("owner already holds the target"),
        };
        assert_eq!(waiter.key().scope(), "issues");
        assert_eq!(owner.waiter_count().unwrap(), 1);
        let error = waiter
            .wait(Duration::from_millis(120))
            .expect_err("owner never completes");
        assert!(matches!(error, CoordinatorError::Timeout { .. }));
        owner.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn waiters_observe_failed_and_abandoned_outcomes() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = TargetKey::repo_shared("repo-a", "board");

        let owner = own(&coordinator, &key, JobPriority::Background);
        let waiter = match coordinator
            .request_job(&key, JobPriority::Background, Duration::from_secs(5))
            .unwrap()
        {
            JobAdmission::Joined(waiter) => waiter,
            JobAdmission::Owner(_) => panic!("expected join"),
        };
        owner
            .complete(JobOutcome::Failed {
                message: "disk full".to_string(),
            })
            .unwrap();
        assert_eq!(
            waiter.wait(Duration::ZERO).unwrap(),
            JobOutcome::Failed {
                message: "disk full".to_string()
            }
        );

        // Owner dropping without publishing surfaces OwnerGone.
        let owner = own(&coordinator, &key, JobPriority::Background);
        let waiter = match coordinator
            .request_job(&key, JobPriority::Background, Duration::from_secs(5))
            .unwrap()
        {
            JobAdmission::Joined(waiter) => waiter,
            JobAdmission::Owner(_) => panic!("expected join"),
        };
        drop(owner);
        assert_eq!(waiter.wait(Duration::ZERO).unwrap(), JobOutcome::OwnerGone);
    }

    // ------------------------------------------------------------------
    // Issue #4086: verification reservations outlive their claimant so a
    // background index job can never slip in between two retries.
    // ------------------------------------------------------------------

    fn verification_key() -> TargetKey {
        TargetKey::verification("repo-a", "wt-1")
    }

    #[test]
    fn spent_search_burst_does_not_wait_for_an_absent_reserved_claimant() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let search = TargetKey::search("repo-a", None);
        for _ in 0..MAX_CONSECUTIVE_INTERACTIVE_HEAVY_GRANTS {
            coordinator
                .acquire_interactive_search_heavy(&search, Duration::ZERO)
                .expect("spend search burst")
                .release()
                .unwrap();
        }
        coordinator
            .reserve_heavy(
                &verification_key(),
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                None,
            )
            .unwrap();

        coordinator
            .acquire_interactive_search_heavy(&search, Duration::ZERO)
            .expect("an absent reservation must not keep an idle host from serving search")
            .release()
            .unwrap();
        assert!(coordinator
            .heavy_reservation_path(&verification_key())
            .exists());

        // A live background waiter cannot take the reserved verification
        // slot either. Search must not yield to that blocked waiter.
        let background_key = TargetKey::repo_shared("repo-a", "files");
        let background = own(&coordinator, &background_key, JobPriority::Background);
        // Keep the same live queue state without a polling thread competing
        // for heavy.lock while search probes its eligibility.
        let pending_dir = coordinator.heavy_pending_dir();
        let target = background_key.file_stem();
        enroll_in_heavy_queue(&pending_dir, &target, JobPriority::Background).unwrap();
        let registration =
            heavy_queue_entry(&pending_dir, &target, JobPriority::Background).unwrap();
        let pending_path = pending_dir.join(format!("{}.json", uuid::Uuid::new_v4()));
        let pending_file = publish_live_registration(&pending_path, &registration).unwrap();
        assert!(coordinator
            .heavy_lease_status()
            .unwrap()
            .queue
            .iter()
            .any(|entry| entry.target.as_deref() == Some(target.as_str())
                && entry.priority == JobPriority::Background
                && entry.resident));
        assert!(matches!(
            background.acquire_heavy(Duration::ZERO),
            Err(CoordinatorError::Timeout { .. })
        ));
        coordinator
            .acquire_interactive_search_heavy(&search, Duration::ZERO)
            .expect("search must not defer to a waiter blocked by an absent reservation")
            .release()
            .unwrap();
        assert!(coordinator
            .heavy_reservation_path(&verification_key())
            .exists());
        coordinator
            .clear_heavy_reservation(&verification_key())
            .unwrap();
        background
            .acquire_heavy(Duration::ZERO)
            .expect("clearing the reservation lets the background claimant proceed")
            .release()
            .unwrap();
        drop(pending_file);
        fs::remove_file(pending_path).unwrap();
    }

    #[test]
    fn attempt_clear_preserves_a_successor_reservation() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let key = verification_key();
        let check = || Ok(false);
        for id in ["older", "successor"] {
            coordinator
                .reserve_heavy_for_attempt(
                    &key,
                    JobPriority::ManualRebuild,
                    VERIFICATION_RESERVATION_TTL,
                    None,
                    &HeavyAttempt {
                        id,
                        check_cancelled: &check,
                    },
                )
                .unwrap();
        }
        assert!(!coordinator
            .clear_heavy_reservation_for_attempt(&key, "older")
            .unwrap());
        let queue = coordinator.heavy_pool_status().unwrap().queue;
        assert_eq!(queue[0].attempt_id.as_deref(), Some("successor"));
        assert!(coordinator
            .clear_heavy_reservation_for_attempt(&key, "successor")
            .unwrap());
        assert!(coordinator.heavy_pool_status().unwrap().queue.is_empty());
    }

    #[test]
    fn cancelled_attempt_cannot_rearm_its_reservation() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let key = verification_key();
        let owner = own(&coordinator, &key, JobPriority::ManualRebuild);
        let cancelled = std::cell::Cell::new(false);
        let check = || Ok(cancelled.get());
        let attempt = HeavyAttempt {
            id: "cancelled",
            check_cancelled: &check,
        };
        coordinator
            .reserve_heavy_for_attempt(
                &key,
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                None,
                &attempt,
            )
            .unwrap();
        cancelled.set(true);
        assert!(coordinator
            .clear_heavy_reservation_for_attempt(&key, attempt.id)
            .unwrap());
        assert!(matches!(
            coordinator.reserve_heavy_for_attempt(
                &key,
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                None,
                &attempt
            ),
            Err(CoordinatorError::Cancelled { .. })
        ));
        assert!(matches!(
            owner.acquire_heavy_with_disk_budgets_for_attempt(
                Duration::ZERO,
                VERIFICATION_RESERVATION_TTL,
                &[],
                &attempt
            ),
            Err(CoordinatorError::Cancelled { .. })
        ));
        assert!(matches!(
            owner.acquire_exclusive_heavy_with_disk_budget_for_attempt(
                Duration::ZERO,
                VERIFICATION_RESERVATION_TTL,
                &[],
                &attempt
            ),
            Err(CoordinatorError::Cancelled { .. })
        ));
        assert!(!coordinator.heavy_reservation_path(&key).exists());
        assert!(coordinator.heavy_pool_status().unwrap().queue.is_empty());
    }

    #[test]
    fn attempt_cancel_racing_slot_grant_releases_the_slot_and_live_registration() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let key = verification_key();
        let owner = own(&coordinator, &key, JobPriority::ManualRebuild);
        let cancelled = std::rc::Rc::new(std::cell::Cell::new(false));
        let check = || Ok(cancelled.get());
        let attempt = HeavyAttempt {
            id: "racing",
            check_cancelled: &check,
        };
        let retained = std::rc::Rc::new(std::cell::RefCell::new(None));
        NEW_SLOT_CREATED_HOOK.with(|hook| {
            let cancelled = std::rc::Rc::clone(&cancelled);
            let retained = std::rc::Rc::clone(&retained);
            let root = tmp.path().to_path_buf();
            *hook.borrow_mut() = Some(Box::new(move |storage, file, root_file| {
                let observer = IndexCoordinator::open(root).unwrap();
                let queue = published_heavy_queue(&observer.heavy_pending_dir()).unwrap();
                assert!(queue[0].resident);
                assert_eq!(queue[0].attempt_id.as_deref(), Some("racing"));
                assert_eq!(queue[0].job_status, Some(JobStatus::Running));
                // Keep the actual acquisition's open file description alive,
                // modelling a descriptor retained by a concurrent process spawn.
                *retained.borrow_mut() = Some((
                    file.try_clone().unwrap(),
                    storage.join("heavy.lock"),
                    root_file.try_clone().unwrap(),
                ));
                cancelled.set(true);
            }));
        });
        assert!(matches!(
            owner.acquire_heavy_with_disk_budgets_for_attempt(
                Duration::ZERO,
                VERIFICATION_RESERVATION_TTL,
                &[],
                &attempt
            ),
            Err(CoordinatorError::Cancelled { .. })
        ));
        assert!(retained.borrow().is_some(), "the new-slot hook ran");
        assert!(coordinator.heavy_pool_status().unwrap().queue.is_empty());
        let probe = open_lock_file(&retained.borrow().as_ref().unwrap().1).unwrap();
        fs2::FileExt::try_lock_exclusive(&probe)
            .expect("Cancelled must retire the physical slot even with a retained alias");
        fs2::FileExt::unlock(&probe).unwrap();
        let root_probe = open_lock_file(&tmp.path().join("heavy.lock")).unwrap();
        fs2::FileExt::try_lock_exclusive(&root_probe)
            .expect("Cancelled must retire the compatibility lock even with a retained alias");
        fs2::FileExt::unlock(&root_probe).unwrap();
        let status = coordinator.heavy_pool_status().unwrap();
        assert_eq!(status.available, 1);
        assert!(status.queue.is_empty());
        cancelled.set(false);
        let successor = owner.acquire_heavy(Duration::ZERO).unwrap();
        drop(retained.borrow_mut().take());
        assert!(is_contended(
            &fs2::FileExt::try_lock_exclusive(&probe).unwrap_err()
        ));
        assert!(is_contended(
            &fs2::FileExt::try_lock_exclusive(&root_probe).unwrap_err()
        ));
        drop(successor);
    }

    #[test]
    fn terminal_job_sweep_preserves_deferred_and_unmatched_generations() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        for (scope, outcome) in [
            (
                "deferred",
                JobOutcome::Failed {
                    message: "host admission deferred".into(),
                },
            ),
            ("unmatched", JobOutcome::Completed),
            ("legacy", JobOutcome::Completed),
        ] {
            let key = TargetKey::verification(scope, "worktree");
            let owner = own(&coordinator, &key, JobPriority::ManualRebuild);
            coordinator
                .reserve_heavy(
                    &key,
                    JobPriority::ManualRebuild,
                    VERIFICATION_RESERVATION_TTL,
                    None,
                )
                .unwrap();
            owner.complete(outcome).unwrap();
            if scope == "unmatched" {
                let path = coordinator.target_state_path(&key);
                let mut state = read_state(&path).unwrap();
                state.epoch += 1;
                write_json_atomic(&path, &state).unwrap();
            } else if scope == "legacy" {
                let path = coordinator.heavy_reservation_path(&key);
                let mut entry: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                entry.as_object_mut().unwrap().remove("job_epoch");
                write_json_atomic(&path, &entry).unwrap();
            }
        }
        let queue = coordinator.heavy_pool_status().unwrap().queue;
        assert_eq!(
            queue.len(),
            3,
            "terminal metadata must not discard a deferred or unmatched claim"
        );
    }

    fn resident_verification_claim(
        coordinator: &IndexCoordinator,
        key: &TargetKey,
        waited: Duration,
    ) -> (File, PathBuf) {
        let dir = coordinator.heavy_pending_dir();
        fs::create_dir_all(&dir).unwrap();
        let mut registration =
            heavy_queue_entry(&dir, &key.file_stem(), JobPriority::ManualRebuild).unwrap();
        registration.queued_at_ms = Some(now_ms().saturating_sub(waited.as_millis() as u64));
        registration.position_until_ms =
            Some(now_ms().saturating_add(HEAVY_QUEUE_POSITION_TTL.as_millis() as u64));
        // A payload without a mode represents an older binary. It must be
        // treated conservatively as exclusive by a new pool reader.
        let mut payload = serde_json::to_value(registration).unwrap();
        payload.as_object_mut().unwrap().remove("mode");
        let registration = serde_json::from_value(payload).unwrap();
        // Real acquisition enrolls durably before publishing its resident
        // poller, so the same arrival must survive the fixture's next acquire.
        write_json_atomic(&coordinator.heavy_reservation_path(key), &registration).unwrap();
        let path = dir.join(format!("{}.json", uuid::Uuid::new_v4()));
        let file = publish_live_registration(&path, &registration).unwrap();
        (file, path)
    }

    #[test]
    fn successive_exclusive_batches_yield_to_an_earlier_legacy_claim() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 3).unwrap();
        let holder_key = TargetKey::verification("project-a", "holder");
        let holder = own(&coordinator, &holder_key, JobPriority::ManualRebuild);
        let first = holder
            .acquire_exclusive_heavy_with_disk_budget(Duration::ZERO, HANG_GUARD, &[])
            .unwrap();
        let first_id = first.id().to_string();
        let earlier_key = TargetKey::verification("project-b", "earlier");
        let earlier = own(&coordinator, &earlier_key, JobPriority::ManualRebuild);
        // The helper decodes a legacy registration with no command mode.
        let (pending, path) =
            resident_verification_claim(&coordinator, &earlier_key, Duration::ZERO);
        let arrival = coordinator.heavy_pool_status().unwrap().queue[0].queued_at_ms;

        first.release().unwrap();
        assert!(matches!(
            holder.acquire_exclusive_heavy_with_disk_budget(Duration::ZERO, HANG_GUARD, &[]),
            Err(CoordinatorError::Timeout { .. })
        ));
        let queue = coordinator.heavy_pool_status().unwrap().queue;
        assert_eq!(
            queue[0].target.as_deref(),
            Some(earlier_key.file_stem().as_str())
        );
        assert_eq!(queue[0].queued_at_ms, arrival);
        assert_eq!(queue[0].mode, HeavyQueueMode::Exclusive);
        let predecessor = earlier
            .acquire_exclusive_heavy_with_disk_budget(Duration::ZERO, HANG_GUARD, &[])
            .expect("the earlier legacy claim must run before the holder's next batch");
        drop(pending);
        fs::remove_file(path).unwrap();
        predecessor.release().unwrap();
        earlier.complete(JobOutcome::Completed).unwrap();

        let next = holder
            .acquire_exclusive_heavy_with_disk_budget(Duration::ZERO, HANG_GUARD, &[])
            .expect("the next exclusive batch runs after its predecessor releases");
        assert_ne!(next.id(), first_id);
        next.release().unwrap();
        holder.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn verification_pool_backfills_behind_a_resident_exclusive_claim() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 3).unwrap();
        let holder = own(
            &coordinator,
            &TargetKey::verification("repo", "holder"),
            JobPriority::ManualRebuild,
        );
        let first = holder.acquire_heavy(Duration::ZERO).unwrap();
        let exclusive_key = TargetKey::verification("repo", "exclusive");
        let exclusive = own(&coordinator, &exclusive_key, JobPriority::ManualRebuild);
        let (pending, path) =
            resident_verification_claim(&coordinator, &exclusive_key, Duration::ZERO);
        let later = own(
            &coordinator,
            &TargetKey::verification("repo", "later"),
            JobPriority::ManualRebuild,
        );
        let second = later
            .acquire_heavy(Duration::ZERO)
            .expect("a queued exclusive must allow bounded use of an idle shared slot");
        let status = coordinator.heavy_pool_status().unwrap();
        assert_eq!((status.capacity, status.used, status.available), (3, 2, 1));
        let head = serde_json::to_value(&status.queue[0]).unwrap();
        assert_eq!(head["mode"], "exclusive");
        assert!(head["scheduling_reason"]
            .as_str()
            .unwrap()
            .contains("backfill"));
        assert!(matches!(
            exclusive.acquire_exclusive_heavy_with_disk_budget(Duration::ZERO, HANG_GUARD, &[]),
            Err(CoordinatorError::Timeout { .. })
        ));
        second.release().unwrap();
        first.release().unwrap();
        exclusive
            .acquire_exclusive_heavy_with_disk_budget(Duration::ZERO, HANG_GUARD, &[])
            .expect("exclusive admission still waits until all shared holders leave")
            .release()
            .unwrap();
        drop(pending);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn verification_pool_drains_after_the_exclusive_backfill_window() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 3).unwrap();
        let holder = own(
            &coordinator,
            &TargetKey::verification("repo", "holder"),
            JobPriority::ManualRebuild,
        );
        let first = holder.acquire_heavy(Duration::ZERO).unwrap();
        let exclusive_key = TargetKey::verification("repo", "exclusive");
        let exclusive = own(&coordinator, &exclusive_key, JobPriority::ManualRebuild);
        let (pending, path) =
            resident_verification_claim(&coordinator, &exclusive_key, Duration::from_secs(61));
        let later = own(
            &coordinator,
            &TargetKey::verification("repo", "later"),
            JobPriority::ManualRebuild,
        );
        assert!(matches!(
            later.acquire_heavy(Duration::ZERO),
            Err(CoordinatorError::Timeout { .. })
        ));
        let status = coordinator.heavy_pool_status().unwrap();
        assert_eq!((status.used, status.available), (1, 2));
        let head = serde_json::to_value(&status.queue[0]).unwrap();
        assert!(head["scheduling_reason"]
            .as_str()
            .unwrap()
            .contains("draining"));
        first.release().unwrap();
        let lease = exclusive
            .acquire_exclusive_heavy_with_disk_budget(Duration::ZERO, HANG_GUARD, &[])
            .expect("draining must admit the exclusive before the later shared request");
        assert_eq!(coordinator.heavy_pool_status().unwrap().available, 0);
        lease.release().unwrap();
        drop(pending);
        fs::remove_file(path).unwrap();
        later
            .acquire_heavy(Duration::ZERO)
            .expect("later shared work resumes after the exclusive releases")
            .release()
            .unwrap();
    }

    #[test]
    fn reservation_diagnostics_identify_an_absent_attempt_head() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let key = verification_key();
        coordinator
            .reserve_heavy(
                &key,
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                None,
            )
            .unwrap();
        let path = coordinator.heavy_reservation_path(&key);
        let mut entry: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        entry["attempt_id"] = "waiting-attempt".into();
        write_json_atomic(&path, &entry).unwrap();
        let status = coordinator.heavy_pool_status().unwrap();
        assert_eq!(status.available, 1);
        let head = serde_json::to_value(&status.queue[0]).unwrap();
        assert_eq!(head["resident"], false);
        assert_eq!(head["attempt_id"], "waiting-attempt");
    }

    #[test]
    fn completed_job_reservation_releases_fifo_before_its_ttl() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let finished_key = TargetKey::verification("finished-project", "worktree");
        let finished = own(&coordinator, &finished_key, JobPriority::ManualRebuild);
        coordinator
            .reserve_heavy(
                &finished_key,
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                None,
            )
            .unwrap();
        finished.complete(JobOutcome::Completed).unwrap();

        let successor = own(&coordinator, &finished_key, JobPriority::ManualRebuild);
        assert!(
            !coordinator.heavy_reservation_path(&finished_key).exists(),
            "a new job must sweep terminal residue before replacing its epoch"
        );
        successor.complete(JobOutcome::Completed).unwrap();

        let retained = std::rc::Rc::new(std::cell::RefCell::new(None));
        POOL_ROOT_STATUS_HOOK.with(|hook| {
            let retained = std::rc::Rc::clone(&retained);
            *hook.borrow_mut() = Some(Box::new(move |allocator, root_probe| {
                *retained.borrow_mut() = Some((
                    allocator.try_clone().unwrap(),
                    root_probe.try_clone().unwrap(),
                ));
            }));
        });
        assert!(coordinator.heavy_pool_status().unwrap().queue.is_empty());
        assert!(
            retained.borrow().is_some(),
            "the status hook retained both probes"
        );
        assert!(!coordinator.heavy_reservation_path(&finished_key).exists());
        let released = [
            coordinator.root.join(VERIFICATION_ALLOCATOR_LOCK),
            coordinator.heavy_lock_path(),
        ]
        .map(|path| {
            let probe = open_lock_file(&path).unwrap();
            let result = fs2::FileExt::try_lock_exclusive(&probe);
            if result.is_ok() {
                fs2::FileExt::unlock(&probe).unwrap();
            }
            result
        });
        assert!(
            released.iter().all(Result::is_ok),
            "status must release allocator/root probes with retained aliases: {released:?}"
        );
        let next_key = TargetKey::verification("different-project", "worktree");
        let next = own(&coordinator, &next_key, JobPriority::ManualRebuild);
        let lease = next
            .acquire_heavy_with_disk_budgets(Duration::ZERO, VERIFICATION_RESERVATION_TTL, &[])
            .expect("a completed project must not stall another project until TTL");
        drop(retained.borrow_mut().take());
        let probe = open_lock_file(&coordinator.heavy_lock_path()).unwrap();
        assert!(is_contended(
            &fs2::FileExt::try_lock_exclusive(&probe).unwrap_err()
        ));
        drop(lease);
        next.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn deferred_verification_reservation_yields_immediately_and_rejoins_fifo() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let early_key = TargetKey::verification("early-project", "worktree");
        let early = own(&coordinator, &early_key, JobPriority::ManualRebuild);
        coordinator
            .reserve_heavy(
                &early_key,
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                None,
            )
            .unwrap();
        let path = coordinator.heavy_reservation_path(&early_key);
        let saved = read_registration(&path).unwrap().unwrap();
        early
            .complete(JobOutcome::Failed {
                message: "host admission deferred".into(),
            })
            .unwrap();

        let later_key = TargetKey::verification("later-project", "worktree");
        let later = own(&coordinator, &later_key, JobPriority::ManualRebuild);
        later
            .acquire_heavy(Duration::ZERO)
            .expect("a returned deferred attempt cannot use an idle slot")
            .release()
            .unwrap();
        let queue = coordinator.heavy_pool_status().unwrap().queue;
        assert_eq!(queue[0].job_status, Some(JobStatus::Failed));
        assert!(!queue[0].resident);
        assert_eq!(
            queue[0].bypass_reason.as_deref(),
            Some("non-resident admission-deferred reservation")
        );
        let retained = read_registration(&path).unwrap().unwrap();
        assert_eq!(retained.queued_at(), saved.queued_at());
        assert_eq!(retained.queue_seq, saved.queue_seq);
        assert_eq!(retained.reserved_until_ms, saved.reserved_until_ms);

        let exclusive = later
            .acquire_exclusive_heavy_with_disk_budget(Duration::ZERO, HANG_GUARD, &[])
            .expect("exclusive work must also pass an absent deferred attempt");
        let retry = own(&coordinator, &early_key, JobPriority::ManualRebuild);
        let check = || Ok(false);
        retry
            .inherit_heavy_reservation_for_attempt(&HeavyAttempt {
                id: "retry",
                check_cancelled: &check,
            })
            .unwrap();
        let returned = coordinator.heavy_pool_status().unwrap().queue;
        assert_eq!(returned[0].queued_at_ms, saved.queued_at());
        assert_eq!(returned[0].job_status, Some(JobStatus::Running));
        assert!(returned[0].bypass_reason.is_none());
        exclusive.release().unwrap();
        assert!(matches!(
            later.acquire_heavy(Duration::ZERO),
            Err(CoordinatorError::Timeout { .. })
        ));
        retry
            .acquire_heavy(Duration::ZERO)
            .unwrap()
            .release()
            .unwrap();
    }

    #[test]
    fn absent_verification_reservation_yields_without_losing_fifo() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let early_key = TargetKey::verification("repo", "early");
        let early = own(&coordinator, &early_key, JobPriority::ManualRebuild);
        coordinator
            .reserve_heavy(
                &early_key,
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                None,
            )
            .unwrap();
        let late = own(
            &coordinator,
            &TargetKey::verification("repo", "late"),
            JobPriority::ManualRebuild,
        );
        assert!(matches!(
            late.acquire_heavy(Duration::ZERO),
            Err(CoordinatorError::Timeout { .. })
        ));

        let path = coordinator.heavy_reservation_path(&early_key);
        let mut entry = read_registration(&path).unwrap().unwrap();
        let arrival = (entry.queued_at(), entry.queue_seq);
        entry.registered_at_ms = now_ms().saturating_sub(3 * 60 * 1000);
        write_json_atomic(&path, &entry).unwrap();
        let shared = late
            .acquire_heavy(Duration::ZERO)
            .expect("an absent reservation must not waste a free verification slot");
        shared.release().unwrap();
        let exclusive = late
            .acquire_exclusive_heavy_with_disk_budget(
                Duration::ZERO,
                VERIFICATION_RESERVATION_TTL,
                &[],
            )
            .expect("unknown exclusive commands must also pass an absent reservation");
        let saved = read_registration(&path).unwrap().unwrap();
        assert_eq!((saved.queued_at(), saved.queue_seq), arrival);
        assert_eq!(saved.reserved_until_ms, entry.reserved_until_ms);
        let queue = coordinator.heavy_pool_status().unwrap().queue;
        let diagnostic = serde_json::to_value(&queue[0]).unwrap();
        assert!(diagnostic["bypass_reason"]
            .as_str()
            .unwrap()
            .contains("non-resident"));

        assert!(matches!(
            early.acquire_heavy(Duration::ZERO),
            Err(CoordinatorError::Timeout { .. })
        ));
        let returned = coordinator.heavy_pool_status().unwrap().queue;
        assert_eq!(returned[0].queued_at_ms, arrival.0);
        assert!(serde_json::to_value(&returned[0]).unwrap()["bypass_reason"].is_null());
        exclusive.release().unwrap();
        assert!(
            matches!(
                late.acquire_heavy(Duration::ZERO),
                Err(CoordinatorError::Timeout { .. })
            ),
            "the returning claimant regains its earlier FIFO priority"
        );
        early
            .acquire_heavy(Duration::ZERO)
            .unwrap()
            .release()
            .unwrap();
        late.acquire_heavy(Duration::ZERO)
            .unwrap()
            .release()
            .unwrap();
    }

    #[test]
    fn heavy_reservation_counts_as_live_pending_without_a_holder() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let reservation = coordinator
            .reserve_heavy(
                &verification_key(),
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                Some("Issue 4086 RED"),
            )
            .expect("reserve");
        assert_eq!(reservation.priority, JobPriority::ManualRebuild);
        assert!(reservation.expires_at_ms > now_ms());

        // Nobody holds a lock on the reservation file, yet it is pending.
        assert!(coordinator
            .pending_higher_priority(JobPriority::Background)
            .unwrap());
        assert_eq!(coordinator.heavy_lease_status().unwrap().pending, 1);

        // A background index job defers for as long as the reservation lives.
        let index = own(
            &coordinator,
            &TargetKey::repo_shared("repo-a", "issues"),
            JobPriority::Background,
        );
        match index.acquire_heavy(Duration::from_millis(200)) {
            Ok(_) => panic!("background must defer to a live verification reservation"),
            Err(CoordinatorError::Timeout { .. }) => {}
            Err(other) => panic!("expected timeout, got {other:?}"),
        }

        assert!(coordinator
            .clear_heavy_reservation(&verification_key())
            .unwrap());
        assert!(!coordinator
            .pending_higher_priority(JobPriority::Background)
            .unwrap());
        let heavy = index.acquire_heavy(Duration::from_secs(5)).unwrap();
        drop(heavy);
        index.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn expired_heavy_reservation_is_swept_and_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        coordinator
            .reserve_heavy(
                &verification_key(),
                JobPriority::ManualRebuild,
                // Issue #4210 AC-4: a reservation whose TTL is zero is already
                // past its deadline when it is written, so the sweep below is
                // the first scan to see it. This used to reserve for 1ms and
                // sleep 20ms, which asked a runner to keep a deadline rather
                // than asking the coordinator a question about state.
                Duration::ZERO,
                None,
            )
            .unwrap();
        assert!(!coordinator
            .pending_higher_priority(JobPriority::Background)
            .unwrap());
        assert_eq!(coordinator.heavy_lease_status().unwrap().pending, 0);
        assert!(
            !coordinator
                .heavy_reservation_path(&verification_key())
                .exists(),
            "an expired reservation is swept on the first scan"
        );
    }

    #[test]
    fn granting_the_heavy_lease_clears_the_claimants_reservation() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        coordinator
            .reserve_heavy(
                &verification_key(),
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                None,
            )
            .unwrap();
        let guard = own(
            &coordinator,
            &verification_key(),
            JobPriority::ManualRebuild,
        );
        // The claimant's own reservation never defers the claimant itself.
        let heavy = guard
            .acquire_heavy_with_ttl(Duration::from_millis(250), Duration::from_secs(60))
            .expect("the reserving claimant acquires immediately");
        assert!(!coordinator
            .heavy_reservation_path(&verification_key())
            .exists());
        assert_eq!(coordinator.heavy_lease_status().unwrap().pending, 0);
        drop(heavy);
        guard.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn expired_sweep_preserves_a_reservation_renewed_after_its_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = verification_key();
        coordinator
            .reserve_heavy(&key, JobPriority::ManualRebuild, Duration::ZERO, None)
            .unwrap();
        let path = coordinator.heavy_reservation_path(&key);
        let snapshot = read_registration(&path).unwrap().unwrap();
        let swept_at = now_ms();
        assert!(!snapshot.outlives(swept_at));

        // The sweeper already chose the expired entry, but another process
        // publishes its next reservation before the physical delete.
        coordinator
            .reserve_heavy(
                &key,
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                Some("renewed after the sweep snapshot"),
            )
            .unwrap();
        let renewed = fs::read(&path).unwrap();
        let kept = sweep_heavy_queue_entry(&path, swept_at)
            .unwrap()
            .expect("the current scan must retain the renewed claimant");
        assert!(kept.outlives(swept_at));
        assert_eq!(
            fs::read(&path).expect("the renewed reservation must survive stale cleanup"),
            renewed
        );
        assert_eq!(coordinator.heavy_lease_status().unwrap().pending, 1);
    }

    // ------------------------------------------------------------------
    // Issue #4169: a freed heavy lease is handed to the claimant that has
    // been queued longest, and a claimant that had to give up keeps its
    // place in the queue.
    // ------------------------------------------------------------------

    fn wait_until(mut done: impl FnMut() -> bool, context: &str) {
        let started = Instant::now();
        while !done() {
            assert!(
                // test-hygiene: allow-wall-clock-deadline Hang guard only; the observed condition decides the verdict.
                started.elapsed() < crate::deadline_budget::HANG_GUARD,
                "{context}"
            );
            // test-hygiene: allow-short-duration Polling interval inside the hang-guard loop; the observed condition decides.
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Plant a queue place for `target` that arrived at `queued_at_ms`, with no
    /// arrival number, exactly as a claimant of an older build would have left
    /// one. Seeding the millisecond is what lets a test decide the thing CI
    /// could only stumble into: whether two claimants share one.
    fn seed_queue_place(dir: &Path, target: &str, queued_at_ms: u64) {
        fs::create_dir_all(dir).unwrap();
        write_json_atomic(
            &heavy_queue_entry_path(dir, target),
            &Registration {
                schema_version: COORDINATOR_SCHEMA_VERSION,
                owner: OwnerIdentity::current(),
                attempt_id: None,
                job_epoch: None,
                priority: JobPriority::ManualRebuild,
                mode: HeavyQueueMode::Exclusive,
                disk_budgets: None,
                registered_at_ms: queued_at_ms,
                reserved_until_ms: None,
                reason: None,
                target: Some(target.to_string()),
                queued_at_ms: Some(queued_at_ms),
                queue_seq: None,
                position_until_ms: Some(
                    now_ms().saturating_add(HEAVY_QUEUE_POSITION_TTL.as_millis() as u64),
                ),
            },
        )
        .unwrap();
    }

    /// A holder frees the heavy lease while a waiter is queued for it and a
    /// newcomer walks up at that exact instant. The newcomer must not be
    /// served; the waiter must.
    ///
    /// `share_one_arrival_millisecond` decides whether the two claimants are
    /// recorded as having arrived at the same millisecond — the state a loaded
    /// runner reaches by chance and the only state this scenario ever failed
    /// in (Issue #4210).
    fn a_newcomer_queues_behind_the_waiter(share_one_arrival_millisecond: bool) {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let waiter_key = TargetKey::verification("repo", "waiter");
        let newcomer_key = TargetKey::verification("repo", "newcomer");
        if share_one_arrival_millisecond {
            // The tie used to fall through to the target name, and this is the
            // direction that decided it wrongly.
            assert!(
                newcomer_key.file_stem() < waiter_key.file_stem(),
                "the newcomer must be the one a name-ordered tie would favour"
            );
            let arrived_at_ms = now_ms();
            let pending_dir = coordinator.heavy_pending_dir();
            seed_queue_place(&pending_dir, &waiter_key.file_stem(), arrived_at_ms);
            seed_queue_place(&pending_dir, &newcomer_key.file_stem(), arrived_at_ms);
        }
        let holder = own(
            &coordinator,
            &TargetKey::verification("repo", "holder"),
            JobPriority::ManualRebuild,
        );
        let heavy = holder
            .acquire_heavy_with_ttl(Duration::from_secs(5), Duration::from_secs(60))
            .unwrap();

        let root = coordinator.root().to_path_buf();
        let (release_waiter, release_requested) = std::sync::mpsc::channel();
        let (granted_tx, granted_rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn({
            let waiter_key = waiter_key.clone();
            move || {
                let coordinator = open(&root);
                let guard = own(&coordinator, &waiter_key, JobPriority::ManualRebuild);
                let lease = guard
                    .acquire_heavy_with_ttl(Duration::from_secs(60), Duration::from_secs(60))
                    .expect("the queued waiter must be served once the lease frees");
                granted_tx.send(()).expect("report the grant");
                // Also release the lease if the test panics and drops the sender.
                let _ = release_requested.recv();
                lease.release().unwrap();
                guard.complete(JobOutcome::Completed).unwrap();
            }
        });
        // A queue place on its own is not a claimant standing in line: it
        // carries no reservation, so it is never counted as pending. Reaching
        // one pending claimant therefore means the waiter has taken its
        // liveness lock, and so that it enrolled before anything below runs.
        wait_until(
            || coordinator.heavy_lease_status().unwrap().pending >= 1,
            "the waiter must become visible in the queue",
        );

        // The lease frees while the waiter is between polls — the exact
        // instant a newcomer used to win.
        drop(heavy);
        let newcomer = own(&coordinator, &newcomer_key, JobPriority::ManualRebuild);
        let refused =
            newcomer.acquire_heavy_with_ttl(Duration::from_secs(1), Duration::from_secs(60));
        assert!(
            matches!(refused, Err(CoordinatorError::Timeout { .. })),
            "a newcomer must queue behind the waiter instead of taking the freed lease"
        );
        crate::test_support::recv_event(
            &granted_rx,
            "the earliest waiter to be granted the freed lease",
        );

        release_waiter.send(()).expect("release the granted waiter");
        waiter.join().unwrap();
        newcomer.complete(JobOutcome::Completed).unwrap();
        holder.complete(JobOutcome::Completed).unwrap();
    }

    /// AC-1 / AC-5: a claimant that never queued must not take a lease a
    /// waiter has been queued for. Before the queue existed the freed lease
    /// went to whoever probed the kernel lock first, and a newcomer probes it
    /// the instant it starts while a waiter is asleep between polls — which is
    /// how #4119 spent 50 minutes waiting without ever getting a turn.
    #[test]
    fn a_newcomer_never_overtakes_a_queued_waiter() {
        a_newcomer_queues_behind_the_waiter(false);
    }

    /// Issue #4210: the same scenario with the two claimants recorded as having
    /// arrived in the same millisecond.
    ///
    /// That is the whole of the flake that stopped every Linux job on `develop`.
    /// Arrival was kept in milliseconds, so two claimants that joined inside
    /// one compared equal and service order fell through to the target name —
    /// and `repo--verification--newcomer` sorts before `repo--verification--waiter`.
    /// An instrumented sweep of 160 runs measured it exactly: 9 runs recorded
    /// the same millisecond and all 9 failed; the other 151 recorded different
    /// milliseconds and all 151 passed. The test above can only reach that
    /// state by luck, which is why it read as a wall-clock flake. This one puts
    /// the coordinator in it deliberately, so the outcome turns on the ordering
    /// mechanism and not on how fast the machine happens to be.
    #[test]
    fn a_newcomer_never_overtakes_a_waiter_that_queued_in_the_same_millisecond() {
        a_newcomer_queues_behind_the_waiter(true);
    }

    /// Issue #4210 AC-3: the ordering itself, stated without a clock. Claimants
    /// that join one after another are served in that order however many of
    /// them a single millisecond holds, because each draws a number and the
    /// numbers, unlike the milliseconds, are strictly increasing.
    #[test]
    fn arrivals_that_share_a_millisecond_are_still_strictly_ordered() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("heavy.pending");
        let joined: Vec<(u64, Option<u64>)> = (0..8)
            .map(|slot| {
                enroll_in_heavy_queue(
                    &dir,
                    &format!("repo--verification--wt{slot}"),
                    JobPriority::ManualRebuild,
                )
                .unwrap()
            })
            .collect();
        for (earlier, later) in joined.iter().zip(joined.iter().skip(1)) {
            assert!(
                (earlier.0, earlier.1) < (later.0, later.1),
                "a claimant that joined first must rank first: {earlier:?} vs {later:?}"
            );
        }

        // Coming back for a place already earned keeps the arrival that earned
        // it, so a claimant that gave up and reran does not fall behind the
        // claimants that queued while it was away.
        let rejoined =
            enroll_in_heavy_queue(&dir, "repo--verification--wt0", JobPriority::ManualRebuild)
                .unwrap();
        assert_eq!(rejoined, joined[0]);
    }

    #[test]
    fn incomplete_unlocked_registration_is_still_swept() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("orphan.json");
        let file = File::create(&path).unwrap();
        file.set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        drop(file);
        assert!(sweep_live_registrations(tmp.path()).unwrap().is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn target_reservation_contention_preserves_the_predecessor_epoch() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let key = verification_key();
        let predecessor = own(&coordinator, &key, JobPriority::ManualRebuild);
        coordinator
            .reserve_heavy(
                &key,
                JobPriority::ManualRebuild,
                VERIFICATION_RESERVATION_TTL,
                None,
            )
            .unwrap();
        predecessor
            .complete(JobOutcome::Failed {
                message: "host admission deferred".into(),
            })
            .unwrap();
        let state = fs::read(coordinator.target_state_path(&key)).unwrap();
        let path = coordinator.heavy_reservation_path(&key);
        let before = fs::read(&path).unwrap();
        let probe = open_lock_file(&path).unwrap();
        fs2::FileExt::lock_exclusive(&probe).unwrap();
        assert!(
            matches!(
                coordinator.request_job(&key, JobPriority::ManualRebuild, Duration::ZERO),
                Err(CoordinatorError::Timeout { .. })
            ),
            "a transient reservation read must remain retryable admission"
        );
        assert_eq!(
            fs::read(coordinator.target_state_path(&key)).unwrap(),
            state
        );
        drop(probe);
        assert_eq!(fs::read(&path).unwrap(), before);
        let successor = own(&coordinator, &key, JobPriority::ManualRebuild);
        let check = || Ok(false);
        let probe = open_lock_file(&path).unwrap();
        fs2::FileExt::lock_exclusive(&probe).unwrap();
        assert!(
            matches!(
                successor.inherit_heavy_reservation_for_attempt(&HeavyAttempt {
                    id: "successor",
                    check_cancelled: &check,
                }),
                Err(CoordinatorError::Timeout { .. })
            ),
            "inheritance must also leave transient contention retryable"
        );
        drop(probe);
        assert_eq!(fs::read(&path).unwrap(), before);
        successor
            .inherit_heavy_reservation_for_attempt(&HeavyAttempt {
                id: "successor",
                check_cancelled: &check,
            })
            .unwrap();
        let inherited = read_registration(&path).unwrap().unwrap();
        assert_eq!(inherited.attempt_id.as_deref(), Some("successor"));
    }

    #[test]
    fn a_damaged_reservation_does_not_hold_back_the_device() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let damaged = coordinator.heavy_reservation_path(&TargetKey::verification("repo", "gone"));
        let key = TargetKey::verification("repo", "next");
        let guard = own(&coordinator, &key, JobPriority::ManualRebuild);
        for content in ["", "{\"schema_version\":1"] {
            fs::create_dir_all(damaged.parent().unwrap()).unwrap();
            fs::write(&damaged, content).unwrap();
            assert!(
                matches!(
                    guard.acquire_heavy_with_ttl(Duration::ZERO, HANG_GUARD),
                    Err(CoordinatorError::Timeout { .. })
                ),
                "a fresh one may still belong to a claimant"
            );
            File::options()
                .write(true)
                .open(&damaged)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH)
                .unwrap();
            let lease = guard
                .acquire_heavy_with_ttl(Duration::ZERO, HANG_GUARD)
                .expect("damage left behind must not block the queue");
            assert!(!damaged.exists());
            lease.release().unwrap();
        }
    }

    #[test]
    fn transient_registration_read_failure_keeps_fifo_arrival() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let first_key = TargetKey::verification("repo", "first");
        let later_key = TargetKey::verification("repo", "later");
        let first = own(&coordinator, &first_key, JobPriority::ManualRebuild);
        let check = || Ok(false);
        let attempt = HeavyAttempt {
            id: "transient",
            check_cancelled: &check,
        };
        coordinator
            .reserve_heavy_for_attempt(
                &first_key,
                JobPriority::ManualRebuild,
                Duration::from_secs(60),
                None,
                &attempt,
            )
            .unwrap();
        coordinator
            .reserve_heavy(
                &later_key,
                JobPriority::ManualRebuild,
                Duration::from_secs(60),
                None,
            )
            .unwrap();
        let queued = coordinator.heavy_lease_status().unwrap().queue[0].clone();
        let path = coordinator.heavy_reservation_path(&first_key);
        let queue_seq = read_registration(&path).unwrap().unwrap().queue_seq;
        let before = fs::read(&path).unwrap();
        let locked = open_lock_file(&path).unwrap();
        fs2::FileExt::lock_exclusive(&locked).unwrap();
        assert!(
            matches!(read_registration(&path), Err(CoordinatorError::Io(err)) if is_contended(&err)),
            "inject a registration read failure through a separate lock handle"
        );

        let later = own(&coordinator, &later_key, JobPriority::ManualRebuild);
        assert!(
            matches!(
                later.acquire_heavy_with_ttl(Duration::ZERO, Duration::from_secs(60)),
                Err(CoordinatorError::Timeout { .. })
            ),
            "an unreadable earlier reservation must not permit overtaking"
        );
        let result = first.acquire_heavy_with_disk_budgets_for_attempt(
            Duration::ZERO,
            Duration::from_secs(60),
            &[],
            &attempt,
        );
        assert!(
            matches!(result, Err(CoordinatorError::Timeout { .. })),
            "retry an unreadable arrival instead of replacing it: {:?}",
            result.err()
        );

        fs2::FileExt::unlock(&locked).unwrap();
        drop(locked);
        assert_eq!(fs::read(&path).unwrap(), before);

        let checks = std::cell::Cell::new(0);
        let locked_after_enrollment = std::cell::RefCell::new(None);
        let check = || {
            if checks.replace(checks.get() + 1) == 1 {
                // The first check enrolled; the second precedes live publication.
                let before = fs::read(&path).unwrap();
                let file = open_lock_file(&path).unwrap();
                fs2::FileExt::lock_exclusive(&file).unwrap();
                *locked_after_enrollment.borrow_mut() = Some((file, before));
            }
            Ok(false)
        };
        assert!(matches!(
            first.acquire_heavy_with_disk_budgets_for_attempt(
                Duration::ZERO,
                Duration::from_secs(60),
                &[],
                &HeavyAttempt {
                    id: attempt.id,
                    check_cancelled: &check,
                },
            ),
            Err(CoordinatorError::Timeout { .. })
        ));
        let (file, before) = locked_after_enrollment.borrow_mut().take().unwrap();
        fs2::FileExt::unlock(&file).unwrap();
        drop(file);
        assert_eq!(fs::read(&path).unwrap(), before);
        let queue = coordinator.heavy_lease_status().unwrap().queue;
        assert_eq!(
            queue[0].target.as_deref(),
            Some(first_key.file_stem().as_str())
        );
        assert_eq!(queue[0].queued_at_ms, queued.queued_at_ms);
        assert_eq!(
            read_registration(&path).unwrap().unwrap().queue_seq,
            queue_seq
        );
        assert_eq!(queue[0].attempt_id.as_deref(), Some(attempt.id));
        let lease = first
            .acquire_heavy_with_ttl(Duration::from_secs(1), Duration::from_secs(60))
            .expect("retry after the transient lock keeps the first turn");
        lease.release().unwrap();
        first.complete(JobOutcome::Completed).unwrap();
        later.complete(JobOutcome::Completed).unwrap();
    }

    /// AC-3 / AC-2: a claimant that spent its whole wait budget and gave up
    /// keeps its arrival time, so its rerun stays ahead of a claimant that
    /// queued later — and the published queue says so, with an identifier and
    /// a wait time per entry.
    #[test]
    fn a_deferred_claimant_keeps_its_place_and_the_queue_shows_it() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let holder = own(
            &coordinator,
            &TargetKey::verification("repo", "holder"),
            JobPriority::ManualRebuild,
        );
        let heavy = holder
            .acquire_heavy_with_ttl(Duration::from_secs(5), Duration::from_secs(60))
            .unwrap();

        // The first claimant runs out of budget and returns `deferred`. A zero
        // budget is spent by the first probe of the held lease, so the refusal
        // follows from the holder rather than from how long the claimant slept.
        let early_key = TargetKey::verification("repo", "early");
        let early = own(&coordinator, &early_key, JobPriority::ManualRebuild);
        assert!(
            matches!(
                early.acquire_heavy_with_ttl(Duration::ZERO, Duration::from_secs(60)),
                Err(CoordinatorError::Timeout { .. })
            ),
            "the held lease must defer the first claimant"
        );

        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let claim = |label: &'static str, guard: TargetJobGuard| {
            let order = std::sync::Arc::clone(&order);
            std::thread::spawn(move || {
                let lease = guard
                    .acquire_heavy_with_ttl(Duration::from_secs(60), Duration::from_secs(60))
                    .unwrap_or_else(|err| panic!("{label} must be granted the lease: {err}"));
                order.lock().unwrap().push(label.to_string());
                lease.release().unwrap();
                guard.complete(JobOutcome::Completed).unwrap();
            })
        };

        // A second claimant queues only after the first one gave up, so wall
        // clock order and queue order disagree unless the place is kept.
        let late_key = TargetKey::verification("repo", "late");
        let late = claim(
            "late",
            own(&coordinator, &late_key, JobPriority::ManualRebuild),
        );
        wait_until(
            || coordinator.heavy_lease_status().unwrap().pending >= 1,
            "the second claimant must become visible in the queue",
        );
        let early = claim("early", early);
        wait_until(
            || coordinator.heavy_lease_status().unwrap().queue.len() >= 2,
            "both claimants must be visible in the queue",
        );

        let queue = coordinator.heavy_lease_status().unwrap().queue;
        assert_eq!(
            queue[0].target.as_deref(),
            Some(early_key.file_stem().as_str()),
            "the deferred claimant keeps its place: {queue:?}"
        );
        assert_eq!(
            queue[1].target.as_deref(),
            Some(late_key.file_stem().as_str()),
            "{queue:?}"
        );
        assert!(
            queue[0].queued_at_ms <= queue[1].queued_at_ms,
            "the queue is ordered by arrival: {queue:?}"
        );
        assert!(
            queue[0].waiting_ms >= queue[1].waiting_ms,
            "the earliest entry has waited longest: {queue:?}"
        );

        drop(heavy);
        early.join().unwrap();
        late.join().unwrap();
        assert_eq!(
            order.lock().unwrap().clone(),
            vec!["early".to_string(), "late".to_string()],
            "the freed lease is handed out in queue order"
        );
        holder.complete(JobOutcome::Completed).unwrap();
    }

    #[test]
    fn reserved_waiter_blocks_equal_priority_newcomer_between_retries() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let early_key = TargetKey::verification("repo", "early");
        coordinator
            .reserve_heavy(
                &early_key,
                JobPriority::ManualRebuild,
                Duration::from_secs(60),
                None,
            )
            .unwrap();
        let late = own(
            &coordinator,
            &TargetKey::verification("repo", "late"),
            JobPriority::ManualRebuild,
        );
        assert!(
            matches!(
                late.acquire_heavy_with_ttl(Duration::ZERO, Duration::from_secs(60)),
                Err(CoordinatorError::Timeout { .. })
            ),
            "a newcomer must wait even while the first claimant is between retries"
        );
        coordinator.clear_heavy_reservation(&early_key).unwrap();
        let lease = late
            .acquire_heavy_with_ttl(Duration::ZERO, Duration::from_secs(60))
            .expect("clearing the reservation lets the next claimant proceed");
        lease.release().unwrap();
    }

    #[test]
    fn verification_waiter_keeps_fifo_when_its_reservation_expires() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = IndexCoordinator::open_verification(tmp.path(), 1).unwrap();
        let holder = own(
            &coordinator,
            &TargetKey::verification("holder-repo", "holder"),
            JobPriority::ManualRebuild,
        );
        let lease = holder.acquire_heavy(Duration::ZERO).unwrap();
        let early = TargetKey::verification("early-repo", "early");
        let later = TargetKey::verification("later-repo", "later");
        let waiter = own(&coordinator, &early, JobPriority::ManualRebuild);
        let path = coordinator.heavy_reservation_path(&early);
        enroll_in_heavy_queue(
            &coordinator.heavy_pending_dir(),
            &early.file_stem(),
            JobPriority::ManualRebuild,
        )
        .unwrap();
        let mut entry = read_registration(&path).unwrap().unwrap();
        entry.queued_at_ms = Some(1);
        write_json_atomic(&path, &entry).unwrap();
        let arrival = (entry.queued_at(), entry.queue_seq);
        coordinator
            .reserve_heavy(&later, JobPriority::ManualRebuild, HANG_GUARD, None)
            .unwrap();

        // Simulate the durable position expiring after the live waiter joins.
        REGISTRATION_SNAPSHOT_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                let mut entry = read_registration(&path).unwrap().unwrap();
                entry.position_until_ms = Some(0);
                write_json_atomic(&path, &entry).unwrap();
            }));
        });
        assert!(matches!(
            waiter.acquire_heavy_with_disk_budgets(Duration::ZERO, HANG_GUARD, &[]),
            Err(CoordinatorError::Timeout { .. })
        ));
        let queue = coordinator.heavy_pool_status().unwrap().queue;
        assert_eq!(queue[0].target.as_deref(), Some(early.file_stem().as_str()));
        let reservation = read_registration(&coordinator.heavy_reservation_path(&early))
            .unwrap()
            .unwrap();
        assert_eq!((reservation.queued_at(), reservation.queue_seq), arrival);
        assert_eq!(queue[1].target.as_deref(), Some(later.file_stem().as_str()));
        lease.release().unwrap();
        waiter
            .acquire_heavy_with_disk_budgets(Duration::ZERO, HANG_GUARD, &[])
            .unwrap()
            .release()
            .unwrap();
    }

    #[test]
    fn verification_poll_timeout_keeps_a_live_reservation() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let holder = own(
            &coordinator,
            &TargetKey::verification("repo", "holder"),
            JobPriority::ManualRebuild,
        );
        let lease = holder.acquire_heavy(Duration::ZERO).unwrap();
        let key = TargetKey::verification("repo", "waiter");
        let waiter = own(&coordinator, &key, JobPriority::ManualRebuild);
        for _ in 0..2 {
            assert!(matches!(
                waiter.acquire_heavy(Duration::ZERO),
                Err(CoordinatorError::Timeout { .. })
            ));
            assert_eq!(
                coordinator.heavy_lease_status().unwrap().queue.len(),
                1,
                "the waiter must remain pending between bounded polling calls"
            );
        }
        lease.release().unwrap();
        waiter
            .acquire_heavy(Duration::ZERO)
            .unwrap()
            .release()
            .unwrap();
    }

    /// Every queue record the predicate can be asked about, so the invariants
    /// below are checked against the whole space rather than a chosen corner.
    fn every_queue_record() -> Vec<QueueRecord> {
        let mut records = Vec::new();
        for priority in [
            JobPriority::InteractiveSearch,
            JobPriority::ManualRebuild,
            JobPriority::Background,
        ] {
            for queued_at_ms in [10_u64, 20, 30] {
                // Issue #4210 widened arrival with a number, including the
                // `None` an older payload carries, so the invariants below
                // still cover the whole space the predicate can be asked about.
                for queue_seq in [None, Some(1_u64), Some(2)] {
                    for target in [Some("a"), Some("b"), None] {
                        for waiting in [false, true] {
                            for present in [false, true] {
                                records.push(QueueRecord {
                                    target: target.map(str::to_string),
                                    priority,
                                    mode: HeavyQueueMode::Exclusive,
                                    disk_budgets: None,
                                    queued_at_ms,
                                    queue_seq,
                                    waiting,
                                    present,
                                    attempt_id: None,
                                    job_status: None,
                                    bypass_reason: None,
                                });
                            }
                        }
                    }
                }
            }
        }
        records
    }

    /// Issue #1939 raised this against the queue after its own burst cap
    /// livelocked: a scheme where claimants defer to one another can reach a
    /// state where every claimant yields and a free lease is taken by nobody.
    ///
    /// It cannot happen here, and the reason is structural rather than lucky.
    /// `blocks` is derived from `rank`, a strict total order, and only ever
    /// answers true for a claimant that ranks *strictly* ahead. A strict order
    /// is asymmetric, so "A defers to B" and "B defers to A" cannot both hold.
    #[test]
    fn deferral_is_asymmetric_so_two_claimants_never_defer_to_each_other() {
        let records = every_queue_record();
        for left in &records {
            for right in &records {
                if left.blocks(right) {
                    assert!(
                        !right.blocks(left),
                        "mutual deferral between {left:?} and {right:?}"
                    );
                }
            }
        }
    }

    /// Asymmetry rules out a two-party standoff; this rules out a deferral
    /// cycle of any length, which is what a livelock actually is.
    ///
    /// `blocks` answers true only when the blocker ranks strictly ahead — the
    /// priority branch implies it, because `rank` compares priority first, and
    /// the queue branch requires it outright. A relation contained in a strict
    /// order cannot contain a cycle, so every queue has a claimant that defers
    /// to nobody and the chain always terminates.
    ///
    /// That head-of-queue claimant may be a reservation with no process behind
    /// it (Issue #4086 keeps a claimant's turn between its retries). Waiting
    /// for it is a *bounded* wait, not a livelock: the reservation lapses at
    /// its TTL and the next claimant is served.
    #[test]
    fn deferral_never_forms_a_cycle() {
        let records = every_queue_record();
        for left in &records {
            for right in &records {
                if left.blocks(right) {
                    assert!(
                        left.rank() < right.rank(),
                        "a blocker must rank strictly ahead: {left:?} blocks {right:?}"
                    );
                }
            }
        }
        // The consequence, checked directly: every queue has a head that
        // defers to nobody, so the chain of deferrals always terminates.
        for window in records.windows(7) {
            let head = window
                .iter()
                .min_by(|left, right| left.rank().cmp(&right.rank()))
                .expect("a non-empty window has a lowest-ranked record");
            assert!(
                !window
                    .iter()
                    .any(|other| other.target != head.target && other.blocks(head)),
                "the head of the queue must defer to nobody: {head:?} in {window:?}"
            );
        }
    }

    #[test]
    fn heavy_lease_status_reports_holder_kind_and_index_estimate() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let key = TargetKey::repo_shared("repo-a", "issues");
        let index = own(&coordinator, &key, JobPriority::Background);
        let heavy = index
            .acquire_heavy_with_ttl(Duration::from_secs(5), INDEX_HEAVY_LEASE_TTL)
            .unwrap();

        let status = coordinator.heavy_lease_status().unwrap();
        assert_eq!(status.holder_kind, Some(HeavyHolderKind::Index));
        assert!(status.expires_at_ms.is_some(), "index leases carry a TTL");
        assert_eq!(status.remaining_batches, None);
        assert_eq!(status.estimated_remaining_ms, None);

        // The runner publishes its batch progress next to the ticket.
        coordinator
            .write_heavy_progress(&HeavyProgress {
                target: key.file_stem(),
                done: 10,
                total: 100,
                batch_size: 16,
                batch_ms: 2_000,
                updated_at_ms: now_ms(),
                model_state: Some("warming".into()),
                model_load_ms: Some(0),
            })
            .unwrap();
        let status = coordinator.heavy_lease_status().unwrap();
        // ceil(90 / 16) = 6 batches × 2 s each.
        assert_eq!(status.remaining_batches, Some(6));
        assert_eq!(status.estimated_remaining_ms, Some(12_000));
        assert_eq!(status.model_state.as_deref(), Some("warming"));
        assert_eq!(status.model_load_ms, Some(0));

        // Progress written for another target is not attributed to this holder.
        coordinator
            .write_heavy_progress(&HeavyProgress {
                target: "repo-b--files--wt".to_string(),
                done: 0,
                total: 1_000,
                batch_size: 16,
                batch_ms: 9_000,
                updated_at_ms: now_ms(),
                model_state: Some("warm".into()),
                model_load_ms: Some(16_000),
            })
            .unwrap();
        let status = coordinator.heavy_lease_status().unwrap();
        assert_eq!(status.remaining_batches, None);
        assert_eq!(status.estimated_remaining_ms, None);
        assert_eq!(status.model_state, None);
        assert_eq!(status.model_load_ms, None);
        drop(heavy);
        index.complete(JobOutcome::Completed).unwrap();

        let guard = own(
            &coordinator,
            &verification_key(),
            JobPriority::ManualRebuild,
        );
        let heavy = guard
            .acquire_heavy_with_ttl(Duration::from_secs(5), Duration::from_secs(600))
            .unwrap();
        let status = coordinator.heavy_lease_status().unwrap();
        assert_eq!(status.holder_kind, Some(HeavyHolderKind::Verification));
        assert_eq!(status.estimated_remaining_ms, status.remaining_ms);
        drop(heavy);
        guard.complete(JobOutcome::Completed).unwrap();

        assert_eq!(coordinator.heavy_lease_status().unwrap().holder_kind, None);
        assert_eq!(HeavyHolderKind::Index.as_str(), "index");
        assert_eq!(HeavyHolderKind::Verification.as_str(), "verification");
        assert_eq!(HeavyHolderKind::Other.as_str(), "other");
    }

    /// Issue #4280 AC-2: a verification holder publishes how many commands its
    /// run has left and how long each takes, so a waiter reads a real ETA and
    /// whether another command follows, instead of only the TTL remainder.
    #[test]
    fn heavy_lease_status_reports_a_verification_runs_remaining_commands() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let guard = own(
            &coordinator,
            &verification_key(),
            JobPriority::ManualRebuild,
        );
        let heavy = guard
            .acquire_heavy_with_ttl(Duration::from_secs(5), Duration::from_secs(2_700))
            .unwrap();

        // Nothing has finished yet: the commands still to run are known, their
        // pace is not, so the TTL remainder stays the estimate.
        heavy.publish_progress(0, 3, 0).unwrap();
        let status = coordinator.heavy_lease_status().unwrap();
        assert_eq!(status.remaining_batches, Some(3));
        assert_eq!(status.estimated_remaining_ms, status.remaining_ms);

        // One command took 40 s and two are left.
        heavy.publish_progress(1, 3, 40_000).unwrap();
        let status = coordinator.heavy_lease_status().unwrap();
        assert_eq!(status.remaining_batches, Some(2));
        assert_eq!(status.estimated_remaining_ms, Some(80_000));

        drop(heavy);
        guard.complete(JobOutcome::Completed).unwrap();
    }

    /// Issue #4280 AC-1: a holder that finishes one run and immediately starts
    /// the next rejoins the queue behind the claimant that waited through the
    /// first one. Granting consumed its earlier place, so the second run is a
    /// newcomer and never chains batches past a waiter.
    #[test]
    fn a_holder_that_comes_straight_back_queues_behind_the_waiter() {
        let tmp = tempfile::tempdir().unwrap();
        let coordinator = open(tmp.path());
        let holder_key = TargetKey::verification("repo", "holder");
        let waiter_key = TargetKey::verification("repo", "waiter");
        let holder = own(&coordinator, &holder_key, JobPriority::ManualRebuild);
        let first_batch = holder
            .acquire_heavy_with_ttl(Duration::from_secs(5), Duration::from_secs(60))
            .unwrap();

        // The waiter is refused while the first batch runs and leaves its
        // reserved turn behind, exactly as a deferred `verify.run` does.
        let waiter = own(&coordinator, &waiter_key, JobPriority::ManualRebuild);
        assert!(matches!(
            waiter.acquire_heavy_with_ttl(Duration::from_millis(100), Duration::from_secs(60)),
            Err(CoordinatorError::Timeout { .. })
        ));

        // Batch boundary: the holder releases and asks again at once.
        drop(first_batch);
        let second_batch =
            holder.acquire_heavy_with_ttl(Duration::from_millis(300), Duration::from_secs(60));
        assert!(
            matches!(second_batch, Err(CoordinatorError::Timeout { .. })),
            "the returning holder must queue behind the reserved waiter"
        );
        let status = coordinator.heavy_lease_status().unwrap();
        assert_eq!(
            status
                .queue
                .iter()
                .map(|entry| entry.target.clone().unwrap_or_default())
                .collect::<Vec<_>>(),
            vec![waiter_key.file_stem(), holder_key.file_stem()],
            "service order after the boundary: waiter first, returning holder last"
        );

        let turn = waiter
            .acquire_heavy_with_ttl(Duration::from_secs(5), Duration::from_secs(60))
            .expect("the waiter takes the lease the holder handed back");
        drop(turn);
        waiter.complete(JobOutcome::Completed).unwrap();
        holder.complete(JobOutcome::Completed).unwrap();
    }
}
