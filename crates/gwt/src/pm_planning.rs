//! Revisioned PM planning state (SPEC #3431 T-109/T-110).
//!
//! This store owns planning data, never PM registration or Monitor execution
//! state. Protected operations and semantic policy are separate adapters; a
//! caller of this storage primitive must establish its own PM authority.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
};

use gwt_core::{operation_deadline::NamedFileLock, timestamp::UtcTimestamp};
use serde::{Deserialize, Serialize};

pub const PLANNING_SCHEMA_VERSION: u32 = 1;

/// Receipts kept in the planning file, and returned by `pm.plan.status`.
pub const RECENT_RECEIPTS: usize = 5;
/// The most receipts one `pm.plan.receipts` page returns.
pub const MAX_RECEIPT_PAGE: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Goal {
    pub id: String,
    pub outcome: String,
    pub metric: String,
    pub target: String,
    pub horizon: String,
    pub owner: String,
    pub status: String,
    /// The Issue number of the theme whose Issues belong to this record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoadmapHorizon {
    Now,
    Next,
    #[default]
    Later,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoadmapItem {
    pub id: String,
    pub goal_id: Option<String>,
    pub category: Option<String>,
    pub horizon: RoadmapHorizon,
    pub milestone_id: Option<String>,
    pub issues: Vec<u64>,
    /// The Issue number of the theme whose Issues belong to this record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Milestone {
    pub id: String,
    pub target_date: Option<String>,
    pub exit_criteria: Vec<String>,
    pub health: Option<String>,
    pub confidence: Option<String>,
    pub issues: Vec<u64>,
    /// The Issue number of the theme whose Issues belong to this record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Risk {
    pub id: String,
    pub severity: String,
    pub probability: String,
    pub impact: String,
    pub assumptions: Vec<String>,
    pub owner: String,
    pub review_date: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Decision {
    pub id: String,
    pub assumptions: Vec<String>,
    pub options: Vec<String>,
    pub rationale: String,
    pub owner: String,
    pub review_date: Option<String>,
    pub source_revision: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RecurringItem {
    pub id: String,
    pub cadence: String,
    pub owner: String,
    pub next_run: Option<String>,
    pub miss_policy: String,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlanningPolicy {
    pub id: String,
    pub version: u64,
    pub wip_limit: Option<u32>,
    pub sla_seconds: Option<u64>,
    pub starvation_after_seconds: Option<u64>,
    pub allow_preemption: bool,
    pub token_budget: Option<u64>,
    pub cost_budget: Option<String>,
    pub timezone: Option<String>,
    pub quiet_hours: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Forecast {
    pub id: String,
    pub source_revision: u64,
    pub sample_size: u64,
    pub estimate: Option<String>,
    pub confidence: Option<String>,
    pub missing_inputs: Vec<String>,
}

/// The seven record kinds a planning action can write or delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanningKind {
    Goal,
    Milestone,
    Risk,
    Decision,
    Policy,
    Recurring,
    Link,
}

impl PlanningKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Goal => "goal",
            Self::Milestone => "milestone",
            Self::Risk => "risk",
            Self::Decision => "decision",
            Self::Policy => "policy",
            Self::Recurring => "recurring",
            Self::Link => "link",
        }
    }
}

/// One saved record, named by its kind and id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningTarget {
    pub kind: PlanningKind,
    pub id: String,
}

/// A bounded planning-only change, never an execution or registration action.
/// Every variant except `Delete` creates or replaces one record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum PlanningAction {
    Goal(Goal),
    Milestone(Milestone),
    Risk(Risk),
    Decision(Decision),
    Policy(PlanningPolicy),
    Recurring(RecurringItem),
    Link(RoadmapItem),
    Delete(PlanningTarget),
}

impl PlanningAction {
    pub(crate) fn target(&self) -> (PlanningKind, &str) {
        match self {
            Self::Goal(value) => (PlanningKind::Goal, &value.id),
            Self::Milestone(value) => (PlanningKind::Milestone, &value.id),
            Self::Risk(value) => (PlanningKind::Risk, &value.id),
            Self::Decision(value) => (PlanningKind::Decision, &value.id),
            Self::Policy(value) => (PlanningKind::Policy, &value.id),
            Self::Recurring(value) => (PlanningKind::Recurring, &value.id),
            Self::Link(value) => (PlanningKind::Link, &value.id),
            Self::Delete(target) => (target.kind, &target.id),
        }
    }

    /// The record this action leaves behind; a deletion leaves none.
    pub(crate) fn proposed_record(&self) -> serde_json::Result<Option<serde_json::Value>> {
        match self {
            Self::Goal(value) => serde_json::to_value(value).map(Some),
            Self::Milestone(value) => serde_json::to_value(value).map(Some),
            Self::Risk(value) => serde_json::to_value(value).map(Some),
            Self::Decision(value) => serde_json::to_value(value).map(Some),
            Self::Policy(value) => serde_json::to_value(value).map(Some),
            Self::Recurring(value) => serde_json::to_value(value).map(Some),
            Self::Link(value) => serde_json::to_value(value).map(Some),
            Self::Delete(_) => Ok(None),
        }
    }

    /// Refuse a deletion that would leave a dangling reference, or that names
    /// a record which is not there. Nothing has been changed yet.
    fn check(&self, state: &PmPlanningState) -> io::Result<()> {
        let Self::Delete(target) = self else {
            return Ok(());
        };
        let name = format!("planning {} `{}`", target.kind.as_str(), target.id);
        if state
            .record(target.kind, &target.id)
            .map_err(io::Error::other)?
            .is_none()
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{name} does not exist; inspect pm.plan.status"),
            ));
        }
        let referrers = state.referrers(target);
        if !referrers.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{name} is still referenced by {}; change or delete those records first",
                    referrers.join(", ")
                ),
            ));
        }
        Ok(())
    }

    fn apply(&self, state: &mut PmPlanningState) {
        fn upsert<T>(items: &mut Vec<T>, value: T, id: impl Fn(&T) -> &str) {
            if let Some(item) = items.iter_mut().find(|item| id(item) == id(&value)) {
                *item = value;
            } else {
                items.push(value);
            }
        }
        match self {
            Self::Goal(value) => upsert(&mut state.goals, value.clone(), |item| &item.id),
            Self::Milestone(value) => upsert(&mut state.milestones, value.clone(), |item| &item.id),
            Self::Risk(value) => upsert(&mut state.risks, value.clone(), |item| &item.id),
            Self::Decision(value) => upsert(&mut state.decisions, value.clone(), |item| &item.id),
            Self::Policy(value) => upsert(&mut state.policies, value.clone(), |item| &item.id),
            Self::Recurring(value) => {
                upsert(&mut state.recurring_items, value.clone(), |item| &item.id)
            }
            Self::Link(value) => upsert(&mut state.roadmap_items, value.clone(), |item| &item.id),
            Self::Delete(PlanningTarget { kind, id }) => match kind {
                PlanningKind::Goal => state.goals.retain(|item| item.id != *id),
                PlanningKind::Milestone => state.milestones.retain(|item| item.id != *id),
                PlanningKind::Risk => state.risks.retain(|item| item.id != *id),
                PlanningKind::Decision => state.decisions.retain(|item| item.id != *id),
                PlanningKind::Policy => state.policies.retain(|item| item.id != *id),
                PlanningKind::Recurring => state.recurring_items.retain(|item| item.id != *id),
                PlanningKind::Link => state.roadmap_items.retain(|item| item.id != *id),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningApplyRequest {
    pub action: PlanningAction,
    pub expected_revision: u64,
    pub reason: String,
    pub idempotency_key: String,
}

impl PlanningApplyRequest {
    pub fn validate(&self) -> io::Result<()> {
        if self.reason.trim().is_empty()
            || self.idempotency_key.trim().is_empty()
            || self.action.target().1.trim().is_empty()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "planning reason, idempotency_key and action value.id must be nonempty",
            ));
        }
        let action = serde_json::to_string(&self.action).map_err(io::Error::other)?;
        if gwt_core::error_ledger::redact_credentials(&action) != action {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "planning records must not contain credentials",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningFieldChange {
    pub before: serde_json::Value,
    pub after: serde_json::Value,
}

/// Direct planning references only, not dependency propagation or delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningChangeImpact {
    pub record_created: bool,
    pub changes: BTreeMap<String, PlanningFieldChange>,
    pub directly_affected_issues: Vec<u64>,
    pub missing_inputs: Vec<String>,
}

/// Receipts contain identity, request hashes and redacted changed fields,
/// never the full action or raw idempotency key. The planning file keeps the
/// newest [`RECENT_RECEIPTS`]; older ones live in the receipt history beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningReceipt {
    pub actor: String,
    pub requester: String,
    pub action_kind: String,
    pub target_id: String,
    pub expected_revision: u64,
    pub resulting_revision: u64,
    pub reason: String,
    pub policy_versions: BTreeMap<String, u64>,
    pub risk_class: String,
    pub outcome: String,
    pub request_digest: String,
    pub idempotency_key_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_impact: Option<PlanningChangeImpact>,
    /// Absent on receipts written before the time was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<UtcTimestamp>,
}

/// Typed decision data. Missing fields retain safe empty defaults; unknown
/// fields are refused so an older writer cannot silently discard newer data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PmPlanningState {
    pub schema_version: u32,
    pub revision: u64,
    pub goals: Vec<Goal>,
    pub roadmap_items: Vec<RoadmapItem>,
    pub milestones: Vec<Milestone>,
    pub risks: Vec<Risk>,
    pub decisions: Vec<Decision>,
    pub recurring_items: Vec<RecurringItem>,
    pub policies: Vec<PlanningPolicy>,
    pub latest_forecasts: Vec<Forecast>,
    pub audit_cursor: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub audit_receipts: Vec<PlanningReceipt>,
}

impl Default for PmPlanningState {
    fn default() -> Self {
        Self {
            schema_version: PLANNING_SCHEMA_VERSION,
            revision: 0,
            goals: Vec::new(),
            roadmap_items: Vec::new(),
            milestones: Vec::new(),
            risks: Vec::new(),
            decisions: Vec::new(),
            recurring_items: Vec::new(),
            policies: Vec::new(),
            latest_forecasts: Vec::new(),
            audit_cursor: None,
            audit_receipts: Vec::new(),
        }
    }
}

impl PmPlanningState {
    /// The saved record, as the planning file stores it.
    pub(crate) fn record(
        &self,
        kind: PlanningKind,
        id: &str,
    ) -> serde_json::Result<Option<serde_json::Value>> {
        fn find<T: Serialize>(
            items: &[T],
            matches: impl Fn(&T) -> bool,
        ) -> serde_json::Result<Option<serde_json::Value>> {
            items
                .iter()
                .find(|item| matches(item))
                .map(serde_json::to_value)
                .transpose()
        }
        match kind {
            PlanningKind::Goal => find(&self.goals, |item| item.id == id),
            PlanningKind::Milestone => find(&self.milestones, |item| item.id == id),
            PlanningKind::Risk => find(&self.risks, |item| item.id == id),
            PlanningKind::Decision => find(&self.decisions, |item| item.id == id),
            PlanningKind::Policy => find(&self.policies, |item| item.id == id),
            PlanningKind::Recurring => find(&self.recurring_items, |item| item.id == id),
            PlanningKind::Link => find(&self.roadmap_items, |item| item.id == id),
        }
    }

    /// Records whose stored reference would dangle without `target`. Only
    /// links point at other records: at one goal and at one milestone.
    fn referrers(&self, target: &PlanningTarget) -> Vec<String> {
        self.roadmap_items
            .iter()
            .filter(|item| {
                let reference = match target.kind {
                    PlanningKind::Goal => &item.goal_id,
                    PlanningKind::Milestone => &item.milestone_id,
                    _ => return false,
                };
                reference.as_deref() == Some(target.id.as_str())
            })
            .map(|item| format!("link `{}`", item.id))
            .collect()
    }

    /// Drop all but the newest receipts, and say whether any were dropped.
    pub fn keep_recent_receipts(&mut self) -> bool {
        let extra = self.audit_receipts.len().saturating_sub(RECENT_RECEIPTS);
        self.audit_receipts.drain(..extra);
        extra > 0
    }
}

/// The receipts that no longer fit in the planning file, one per line.
pub fn planning_receipts_path(planning_path: &Path) -> PathBuf {
    planning_path.with_file_name("pm-planning-receipts.jsonl")
}

/// One page of the receipt history, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanningReceiptPage {
    pub total: usize,
    pub receipts: Vec<PlanningReceipt>,
    /// Pass as `before_revision` to read the next, older page.
    pub next_before_revision: Option<u64>,
    pub unreadable_lines: usize,
}

/// Read the receipt history without a lock or a write.
pub fn load_planning_receipts(
    path: &Path,
    before_revision: Option<u64>,
    limit: usize,
) -> io::Result<PlanningReceiptPage> {
    // A receipt enters the history before it leaves the planning file, so
    // reading in this order can see one twice but can never miss one.
    let mut receipts = read_state(path, false)?.audit_receipts;
    let history = read_history(path)?;
    let mut unreadable_lines = 0;
    for line in history.lines().filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str::<PlanningReceipt>(line) {
            Ok(receipt) if !receipts.contains(&receipt) => receipts.push(receipt),
            Ok(_) => {}
            Err(_) => unreadable_lines += 1,
        }
    }
    receipts.sort_by_key(|receipt| std::cmp::Reverse(receipt.resulting_revision));
    let total = receipts.len();
    receipts.retain(|receipt| before_revision.is_none_or(|it| receipt.resulting_revision < it));
    let limit = limit.clamp(1, MAX_RECEIPT_PAGE);
    let more = receipts.len() > limit;
    receipts.truncate(limit);
    Ok(PlanningReceiptPage {
        total,
        next_before_revision: receipts
            .last()
            .filter(|_| more)
            .map(|receipt| receipt.resulting_revision),
        receipts,
        unreadable_lines,
    })
}

/// The complete lines of the history. A line without its newline was cut off
/// by a crash; the planning file still holds that receipt.
fn read_history(path: &Path) -> io::Result<String> {
    let mut history = match fs::read(planning_receipts_path(path)) {
        Ok(history) => history,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error),
    };
    // The cut can go through a character, so it is taken off before the text is
    // read.
    let end = history.iter().rposition(|byte| *byte == b'\n');
    history.truncate(end.map_or(0, |end| end + 1));
    String::from_utf8(history).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Move the receipts that no longer fit into the history. The history is
/// durable before the caller publishes a planning file without them, so a
/// crash in between leaves a duplicate that the next move recognizes.
fn move_receipts_to_history(
    path: &Path,
    history: &str,
    receipts: &mut Vec<PlanningReceipt>,
    keep: usize,
) -> io::Result<()> {
    let extra = receipts.len().saturating_sub(keep);
    if extra == 0 {
        return Ok(());
    }
    let mut lines = String::new();
    for receipt in receipts.drain(..extra) {
        let line = serde_json::to_string(&receipt).map_err(io::Error::other)?;
        if !history.contains(&line) {
            lines.push_str(&line);
            lines.push('\n');
        }
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(planning_receipts_path(path))?;
    file.set_len(history.len() as u64)?;
    file.seek(io::SeekFrom::End(0))?;
    file.write_all(lines.as_bytes())?;
    file.sync_all()?;
    sync_directory(parent_directory(path))
}

/// A replay is answered from the planning file or from the history. A line
/// newer than the planning file belongs to a file that was since replaced.
fn receipt_for_key(
    state: &PmPlanningState,
    history: &str,
    key_digest: &str,
) -> Option<PlanningReceipt> {
    state
        .audit_receipts
        .iter()
        .find(|receipt| receipt.idempotency_key_digest == key_digest)
        .cloned()
        .or_else(|| {
            history
                .lines()
                .filter(|line| line.contains(key_digest))
                .filter_map(|line| serde_json::from_str::<PlanningReceipt>(line).ok())
                .find(|receipt| {
                    receipt.idempotency_key_digest == key_digest
                        && receipt.resulting_revision <= state.revision
                })
        })
}

pub fn planning_state_path_for_repo(repo: &Path) -> PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(repo).join("project-state/pm-planning.json")
}

/// Read a snapshot without creating directories, acquiring a writer lock, or
/// rewriting legacy data. Atomic publication keeps snapshots complete.
pub fn load_planning_state(path: &Path) -> io::Result<PmPlanningState> {
    read_state(path, false)
}

fn read_state(path: &Path, preserve_corrupt: bool) -> io::Result<PmPlanningState> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(PmPlanningState::default());
        }
        Err(error) => return Err(error),
    };
    let mut state: PmPlanningState = serde_json::from_slice(&bytes).map_err(|error| {
        let malformed = matches!(
            error.classify(),
            serde_json::error::Category::Syntax | serde_json::error::Category::Eof
        );
        let diagnosis = if preserve_corrupt && malformed {
            match preserve_corrupt_copy(path, &bytes) {
                Ok(backup) => format!("{error}; original retained, backup: {}", backup.display()),
                Err(backup_error) => {
                    format!("{error}; original retained, backup failed: {backup_error}")
                }
            }
        } else {
            error.to_string()
        };
        io::Error::new(io::ErrorKind::InvalidData, diagnosis)
    })?;
    if state.schema_version > PLANNING_SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported PM planning schema {}", state.schema_version),
        ));
    }
    // Schema zero and unversioned documents have the same field meanings;
    // normalization becomes durable only on a successful CAS transaction.
    state.schema_version = PLANNING_SCHEMA_VERSION;
    Ok(state)
}

fn parent_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn create_parent_durably(path: &Path) -> io::Result<()> {
    let parent = parent_directory(path);
    fs::create_dir_all(parent)?;
    // A synced file inside an unsynced new directory can still disappear on
    // crash. Even an existing directory may have just been created by a peer
    // that has not synced its parent yet; every writer establishes durability.
    let mut ancestors: Vec<_> = parent
        .ancestors()
        .filter(|ancestor| !ancestor.as_os_str().is_empty())
        .collect();
    if parent.is_relative() && parent != Path::new(".") {
        ancestors.push(Path::new("."));
    }
    for directory in ancestors.into_iter().rev() {
        sync_directory(directory)?;
    }
    Ok(())
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    // Windows cannot open a directory as a std::fs::File. The payload is
    // still synced before tempfile's atomic replacement, like PM prefs.
    Ok(())
}

fn preserve_corrupt_copy(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let prefix = format!(
        "{}.corrupt-",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("pm-planning.json")
    );
    // Named after its bytes: every write that meets the same broken file keeps
    // the one copy instead of adding another.
    let retained_path = parent_directory(path).join(format!(
        "{prefix}{}",
        gwt_core::pm_authorization::digest(bytes)
    ));
    if fs::read(&retained_path).is_ok_and(|kept| kept == bytes) {
        return Ok(retained_path);
    }
    let mut backup = tempfile::NamedTempFile::new_in(parent_directory(path))?;
    backup.write_all(bytes)?;
    backup.as_file().sync_all()?;
    backup
        .persist(&retained_path)
        .map_err(|error| error.error)?;
    sync_directory(parent_directory(path))?;
    Ok(retained_path)
}

fn publish_state(path: &Path, state: &PmPlanningState) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(state).map_err(io::Error::other)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent_directory(path))?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    gwt_core::operation_deadline::ensure_remaining("PM planning durable rename")?;
    temporary.persist(path).map_err(|error| error.error)?;
    sync_directory(parent_directory(path))
}

/// Serialize a CAS read-modify-write transaction on a stable sibling lock.
/// Stale revisions, failed mutations, unsupported data, and revision overflow
/// never publish. Schema and revision belong to the store, not the mutation.
pub fn mutate_planning_state<T>(
    path: &Path,
    expected_revision: u64,
    mutation: impl FnOnce(&mut PmPlanningState) -> io::Result<T>,
) -> io::Result<(PmPlanningState, T)> {
    with_planning_lock(path, || {
        let mut state = read_state(path, true)?;
        if state.revision != expected_revision {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "stale PM planning revision: expected {expected_revision}, current {}",
                    state.revision
                ),
            ));
        }
        let next_revision = state.revision.checked_add(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "PM planning revision overflow")
        })?;
        let value = mutation(&mut state)?;
        if state.revision != expected_revision || state.schema_version != PLANNING_SCHEMA_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "PM planning schema and revision are store-managed",
            ));
        }
        state.revision = next_revision;
        publish_state(path, &state)?;
        Ok((state, value))
    })
}

fn with_planning_lock<T>(path: &Path, action: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    create_parent_durably(path)?;
    let lock = NamedFileLock::acquire(&path.with_extension("lock"), "pm_planning")?;
    let result = action();
    let unlocked = lock.unlock();
    match (result, unlocked) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), _) | (Ok(_), Err(error)) => Err(error),
    }
}

/// The caller must prove registered PM authority before invoking this store.
/// Data and replay evidence are published together under the existing lock.
pub fn apply_planning_action(
    path: &Path,
    actor: &str,
    request: &PlanningApplyRequest,
) -> io::Result<PlanningReceipt> {
    request.validate()?;
    if actor.trim().is_empty() || gwt_core::error_ledger::redact_credentials(actor) != actor {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid planning actor",
        ));
    }
    let request_digest =
        gwt_core::pm_authorization::digest(&serde_json::to_vec(request).map_err(io::Error::other)?);
    let key_digest = gwt_core::pm_authorization::digest(request.idempotency_key.as_bytes());
    with_planning_lock(path, || {
        let mut state = read_state(path, true)?;
        // Retry precedes CAS: later valid writes do not invalidate the receipt.
        let history = read_history(path)?;
        if let Some(receipt) = receipt_for_key(&state, &history, &key_digest) {
            if receipt.actor == actor && receipt.request_digest == request_digest {
                return Ok(receipt);
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "planning idempotency key already used by a different actor or request",
            ));
        }
        if state.revision != request.expected_revision {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "stale PM planning revision: expected {}, current {}",
                    request.expected_revision, state.revision
                ),
            ));
        }
        let next_revision = state.revision.checked_add(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "PM planning revision overflow")
        })?;
        request.action.check(&state)?;
        let change_impact = crate::pm_policy::assess_planning_change(&state, &request.action)
            .map_err(io::Error::other)?;
        request.action.apply(&mut state);
        let (kind, id) = request.action.target();
        let receipt = PlanningReceipt {
            actor: actor.into(),
            requester: actor.into(),
            action_kind: kind.as_str().into(),
            target_id: id.into(),
            expected_revision: request.expected_revision,
            resulting_revision: next_revision,
            reason: gwt_core::error_ledger::redact_credentials(&request.reason),
            policy_versions: state
                .policies
                .iter()
                .map(|policy| (policy.id.clone(), policy.version))
                .collect(),
            risk_class: "planning_only".into(),
            outcome: match request.action {
                PlanningAction::Delete(_) => "deleted",
                _ => "applied",
            }
            .into(),
            request_digest,
            idempotency_key_digest: key_digest,
            change_impact,
            applied_at: Some(UtcTimestamp::now()),
        };
        state.revision = next_revision;
        state.audit_cursor = Some(format!("plan-{next_revision}"));
        move_receipts_to_history(
            path,
            &history,
            &mut state.audit_receipts,
            RECENT_RECEIPTS - 1,
        )?;
        state.audit_receipts.push(receipt.clone());
        publish_state(path, &state)?;
        Ok(receipt)
    })
}
