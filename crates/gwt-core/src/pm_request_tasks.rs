//! Durable request tracking, separate from instruction and execution authority.

use crate::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// These identities must be resolved by a trusted adapter, never a wire field.
/// This domain does not authenticate callers or grant execution authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub kind: ActorKind,
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    Intake,
    Pm,
    User,
}

/// PM-supplied tracking data. Never evidence of an authenticated turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalSource {
    pub id: String,
    pub project_key: String,
    pub original: Option<String>,
    pub status: HistoricalStatus,
    pub completion_evidence: Vec<String>,
}

impl HistoricalSource {
    fn has_evidenced_completion(&self) -> bool {
        self.status == HistoricalStatus::Completed
            && self
                .completion_evidence
                .iter()
                .any(|item| !item.trim().is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoricalStatus {
    Unknown,
    Incomplete,
    Completed,
}

/// Capture only after the adapter has authenticated this exact human turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntakeSource {
    pub id: String,
    pub project_key: String,
    pub original: String,
    pub authority: crate::user_instruction::InstructionAuthority,
}

impl IntakeSource {
    fn human_turn(&self) -> (&str, &str) {
        (&self.authority.session_id, &self.authority.turn_id)
    }

    fn validate(&self) -> Result<(), TaskError> {
        for value in [
            &self.id,
            &self.original,
            &self.authority.session_id,
            &self.authority.turn_id,
        ] {
            require_text(value)?;
        }
        if self.authority.prompt_sha256 != crate::pm_authorization::digest(self.original.as_bytes())
        {
            return Err(TaskError::Invalid(
                "source does not match the captured prompt hash".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskDraft {
    pub id: String,
    pub title: String,
    pub purpose: String,
    pub completion_conditions: Vec<String>,
    pub issue_numbers: Vec<u64>,
    pub goal_ids: Vec<String>,
    pub assignee: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Waiting,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    pub condition_revision: u64,
    pub review_generation: u64,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub draft: TaskDraft,
    pub source_id: String,
    pub parent_id: Option<String>,
    pub status: TaskStatus,
    pub condition_revision: u64,
    pub review_generation: u64,
    pub review_required: bool,
    pub next_action: Option<String>,
    pub wait_reason: Option<String>,
    pub completion: Option<Completion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub operation_id: String,
    pub expected_revision: u64,
    pub reason: String,
    pub action: Action,
}

impl Request {
    fn digest(&self, actor: &Actor) -> Result<String, TaskError> {
        let bytes = serde_json::to_vec(&(actor, self))
            .map_err(|error| TaskError::Invalid(error.to_string()))?;
        Ok(crate::pm_authorization::digest(&bytes))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    ImportHistory {
        source: HistoricalSource,
        root: TaskDraft,
    },
    Capture {
        source: IntakeSource,
    },
    ClassifyNonTask {
        source_id: String,
    },
    Decompose {
        source_id: String,
        root: TaskDraft,
        children: Vec<TaskDraft>,
    },
    AddChild {
        parent_id: String,
        child: TaskDraft,
    },
    Update {
        task: TaskDraft,
    },
    Progress {
        task_id: String,
        status: TaskStatus,
        wait_reason: Option<String>,
        next_action: String,
    },
    Complete {
        task_id: String,
        condition_revision: u64,
        review_generation: u64,
        evidence: Vec<String>,
    },
    Reopen {
        task_id: String,
    },
    Reassess {
        task_id: String,
        condition_revision: u64,
        review_generation: u64,
        next_action: String,
    },
    Cancel {
        task_id: String,
    },
}

// The writer and reader share a closed set of wire tags. Adding a variant
// requires a validation branch even if no fixture exercises it yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReceiptKind {
    HistoryAlreadyImported,
    HistorySkippedCompleted,
    ImportHistory,
    Capture,
    ClassifyNonTask,
    Decompose,
    AddChild,
    Update,
    Progress,
    Complete,
    Reopen,
    Reassess,
    Cancel,
}

impl ReceiptKind {
    fn name(self) -> &'static str {
        match self {
            Self::HistoryAlreadyImported => "history_already_imported",
            Self::HistorySkippedCompleted => "history_skipped_completed",
            Self::ImportHistory => "import_history",
            Self::Capture => "capture",
            Self::ClassifyNonTask => "classify_non_task",
            Self::Decompose => "decompose",
            Self::AddChild => "add_child",
            Self::Update => "update",
            Self::Progress => "progress",
            Self::Complete => "complete",
            Self::Reopen => "reopen",
            Self::Reassess => "reassess",
            Self::Cancel => "cancel",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(name))
            .ok()
    }
}

/// A receipt is also the immutable audit entry, including the resulting tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub operation_id: String,
    pub action: String,
    pub request_digest: String,
    // Progress outside Waiting discards wait_reason. Retain only the
    // canonical digest for replay, never the discarded text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalized_progress_digest: Option<String>,
    pub revision: u64,
    pub actor: Actor,
    pub at: UtcTimestamp,
    pub reason: String,
    pub source_id: Option<String>,
    // Multiple children are stored in ID order, losing the request's digest order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_count: Option<usize>,
    pub tasks: Vec<Task>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    schema_version: u32,
    pub project_key: String,
    pub revision: u64,
    pub sources: BTreeMap<String, IntakeSource>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unverified_history: BTreeMap<String, HistoricalSource>,
    pub pending: BTreeSet<String>,
    pub tasks: BTreeMap<String, Task>,
    pub receipts: Vec<Receipt>,
}

#[derive(Debug, thiserror::Error)]
pub enum TaskError {
    #[error("foreign_project: read the current project's task store")]
    ForeignProject,
    #[error("unauthorized: resolve the actor through the authenticated adapter")]
    Unauthorized,
    #[error("conflict: read revision {current_revision} before retrying")]
    Conflict { current_revision: u64 },
    #[error("operation_conflict: reconcile the original operation id")]
    OperationConflict,
    #[error(
        "stale_review: read the current conditions and review generation and supply fresh evidence"
    )]
    StaleReview,
    #[error("reassessment_required: record a fresh PM assessment first")]
    ReassessmentRequired,
    #[error("unfinished_children: verify all children before the parent")]
    UnfinishedChildren,
    #[error("invalid_request: {0}")]
    Invalid(String),
    #[error("missing_source: read or recover the captured human turn")]
    MissingSource,
    #[error("missing_task: read the current task snapshot")]
    MissingTask,
    #[error("unreadable_store: {0}; recover the store before retrying")]
    Unreadable(String),
    #[error("persistence_unconfirmed: {0}; read and retry the exact operation id")]
    PersistenceUnconfirmed(String),
}

pub struct TaskStore {
    path: PathBuf,
    project_key: String,
}

impl TaskStore {
    pub fn for_repo(repo: &Path) -> Self {
        let project = crate::pm_peer::project_dir(repo);
        Self {
            path: project.join("project-state/request-tasks/state.json"),
            project_key: project
                .file_name()
                .expect("project directory has an identity")
                .to_string_lossy()
                .into_owned(),
        }
    }

    /// `None` means neither a snapshot nor initialization evidence exists.
    /// A partial store requires recovery, never automatic reinitialization.
    pub fn read(&self) -> Result<Option<Snapshot>, TaskError> {
        let mut recovery = BTreeSet::new();
        let Some(mut snapshot) = self.read_with_recovery(&mut recovery)? else {
            return Ok(None);
        };
        // Reserve the revisions of the Reopen operations that the next write
        // will publish atomically. Reads never append to the persisted audit.
        for id in recovery {
            snapshot.invalidate(&id)?;
            snapshot.revision = snapshot.next_revision()?;
        }
        Ok(Some(snapshot))
    }

    fn read_with_recovery(
        &self,
        recovery: &mut BTreeSet<String>,
    ) -> Result<Option<Snapshot>, TaskError> {
        let initialized = match std::fs::read(self.path.with_extension("initialized")) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(TaskError::Unreadable(error.to_string())),
        };
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return if initialized.is_none() {
                    Ok(None)
                } else {
                    Err(TaskError::Unreadable(
                        "initialized snapshot missing; restore the original snapshot before retrying"
                            .into(),
                    ))
                };
            }
            Err(error) => return Err(TaskError::Unreadable(error.to_string())),
        };
        let snapshot: Snapshot = serde_json::from_slice(&bytes)
            .map_err(|error| TaskError::Unreadable(error.to_string()))?;
        if snapshot.project_key != self.project_key {
            return Err(TaskError::ForeignProject);
        }
        if initialized.as_deref() != Some(self.project_key.as_bytes()) {
            return Err(TaskError::Unreadable(
                "initialization evidence missing or invalid; restore the original store before retrying"
                    .into(),
            ));
        }
        // Each imported source owns exactly one root. Children share its source.
        let mut imported_roots = BTreeSet::new();
        let mut captured_turns = BTreeSet::new();
        let mut checked_tasks = BTreeSet::new();
        let mut operation_ids = BTreeSet::new();
        if snapshot.schema_version != 1
            || snapshot.revision != snapshot.receipts.len() as u64
            || snapshot
                .receipts
                .iter()
                .enumerate()
                .rev()
                .any(|(index, receipt)| {
                    // Receipts contain only changed tasks. Compare each task to its
                    // latest change so a stale completion cannot hide a reopen.
                    receipt.revision != index as u64 + 1
                        || !operation_ids.insert(&receipt.operation_id)
                        || receipt.tasks.iter().any(|task| {
                            checked_tasks.insert(&task.draft.id)
                                && snapshot.tasks.get(&task.draft.id) != Some(task)
                        })
                })
            || checked_tasks.len() != snapshot.tasks.len()
            || !snapshot.intake_matches_receipts(recovery)
            || snapshot.sources.iter().any(|(id, source)| {
                id != &source.id
                    || source.project_key != self.project_key
                    || !captured_turns.insert(source.human_turn())
                    || source.validate().is_err()
            })
            || snapshot.unverified_history.iter().any(|(id, source)| {
                id != &source.id
                    || require_text(&source.id).is_err()
                    || source.project_key != self.project_key
                    || snapshot.sources.contains_key(id)
            })
            || snapshot.tasks.iter().any(|(id, task)| {
                id != &task.draft.id
                    || (!snapshot.sources.contains_key(&task.source_id)
                        && !snapshot.unverified_history.contains_key(&task.source_id))
                    || (task.parent_id.is_none()
                        && snapshot.unverified_history.contains_key(&task.source_id)
                        && !imported_roots.insert(&task.source_id))
                    || task.parent_id.as_ref().is_some_and(|parent| {
                        snapshot
                            .tasks
                            .get(parent)
                            .is_none_or(|parent| parent.source_id != task.source_id)
                    })
            })
            || imported_roots.len() != snapshot.unverified_history.len()
        {
            return Err(TaskError::Unreadable(
                "invalid request task snapshot".into(),
            ));
        }
        for id in recovery.iter() {
            tracing::warn!(task_id = %id, revision = snapshot.revision,
                "Legacy completion reused earlier evidence; PM reassessment required");
        }
        Ok(Some(snapshot))
    }

    pub fn apply(&self, actor: &Actor, request: &Request) -> Result<Receipt, TaskError> {
        self.apply_with(actor, request, |path, bytes| {
            let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
            gwt_config::atomic::write_atomic(path, text).map_err(|error| error.to_string())
        })
    }

    fn apply_with(
        &self,
        actor: &Actor,
        request: &Request,
        publish: impl FnOnce(&Path, &[u8]) -> Result<(), String>,
    ) -> Result<Receipt, TaskError> {
        let capture = matches!(request.action, Action::Capture { .. });
        if actor.id.trim().is_empty()
            || (actor.kind == ActorKind::Intake) != capture
            || (actor.kind == ActorKind::User
                && matches!(
                    request.action,
                    Action::ImportHistory { .. }
                        | Action::Reassess { .. }
                        | Action::Decompose { .. }
                        | Action::ClassifyNonTask { .. }
                        | Action::AddChild { .. }
                ))
        {
            return Err(TaskError::Unauthorized);
        }
        require_text(&request.operation_id)?;
        require_text(&request.reason)?;
        if let Action::Capture { source } = &request.action {
            if source.project_key != self.project_key {
                return Err(TaskError::ForeignProject);
            }
            source.validate()?;
        }
        let parent = self
            .path
            .parent()
            .ok_or_else(|| TaskError::Invalid("store parent missing".into()))?;
        gwt_config::atomic::create_dir_all_durable(parent)
            .map_err(|error| TaskError::PersistenceUnconfirmed(error.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Protect the raw original even while the publisher's temporary
            // file is being filled. This directory belongs only to TaskStore.
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .map_err(|error| TaskError::PersistenceUnconfirmed(error.to_string()))?;
            gwt_config::atomic::create_dir_all_durable(parent)
                .map_err(|error| TaskError::PersistenceUnconfirmed(error.to_string()))?;
        }
        let _lock = crate::operation_deadline::NamedFileLock::acquire(
            &self.path.with_extension("lock"),
            "pm.request_tasks",
        )
        .map_err(|error| TaskError::PersistenceUnconfirmed(error.to_string()))?;
        let mut recovery = BTreeSet::new();
        let existing = self.read_with_recovery(&mut recovery)?;
        let initialize = existing.is_none();
        let mut state = existing.unwrap_or_else(|| Snapshot::empty(&self.project_key));
        let digest = request.digest(actor)?;
        let receipt = if let Some(previous) = state
            .receipts
            .iter()
            .find(|receipt| receipt.operation_id == request.operation_id)
        {
            if previous.request_digest != digest {
                return Err(TaskError::OperationConflict);
            }
            // A legacy completion may even have an empty (no change) receipt.
            if let Action::Complete {
                task_id,
                review_generation,
                evidence,
                ..
            } = &request.action
            {
                state.check_fresh_evidence(task_id, *review_generation, evidence)?;
            }
            // Skipped imports have no stored source to check until the request is replayed.
            if let Action::ImportHistory { source, .. } = &request.action {
                if previous.source_id.as_ref() != Some(&source.id) {
                    return Err(TaskError::Unreadable("history source mismatch".into()));
                }
            }
            // A retry supplies the original count even for legacy receipts.
            if let Action::Decompose { children, .. } = &request.action {
                if previous.tasks.len() != children.len() + 1 {
                    return Err(TaskError::Unreadable("incomplete decomposition".into()));
                }
            }
            // A legacy progress receipt may have discarded a supplied wait reason.
            // The retry identifies the exact task and its expected post-state.
            if let Action::Progress {
                task_id,
                status,
                next_action,
                ..
            } = &request.action
            {
                let recorded = state.receipts[..previous.revision as usize]
                    .iter()
                    .rev()
                    .flat_map(|entry| &entry.tasks)
                    .find(|task| &task.draft.id == task_id);
                if recorded.is_none_or(|task| {
                    task.status != *status || task.next_action.as_ref() != Some(next_action)
                }) {
                    return Err(TaskError::Unreadable("incomplete progress".into()));
                }
            }
            previous.clone()
        } else {
            // Persist ordinary schema-v1 transitions before the caller's
            // mutation. Older readers must be able to replay each receipt
            // directly from the rows in the preceding revision.
            for task_id in recovery {
                let reopen = Request {
                    operation_id: format!("legacy-reopen:{}:{digest}", state.revision),
                    expected_revision: state.revision,
                    reason: "Earlier completion reused evidence from a prior review".into(),
                    action: Action::Reopen { task_id },
                };
                if reopen.operation_id == request.operation_id
                    || state
                        .receipts
                        .iter()
                        .any(|r| r.operation_id == reopen.operation_id)
                {
                    return Err(TaskError::OperationConflict);
                }
                let recovery_actor = Actor {
                    kind: ActorKind::Pm,
                    id: "gwt:legacy-evidence-recovery".into(),
                };
                state.append(&recovery_actor, &reopen, reopen.digest(&recovery_actor)?)?;
            }
            state.append(actor, request, digest)?
        };
        // An earlier call may have renamed successfully but failed directory sync.
        // Re-publish even on exact replay, under the same stable lock, before ACK.
        let bytes = serde_json::to_vec(&state)
            .map_err(|error| TaskError::PersistenceUnconfirmed(error.to_string()))?;
        if initialize {
            // Persist evidence before the first snapshot can become visible.
            // An interrupted first publication must remain unavailable too.
            gwt_config::atomic::write_atomic(
                &self.path.with_extension("initialized"),
                &self.project_key,
            )
            .map_err(|error| TaskError::PersistenceUnconfirmed(error.to_string()))?;
        }
        publish(&self.path, &bytes).map_err(TaskError::PersistenceUnconfirmed)?;
        let saved = std::fs::read(&self.path)
            .map_err(|error| TaskError::PersistenceUnconfirmed(error.to_string()))?;
        if saved != bytes {
            return Err(TaskError::PersistenceUnconfirmed(
                "publication readback differs".into(),
            ));
        }
        Ok(receipt)
    }
}

fn require_text(value: &str) -> Result<(), TaskError> {
    if value.trim().is_empty() {
        return Err(TaskError::Invalid("nonempty text is required".into()));
    }
    Ok(())
}

impl TaskDraft {
    fn validate(&self) -> Result<(), TaskError> {
        for value in [&self.id, &self.title, &self.purpose] {
            require_text(value)?;
        }
        if self.completion_conditions.is_empty() || self.issue_numbers.contains(&0) {
            return Err(TaskError::Invalid(
                "completion conditions and valid Issue links are required".into(),
            ));
        }
        for value in self.completion_conditions.iter().chain(&self.goal_ids) {
            require_text(value)?;
        }
        if let Some(assignee) = &self.assignee {
            require_text(assignee)?;
        }
        Ok(())
    }
}

impl Receipt {
    // These operations can succeed without changing a task. For an empty
    // receipt, only an action that reproduces the prior state is a no-op.
    fn single_task_action(kind: ReceiptKind, task: &Task) -> Option<Action> {
        let task_id = task.draft.id.clone();
        Some(match kind {
            ReceiptKind::Update => Action::Update {
                task: task.draft.clone(),
            },
            ReceiptKind::Progress => Action::Progress {
                task_id,
                status: task.status,
                wait_reason: task.wait_reason.clone(),
                next_action: task.next_action.clone()?,
            },
            ReceiptKind::Complete => {
                let completion = task.completion.as_ref()?;
                Action::Complete {
                    task_id,
                    condition_revision: completion.condition_revision,
                    review_generation: completion.review_generation,
                    evidence: completion.evidence.clone(),
                }
            }
            ReceiptKind::Reassess => Action::Reassess {
                task_id,
                condition_revision: task.condition_revision,
                review_generation: task.review_generation,
                next_action: task.next_action.clone()?,
            },
            _ => return None,
        })
    }

    fn matches_no_change(&self, kind: ReceiptKind, task: &Task, project_key: &str) -> bool {
        let Some(action) = Self::single_task_action(kind, task) else {
            return false;
        };
        let mut replay = Snapshot::empty(project_key);
        replay.tasks.insert(task.draft.id.clone(), task.clone());
        replay.transition(&action).is_ok()
            && replay.tasks.get(&task.draft.id) == Some(task)
            && self.matches_action(action)
    }

    // Reuse the writer's invalidation rules. Only load the recorded tasks at
    // their previous revision: a missing ancestor then fails the transition.
    fn matches_task_change(
        &self,
        kind: ReceiptKind,
        previous: &BTreeMap<&str, &Task>,
        project_key: &str,
    ) -> bool {
        let Some(source) = &self.source_id else {
            return false;
        };
        if self.tasks.is_empty() {
            return previous.values().any(|task| {
                &task.source_id == source && self.matches_no_change(kind, task, project_key)
            });
        }

        let parents: BTreeSet<_> = self
            .tasks
            .iter()
            .filter_map(|task| task.parent_id.as_deref())
            .collect();
        let mut targets = self
            .tasks
            .iter()
            .filter(|task| !parents.contains(task.draft.id.as_str()));
        let Some(target) = targets.next() else {
            return false;
        };
        if targets.next().is_some() {
            return false;
        }
        let action = match kind {
            ReceiptKind::AddChild => {
                let Some(parent_id) = &target.parent_id else {
                    return false;
                };
                Action::AddChild {
                    parent_id: parent_id.clone(),
                    child: target.draft.clone(),
                }
            }
            ReceiptKind::Reopen => Action::Reopen {
                task_id: target.draft.id.clone(),
            },
            ReceiptKind::Cancel => Action::Cancel {
                task_id: target.draft.id.clone(),
            },
            _ => {
                let Some(action) = Self::single_task_action(kind, target) else {
                    return false;
                };
                action
            }
        };
        let mut replay = Snapshot::empty(project_key);
        for task in &self.tasks {
            if let Some(&prior) = previous.get(task.draft.id.as_str()) {
                if task == prior {
                    return false;
                }
                replay.tasks.insert(task.draft.id.clone(), prior.clone());
            }
        }
        replay
            .transition(&action)
            .is_ok_and(|(_, id)| id == self.source_id)
            && replay.tasks.values().eq(&self.tasks)
            && self.matches_action(action)
    }

    // The latest snapshot and the creation receipt can agree on an
    // impossible initial state. Rebuild it using the writer's defaults.
    fn matches_initial_tasks(&self, project_key: &str, previous: &BTreeMap<&str, &Task>) -> bool {
        let Some(source_id) = &self.source_id else {
            return false;
        };
        let Some(root) = self.tasks.iter().find(|task| task.parent_id.is_none()) else {
            return false;
        };
        let mut initial = Snapshot::empty(project_key);
        for task in &self.tasks {
            let parent = (task.draft.id != root.draft.id).then(|| root.draft.id.clone());
            if previous.contains_key(task.draft.id.as_str())
                || initial.insert_task(&task.draft, source_id, parent).is_err()
            {
                return false;
            }
        }
        initial.tasks.values().eq(&self.tasks)
    }

    fn matches_decomposition(&self) -> bool {
        let Some(root) = self.tasks.iter().find(|task| task.parent_id.is_none()) else {
            return false;
        };
        if self.source_id.as_ref() != Some(&root.source_id) {
            return false;
        }
        let count = self.tasks.len() - 1;
        if let Some(expected) = self.child_count {
            return count == expected;
        }
        // Legacy multi-child receipts cannot recover the original input order.
        // With zero or one child the initial request is unambiguous.
        count > 1
            || self.matches_action(Action::Decompose {
                source_id: root.source_id.clone(),
                root: root.draft.clone(),
                children: self
                    .tasks
                    .iter()
                    .filter(|task| task.parent_id.is_some())
                    .map(|task| task.draft.clone())
                    .collect(),
            })
    }

    // The reader has already checked that revisions are consecutive and one-based.
    fn matches_action(&self, action: Action) -> bool {
        // Non-waiting progress used to discard wait_reason without storing
        // the normalized digest. Only the retry can bind those old results
        // to the original request. State transitions are still checked here.
        let expected = match &action {
            Action::Progress { status, .. } => match &self.normalized_progress_digest {
                Some(digest) => digest,
                None if *status != TaskStatus::Waiting => return true,
                None => &self.request_digest,
            },
            _ => &self.request_digest,
        };
        let request = Request {
            operation_id: self.operation_id.clone(),
            expected_revision: self.revision - 1,
            reason: self.reason.clone(),
            action,
        };
        request
            .digest(&self.actor)
            .is_ok_and(|digest| &digest == expected)
    }
}

// Keep the earliest review for each reference. Repeating a reference in
// the same review is valid, but cannot make it fresh for a later review.
#[derive(Default)]
struct EvidenceHistory<'a>(BTreeMap<&'a str, u64>);

impl<'a> EvidenceHistory<'a> {
    fn record(&mut self, completion: &'a Completion) {
        for reference in &completion.evidence {
            self.0
                .entry(reference.trim())
                .or_insert(completion.review_generation);
        }
    }

    fn has_fresh(&self, generation: u64, evidence: &[String]) -> bool {
        evidence.iter().any(|reference| {
            self.0
                .get(reference.trim())
                .is_none_or(|first| *first >= generation)
        })
    }
}

impl Snapshot {
    fn empty(project_key: &str) -> Self {
        Self {
            schema_version: 1,
            project_key: project_key.to_owned(),
            revision: 0,
            sources: BTreeMap::new(),
            unverified_history: BTreeMap::new(),
            pending: BTreeSet::new(),
            tasks: BTreeMap::new(),
            receipts: Vec::new(),
        }
    }

    // Schema v1 writers initially allowed a later review to reuse all evidence.
    // Validate the complete original audit before projecting any reopen.
    fn intake_matches_receipts(&self, recovery: &mut BTreeSet<String>) -> bool {
        // Only the first capture makes a turn pending. Replaying it after
        // classification must not put the turn back in the inbox.
        let mut imports = BTreeSet::new();
        // Classification clears pending but, unlike decomposition, creates no tasks.
        let mut decomposed = BTreeSet::new();
        let mut pending_by_source = BTreeMap::new();
        let mut previous = BTreeMap::new();
        let mut histories = BTreeMap::<&str, EvidenceHistory>::new();
        let mut implicit = BTreeMap::<&str, Task>::new();
        for receipt in &self.receipts {
            use ReceiptKind::*;
            let Some(kind) = ReceiptKind::parse(&receipt.action) else {
                return false;
            };
            if kind != Progress && receipt.normalized_progress_digest.is_some() {
                return false;
            }
            if matches!(kind, Decompose | ImportHistory)
                && !receipt.matches_initial_tasks(&self.project_key, &previous)
            {
                return false;
            }
            match kind {
                AddChild | Update | Reopen | Cancel | Progress | Complete | Reassess => {
                    if !receipt.matches_task_change(kind, &previous, &self.project_key) {
                        // #8963 persisted changes from a child-only projection
                        // without first recording Reopen. Only retry from that
                        // exact projection, with the same transition and digest checks.
                        if implicit.is_empty() {
                            return false;
                        }
                        let mut projected = previous.clone();
                        projected.extend(implicit.iter().map(|(&id, task)| (id, task)));
                        if !receipt.matches_task_change(kind, &projected, &self.project_key) {
                            return false;
                        }
                        // The implicit reopen did not invalidate completed ancestors.
                        for parent in receipt
                            .tasks
                            .iter()
                            .filter(|task| implicit.contains_key(task.draft.id.as_str()))
                            .filter_map(|task| task.parent_id.as_ref())
                        {
                            if previous
                                .get(parent.as_str())
                                .is_some_and(|p| p.status == TaskStatus::Completed)
                            {
                                recovery.insert(parent.clone());
                            }
                        }
                    }
                }
                HistoryAlreadyImported | HistorySkippedCompleted => {
                    let Some(id) = &receipt.source_id else {
                        return false;
                    };
                    // A skipped import leaves the ID free for a later capture, not vice versa.
                    if id.trim().is_empty()
                        || pending_by_source.contains_key(id)
                        || !receipt.tasks.is_empty()
                        || (kind == HistoryAlreadyImported) != imports.contains(id)
                    {
                        return false;
                    }
                }
                ImportHistory => {
                    let (Some(id), [root]) = (&receipt.source_id, receipt.tasks.as_slice()) else {
                        return false;
                    };
                    let Some(source) = self.unverified_history.get(id) else {
                        return false;
                    };
                    // The current task may have been edited since the original import.
                    if source.has_evidenced_completion()
                        || !imports.insert(id)
                        || root.source_id != *id
                        || root.parent_id.is_some()
                        || !receipt.matches_action(Action::ImportHistory {
                            source: source.clone(),
                            root: root.draft.clone(),
                        })
                    {
                        return false;
                    }
                }
                Capture => {
                    if !receipt.tasks.is_empty() {
                        return false;
                    }
                    let Some(id) = &receipt.source_id else {
                        return false;
                    };
                    let Some(source) = self.sources.get(id) else {
                        return false;
                    };
                    // The prompt hash alone cannot bind the text to its original turn.
                    if !receipt.matches_action(Action::Capture {
                        source: source.clone(),
                    }) {
                        return false;
                    }
                    pending_by_source.entry(id).or_insert(true);
                }
                ClassifyNonTask | Decompose => {
                    let Some(id) = &receipt.source_id else {
                        return false;
                    };
                    let Some(pending) = pending_by_source.get_mut(id) else {
                        return false;
                    };
                    if kind == Decompose
                        && (!decomposed.insert(id) || !receipt.matches_decomposition())
                    {
                        return false;
                    }
                    if kind == ClassifyNonTask
                        && (decomposed.contains(id)
                            || !receipt.tasks.is_empty()
                            || !receipt.matches_action(Action::ClassifyNonTask {
                                source_id: id.clone(),
                            }))
                    {
                        return false;
                    }
                    *pending = false;
                }
            }
            for task in &receipt.tasks {
                implicit.remove(task.draft.id.as_str());
                if task.status != TaskStatus::Completed {
                    recovery.remove(&task.draft.id);
                }
                // Transition replay only sees this receipt's changed tasks.
                // Check evidence across reviews before recording this one.
                if let Some(completion) = &task.completion {
                    let history = histories.entry(&task.draft.id).or_default();
                    if !history.has_fresh(completion.review_generation, &completion.evidence) {
                        let mut pending = task.clone();
                        pending.status = TaskStatus::Pending;
                        pending.review_required = true;
                        pending.review_generation = pending.review_generation.saturating_add(1);
                        pending.completion = None;
                        pending.next_action = None;
                        implicit.insert(&task.draft.id, pending);
                    }
                    history.record(completion);
                }
                previous.insert(task.draft.id.as_str(), task);
            }
        }
        recovery.extend(implicit.keys().map(|id| (*id).to_owned()));
        imports.len() == self.unverified_history.len()
            && pending_by_source.keys().copied().eq(self.sources.keys())
            && pending_by_source
                .into_iter()
                .filter_map(|(id, pending)| pending.then_some(id))
                .eq(self.pending.iter())
    }

    fn check_fresh_evidence(
        &self,
        task_id: &str,
        review_generation: u64,
        evidence: &[String],
    ) -> Result<(), TaskError> {
        // Reassessment advances the review, but cannot make old evidence fresh.
        if review_generation > 1 {
            let mut history = EvidenceHistory::default();
            for completion in self
                .receipts
                .iter()
                .flat_map(|receipt| &receipt.tasks)
                .filter(|past| past.draft.id == task_id)
                .filter_map(|past| past.completion.as_ref())
            {
                history.record(completion);
            }
            if !history.has_fresh(review_generation, evidence) {
                return Err(TaskError::StaleReview);
            }
        }
        Ok(())
    }

    fn next_revision(&self) -> Result<u64, TaskError> {
        self.revision
            .checked_add(1)
            .ok_or_else(|| TaskError::Invalid("revision exhausted".into()))
    }

    fn append(
        &mut self,
        actor: &Actor,
        request: &Request,
        digest: String,
    ) -> Result<Receipt, TaskError> {
        if self.revision != request.expected_revision {
            return Err(TaskError::Conflict {
                current_revision: self.revision,
            });
        }
        let previous = self.tasks.clone();
        let (action, source_id) = self.transition(&request.action)?;
        self.revision = self.next_revision()?;
        let receipt = Receipt {
            operation_id: request.operation_id.clone(),
            action: action.name().into(),
            normalized_progress_digest: match &request.action {
                Action::Progress {
                    status,
                    wait_reason: Some(_),
                    ..
                } if *status != TaskStatus::Waiting => {
                    let mut normalized = request.clone();
                    if let Action::Progress { wait_reason, .. } = &mut normalized.action {
                        *wait_reason = None;
                    }
                    Some(normalized.digest(actor)?)
                }
                Action::Progress { .. } => Some(digest.clone()),
                _ => None,
            },
            request_digest: digest,
            revision: self.revision,
            actor: actor.clone(),
            at: UtcTimestamp::now(),
            reason: request.reason.clone(),
            source_id,
            child_count: match &request.action {
                Action::Decompose { children, .. } if children.len() > 1 => Some(children.len()),
                _ => None,
            },
            tasks: self
                .tasks
                .iter()
                .filter(|(id, task)| previous.get(*id) != Some(*task))
                .map(|(_, task)| task.clone())
                .collect(),
        };
        self.receipts.push(receipt.clone());
        Ok(receipt)
    }

    fn task_mut(&mut self, id: &str) -> Result<&mut Task, TaskError> {
        self.tasks.get_mut(id).ok_or(TaskError::MissingTask)
    }

    fn insert_task(
        &mut self,
        draft: &TaskDraft,
        source_id: &str,
        parent_id: Option<String>,
    ) -> Result<(), TaskError> {
        draft.validate()?;
        if self.tasks.contains_key(&draft.id) {
            return Err(TaskError::Invalid("task id already exists".into()));
        }
        self.tasks.insert(
            draft.id.clone(),
            Task {
                draft: draft.clone(),
                source_id: source_id.into(),
                parent_id,
                status: TaskStatus::Pending,
                condition_revision: 1,
                review_generation: 1,
                review_required: false,
                next_action: None,
                wait_reason: None,
                completion: None,
            },
        );
        Ok(())
    }

    fn invalidate(&mut self, id: &str) -> Result<(), TaskError> {
        let mut current = Some(id.to_string());
        let mut visited = BTreeSet::new();
        while let Some(id) = current {
            if !visited.insert(id.clone()) {
                return Err(TaskError::Invalid("cyclic task ancestry".into()));
            }
            let task = self.task_mut(&id)?;
            if task.status != TaskStatus::Cancelled {
                task.status = TaskStatus::Pending;
            }
            task.review_generation = task
                .review_generation
                .checked_add(1)
                .ok_or_else(|| TaskError::Invalid("review generation exhausted".into()))?;
            task.review_required = true;
            task.completion = None;
            task.next_action = None;
            task.wait_reason = None;
            current = task.parent_id.clone();
        }
        Ok(())
    }

    fn check_review(
        task: &Task,
        condition_revision: u64,
        review_generation: u64,
    ) -> Result<(), TaskError> {
        if task.condition_revision != condition_revision
            || task.review_generation != review_generation
        {
            return Err(TaskError::StaleReview);
        }
        Ok(())
    }

    fn transition(&mut self, action: &Action) -> Result<(ReceiptKind, Option<String>), TaskError> {
        match action {
            Action::ImportHistory { source, root } => {
                require_text(&source.id)?;
                if source.project_key != self.project_key {
                    return Err(TaskError::ForeignProject);
                }
                if self.sources.contains_key(&source.id) {
                    return Err(TaskError::Invalid("source already captured".into()));
                }
                if let Some(existing) = self.unverified_history.get(&source.id) {
                    if existing != source {
                        return Err(TaskError::Invalid("historical source is immutable".into()));
                    }
                    return Ok((ReceiptKind::HistoryAlreadyImported, Some(source.id.clone())));
                }
                if source.has_evidenced_completion() {
                    return Ok((
                        ReceiptKind::HistorySkippedCompleted,
                        Some(source.id.clone()),
                    ));
                }
                self.insert_task(root, &source.id, None)?;
                self.unverified_history
                    .insert(source.id.clone(), source.clone());
                Ok((ReceiptKind::ImportHistory, Some(source.id.clone())))
            }
            Action::Capture { source } => {
                if self.unverified_history.contains_key(&source.id) {
                    return Err(TaskError::Invalid(
                        "source already imported as unverified history".into(),
                    ));
                }
                if let Some(existing) = self.sources.get(&source.id) {
                    if existing != source {
                        return Err(TaskError::Invalid("captured source is immutable".into()));
                    }
                } else {
                    if self
                        .sources
                        .values()
                        .any(|existing| existing.human_turn() == source.human_turn())
                    {
                        return Err(TaskError::Invalid(
                            "human turn already captured under another source id".into(),
                        ));
                    }
                    self.sources.insert(source.id.clone(), source.clone());
                    self.pending.insert(source.id.clone());
                }
                Ok((ReceiptKind::Capture, Some(source.id.clone())))
            }
            Action::ClassifyNonTask { source_id } => {
                if !self.sources.contains_key(source_id) {
                    return Err(TaskError::MissingSource);
                }
                if self.tasks.values().any(|task| &task.source_id == source_id) {
                    return Err(TaskError::Invalid(
                        "source already has tracked tasks; correct those tasks explicitly".into(),
                    ));
                }
                self.pending.remove(source_id);
                Ok((ReceiptKind::ClassifyNonTask, Some(source_id.clone())))
            }
            Action::Decompose {
                source_id,
                root,
                children,
            } => {
                if !self.sources.contains_key(source_id) {
                    return Err(TaskError::MissingSource);
                }
                if self.tasks.values().any(|task| &task.source_id == source_id) {
                    return Err(TaskError::Invalid("source already decomposed".into()));
                }
                self.insert_task(root, source_id, None)?;
                for child in children {
                    self.insert_task(child, source_id, Some(root.id.clone()))?;
                }
                self.pending.remove(source_id);
                Ok((ReceiptKind::Decompose, Some(source_id.clone())))
            }
            Action::AddChild { parent_id, child } => {
                let parent = self.tasks.get(parent_id).ok_or(TaskError::MissingTask)?;
                if parent.status == TaskStatus::Cancelled {
                    return Err(TaskError::Invalid(
                        "reopen a cancelled parent before adding children".into(),
                    ));
                }
                let source_id = parent.source_id.clone();
                self.insert_task(child, &source_id, Some(parent_id.clone()))?;
                self.invalidate(parent_id)?;
                Ok((ReceiptKind::AddChild, Some(source_id)))
            }
            Action::Update { task: draft } => {
                draft.validate()?;
                let task = self.task_mut(&draft.id)?;
                let changed_conditions = task.draft.completion_conditions
                    != draft.completion_conditions
                    || task.draft.purpose != draft.purpose;
                if changed_conditions {
                    task.condition_revision = task
                        .condition_revision
                        .checked_add(1)
                        .ok_or_else(|| TaskError::Invalid("condition revision exhausted".into()))?;
                }
                task.draft = draft.clone();
                let source_id = task.source_id.clone();
                if changed_conditions {
                    self.invalidate(&draft.id)?;
                }
                Ok((ReceiptKind::Update, Some(source_id)))
            }
            Action::Progress {
                task_id,
                status,
                wait_reason,
                next_action,
            } => {
                require_text(next_action)?;
                if matches!(status, TaskStatus::Completed | TaskStatus::Cancelled)
                    || (*status == TaskStatus::Waiting
                        && wait_reason
                            .as_ref()
                            .is_none_or(|reason| reason.trim().is_empty()))
                {
                    return Err(TaskError::Invalid(
                        "progress cannot complete/cancel a task and waiting requires a reason"
                            .into(),
                    ));
                }
                let task = self.task_mut(task_id)?;
                if matches!(task.status, TaskStatus::Completed | TaskStatus::Cancelled) {
                    return Err(TaskError::Invalid(
                        "reopen the task before changing its progress".into(),
                    ));
                }
                task.status = *status;
                task.wait_reason = if *status == TaskStatus::Waiting {
                    wait_reason.clone()
                } else {
                    None
                };
                task.next_action = Some(next_action.clone());
                Ok((ReceiptKind::Progress, Some(task.source_id.clone())))
            }
            Action::Complete {
                task_id,
                condition_revision,
                review_generation,
                evidence,
            } => {
                let task = self.tasks.get(task_id).ok_or(TaskError::MissingTask)?;
                Self::check_review(task, *condition_revision, *review_generation)?;
                if task.review_required {
                    return Err(TaskError::ReassessmentRequired);
                }
                if task.status == TaskStatus::Cancelled {
                    return Err(TaskError::Invalid("reopen the cancelled task first".into()));
                }
                if evidence.is_empty() {
                    return Err(TaskError::Invalid(
                        "completion requires original-outcome evidence".into(),
                    ));
                }
                for reference in evidence {
                    require_text(reference)?;
                }
                self.check_fresh_evidence(task_id, *review_generation, evidence)?;
                // A cancelled child has nothing left to finish. The parent still
                // needs its own review and evidence, checked above.
                if self.tasks.values().any(|child| {
                    child.parent_id.as_deref() == Some(task_id)
                        && !matches!(child.status, TaskStatus::Completed | TaskStatus::Cancelled)
                }) {
                    return Err(TaskError::UnfinishedChildren);
                }
                let task = self.task_mut(task_id)?;
                task.status = TaskStatus::Completed;
                task.completion = Some(Completion {
                    condition_revision: *condition_revision,
                    review_generation: *review_generation,
                    evidence: evidence.clone(),
                });
                task.wait_reason = None;
                task.next_action = None;
                Ok((ReceiptKind::Complete, Some(task.source_id.clone())))
            }
            Action::Reopen { task_id } => {
                self.task_mut(task_id)?.status = TaskStatus::Pending;
                self.invalidate(task_id)?;
                Ok((
                    ReceiptKind::Reopen,
                    Some(self.task_mut(task_id)?.source_id.clone()),
                ))
            }
            Action::Reassess {
                task_id,
                condition_revision,
                review_generation,
                next_action,
            } => {
                require_text(next_action)?;
                let task = self.task_mut(task_id)?;
                Self::check_review(task, *condition_revision, *review_generation)?;
                if task.status == TaskStatus::Cancelled {
                    return Err(TaskError::Invalid("reopen the cancelled task first".into()));
                }
                task.review_required = false;
                task.next_action = Some(next_action.clone());
                Ok((ReceiptKind::Reassess, Some(task.source_id.clone())))
            }
            Action::Cancel { task_id } => {
                self.invalidate(task_id)?;
                let task = self.task_mut(task_id)?;
                task.status = TaskStatus::Cancelled;
                Ok((ReceiptKind::Cancel, Some(task.source_id.clone())))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn store(dir: &tempfile::TempDir) -> TaskStore {
        TaskStore {
            path: dir.path().join("tasks.json"),
            project_key: "project-a".into(),
        }
    }

    fn actor(kind: ActorKind) -> Actor {
        Actor {
            kind,
            id: "authenticated-session".into(),
        }
    }

    fn apply(
        store: &TaskStore,
        id: &str,
        revision: u64,
        action: Value,
    ) -> Result<Receipt, TaskError> {
        let action: Action = serde_json::from_value(action).unwrap();
        let kind = if matches!(action, Action::Capture { .. }) {
            ActorKind::Intake
        } else {
            ActorKind::Pm
        };
        store.apply(
            &actor(kind),
            &Request {
                operation_id: id.into(),
                expected_revision: revision,
                reason: "verified request".into(),
                action,
            },
        )
    }

    fn source() -> Value {
        json!({"kind":"capture","source":{
            "id":"turn-1", "project_key":"project-a", "original":"Keep the original purpose.\nDo not replace it.",
            "authority":{"session_id":"human-session", "turn_id":"human-turn", "prompt_sha256":crate::pm_authorization::digest(b"Keep the original purpose.\nDo not replace it.")}
        }})
    }

    fn draft(id: &str) -> Value {
        json!({"id":id,"title":"Track request","purpose":"Keep the original purpose",
            "completion_conditions":["Original outcome verified"],"issue_numbers":[3431],"goal_ids":[],"assignee":null})
    }

    fn seed(store: &TaskStore) {
        apply(store, "capture", 0, source()).unwrap();
        apply(store, "decompose", 1, json!({"kind":"decompose","source_id":"turn-1","root":draft("parent"),"children":[draft("child")]})).unwrap();
    }

    fn complete(id: &str, condition: u64, generation: u64) -> Value {
        json!({"kind":"complete","task_id":id,"condition_revision":condition,"review_generation":generation,"evidence":["verified:original-outcome"]})
    }

    fn assert_rejected_after_decomposition(action: Value) {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        seed(&db);
        let mut saved = db.read().unwrap().unwrap();

        // Obtain a valid revision-3 receipt from a history without tracked tasks.
        let other_dir = tempfile::tempdir().unwrap();
        let other = store(&other_dir);
        apply(&other, "capture", 0, source()).unwrap();
        apply(
            &other,
            "question",
            1,
            json!({"kind":"classify_non_task","source_id":"turn-1"}),
        )
        .unwrap();
        let receipt = apply(&other, "later", 2, action.clone()).unwrap();
        other.read().unwrap();
        for task in &receipt.tasks {
            saved.tasks.insert(task.draft.id.clone(), task.clone());
        }
        saved.revision = receipt.revision;
        saved.receipts.push(receipt);
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();

        let read = db.read();
        let retry = apply(&db, "later", 2, action);
        assert!(matches!(read, Err(TaskError::Unreadable(_))));
        assert!(matches!(retry, Err(TaskError::Unreadable(_))));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn second_decomposition_is_unreadable_even_with_distinct_task_ids() {
        assert_rejected_after_decomposition(json!({
            "kind":"decompose","source_id":"turn-1","root":draft("second"),"children":[]
        }));
    }

    #[test]
    fn non_task_classification_after_decomposition_is_unreadable() {
        assert_rejected_after_decomposition(
            json!({"kind":"classify_non_task","source_id":"turn-1"}),
        );
    }

    fn assert_initial_completion_rejected(db: &TaskStore, revision: u64, action: Value, id: &str) {
        apply(db, "create", revision, action.clone()).unwrap();
        let mut saved = db.read().unwrap().unwrap();
        let initial = saved.tasks.get_mut(id).unwrap();
        assert_eq!(initial.status, TaskStatus::Pending);
        initial.status = TaskStatus::Completed;
        let recorded = saved
            .receipts
            .last_mut()
            .unwrap()
            .tasks
            .iter_mut()
            .find(|task| task.draft.id == id)
            .unwrap();
        *recorded = initial.clone();
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();

        let read = db.read();
        let retry = apply(db, "create", revision, action);
        assert!(matches!(read, Err(TaskError::Unreadable(_))));
        assert!(matches!(retry, Err(TaskError::Unreadable(_))));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn decomposition_cannot_create_a_completed_child() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        apply(&db, "capture", 0, source()).unwrap();
        let action = json!({"kind":"decompose","source_id":"turn-1",
            "root":draft("parent"),"children":[draft("child")]});
        assert_initial_completion_rejected(&db, 1, action, "child");
    }

    #[test]
    fn unknown_history_cannot_create_a_completed_root() {
        let dir = tempfile::tempdir().unwrap();
        let action = json!({"kind":"import_history","source":{
            "id":"past","project_key":"project-a","original":"prior request",
            "status":"unknown","completion_evidence":[]},"root":draft("root")});
        assert_initial_completion_rejected(&store(&dir), 0, action, "root");
    }

    #[test]
    fn skipped_history_retry_cannot_acknowledge_another_source() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        let history = json!({"kind":"import_history","source":{
            "id":"old","project_key":"project-a","original":null,
            "status":"completed","completion_evidence":["PR 42 merged"]},"root":draft("old")});
        let skipped = apply(&db, "skip", 0, history.clone()).unwrap();
        assert_eq!(apply(&db, "skip", 0, history.clone()).unwrap(), skipped);

        let mut saved = db.read().unwrap().unwrap();
        saved.receipts[0].source_id = Some("other".into());
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();

        assert!(matches!(
            apply(&store(&dir), "skip", 0, history),
            Err(TaskError::Unreadable(_))
        ));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn completed_history_skip_must_precede_capture_of_the_same_source() {
        let history = json!({"kind":"import_history","source":{
            "id":"turn-1","project_key":"project-a","original":null,
            "status":"completed","completion_evidence":["PR 42 merged"]},"root":draft("old")});
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        apply(&db, "skip", 0, history.clone()).unwrap();
        apply(&db, "capture", 1, source()).unwrap();
        let mut saved = db.read().unwrap().unwrap();
        assert!(saved.pending.contains("turn-1"));
        assert!(matches!(
            apply(&db, "retry", 2, history.clone()),
            Err(TaskError::Invalid(_))
        ));

        // A real revision-3 skip is valid only while the ID is still free.
        let other_dir = tempfile::tempdir().unwrap();
        let other = store(&other_dir);
        apply(&other, "skip", 0, history.clone()).unwrap();
        apply(&other, "again", 1, history.clone()).unwrap();
        let receipt = apply(&other, "retry", 2, history.clone()).unwrap();
        saved.revision = receipt.revision;
        saved.receipts.push(receipt);
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();

        assert!(matches!(db.read(), Err(TaskError::Unreadable(_))));
        assert!(matches!(
            apply(&db, "retry", 2, history),
            Err(TaskError::Unreadable(_))
        ));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn evidenced_completion_cannot_be_recorded_as_an_import() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        let mut history = json!({"kind":"import_history","source":{
            "id":"old","project_key":"project-a","original":null,
            "status":"completed","completion_evidence":[" "]},"root":draft("old")});
        apply(&db, "import", 0, history.clone()).unwrap();
        let mut saved = db.read().unwrap().unwrap();
        assert_eq!(saved.tasks["old"].status, TaskStatus::Pending);

        // Keep the request digest consistent with the evidence, but retain the
        // task and import receipt that the writer would never produce for it.
        let other_dir = tempfile::tempdir().unwrap();
        history["source"]["completion_evidence"] = json!([" ", "PR 42 merged"]);
        let skipped = apply(&store(&other_dir), "import", 0, history.clone()).unwrap();
        assert!(skipped.tasks.is_empty());
        saved.receipts[0].request_digest = skipped.request_digest;
        saved.unverified_history.insert(
            "old".into(),
            serde_json::from_value(history["source"].clone()).unwrap(),
        );
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();

        assert!(matches!(db.read(), Err(TaskError::Unreadable(_))));
        assert!(matches!(
            apply(&db, "import", 0, history),
            Err(TaskError::Unreadable(_))
        ));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn imported_history_requires_a_nonblank_source_id_on_read_and_retry() {
        for id in ["", " \t"] {
            let dir = tempfile::tempdir().unwrap();
            let db = store(&dir);
            let mut history = json!({"kind":"import_history","source":{
                "id":"old","project_key":"project-a","original":null,
                "status":"unknown","completion_evidence":[]},"root":draft("root")});
            apply(&db, "import", 0, history.clone()).unwrap();
            let mut saved = db.read().unwrap().unwrap();
            history["source"]["id"] = json!(id);
            let mut source = saved.unverified_history.remove("old").unwrap();
            source.id = id.into();
            saved.unverified_history.insert(id.into(), source);
            saved.tasks.get_mut("root").unwrap().source_id = id.into();
            let receipt = &mut saved.receipts[0];
            receipt.source_id = Some(id.into());
            receipt.tasks[0].source_id = id.into();
            receipt.request_digest = Request {
                operation_id: "import".into(),
                expected_revision: 0,
                reason: "verified request".into(),
                action: serde_json::from_value(history.clone()).unwrap(),
            }
            .digest(&actor(ActorKind::Pm))
            .unwrap();
            let bytes = serde_json::to_vec(&saved).unwrap();
            std::fs::write(&db.path, &bytes).unwrap();

            assert!(matches!(db.read(), Err(TaskError::Unreadable(_))));
            assert!(matches!(
                apply(&db, "import", 0, history),
                Err(TaskError::Unreadable(_))
            ));
            assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
        }
    }

    #[test]
    fn history_import_is_unverified_and_stable_across_retries() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        let import = |id: &str, status: &str, evidence: Vec<&str>| {
            json!({
                "kind":"import_history","source":{"id":id,"project_key":"project-a",
                "original":"[redacted]","status":status,"completion_evidence":evidence},
                "root":draft(id)
            })
        };
        let cases = [
            import("unknown", "unknown", vec![]),
            import("open", "incomplete", vec![]),
            import("done", "completed", vec!["PR 42 merged"]),
        ];
        for revision in 0..6 {
            apply(
                &db,
                &format!("retry-{revision}"),
                revision,
                cases[revision as usize % 3].clone(),
            )
            .unwrap();
        }
        let saved = store(&dir).read().unwrap().unwrap();
        assert!(saved.sources.is_empty());
        assert_eq!(saved.tasks.len(), 2);
        for id in ["open", "unknown"] {
            assert_eq!(saved.tasks[id].status, TaskStatus::Pending);
            assert_eq!(saved.tasks[id].source_id, id);
            assert_eq!(saved.tasks[id].draft.issue_numbers, vec![3431]);
            assert_eq!(
                json!(saved)["unverified_history"][id]["original"],
                "[redacted]"
            );
        }
        assert!(matches!(
            apply(
                &db,
                "collision",
                6,
                json!({"kind":"import_history","source":{
            "id":"open","project_key":"project-a","original":"changed","status":"unknown",
            "completion_evidence":[]},"root":draft("other")})
            ),
            Err(TaskError::Invalid(_))
        ));
    }

    #[test]
    fn history_retry_after_user_reopen_preserves_the_original_task_and_review() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        let mut history = json!({
            "kind":"import_history",
            "source":{"id":"legacy","project_key":"project-a","original":null,
                "status":"completed","completion_evidence":["  "]},
            "root":draft("first")
        });
        history["root"]["goal_ids"] = json!(["original-goal"]);
        let original = apply(&db, "import", 0, history.clone()).unwrap();
        assert_eq!(original.tasks[0].status, TaskStatus::Pending);
        apply(&db, "finish", 1, complete("first", 1, 1)).unwrap();
        let reopen = Request {
            operation_id: "reopen".into(),
            expected_revision: 2,
            reason: "The original goal is not met".into(),
            action: Action::Reopen {
                task_id: "first".into(),
            },
        };
        let reopened = db.apply(&actor(ActorKind::User), &reopen).unwrap();
        let before = db.read().unwrap().unwrap();
        drop(db);

        let restored = store(&dir);
        assert_eq!(
            apply(&restored, "import", 0, history.clone()).unwrap(),
            original
        );
        assert_eq!(restored.read().unwrap().unwrap(), before);
        history["root"] = draft("replacement");
        let retry = restored
            .apply(
                &Actor {
                    kind: ActorKind::Pm,
                    id: "replacement-pm".into(),
                },
                &Request {
                    operation_id: "retry".into(),
                    expected_revision: 3,
                    reason: "Retry with the new import policy".into(),
                    action: serde_json::from_value(history).unwrap(),
                },
            )
            .unwrap();
        assert_eq!(retry.action, "history_already_imported");
        assert!(retry.tasks.is_empty());
        let saved = restored.read().unwrap().unwrap();
        assert_eq!(saved.tasks, before.tasks);
        assert_eq!(saved.unverified_history, before.unverified_history);
        assert!(saved.receipts.starts_with(&before.receipts));
        assert!(saved.receipts.contains(&reopened));
        let task = &saved.tasks["first"];
        assert_eq!(task.source_id, "legacy");
        assert_eq!(task.draft.goal_ids, ["original-goal"]);
        assert_eq!(task.status, TaskStatus::Pending);
        assert!(task.review_required);
        assert_eq!(task.review_generation, 2);
        assert!(task.completion.is_none());
    }

    #[test]
    fn pending_source_survives_restart_and_cannot_be_replaced_or_decomposed_twice() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let store = store(&dir);
        assert!(
            store.read().unwrap().is_none(),
            "missing is distinct from an empty snapshot"
        );
        let receipt = apply(&store, "capture", 0, source()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&store.path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let state = store.read().unwrap().unwrap();
        assert_eq!(state.revision, 1);
        assert!(state.pending.contains("turn-1"));
        assert!(state.tasks.is_empty());
        assert_eq!(apply(&store, "capture", 0, source()).unwrap(), receipt);
        let mut changed = source();
        changed["source"]["original"] = json!("replacement");
        changed["source"]["authority"]["prompt_sha256"] =
            json!(crate::pm_authorization::digest(b"replacement"));
        assert!(apply(&store, "changed", 1, changed).is_err());
        apply(&store, "decompose", 1, json!({"kind":"decompose","source_id":"turn-1","root":draft("parent"),"children":[draft("child")]})).unwrap();
        assert!(apply(
            &store,
            "second-decomposition",
            2,
            json!({"kind":"decompose","source_id":"turn-1","root":draft("duplicate"),"children":[]})
        )
        .is_err());
        let loaded = self::store(&dir).read().unwrap().unwrap();
        assert!(loaded.pending.is_empty());
        assert_eq!(
            loaded.sources["turn-1"].original,
            "Keep the original purpose.\nDo not replace it."
        );
        assert_eq!(loaded.tasks["child"].parent_id.as_deref(), Some("parent"));
        assert_eq!(loaded.receipts.len(), 2);
    }

    #[test]
    fn pending_request_must_match_the_captured_human_turn_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        apply(&store, "capture", 0, source()).unwrap();
        let snapshot = store.read().unwrap().unwrap();
        for (field, value) in [
            ("session_id", "  "),
            ("turn_id", "  "),
            ("turn_id", "another-turn"),
        ] {
            let mut saved = serde_json::to_value(&snapshot).unwrap();
            saved["sources"]["turn-1"]["authority"][field] = json!(value);
            let bytes = serde_json::to_vec(&saved).unwrap();
            std::fs::write(&store.path, &bytes).unwrap();

            let restarted = self::store(&dir);
            let action = json!({"kind":"decompose","source_id":"turn-1","root":draft("parent"),"children":[]});
            assert!(matches!(
                apply(&restarted, "decompose", 1, action),
                Err(TaskError::Unreadable(_))
            ));
            assert!(matches!(restarted.read(), Err(TaskError::Unreadable(_))));
            assert_eq!(std::fs::read(&store.path).unwrap(), bytes);
        }
    }

    #[test]
    fn duplicate_human_turn_cannot_be_decomposed_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        apply(&store, "first", 0, source()).unwrap();
        let mut second = source();
        second["source"]["id"] = json!("turn-2");
        second["source"]["authority"]["session_id"] = json!("another-session");
        apply(&store, "second", 1, second).unwrap();
        let mut snapshot = store.read().unwrap().unwrap();
        assert_eq!(snapshot.pending.len(), 2);

        // A turn ID is unique only within its session.
        let source = snapshot.sources.get_mut("turn-2").unwrap();
        source.authority.session_id = "human-session".into();
        // Keep both captures internally consistent so only turn uniqueness fails.
        let receipt = &mut snapshot.receipts[1];
        let request = Request {
            operation_id: receipt.operation_id.clone(),
            expected_revision: 1,
            reason: receipt.reason.clone(),
            action: Action::Capture {
                source: source.clone(),
            },
        };
        receipt.request_digest = request.digest(&receipt.actor).unwrap();
        assert!(snapshot.intake_matches_receipts(&mut BTreeSet::new()));
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        std::fs::write(&store.path, &bytes).unwrap();
        let restarted = self::store(&dir);
        let action = json!({"kind":"decompose","source_id":"turn-2","root":draft("duplicate"),"children":[]});
        assert!(matches!(
            apply(&restarted, "decompose", 2, action),
            Err(TaskError::Unreadable(_))
        ));
        assert!(matches!(restarted.read(), Err(TaskError::Unreadable(_))));
        assert_eq!(std::fs::read(&store.path).unwrap(), bytes);
    }

    #[test]
    fn pending_must_match_capture_and_classification_even_after_replay() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        apply(&db, "capture", 0, source()).unwrap();
        let mut missing = db.read().unwrap().unwrap();
        missing.pending.clear();
        let mut lost = missing.clone();
        lost.sources.clear();

        apply(
            &db,
            "question",
            1,
            json!({"kind":"classify_non_task","source_id":"turn-1"}),
        )
        .unwrap();
        apply(&db, "recapture", 2, source()).unwrap();
        let mut revived = db.read().unwrap().unwrap();
        assert!(revived.pending.is_empty());
        revived.pending.insert("turn-1".into());

        for broken in [missing, lost, revived] {
            let bytes = serde_json::to_vec(&broken).unwrap();
            std::fs::write(&db.path, &bytes).unwrap();
            assert!(matches!(db.read(), Err(TaskError::Unreadable(_))));
            assert!(matches!(
                apply(&db, "capture", 0, source()),
                Err(TaskError::Unreadable(_))
            ));
            assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
        }
    }

    #[test]
    fn unknown_receipt_kind_cannot_silently_skip_validation() {
        // Every writer tag must reach the exhaustive match in the reader.
        use ReceiptKind::*;
        for kind in [
            ImportHistory,
            HistoryAlreadyImported,
            HistorySkippedCompleted,
            Capture,
            ClassifyNonTask,
            Decompose,
            AddChild,
            Update,
            Progress,
            Complete,
            Reopen,
            Reassess,
            Cancel,
        ] {
            assert_eq!(ReceiptKind::parse(kind.name()), Some(kind));
        }
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        seed(&db);
        let mut snapshot = db.read().unwrap().unwrap();
        snapshot.receipts[1].action = "future_operation".into();
        // Keep the intake accounting consistent so only the unknown kind fails.
        snapshot.pending.insert("turn-1".into());
        assert!(!snapshot.intake_matches_receipts(&mut BTreeSet::new()));
    }

    fn assert_single_task_delta_required(action: Value) {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        seed(&db);
        let before = db.read().unwrap().unwrap();
        let original = apply(&db, "change", 2, action.clone()).unwrap();
        assert_eq!(original.tasks.len(), 1);
        assert_eq!(
            apply(&store(&dir), "change", 2, action.clone()).unwrap(),
            original
        );
        let mut lost = db.read().unwrap().unwrap();
        lost.receipts[2].tasks.clear();
        lost.tasks = before.tasks;

        // Repeating the same result with a new operation ID legitimately changes nothing.
        let repeated = apply(&db, "same", 3, action.clone()).unwrap();
        assert!(repeated.tasks.is_empty());
        assert_eq!(
            apply(&store(&dir), "same", 3, action.clone()).unwrap(),
            repeated
        );

        let bytes = serde_json::to_vec(&lost).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();
        let restarted = store(&dir);
        let read = restarted.read();
        let retry = apply(&restarted, "change", 2, action);
        assert!(
            matches!(read, Err(TaskError::Unreadable(_))),
            "read={read:?}, retry={retry:?}"
        );
        assert!(matches!(retry, Err(TaskError::Unreadable(_))));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn complete_requires_its_recorded_change() {
        assert_single_task_delta_required(complete("child", 1, 1));
    }

    #[test]
    fn non_waiting_progress_can_discard_a_reason_and_repeat() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        seed(&db);
        let action = json!({"kind":"progress","task_id":"child",
            "status":"in_progress","wait_reason":"no longer waiting","next_action":"Verify outcome"});
        for (id, revision) in [("start", 2), ("repeat", 3)] {
            let receipt = apply(&db, id, revision, action.clone()).unwrap();
            assert_eq!(
                apply(&store(&dir), id, revision, action.clone()).unwrap(),
                receipt
            );
            assert_eq!(db.read().unwrap().unwrap().tasks["child"].wait_reason, None);
        }
        let mut legacy = serde_json::to_value(db.read().unwrap().unwrap()).unwrap();
        for receipt in legacy["receipts"].as_array_mut().unwrap() {
            receipt
                .as_object_mut()
                .unwrap()
                .remove("normalized_progress_digest");
        }
        std::fs::write(&db.path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert!(apply(&store(&dir), "repeat", 3, action)
            .unwrap()
            .tasks
            .is_empty());
    }

    #[test]
    fn progress_requires_its_recorded_change() {
        assert_single_task_delta_required(json!({"kind":"progress","task_id":"child",
            "status":"in_progress","wait_reason":null,"next_action":"Verify outcome"}));
    }

    #[test]
    fn reassess_requires_its_recorded_change() {
        assert_single_task_delta_required(json!({"kind":"reassess","task_id":"child",
            "condition_revision":1,"review_generation":1,"next_action":"Verify outcome"}));
    }

    #[test]
    fn title_only_and_unchanged_updates_need_no_ancestor_changes() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        seed(&db);
        let mut task = draft("child");
        task["title"] = json!("New title");
        let action = json!({"kind":"update","task":task});
        for (id, revision, count) in [("rename", 2, 1), ("unchanged", 3, 0)] {
            let receipt = apply(&db, id, revision, action.clone()).unwrap();
            assert_eq!(receipt.tasks.len(), count);
            assert_eq!(
                apply(&store(&dir), id, revision, action.clone()).unwrap(),
                receipt
            );
        }
    }

    #[test]
    fn reopen_requires_all_invalidated_ancestors_after_restart() {
        assert_missing_ancestor_rejected(json!({"kind":"reopen","task_id":"child"}));
    }

    #[test]
    fn cancel_requires_all_invalidated_ancestors_after_restart() {
        assert_missing_ancestor_rejected(json!({"kind":"cancel","task_id":"child"}));
    }

    #[test]
    fn update_requires_all_invalidated_ancestors_after_restart() {
        let mut task = draft("child");
        task["purpose"] = json!("Changed outcome");
        assert_missing_ancestor_rejected(json!({"kind":"update","task":task}));
    }

    #[test]
    fn added_child_requires_all_invalidated_ancestors_after_restart() {
        for parent in ["parent", "child"] {
            assert_missing_ancestor_rejected(
                json!({"kind":"add_child","parent_id":parent,"child":draft("late")}),
            );
        }
    }

    fn assert_missing_ancestor_rejected(action: Value) {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        seed(&db);
        apply(&db, "finish-child", 2, complete("child", 1, 1)).unwrap();
        apply(&db, "finish-parent", 3, complete("parent", 1, 1)).unwrap();
        let before = db.read().unwrap().unwrap();

        apply(&db, "change", 4, action.clone()).unwrap();

        // Lose only the root invalidation, preserving any intermediate parent.
        let mut snapshot = db.read().unwrap().unwrap();
        snapshot
            .tasks
            .insert("parent".into(), before.tasks["parent"].clone());
        snapshot.receipts[4]
            .tasks
            .retain(|task| task.draft.id != "parent");
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();
        let restarted = store(&dir);
        let read = restarted.read();
        let retry = apply(&restarted, "change", 4, action);
        assert!(
            matches!(read, Err(TaskError::Unreadable(_))),
            "read={read:?}, retry={retry:?}"
        );
        assert!(matches!(retry, Err(TaskError::Unreadable(_))));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn missing_added_child_cannot_acknowledge_a_retry_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        seed(&db);
        let action = json!({"kind":"add_child","parent_id":"child","child":draft("grandchild")});
        let original = apply(&db, "add", 2, action.clone()).unwrap();
        assert_eq!(
            apply(&store(&dir), "add", 2, action.clone()).unwrap(),
            original
        );
        let mut snapshot = db.read().unwrap().unwrap();
        snapshot.tasks.remove("grandchild");
        snapshot.receipts[2]
            .tasks
            .retain(|task| task.draft.id != "grandchild");
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();
        assert!(matches!(
            apply(&store(&dir), "add", 2, action),
            Err(TaskError::Unreadable(_))
        ));
        assert!(matches!(db.read(), Err(TaskError::Unreadable(_))));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn missing_child_cannot_acknowledge_a_retry_after_restart() {
        for children in [vec![draft("z")], vec![draft("z"), draft("b"), draft("a")]] {
            let dir = tempfile::tempdir().unwrap();
            let db = store(&dir);
            let action = json!({"kind":"decompose","source_id":"turn-1","root":draft("parent"),"children":children});
            apply(&db, "capture", 0, source()).unwrap();
            let original = apply(&db, "split", 1, action.clone()).unwrap();
            assert_eq!(
                apply(&store(&dir), "split", 1, action.clone()).unwrap(),
                original
            );

            let mut snapshot = db.read().unwrap().unwrap();
            snapshot.tasks.remove("z");
            snapshot.receipts[1]
                .tasks
                .retain(|task| task.draft.id != "z");
            let bytes = serde_json::to_vec(&snapshot).unwrap();
            std::fs::write(&db.path, &bytes).unwrap();

            assert!(matches!(store(&dir).read(), Err(TaskError::Unreadable(_))));
            assert!(matches!(
                apply(&store(&dir), "split", 1, action.clone()),
                Err(TaskError::Unreadable(_))
            ));
            assert_eq!(std::fs::read(&db.path).unwrap(), bytes);

            // Older receipts sorted tasks by ID and did not record the child count.
            let mut legacy = serde_json::to_value(&snapshot).unwrap();
            legacy["receipts"][1]
                .as_object_mut()
                .unwrap()
                .remove("child_count");
            let bytes = serde_json::to_vec(&legacy).unwrap();
            std::fs::write(&db.path, &bytes).unwrap();
            assert!(matches!(
                apply(&store(&dir), "split", 1, action),
                Err(TaskError::Unreadable(_))
            ));
            assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
        }
    }

    #[test]
    fn lost_decomposition_cannot_acknowledge_a_retry_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        let action =
            json!({"kind":"decompose","source_id":"turn-1","root":draft("parent"),"children":[]});
        apply(&db, "capture", 0, source()).unwrap();
        apply(&db, "split", 1, action.clone()).unwrap();
        let mut snapshot = db.read().unwrap().unwrap();
        snapshot.tasks.clear();
        snapshot.receipts.last_mut().unwrap().tasks.clear();
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();

        assert!(matches!(
            apply(&store(&dir), "split", 1, action),
            Err(TaskError::Unreadable(_))
        ));
        assert!(matches!(db.read(), Err(TaskError::Unreadable(_))));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn missing_recorded_child_cannot_allow_parent_completion() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        seed(&store);
        let mut snapshot = store.read().unwrap().unwrap();
        snapshot.tasks.remove("child").unwrap();
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        std::fs::write(&store.path, &bytes).unwrap();

        let result = apply(&store, "complete-parent", 2, complete("parent", 1, 1));
        assert!(
            matches!(result, Err(TaskError::Unreadable(_))),
            "{result:?}"
        );
        assert_eq!(std::fs::read(&store.path).unwrap(), bytes);
    }

    #[test]
    fn changed_original_cannot_be_used_to_complete_a_task_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        seed(&db);
        let mut saved = db.read().unwrap().unwrap();
        saved.sources.get_mut("turn-1").unwrap().original.push('!');
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();

        let restored = store(&dir);
        assert!(matches!(restored.read(), Err(TaskError::Unreadable(_))));
        assert!(matches!(
            apply(&restored, "finish", 2, complete("child", 1, 1)),
            Err(TaskError::Unreadable(_))
        ));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn stale_completion_cannot_hide_a_recorded_reopen_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        seed(&db);
        apply(&db, "finish", 2, complete("child", 1, 1)).unwrap();
        let completed = db.read().unwrap().unwrap().tasks["child"].clone();
        db.apply(
            &actor(ActorKind::User),
            &Request {
                operation_id: "reopen".into(),
                expected_revision: 3,
                reason: "Missing evidence".into(),
                action: Action::Reopen {
                    task_id: "child".into(),
                },
            },
        )
        .unwrap();
        let mut saved = db.read().unwrap().unwrap();
        saved.tasks.insert("child".into(), completed);
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();

        let restored = store(&dir);
        assert!(matches!(restored.read(), Err(TaskError::Unreadable(_))));
        assert!(matches!(
            apply(&restored, "retry", 4, complete("child", 1, 1)),
            Err(TaskError::Unreadable(_))
        ));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn parent_needs_all_children_and_its_own_current_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        seed(&store);
        assert!(matches!(
            apply(&store, "early-parent", 2, complete("parent", 1, 1)),
            Err(TaskError::UnfinishedChildren)
        ));
        apply(&store, "complete-child", 2, complete("child", 1, 1)).unwrap();
        assert_eq!(
            store.read().unwrap().unwrap().tasks["parent"].status,
            TaskStatus::Pending
        );
        let mut missing = complete("parent", 1, 1);
        missing["evidence"] = json!([]);
        assert!(apply(&store, "no-evidence", 3, missing).is_err());
        apply(&store, "complete-parent", 3, complete("parent", 1, 1)).unwrap();
        apply(
            &store,
            "new-child",
            4,
            json!({"kind":"add_child","parent_id":"parent","child":draft("new-child")}),
        )
        .unwrap();
        let state = store.read().unwrap().unwrap();
        assert_eq!(state.tasks["parent"].status, TaskStatus::Pending);
        assert!(state.tasks["parent"].review_required);
        assert_eq!(state.receipts[3].tasks[0].status, TaskStatus::Completed);
    }

    #[test]
    fn a_cancelled_child_does_not_keep_its_parent_open() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        seed(&db);
        let add = json!({"kind":"add_child","parent_id":"parent","child":draft("other")});
        apply(&db, "add", 2, add).unwrap();
        let cancel = json!({"kind":"cancel","task_id":"child"});
        apply(&db, "cancel", 3, cancel).unwrap();
        // Cancelling completes nothing: the parent has to be reviewed again.
        assert!(matches!(
            apply(&db, "unreviewed", 4, complete("parent", 1, 3)),
            Err(TaskError::ReassessmentRequired)
        ));
        let reassess = json!({"kind":"reassess","task_id":"parent",
            "condition_revision":1,"review_generation":3,"next_action":"Verify outcome"});
        apply(&db, "review", 4, reassess).unwrap();
        assert!(matches!(
            apply(&db, "early", 5, complete("parent", 1, 3)),
            Err(TaskError::UnfinishedChildren)
        ));
        apply(&db, "finish-other", 5, complete("other", 1, 1)).unwrap();
        apply(&db, "finish-parent", 6, complete("parent", 1, 3)).unwrap();

        let state = store(&dir).read().unwrap().unwrap();
        assert_eq!(state.tasks["parent"].status, TaskStatus::Completed);
        assert_eq!(state.tasks["child"].status, TaskStatus::Cancelled);
    }

    fn legacy_reused_store(dir: &tempfile::TempDir, finish_parent: bool) -> (Snapshot, Request) {
        let db = store(dir);
        seed(&db);
        apply(&db, "done", 2, complete("child", 1, 1)).unwrap();
        let reopen = Request {
            operation_id: "uncheck".into(),
            expected_revision: 3,
            reason: "Original outcome still missing".into(),
            action: Action::Reopen {
                task_id: "child".into(),
            },
        };
        db.apply(&actor(ActorKind::User), &reopen).unwrap();
        apply(
            &db,
            "review",
            4,
            json!({"kind":"reassess","task_id":"child",
            "condition_revision":1,"review_generation":2,"next_action":"Verify again"}),
        )
        .unwrap();
        let mut fresh = complete("child", 1, 2);
        fresh["evidence"] = json!(["verified:after-review"]);
        apply(&db, "finish", 5, fresh).unwrap();

        if finish_parent {
            apply(
                &db,
                "parent-review",
                6,
                json!({"kind":"reassess","task_id":"parent",
                "condition_revision":1,"review_generation":2,"next_action":"Check parent"}),
            )
            .unwrap();
            apply(&db, "parent-done", 7, complete("parent", 1, 2)).unwrap();
        }
        // Replace the first completion with a valid receipt from a different
        // history. Each receipt still matches its own request in isolation.
        let other_dir = tempfile::tempdir().unwrap();
        let other = store(&other_dir);
        seed(&other);
        let mut earlier = complete("child", 1, 1);
        earlier["evidence"] = json!([" verified:after-review "]);
        let mut state = db.read().unwrap().unwrap();
        state.receipts[2] = apply(&other, "done", 2, earlier).unwrap();
        let bytes = serde_json::to_vec(&state).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();

        (state, reopen)
    }

    #[test]
    fn implicit_reopen_history_survives_reassessment_and_completion() {
        let dir = tempfile::tempdir().unwrap();
        let (mut state, _) = legacy_reused_store(&dir, true);
        let db = store(&dir);
        // #8963 projected only the child and wrote the next change directly,
        // without a Reopen receipt or a change to its parent's row.
        let child = state.tasks.get_mut("child").unwrap();
        child.status = TaskStatus::Pending;
        child.completion = None;
        child.review_required = true;
        child.review_generation += 1;
        let pm = actor(ActorKind::Pm);
        for (id, action) in [
            (
                "legacy-review",
                json!({"kind":"reassess","task_id":"child",
                "condition_revision":1,"review_generation":3,"next_action":"Check the outcome"}),
            ),
            ("legacy-finish", complete("child", 1, 3)),
        ] {
            let request = Request {
                operation_id: id.into(),
                expected_revision: state.revision,
                reason: "Verify the outcome".into(),
                action: serde_json::from_value(action).unwrap(),
            };
            let receipt = state
                .append(&pm, &request, request.digest(&pm).unwrap())
                .unwrap();
            let bytes = serde_json::to_vec(&state).unwrap();
            std::fs::write(&db.path, &bytes).unwrap();
            let read = db.read().unwrap().unwrap();
            assert_eq!(read.receipts, state.receipts);
            assert_eq!(read.tasks["child"], state.tasks["child"]);
            assert_eq!(read.tasks["parent"].status, TaskStatus::Pending);
            assert!(read.tasks["parent"].review_required);
            assert_eq!(db.apply(&pm, &request).unwrap(), receipt);
            assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
        }
        let review = state
            .receipts
            .iter_mut()
            .find(|r| r.operation_id == "legacy-review")
            .unwrap();
        review.request_digest.clear();
        std::fs::write(&db.path, serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(matches!(db.read(), Err(TaskError::Unreadable(_))));
    }

    #[test]
    fn legacy_reused_child_invalidates_completed_parent() {
        let dir = tempfile::tempdir().unwrap();
        let (before, _) = legacy_reused_store(&dir, true);
        assert_eq!(before.tasks["parent"].status, TaskStatus::Completed);
        let pending = store(&dir).read().unwrap().unwrap();
        for id in ["child", "parent"] {
            let task = &pending.tasks[id];
            assert_eq!(task.status, TaskStatus::Pending);
            assert!(task.review_required && task.completion.is_none());
            assert_eq!(task.review_generation, 3);
        }
    }

    #[test]
    fn legacy_reused_evidence_requires_task_local_reassessment_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (state, reopen) = legacy_reused_store(&dir, false);
        let db = store(&dir);
        let bytes = std::fs::read(&db.path).unwrap();
        let restarted = store(&dir);
        let pending = restarted.read().unwrap().unwrap();
        assert_eq!(pending.receipts, state.receipts);

        let child = &pending.tasks["child"];
        assert_eq!(child.status, TaskStatus::Pending);
        assert!(child.review_required && child.completion.is_none());
        assert_eq!(child.review_generation, 3);
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);

        let mut reused = complete("child", 1, 2);
        reused["evidence"] = json!(["verified:after-review"]);
        assert!(matches!(
            apply(&restarted, "finish", 5, reused.clone()),
            Err(TaskError::StaleReview)
        ));
        restarted.apply(&actor(ActorKind::User), &reopen).unwrap();
        assert_eq!(restarted.read().unwrap().unwrap(), pending);
        apply(
            &restarted,
            "recover",
            pending.revision,
            json!({"kind":"reassess","task_id":"child",
            "condition_revision":1,"review_generation":3,"next_action":"Verify again"}),
        )
        .unwrap();
        // A schema-v1 reader only knows the previous persisted task rows.
        let saved: Snapshot = serde_json::from_slice(&std::fs::read(&db.path).unwrap()).unwrap();
        let mut previous: BTreeMap<_, _> = state
            .tasks
            .iter()
            .map(|(id, task)| (id.as_str(), task))
            .collect();
        for receipt in &saved.receipts[state.receipts.len()..] {
            let kind = ReceiptKind::parse(&receipt.action).unwrap();
            assert!(
                receipt.matches_task_change(kind, &previous, &saved.project_key),
                "{}",
                receipt.action
            );
            for task in &receipt.tasks {
                previous.insert(task.draft.id.as_str(), task);
            }
        }
        assert_eq!(saved.schema_version, 1);
        assert_eq!(saved.receipts.last().unwrap().action, "reassess");
        assert_eq!(saved.tasks["child"].status, TaskStatus::Pending);
        reused["review_generation"] = json!(3);
        assert!(matches!(
            apply(&restarted, "retry-old", saved.revision, reused),
            Err(TaskError::StaleReview)
        ));
        apply(
            &restarted,
            "recover-finish",
            saved.revision,
            complete("child", 1, 3),
        )
        .unwrap();
        let recovered = db.read().unwrap().unwrap();
        assert_eq!(recovered.tasks["child"].status, TaskStatus::Completed);
        assert_eq!(recovered.receipts[..6], state.receipts);
    }

    #[test]
    fn user_uncheck_requires_fresh_pm_reassessment_and_preserves_audit() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        seed(&store);
        let original = apply(&store, "complete-child", 2, complete("child", 1, 1)).unwrap();
        let reopen = Request {
            operation_id: "user-uncheck".into(),
            expected_revision: 3,
            reason: "The outcome is still missing".into(),
            action: Action::Reopen {
                task_id: "child".into(),
            },
        };
        let receipt = store.apply(&actor(ActorKind::User), &reopen).unwrap();
        assert_eq!(receipt.actor.kind, ActorKind::User);
        assert_eq!(receipt.reason, reopen.reason);
        assert!(matches!(
            apply(&store, "old-review", 4, complete("child", 1, 1)),
            Err(TaskError::StaleReview)
        ));
        assert!(matches!(
            apply(&store, "skip-reassessment", 4, complete("child", 1, 2)),
            Err(TaskError::ReassessmentRequired)
        ));
        let reassess = Request { operation_id: "user-assessment".into(), expected_revision: 4, reason: "Only the PM can reassess".into(), action: serde_json::from_value(json!({"kind":"reassess","task_id":"child","condition_revision":1,"review_generation":2,"next_action":"Verify again"})).unwrap() };
        assert!(matches!(
            store.apply(&actor(ActorKind::User), &reassess),
            Err(TaskError::Unauthorized)
        ));
        apply(&store, "reassess", 4, json!({"kind":"reassess","task_id":"child","condition_revision":1,"review_generation":2,"next_action":"Verify the original outcome again"})).unwrap();
        let pending = store.read().unwrap().unwrap();
        assert_eq!(
            pending.tasks["child"].next_action.as_deref(),
            Some("Verify the original outcome again")
        );
        assert_eq!(pending.receipts[2], original);
        assert_eq!(pending.receipts[3], receipt);
        assert_eq!(
            apply(&store, "complete-child", 2, complete("child", 1, 1)).unwrap(),
            original
        );
        let mut review = complete("child", 1, 2);
        review["evidence"] = json!(["verified:original-outcome", " verified:original-outcome "]);
        assert!(matches!(
            apply(&store, "fresh-review", 5, review.clone()),
            Err(TaskError::StaleReview)
        ));
        assert_eq!(store.read().unwrap().unwrap(), pending);
        review["evidence"][1] = json!("verified:after-reassessment");
        apply(&store, "fresh-review", 5, review).unwrap();
        let state = store.read().unwrap().unwrap();
        assert_eq!(state.receipts[2].actor.kind, ActorKind::Pm);
        assert_eq!(state.receipts[3], receipt);
        assert_eq!(state.tasks["child"].status, TaskStatus::Completed);
        let mut changed = draft("child");
        changed["completion_conditions"] = json!(["New outcome"]);
        let correction = Request {
            operation_id: "correct-condition".into(),
            expected_revision: 6,
            reason: "Correct the outcome".into(),
            action: serde_json::from_value(json!({"kind":"update","task":changed})).unwrap(),
        };
        store.apply(&actor(ActorKind::User), &correction).unwrap();
        assert!(matches!(
            apply(&store, "old-condition", 7, complete("child", 1, 2)),
            Err(TaskError::StaleReview)
        ));
        let cancel = Request {
            operation_id: "cancel".into(),
            expected_revision: 7,
            reason: "Withdraw this task".into(),
            action: Action::Cancel {
                task_id: "child".into(),
            },
        };
        store.apply(&actor(ActorKind::User), &cancel).unwrap();
        let state = store.read().unwrap().unwrap();
        assert_eq!(state.tasks["child"].status, TaskStatus::Cancelled);
        assert!(state.tasks["child"].completion.is_none());
    }

    #[test]
    fn reopening_a_descendant_invalidates_completed_ancestors() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        seed(&store);
        apply(
            &store,
            "grandchild",
            2,
            json!({"kind":"add_child","parent_id":"child","child":draft("grandchild")}),
        )
        .unwrap();
        apply(&store, "assess-child", 3, json!({"kind":"reassess","task_id":"child","condition_revision":1,"review_generation":2,"next_action":"Verify children"})).unwrap();
        apply(&store, "assess-parent", 4, json!({"kind":"reassess","task_id":"parent","condition_revision":1,"review_generation":2,"next_action":"Verify original outcome"})).unwrap();
        apply(
            &store,
            "complete-grandchild",
            5,
            complete("grandchild", 1, 1),
        )
        .unwrap();
        apply(&store, "complete-child", 6, complete("child", 1, 2)).unwrap();
        apply(&store, "complete-parent", 7, complete("parent", 1, 2)).unwrap();
        apply(
            &store,
            "reopen-grandchild",
            8,
            json!({"kind":"reopen","task_id":"grandchild"}),
        )
        .unwrap();
        let state = store.read().unwrap().unwrap();
        for id in ["parent", "child", "grandchild"] {
            assert_eq!(state.tasks[id].status, TaskStatus::Pending);
            assert!(state.tasks[id].review_required);
            assert!(state.tasks[id].completion.is_none());
        }
    }

    #[test]
    fn cas_and_operation_identity_never_overwrite_newer_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        seed(&store);
        let receipt = apply(&store, "finish", 2, complete("child", 1, 1)).unwrap();
        assert_eq!(
            apply(&store, "finish", 2, complete("child", 1, 1)).unwrap(),
            receipt
        );
        assert!(matches!(
            apply(&store, "finish", 2, complete("parent", 1, 1)),
            Err(TaskError::OperationConflict)
        ));
        assert!(matches!(
            apply(&store, "stale", 2, complete("parent", 1, 1)),
            Err(TaskError::Conflict {
                current_revision: 3
            })
        ));
        assert_eq!(store.read().unwrap().unwrap().revision, 3);
    }

    #[test]
    fn ambiguous_operation_id_cannot_acknowledge_a_retry() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        seed(&store);
        let mut snapshot = store.read().unwrap().unwrap();
        snapshot.receipts[1].operation_id = "capture".into();
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        std::fs::write(&store.path, &bytes).unwrap();

        assert!(matches!(
            apply(&store, "capture", 0, source()),
            Err(TaskError::Unreadable(_))
        ));
        assert_eq!(std::fs::read(&store.path).unwrap(), bytes);
    }

    #[test]
    fn progress_keeps_wait_reason_and_cannot_bypass_completion_review() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        seed(&store);
        apply(&store, "wait", 2, json!({"kind":"progress","task_id":"child","status":"waiting","wait_reason":"Owner verification pending","next_action":"Read fresh owner evidence"})).unwrap();
        let state = store.read().unwrap().unwrap();
        assert_eq!(state.tasks["child"].status, TaskStatus::Waiting);
        assert_eq!(
            state.tasks["child"].wait_reason.as_deref(),
            Some("Owner verification pending")
        );
        assert!(apply(&store, "bypass", 3, json!({"kind":"progress","task_id":"child","status":"completed","wait_reason":null,"next_action":"Pretend success"})).is_err());
        apply(&store, "work", 3, json!({"kind":"progress","task_id":"child","status":"in_progress","wait_reason":null,"next_action":"Verify original outcome"})).unwrap();
        assert_eq!(
            store.read().unwrap().unwrap().tasks["child"].status,
            TaskStatus::InProgress
        );
    }

    #[test]
    fn concurrent_cas_has_one_winner_across_independent_store_handles() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        seed(&store);
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let handles: Vec<_> = ["writer-a", "writer-b"]
                .into_iter()
                .map(|id| {
                    let barrier = &barrier;
                    let store = &store;
                    scope.spawn(move || {
                        let independent = TaskStore {
                            path: store.path.clone(),
                            project_key: store.project_key.clone(),
                        };
                        barrier.wait();
                        apply(&independent, id, 2, complete("child", 1, 1))
                    })
                })
                .collect();
            let results: Vec<_> = handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect();
            assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
            assert_eq!(
                results
                    .iter()
                    .filter(|result| matches!(
                        result,
                        Err(TaskError::Conflict {
                            current_revision: 3
                        })
                    ))
                    .count(),
                1
            );
        });
        assert_eq!(store.read().unwrap().unwrap().receipts.len(), 3);
    }

    #[test]
    fn sources_and_mutations_stay_in_the_project_and_actor_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let mut foreign = source();
        foreign["source"]["project_key"] = json!("foreign");
        assert!(matches!(
            apply(&store, "foreign", 0, foreign),
            Err(TaskError::ForeignProject)
        ));
        apply(&store, "capture", 0, source()).unwrap();
        apply(
            &store,
            "question",
            1,
            json!({"kind":"classify_non_task","source_id":"turn-1"}),
        )
        .unwrap();
        let state = store.read().unwrap().unwrap();
        assert_eq!(state.receipts[0].action, "capture");
        assert_eq!(state.receipts[1].action, "classify_non_task");
        assert!(store.read().unwrap().unwrap().tasks.is_empty());
        assert!(store.read().unwrap().unwrap().pending.is_empty());
        let request = Request {
            operation_id: "fake-intake-action".into(),
            expected_revision: 2,
            reason: "test".into(),
            action: Action::Cancel {
                task_id: "anything".into(),
            },
        };
        assert!(matches!(
            store.apply(&actor(ActorKind::Intake), &request),
            Err(TaskError::Unauthorized)
        ));
        let foreign_store = TaskStore {
            path: store.path.clone(),
            project_key: "foreign".into(),
        };
        assert!(matches!(
            foreign_store.read(),
            Err(TaskError::ForeignProject)
        ));
    }

    #[test]
    fn imported_original_must_match_the_first_receipt_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        let import = json!({
            "kind":"import_history",
            "source":{"id":"legacy","project_key":"project-a","original":"original request",
                "status":"unknown","completion_evidence":[]},
            "root":draft("first")
        });
        apply(&db, "import", 0, import.clone()).unwrap();
        let mut saved = db.read().unwrap().unwrap();
        saved.unverified_history.get_mut("legacy").unwrap().original = Some("replacement".into());
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&db.path, &bytes).unwrap();

        let restarted = store(&dir);
        assert!(matches!(restarted.read(), Err(TaskError::Unreadable(_))));
        assert!(matches!(
            apply(&restarted, "import", 0, import),
            Err(TaskError::Unreadable(_))
        ));
        assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
    }

    #[test]
    fn history_retry_refuses_missing_or_duplicate_import_roots() {
        let dir = tempfile::tempdir().unwrap();
        let db = store(&dir);
        let import = json!({
            "kind":"import_history",
            "source":{"id":"legacy","project_key":"project-a","original":null,
                "status":"unknown","completion_evidence":[]},
            "root":draft("first")
        });
        apply(&db, "import", 0, import.clone()).unwrap();
        let saved = db.read().unwrap().unwrap();
        apply(
            &db,
            "child",
            1,
            json!({
                "kind":"add_child","parent_id":"first","child":draft("child")
            }),
        )
        .unwrap();
        assert_eq!(db.read().unwrap().unwrap().tasks.len(), 2);
        for duplicate in [false, true] {
            let mut broken = saved.clone();
            if duplicate {
                let mut second = broken.tasks["first"].clone();
                second.draft.id = "second".into();
                broken.tasks.insert("second".into(), second);
            } else {
                broken.tasks.clear();
            }
            let bytes = serde_json::to_vec(&broken).unwrap();
            std::fs::write(&db.path, &bytes).unwrap();
            assert!(matches!(
                apply(&db, "retry", 1, import.clone()),
                Err(TaskError::Unreadable(_))
            ));
            assert_eq!(std::fs::read(&db.path).unwrap(), bytes);
        }
    }

    #[test]
    fn initialized_snapshot_loss_cannot_reset_task_or_receipt_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        assert!(matches!(
            apply(
                &store,
                "invalid-first",
                0,
                json!({"kind":"reopen","task_id":"missing"})
            ),
            Err(TaskError::MissingTask)
        ));
        assert!(store.read().unwrap().is_none());
        seed(&store);
        let before = std::fs::read(&store.path).unwrap();
        let receipt = store.read().unwrap().unwrap().receipts[0].clone();
        std::fs::remove_file(&store.path).unwrap();
        assert!(matches!(store.read(), Err(TaskError::Unreadable(_))));
        assert!(matches!(
            apply(&store, "capture", 0, source()),
            Err(TaskError::Unreadable(_))
        ));
        assert!(!store.path.exists(), "replay must not recreate lost state");

        // Restoring the original snapshot permits exact replay without reset.
        std::fs::write(&store.path, &before).unwrap();
        assert_eq!(apply(&store, "capture", 0, source()).unwrap(), receipt);
        assert_eq!(std::fs::read(&store.path).unwrap(), before);
        std::fs::remove_file(store.path.with_extension("initialized")).unwrap();
        assert!(matches!(store.read(), Err(TaskError::Unreadable(_))));
        assert!(matches!(
            apply(&store, "capture", 0, source()),
            Err(TaskError::Unreadable(_))
        ));
        assert_eq!(std::fs::read(&store.path).unwrap(), before);
    }

    #[test]
    fn interrupted_first_publication_is_unavailable_instead_of_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let request = Request {
            operation_id: "capture".into(),
            expected_revision: 0,
            reason: "authenticated human turn".into(),
            action: serde_json::from_value(source()).unwrap(),
        };
        let failed = store.apply_with(&actor(ActorKind::Intake), &request, |_, _| {
            assert!(matches!(store.read(), Err(TaskError::Unreadable(_))));
            Err("first snapshot publication failed".into())
        });
        assert!(matches!(failed, Err(TaskError::PersistenceUnconfirmed(_))));
        assert!(matches!(store.read(), Err(TaskError::Unreadable(_))));
        assert!(matches!(
            store.apply(&actor(ActorKind::Intake), &request),
            Err(TaskError::Unreadable(_))
        ));
        assert!(!store.path.exists());
    }

    #[test]
    fn failed_and_uncertain_publications_reconcile_using_the_same_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        seed(&store);
        let before = std::fs::read(&store.path).unwrap();
        let request = Request {
            operation_id: "write".into(),
            expected_revision: 2,
            reason: "reviewed".into(),
            action: serde_json::from_value(complete("child", 1, 1)).unwrap(),
        };
        let failed = store.apply_with(&actor(ActorKind::Pm), &request, |_, _| {
            Err("write refused".into())
        });
        assert!(matches!(failed, Err(TaskError::PersistenceUnconfirmed(_))));
        assert_eq!(std::fs::read(&store.path).unwrap(), before);
        let uncertain = store.apply_with(&actor(ActorKind::Pm), &request, |path, bytes| {
            crate::workspace_projection::write_atomic(path, bytes).unwrap();
            Err("response lost after publication".into())
        });
        assert!(matches!(
            uncertain,
            Err(TaskError::PersistenceUnconfirmed(_))
        ));
        let retry = store.apply_with(&actor(ActorKind::Pm), &request, |_, _| {
            Err("directory sync still unavailable".into())
        });
        assert!(
            matches!(retry, Err(TaskError::PersistenceUnconfirmed(_))),
            "reading a receipt cannot confirm durability"
        );
        let receipt = store.apply(&actor(ActorKind::Pm), &request).unwrap();
        assert_eq!(receipt.revision, 3);
        assert_eq!(store.read().unwrap().unwrap().receipts.len(), 3);
        std::fs::write(&store.path, b"incomplete").unwrap();
        assert!(
            store.read().is_err(),
            "unreadable state must not become zero tasks"
        );
    }
}
