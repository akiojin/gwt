//! Work item / Work event data model: the event-sourced history entities
//! ([`WorkEvent`], [`WorkEventKind`]) and the hot [`WorkItemsProjection`]
//! fold that turns recorded events into current Work items, plus the legacy
//! `Workspace*`-prefixed adapter aliases.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::timestamp::UtcTimestamp;

use super::*;

fn bool_is_false(value: &bool) -> bool {
    !*value
}

/// Issue #4508: most recent inline [`WorkEvent`]s retained per Work item in the
/// derived projection (`works.json`).
///
/// The projection is derived state — the durable log is the `.gwt/work/events/`
/// shard tree — but before this cap its inline history grew monotonically with
/// uptime (491 MB / 661,394 inline events after three days on the gwt host).
/// `workspace.work_prune` / `workspace.projection_prune` could not hold it back
/// because both collect whole Work items and skip the ones whose owner Issue is
/// still open, so exactly the long-lived items accumulated without limit. The
/// resident [`WorkItemsProjection`] and every projection write are bounded by
/// `work_items × MAX_INLINE_WORK_EVENTS` instead.
///
/// The retained window must stay wide enough for the readers of inline history:
/// event-id dedup on re-ingest, [`WorkItem::latest_next_action`], the derived
/// progress summary, and terminal-close detection all look at the recent tail.
/// A successor also retains its explicit Start/predecessor anchor within this
/// cap, so routine heartbeats cannot erase its current-lifetime authority.
pub const MAX_INLINE_WORK_EVENTS: usize = 50;

/// Issue #4508: most recent Board entry ids retained per Work item.
///
/// `board_refs` grows by one entry per event that carried a `board_entry_id`,
/// so capping only `events` just moves the growth here — the gwt host's busiest
/// Work items held 2,680 refs, 25 MB across the projection. Nothing reads the
/// list for more than provenance, so the newest window is what matters.
pub const MAX_WORK_BOARD_REFS: usize = 50;

/// Issue #4508: most recent agent sessions retained per Work item.
///
/// One entry is kept per session that ever touched the Work, so a long-lived
/// Work accumulates them for the life of the project (1,391 on the gwt host's
/// PM Work). Sessions are pruned oldest-first by `updated_at`, which keeps the
/// recent attachments that session-conflict detection actually consults.
pub const MAX_WORK_AGENT_REFS: usize = 50;

/// SPEC-2359 Phase U-6 (FR-133): structured reference to a GitHub Issue
/// linked to a Workspace. Workspace Card preview and Detail pane render these
/// as chips (`#Issue-1234`) instead of free-text. The number is required;
/// title / url are populated when known and default to None for legacy data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceIssueLink {
    pub number: u64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

/// SPEC-2359 Phase U-6 (FR-133): structured reference to a GitHub Pull
/// Request linked to a Workspace. Carries `state` (e.g. open / merged /
/// closed) so UI can render lifecycle hints alongside `lifecycle_stage`
/// without re-querying GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePrLink {
    pub number: u64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
}

/// Reference from a Work item to one agent session that worked on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkAgentRef {
    pub session_id: String,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    pub updated_at: UtcTimestamp,
    /// Issue #3216: kind of the event that first attached this session, kept
    /// on the ref so mis-attribution stays diagnosable from works.json alone
    /// after the work-events journal is compacted. `None` for legacy refs and
    /// synthesized (non-event) attach paths.
    #[serde(default)]
    pub attached_by: Option<WorkEventKind>,
}

/// Reference from a Work item to the branch / worktree / PR it executed in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceExecutionContainerRef {
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub worktree_path: Option<PathBuf>,
    #[serde(default)]
    pub pr_number: Option<u64>,
    #[serde(default)]
    pub pr_url: Option<String>,
    #[serde(default)]
    pub pr_state: Option<String>,
}

/// Lifecycle event kind in a Work item's history (start, claim, update,
/// pause, done, ...). Each kind maps to one [`WorkEvent`] record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkEventKind {
    Start,
    Claim,
    Update,
    Blocked,
    Handoff,
    Resume,
    Split,
    Merge,
    Pr,
    /// SPEC-2359 Phase W-12 Slice 5a (FR-350): the owning agent session stopped
    /// without an explicit user close. The Work is retained as Paused (not Done)
    /// so it stays on the Work surface until the user closes it.
    Pause,
    Done,
    /// SPEC-2359 Phase W-12 Slice 4 (FR-352): the user explicitly discarded the
    /// Work from the Work surface. This is a terminal close distinct from Done:
    /// the Work leaves the active surface but its provenance is retained as
    /// discarded (not completed). Agent stop alone never yields Discard.
    Discard,
    /// SPEC-2359 Phase W-15 (FR-380): a worktree existed on disk without any
    /// matching Work record, so reconciliation materialized one. The event
    /// must not carry an explicit `status_category`: `apply_event` only
    /// preserves terminal (Done/Discarded) items against implicit-status
    /// events, and a committed Backfill event may be re-ingested on another
    /// machine after the Work was closed there (W-16 intake).
    Backfill,
}

/// One append-only event in a Work item's lifecycle. Events are folded into
/// [`WorkItem`]s by [`WorkItemsProjection`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkAuthorityClass {
    PrimaryAgent,
    TrustedHost,
}

/// Nonsecret evidence identifying the operation authorized to close a Work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkTerminalProvenance {
    pub source_operation: String,
    pub authority_class: WorkAuthorityClass,
    pub execution_generation: Option<String>,
}

impl WorkTerminalProvenance {
    pub fn apply_to(&self, event: &mut WorkEvent) {
        event.source_operation = Some(self.source_operation.clone());
        event.authority_class = Some(self.authority_class);
        event.execution_generation = self.execution_generation.clone();
    }
}

/// The exact terminal event explicitly reversed by a recovery operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkRecoveryLink {
    pub terminal_event_id: String,
    pub reason: String,
}

/// Safe diagnostic details shared by terminal rejection and recovery paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkTerminalDiagnosis {
    pub work_id: String,
    pub event_id: Option<String>,
    pub event_time: Option<UtcTimestamp>,
    pub source_operation: String,
    pub authority_class: Option<WorkAuthorityClass>,
    pub execution_generation: Option<String>,
    pub terminal_kind: WorkEventKind,
    pub recoverable: bool,
    pub recovery_operation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkEvent {
    pub id: String,
    pub work_item_id: String,
    pub kind: WorkEventKind,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub intent: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub progress_summary: Option<String>,
    #[serde(default)]
    pub status_category: Option<WorkspaceStatusCategory>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub next_action: Option<String>,
    #[serde(default)]
    pub agent_session_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub board_entry_id: Option<String>,
    #[serde(default)]
    pub execution_container: Option<WorkspaceExecutionContainerRef>,
    #[serde(default)]
    pub related_work_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_operation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority_class: Option<WorkAuthorityClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<WorkRecoveryLink>,
    pub updated_at: UtcTimestamp,
}

/// Durable provenance for an accepted duplicate event copy. New projections
/// retain the complete event so a later chronological refold can re-evaluate
/// Session ownership. The container-only variant reads projections written by
/// the short-lived pre-provenance format without making them unreadable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DuplicateWorkEventProvenance {
    Event(Box<WorkEvent>),
    LegacyContainer(WorkspaceExecutionContainerRef),
}

impl DuplicateWorkEventProvenance {
    pub(crate) fn event(&self) -> Option<&WorkEvent> {
        match self {
            Self::Event(event) => Some(event.as_ref()),
            Self::LegacyContainer(_) => None,
        }
    }

    pub(crate) fn container(&self) -> Option<&WorkspaceExecutionContainerRef> {
        match self {
            Self::Event(event) => event.execution_container.as_ref(),
            Self::LegacyContainer(container) => Some(container),
        }
    }
}

impl WorkEvent {
    /// An authenticated repair may retire an invalid deterministic successor
    /// without reopening it. Its reserved, content-bound event identity separates
    /// this structural lineage audit from ordinary machine-local closes.
    pub fn is_successor_supersession(&self) -> bool {
        self.kind == WorkEventKind::Discard
            && self.owner.is_none()
            && self.status_category.is_none()
            && (self.id == format!("superseded-{}", self.work_item_id)
                || self
                    .successor_supersession_content_id(false)
                    .is_ok_and(|id| self.id == id)
                || self
                    .successor_supersession_content_id(true)
                    .is_ok_and(|id| self.id == id))
            && self.agent_session_id.is_none()
            && self.execution_container.is_some()
            && self
                .related_work_item_id
                .as_deref()
                .is_some_and(|parent| successor_work_id(parent) == self.work_item_id)
    }

    /// Bind the shard identity to the whole payload. Two hosts may retire the
    /// same invalid successor at different instants and from different paths;
    /// those are distinct immutable events, while exact retries are idempotent.
    /// Legacy identities remain readable and can be copied by reconciliation.
    pub fn bind_successor_supersession_identity(&mut self) -> crate::error::Result<()> {
        self.bind_supersession_identity(false)
    }

    /// New branch-bound audits use the source root as transport context, so
    /// portable serialization and resolution cannot invalidate their identity.
    /// Path-only Work identities retain the historical path-bound contract.
    pub fn bind_portable_successor_supersession_identity(&mut self) -> crate::error::Result<()> {
        let portable = self
            .execution_container
            .as_ref()
            .and_then(|container| container.branch.as_deref())
            .is_some_and(|branch| !branch.trim().is_empty());
        self.bind_supersession_identity(portable)
    }

    fn bind_supersession_identity(&mut self, portable: bool) -> crate::error::Result<()> {
        if !self.is_successor_supersession() {
            return Err(crate::error::GwtError::Other(
                "content identity requires a valid successor supersession event".to_string(),
            ));
        }
        self.id = self.successor_supersession_content_id(portable)?;
        Ok(())
    }

    fn successor_supersession_content_id(&self, portable: bool) -> crate::error::Result<String> {
        use sha2::{Digest, Sha256};
        let mut payload = self.clone();
        payload.id = if portable {
            if let Some(container) = payload.execution_container.as_mut() {
                container.worktree_path = None;
            }
            format!("superseded-portable-{}", self.work_item_id)
        } else {
            format!("superseded-{}", self.work_item_id)
        };
        let bytes = serde_json::to_vec(&payload).map_err(|error| {
            crate::error::GwtError::Other(format!("successor supersession identity: {error}"))
        })?;
        Ok(format!("{}-{:x}", payload.id, Sha256::digest(bytes)))
    }

    pub fn is_successor_lineage_anchor(&self) -> bool {
        (self.kind == WorkEventKind::Start || self.is_successor_supersession())
            && self
                .related_work_item_id
                .as_deref()
                .is_some_and(|parent| successor_work_id(parent) == self.work_item_id)
    }

    /// A fresh authenticated activation may start a new owner's lifetime
    /// after foreign terminal history occupied the branch's canonical ID.
    /// Ordinary Start events never grant this owner-boundary authority.
    pub fn is_owner_successor(&self) -> bool {
        self.kind == WorkEventKind::Start
            && self.id == format!("owner-successor-{}", self.work_item_id)
            && self.agent_session_id.is_some()
            && self.is_successor_lineage_anchor()
            && self
                .execution_container
                .as_ref()
                .and_then(|container| container.branch.as_deref())
                .and_then(work_owner_for_branch)
                .zip(self.owner.as_deref())
                .is_some_and(|(branch_owner, owner)| {
                    branch_owner == owner
                        || can_upgrade_work_owner(Some(&branch_owner), Some(owner))
                })
    }

    pub fn new(
        kind: WorkEventKind,
        work_item_id: impl Into<String>,
        updated_at: UtcTimestamp,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            work_item_id: work_item_id.into(),
            kind,
            title: None,
            intent: None,
            summary: None,
            progress_summary: None,
            status_category: None,
            owner: None,
            next_action: None,
            agent_session_id: None,
            agent_id: None,
            display_name: None,
            board_entry_id: None,
            execution_container: None,
            related_work_item_id: None,
            source_operation: None,
            authority_class: None,
            execution_generation: None,
            recovery: None,
            updated_at,
        }
    }
}

/// One unit of work on the Work surface: title, status, participating
/// agents, execution containers, and its event history. Built by folding
/// [`WorkEvent`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub intent: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub progress_summary: Option<String>,
    pub status_category: WorkspaceStatusCategory,
    #[serde(default)]
    pub owner: Option<String>,
    pub created_at: UtcTimestamp,
    pub updated_at: UtcTimestamp,
    #[serde(default)]
    pub completed_at: Option<UtcTimestamp>,
    #[serde(default)]
    pub agents: Vec<WorkAgentRef>,
    #[serde(default)]
    pub execution_containers: Vec<WorkspaceExecutionContainerRef>,
    #[serde(default)]
    pub board_refs: Vec<String>,
    #[serde(default)]
    pub related_work_item_ids: Vec<String>,
    #[serde(default)]
    pub events: Vec<WorkEvent>,
    /// Immutable copy of metadata that existed before an eventless legacy row
    /// first participated in event replay. Later refolds start from this copy
    /// so an event whose acceptance changes cannot become legacy metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_metadata_snapshot: Option<Box<WorkItem>>,
    /// Marks metadata that originated from an eventless legacy projection and
    /// must remain authoritative across later deterministic rebuild versions.
    #[serde(default, skip_serializing_if = "bool_is_false")]
    pub legacy_metadata_authoritative: bool,
    /// Immutable cutoff of the original eventless legacy metadata snapshot.
    /// Rebuild-applied events may advance `updated_at`, but must not move this
    /// boundary or later-discovered events can be incorrectly hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_metadata_snapshot_at: Option<UtcTimestamp>,
    /// Accepted duplicate copies keyed by event id. The canonical history
    /// stores one event; this provenance preserves enough context to re-check
    /// Session ownership before restoring a duplicate container after refold.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub duplicate_event_containers: BTreeMap<String, Vec<DuplicateWorkEventProvenance>>,
    /// SPEC-2359 Phase W-12 Slice 4 (FR-352): terminal discarded close. A
    /// discarded Work is removed from the active Work surface but kept in the
    /// history with its provenance. Distinct from `status_category == Done`
    /// (which marks completion); `discarded` marks an explicit user discard.
    /// Back-compat default is `false` for projections written before W-12.
    #[serde(default)]
    pub discarded: bool,
    /// First explicit Discard instant. Unlike `updated_at`, this boundary does
    /// not move when later metadata or heartbeat events are folded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discarded_at: Option<UtcTimestamp>,
}

impl WorkItem {
    /// Issue #4508: watermark of the inline history that
    /// [`WorkItemsProjection::compact_inline_events`] dropped, or `None` while
    /// the inline history is still complete. Every event at or before this
    /// instant is already folded into the item's own fields, so a source that
    /// still carries it must not replay it or the truncated history would grow
    /// straight back.
    ///
    /// This is derived rather than stored. `WorkItem` deserializes with
    /// `deny_unknown_fields`, so one added field in `works.json` stops every
    /// binary that predates it — on 2026-09-19 that halted `workspace.*` across
    /// the whole host. The existing fields already say it: an authoritative
    /// replay base that stores no snapshot *is* the item itself, valid through
    /// `legacy_metadata_snapshot_at`. Compaction is the only thing that
    /// produces that combination, because every other writer of
    /// `legacy_metadata_authoritative` stores the snapshot alongside it.
    pub fn events_compacted_through(&self) -> Option<UtcTimestamp> {
        if self.legacy_metadata_authoritative && self.legacy_metadata_snapshot.is_none() {
            self.legacy_metadata_snapshot_at
        } else {
            None
        }
    }

    /// A Work is incomplete while it is neither completed (Done) nor discarded.
    /// Both Done and Discarded are terminal closes (FR-352).
    pub fn is_incomplete(&self) -> bool {
        self.status_category != WorkspaceStatusCategory::Done && !self.discarded
    }

    /// SPEC-2359 Phase W-12 Slice 4 (FR-352): true when the Work has reached a
    /// terminal close — either completed (Done) or explicitly discarded.
    pub fn is_terminal(&self) -> bool {
        self.status_category == WorkspaceStatusCategory::Done || self.discarded
    }

    /// Locate the accepted close for the current terminal interval, ignoring
    /// later close attempts and closes superseded by an explicit Resume.
    /// Eventless legacy terminal state has no attributable event.
    pub fn current_terminal_event(&self) -> Option<&WorkEvent> {
        if !self.is_terminal() {
            return None;
        }
        if self.discarded {
            let at = self.discarded_at?;
            return self.events.iter().find(|event| {
                event.updated_at == at
                    && event.kind == WorkEventKind::Discard
                    && workspace_work_event_status(event) != WorkspaceStatusCategory::Done
            });
        }
        let resumed = self.events.iter().rposition(|event| {
            event.kind == WorkEventKind::Resume
                && event
                    .status_category
                    .is_some_and(|status| status != WorkspaceStatusCategory::Done)
        });
        if resumed.is_none()
            && self
                .legacy_metadata_snapshot
                .as_deref()
                .is_some_and(|item| item.is_terminal())
        {
            return None;
        }
        let at = self.completed_at?;
        self.events
            .iter()
            .skip(resumed.map_or(0, |index| index + 1))
            .find(|event| {
                event.updated_at == at
                    && event.kind != WorkEventKind::Backfill
                    && workspace_work_event_status(event) == WorkspaceStatusCategory::Done
            })
    }

    pub fn terminal_diagnosis(&self) -> Option<WorkTerminalDiagnosis> {
        if !self.is_terminal() {
            return None;
        }
        let event = self.current_terminal_event();
        let recoverable =
            !self.discarded && event.is_some_and(|event| event.kind == WorkEventKind::Done);
        Some(WorkTerminalDiagnosis {
            work_id: self.id.clone(),
            event_id: event.map(|event| event.id.clone()),
            event_time: event.map(|event| event.updated_at).or(if self.discarded {
                self.discarded_at
            } else {
                self.completed_at
            }),
            source_operation: event
                .and_then(|event| event.source_operation.clone())
                .unwrap_or_else(|| "unknown".to_string()),
            authority_class: event.and_then(|event| event.authority_class),
            execution_generation: event.and_then(|event| event.execution_generation.clone()),
            terminal_kind: if self.discarded {
                WorkEventKind::Discard
            } else {
                WorkEventKind::Done
            },
            recoverable,
            recovery_operation: recoverable.then(|| "workspace.reopen".to_string()),
        })
    }

    /// When this Work closed, if its closing event tells. Without one nobody
    /// knows whether its words came before or after the close.
    fn told_closed_at(&self) -> Option<UtcTimestamp> {
        self.current_terminal_event().map(|event| event.updated_at)
    }

    /// The summary that still holds (Issue #9839).
    ///
    /// The latest words of an open Work are a passing state, such as waiting
    /// for a check. A close rarely brings words of its own, so what was said
    /// before it must not go on as the state of a closed Work, nor become the
    /// first words of the next one. A closed Work says what was reported at or
    /// after its close, or else the result it recorded.
    pub fn summary_for_now(&self) -> Option<&str> {
        let Some(closed_at) = self.told_closed_at() else {
            return said(&self.summary);
        };
        self.events
            .iter()
            .rev()
            // A pause repeats what the Work said before it.
            .filter(|event| event.kind != WorkEventKind::Pause && event.updated_at >= closed_at)
            .find_map(|event| said(&event.summary))
            .or_else(|| self.progress_for_now())
    }

    /// [`Self::summary_for_now`], or what an open Work set out to do.
    pub fn words_for_now(&self) -> Option<&str> {
        self.summary_for_now()
            .or_else(|| said(&self.intent).filter(|_| self.told_closed_at().is_none()))
    }

    /// The progress an open Work made, or the result a closed one recorded. A
    /// progress put together from passing words is no result.
    pub fn progress_for_now(&self) -> Option<&str> {
        if self.told_closed_at().is_none() {
            return said(&self.progress_summary);
        }
        self.events
            .iter()
            .rev()
            .find_map(|event| said(&event.progress_summary))
    }

    /// The next step, unless the Work closed after it was named.
    pub fn next_action_for_now(&self) -> Option<&str> {
        let Some(closed_at) = self.told_closed_at() else {
            return self.latest_next_action();
        };
        self.events
            .iter()
            .rev()
            .filter(|event| event.updated_at >= closed_at)
            .find_map(|event| said(&event.next_action))
    }

    /// #3065: the most recent non-empty `next_action` across this Work's
    /// events. Used to build a per-work-item resume context instead of
    /// reading the repo-shared current projection.
    pub fn latest_next_action(&self) -> Option<&str> {
        self.events.iter().rev().find_map(|event| {
            event
                .next_action
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
    }
}

fn said(words: &Option<String>) -> Option<&str> {
    words.as_deref().filter(|words| !words.trim().is_empty())
}

/// Materialized collection of all Work items for one project, rebuilt by
/// folding the Work event log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkItemsProjection {
    pub updated_at: UtcTimestamp,
    #[serde(default)]
    pub work_items: Vec<WorkItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkEventApplyOutcome {
    Applied,
    RejectedSessionConflict,
}

impl WorkItemsProjection {
    pub fn empty(updated_at: UtcTimestamp) -> Self {
        Self {
            updated_at,
            work_items: Vec::new(),
        }
    }

    pub fn apply_event(&mut self, event: WorkEvent) -> WorkEventApplyOutcome {
        self.apply_event_inner(event, false)
    }

    /// A merge refresh for an already linked, completed Work belongs in its
    /// machine-local history. First-time PR associations still travel with
    /// the shared Work history.
    pub fn is_completed_pr_merge_refresh(&self, event: &WorkEvent) -> bool {
        let Some(incoming) = event.execution_container.as_ref() else {
            return false;
        };
        event.kind == WorkEventKind::Pr
            && incoming.pr_number.is_some()
            && incoming.pr_state.as_deref() == Some("MERGED")
            && self.work_items.iter().any(|item| {
                item.id == event.work_item_id
                    && item.status_category == WorkspaceStatusCategory::Done
                    && !item.discarded
                    && item.execution_containers.iter().any(|existing| {
                        existing.pr_number == incoming.pr_number
                            && workspace_execution_container_same(existing, incoming)
                    })
            })
    }

    /// Apply one event inside an already globally ordered bulk fold.
    ///
    /// The caller must invoke [`Self::finalize_event_batch`] exactly once
    /// after the batch. Deferring only derived-summary synthesis and stable
    /// collection sorting keeps the state transition semantics identical
    /// while avoiding a full growing-history rescan for every event.
    #[cfg(test)]
    pub(crate) fn apply_event_for_batch(&mut self, event: WorkEvent) -> WorkEventApplyOutcome {
        self.apply_event_inner(event, true)
    }

    fn apply_event_inner(
        &mut self,
        event: WorkEvent,
        defer_derived_and_sort: bool,
    ) -> WorkEventApplyOutcome {
        let existing_index = self
            .work_items
            .iter()
            .position(|item| item.id == event.work_item_id);
        self.apply_event_at(event, existing_index, defer_derived_and_sort)
    }

    /// Apply at the first row with this Work ID, or append when it is absent.
    /// A bulk fold can reuse that position until it finalizes the batch.
    pub(crate) fn apply_event_at(
        &mut self,
        event: WorkEvent,
        existing_index: Option<usize>,
        defer_derived_and_sort: bool,
    ) -> WorkEventApplyOutcome {
        debug_assert!(
            existing_index.is_none_or(|index| self.work_items[index].id == event.work_item_id)
        );

        // Issue #3216: FR-348 gives "1 agent session : 1 Work". When an event
        // would attach a session that another Work already owns AND the two
        // Works carry conflicting git identities, the pairing is a
        // mis-attribution. Reject it before creating or mutating the target;
        // structured tracing is the diagnostic record so derived Work metadata
        // cannot later consume the suspect event.
        let stray_session_attach = self.would_reject_session_attach(&event);

        if stray_session_attach {
            let session_id = event
                .agent_session_id
                .as_deref()
                .map(str::trim)
                .unwrap_or_default();
            tracing::warn!(
                target: "gwt::workspace_projection",
                work_item_id = %event.work_item_id,
                session_id,
                event_kind = ?event.kind,
                "refused stray session attach: session already bound to a Work \
                 with a conflicting git identity (Issue #3216)"
            );
            return WorkEventApplyOutcome::RejectedSessionConflict;
        }

        // Issue #9838: a PR record is stamped with the status its Work had on
        // the host that made it, which may have closed the Work for itself
        // alone. It says which PR belongs to the Work, never where it stands.
        let new_status = match workspace_work_event_status(&event) {
            WorkspaceStatusCategory::Done if event.kind == WorkEventKind::Pr => {
                WorkspaceStatusCategory::Idle
            }
            status => status,
        };
        let index = existing_index.unwrap_or_else(|| {
            self.work_items.push(WorkItem {
                id: event.work_item_id.clone(),
                title: event
                    .title
                    .clone()
                    .or_else(|| event.intent.clone())
                    .unwrap_or_else(|| event.work_item_id.clone()),
                intent: event.intent.clone(),
                summary: event.summary.clone(),
                progress_summary: event.progress_summary.clone(),
                status_category: new_status,
                owner: event.owner.clone(),
                created_at: event.updated_at,
                updated_at: event.updated_at,
                completed_at: None,
                agents: Vec::new(),
                execution_containers: Vec::new(),
                board_refs: Vec::new(),
                related_work_item_ids: Vec::new(),
                events: Vec::new(),
                legacy_metadata_snapshot: None,
                legacy_metadata_authoritative: false,
                legacy_metadata_snapshot_at: None,
                duplicate_event_containers: BTreeMap::new(),
                discarded: false,
                discarded_at: None,
            });
            self.work_items.len() - 1
        });
        let item = &mut self.work_items[index];
        // SPEC-2359 Phase W-16 (FR-403): a Backfill event is a synthetic
        // materialization marker, not activity. Applied to an existing item
        // (a duplicated / replayed backfill line), it must not advance
        // `updated_at`, overwrite the real title, or touch status — otherwise
        // every materialized row collapses onto the replay instant and the
        // recency sort degenerates. Only the execution container may merge.
        if existing_index.is_some() && event.kind == WorkEventKind::Backfill {
            if let Some(container) = event.execution_container.clone() {
                if !item
                    .execution_containers
                    .iter()
                    .any(|existing| workspace_execution_container_same(existing, &container))
                {
                    item.execution_containers.push(container);
                }
            }
            item.events.push(event);
            if !defer_derived_and_sort {
                item.events.sort_by_key(|event| event.updated_at);
                refresh_work_item_progress_summary(item);
            }
            return WorkEventApplyOutcome::Applied;
        }
        if let Some(title) = non_empty_clone(event.title.as_deref()) {
            item.title = title;
        }
        if let Some(intent) = non_empty_clone(event.intent.as_deref()) {
            item.intent = Some(intent);
        }
        if let Some(summary) = non_empty_clone(event.summary.as_deref()) {
            item.summary = Some(summary);
        }
        if let Some(progress_summary) = non_empty_clone(event.progress_summary.as_deref()) {
            item.progress_summary = Some(progress_summary);
        }
        if let Some(owner) = non_empty_clone(event.owner.as_deref()) {
            item.owner = Some(owner);
        }
        // SPEC-2359 US-37: Done is terminal. Production journal heartbeats
        // carry an explicit Active status, so status presence alone cannot be
        // treated as a reopen. Only an explicit Resume event transitions a
        // completed Work back to a non-terminal status.
        //
        // SPEC-2359 Phase W-12 Slice 4 (FR-352): Discarded is likewise terminal.
        // Once a Work is discarded, subsequent events (heartbeat updates without
        // an explicit status_category) must not regress its runtime status; the
        // `discarded` flag is monotonic and never reset.
        let explicit_done_resume = item.status_category == WorkspaceStatusCategory::Done
            && event.kind == WorkEventKind::Resume
            && event.status_category.is_some();
        let preserve_terminal = item.discarded
            || (item.status_category == WorkspaceStatusCategory::Done && !explicit_done_resume);
        let preserve_reported_status = existing_index.is_some()
            && match event.kind {
                WorkEventKind::Update => event.status_category.is_none(),
                WorkEventKind::Pr => true,
                _ => false,
            };
        if !preserve_terminal && !preserve_reported_status {
            item.status_category = new_status;
        }
        if event.kind == WorkEventKind::Discard
            && item.status_category != WorkspaceStatusCategory::Done
        {
            item.discarded = true;
            item.discarded_at = Some(
                item.discarded_at
                    .map_or(event.updated_at, |current| current.min(event.updated_at)),
            );
        }
        if item.status_category == WorkspaceStatusCategory::Done {
            // Preserve the first Done timestamp so idempotent Done re-applies
            // (e.g. retroactive_auto_done_scan rerun) keep the original
            // completion time.
            item.completed_at = item.completed_at.or(Some(event.updated_at));
        } else {
            item.completed_at = None;
        }
        item.updated_at = event.updated_at;
        if item.created_at > event.updated_at {
            item.created_at = event.updated_at;
        }
        if let Some(session_id) = non_empty_clone(event.agent_session_id.as_deref()) {
            if let Some(agent) = item
                .agents
                .iter_mut()
                .find(|agent| agent.session_id == session_id)
            {
                agent.agent_id = event.agent_id.clone().or(agent.agent_id.clone());
                agent.display_name = event.display_name.clone().or(agent.display_name.clone());
                agent.updated_at = event.updated_at;
            } else {
                item.agents.push(WorkAgentRef {
                    session_id,
                    agent_id: event.agent_id.clone(),
                    display_name: event.display_name.clone(),
                    updated_at: event.updated_at,
                    attached_by: Some(event.kind),
                });
            }
        }
        if let Some(container) = event.execution_container.clone() {
            if let Some(existing) = item
                .execution_containers
                .iter_mut()
                .find(|existing| workspace_execution_container_same(existing, &container))
            {
                // A later absolute event can complete a branch-only snapshot.
                // Never replace a known host path or infer one from a relative path.
                if existing.worktree_path.is_none()
                    && existing.branch.is_some()
                    && existing.branch == container.branch
                    && container
                        .worktree_path
                        .as_deref()
                        .is_some_and(std::path::Path::is_absolute)
                {
                    existing.worktree_path = container.worktree_path.clone();
                }
                merge_workspace_pr_metadata(existing, &container);
            } else {
                item.execution_containers.push(container);
            }
        }
        if let Some(board_entry_id) = non_empty_clone(event.board_entry_id.as_deref()) {
            push_unique(&mut item.board_refs, board_entry_id);
        }
        if let Some(related_work_item_id) = non_empty_clone(event.related_work_item_id.as_deref()) {
            push_unique(&mut item.related_work_item_ids, related_work_item_id);
        }
        let event_updated_at = event.updated_at;
        item.events.push(event);
        if !defer_derived_and_sort {
            item.events.sort_by_key(|event| event.updated_at);
            refresh_work_item_progress_summary(item);
        }
        if event_updated_at > self.updated_at {
            self.updated_at = event_updated_at;
        }
        if !defer_derived_and_sort {
            self.work_items
                .sort_by_key(|item| std::cmp::Reverse(item.updated_at));
        }
        WorkEventApplyOutcome::Applied
    }

    /// Apply an event that can be older than what the Work already went through.
    /// It joins the history then, and what the Work says now stays.
    pub(crate) fn apply_past_event(&mut self, event: WorkEvent) {
        let id = event.work_item_id.clone();
        let current = self
            .work_items
            .iter()
            .find(|item| item.id == id && item.updated_at > event.updated_at)
            .cloned();
        self.apply_event(event);
        let item = self.work_items.iter_mut().find(|item| item.id == id);
        if let (Some(current), Some(item)) = (current, item) {
            item.title = current.title;
            item.intent = current.intent.or(item.intent.take());
            item.summary = current.summary.or(item.summary.take());
            item.progress_summary = current.progress_summary.or(item.progress_summary.take());
            item.owner = current.owner.or(item.owner.take());
            item.status_category = current.status_category;
            item.completed_at = current.completed_at;
            item.discarded = current.discarded;
            item.discarded_at = current.discarded_at;
            item.updated_at = current.updated_at;
            self.work_items
                .sort_by_key(|item| std::cmp::Reverse(item.updated_at));
        }
    }

    pub(crate) fn finalize_event_batch(&mut self) {
        for item in &mut self.work_items {
            item.events.sort_by_key(|event| event.updated_at);
            refresh_work_item_progress_summary(item);
        }
        self.work_items
            .sort_by_key(|item| std::cmp::Reverse(item.updated_at));
    }

    pub(crate) fn would_reject_session_attach(&self, event: &WorkEvent) -> bool {
        event
            .agent_session_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .is_some_and(|session_id| {
                let existing_index = self
                    .work_items
                    .iter()
                    .position(|item| item.id == event.work_item_id);
                work_session_attach_conflicts(
                    &self.work_items,
                    existing_index,
                    session_id,
                    event.execution_container.as_ref(),
                ) || (event.kind == WorkEventKind::Claim
                    && work_session_claims_same_container_duplicate(
                        &self.work_items,
                        existing_index,
                        session_id,
                        event.execution_container.as_ref(),
                    ))
            })
    }

    /// Issue #3684 AC-2: remove this session's *claim-provenance* refs from
    /// same-container duplicates of the canonical Work. Fail-closed
    /// boundaries: the canonical Work must exist, be incomplete, and hold the
    /// session itself; refs with any other provenance, and duplicates whose
    /// containers are not fully covered by the canonical containers, are
    /// preserved. Terminal duplicates are healed too — a discarded duplicate
    /// otherwise pins the poisoned session forever. Returns the healed ids.
    pub fn detach_same_container_duplicate_claims(
        &mut self,
        session_id: &str,
        canonical_id: &str,
    ) -> Vec<String> {
        let Some(canonical) = self
            .work_items
            .iter()
            .find(|item| item.id == canonical_id)
            .filter(|item| item.is_incomplete())
            .filter(|item| {
                item.agents
                    .iter()
                    .any(|agent| agent.session_id == session_id)
            })
        else {
            return Vec::new();
        };
        let canonical_containers = canonical.execution_containers.clone();
        let mut healed = Vec::new();
        for item in &mut self.work_items {
            if item.id == canonical_id
                || item.execution_containers.is_empty()
                || !item.execution_containers.iter().all(|container| {
                    canonical_containers.iter().any(|canonical_container| {
                        workspace_execution_container_same(canonical_container, container)
                    })
                })
            {
                continue;
            }
            let before = item.agents.len();
            item.agents.retain(|agent| {
                agent.session_id != session_id || agent.attached_by != Some(WorkEventKind::Claim)
            });
            if item.agents.len() != before {
                healed.push(item.id.clone());
            }
        }
        healed
    }

    /// Issue #4465: detach refs to `container` from every Work other than its
    /// canonical owner.
    ///
    /// `canonical_work_id` is a pure function of (project, branch, worktree),
    /// so the canonical owner of a container is never ambiguous — only the
    /// *references* accrete, when a branch or worktree is reused by a later
    /// Work while an earlier one is still incomplete. #3684's classifier only
    /// sees Works whose containers are *all* foreign, so the common shape (a
    /// stale Work that keeps its own container and picks up one more) escapes
    /// it and pins `workspace.ensure` fail-closed forever.
    ///
    /// Fail-closed boundaries: the canonical Work must exist, be incomplete,
    /// and itself hold the container. Detaching a ref never terminalizes a
    /// Work and never touches its other containers. Returns the healed ids.
    ///
    /// `matches_container` decides container identity, so callers reuse the
    /// same predicate their refusal path uses — a heal that disagreed with the
    /// refusal would leave the session blocked anyway. `restrict_to`, when
    /// non-empty, limits the repair to those Work ids; an explicitly scoped
    /// caller must not reach past the scope it named.
    pub fn detach_foreign_container_refs<F>(
        &mut self,
        canonical_id: &str,
        restrict_to: &[String],
        matches_container: F,
    ) -> Vec<String>
    where
        F: Fn(&WorkspaceExecutionContainerRef) -> bool,
    {
        let canonical_owns = self.work_items.iter().any(|item| {
            item.id == canonical_id
                && item.is_incomplete()
                && item.execution_containers.iter().any(&matches_container)
        });
        if !canonical_owns {
            return Vec::new();
        }
        let mut healed = Vec::new();
        for item in &mut self.work_items {
            if item.id == canonical_id
                || (!restrict_to.is_empty() && !restrict_to.contains(&item.id))
            {
                continue;
            }
            let before = item.execution_containers.len();
            item.execution_containers
                .retain(|owned| !matches_container(owned));
            if item.execution_containers.len() != before {
                healed.push(item.id.clone());
            }
        }
        healed
    }

    pub fn refresh_derived_progress_summaries(&mut self) {
        for item in &mut self.work_items {
            backfill_work_item_progress_summary(item);
        }
    }

    /// Issue #4508: total inline events held across every Work item. The
    /// measurable that [`compact_inline_events`](Self::compact_inline_events)
    /// bounds, in the same shape as `WorkItemsCache::parse_count`.
    pub fn inline_event_count(&self) -> usize {
        self.work_items.iter().map(|item| item.events.len()).sum()
    }

    /// True when any Work item exceeds one of the per-item caps. Lets a writer
    /// skip cloning a projection that is already inside them.
    pub fn needs_inline_event_compaction(&self) -> bool {
        self.work_items.iter().any(work_item_exceeds_caps)
    }

    /// Issue #4508: bound every Work item's accumulated history — inline
    /// events, Board refs, and agent refs — returning how many entries were
    /// dropped.
    ///
    /// A Work item's fields already are the fold of its complete history, so
    /// marking them authoritative lets a later refold reproduce this exact
    /// state from the retained tail alone: `merge_eventless_legacy_item`
    /// derives its replay base from the item itself when no snapshot is
    /// stored. Compaction is therefore lossless for the current state; only
    /// the ability to re-derive it from scratch is traded away.
    pub fn compact_inline_events(&mut self) -> usize {
        self.work_items.iter_mut().map(compact_work_item).sum()
    }
}

fn work_item_exceeds_caps(item: &WorkItem) -> bool {
    item.events.len() > MAX_INLINE_WORK_EVENTS
        || item.board_refs.len() > MAX_WORK_BOARD_REFS
        || item.agents.len() > MAX_WORK_AGENT_REFS
}

fn compact_work_item(item: &mut WorkItem) -> usize {
    if !work_item_exceeds_caps(item) {
        return 0;
    }
    item.events.sort_by_key(|event| event.updated_at);
    let terminal = item.current_terminal_event().cloned();
    let dropped_events = item.events.len().saturating_sub(MAX_INLINE_WORK_EVENTS);

    // The boundary must cover everything the folded state already reflects,
    // which is the whole history: a Backfill event does not advance
    // `updated_at`, so taking the maximum of both keeps a dropped event from
    // looking like a late arrival that still needs replaying.
    let boundary = item.events[..dropped_events]
        .iter()
        .map(|event| event.updated_at)
        .chain(std::iter::once(item.updated_at))
        .chain(item.legacy_metadata_snapshot_at)
        .max()
        .unwrap_or(item.updated_at);

    let lineage_start = if item.events[dropped_events..]
        .iter()
        .any(WorkEvent::is_successor_supersession)
    {
        None
    } else {
        item.events[..dropped_events]
            .iter()
            .find(|event| event.is_successor_supersession())
            .or_else(|| {
                item.events[..dropped_events]
                    .iter()
                    .find(|event| event.is_successor_lineage_anchor())
            })
            .cloned()
    };
    item.events.drain(..dropped_events);
    if let Some(start) = lineage_start {
        // Keep one provenance anchor and the newest remaining events; the
        // history bound and folded-state watermark stay unchanged.
        item.events[0] = start;
    }
    if let Some(terminal) =
        terminal.filter(|close| !item.events.iter().any(|event| event.id == close.id))
    {
        // Reopen and terminal diagnosis need the accepted current close, even
        // after later metadata updates push it beyond the retained tail.
        let lineage = item
            .events
            .iter()
            .position(WorkEvent::is_successor_supersession)
            .or_else(|| {
                item.events
                    .iter()
                    .position(WorkEvent::is_successor_lineage_anchor)
            });
        item.events[usize::from(lineage == Some(0))] = terminal;
        item.events.sort_by_key(|event| event.updated_at);
    }
    let retained_ids = item
        .events
        .iter()
        .map(|event| event.id.clone())
        .collect::<BTreeSet<_>>();
    item.duplicate_event_containers
        .retain(|event_id, _| retained_ids.contains(event_id));

    let dropped_board_refs = item.board_refs.len().saturating_sub(MAX_WORK_BOARD_REFS);
    item.board_refs.drain(..dropped_board_refs);

    item.agents.sort_by_key(|agent| agent.updated_at);
    let dropped_agents = item.agents.len().saturating_sub(MAX_WORK_AGENT_REFS);
    item.agents.drain(..dropped_agents);

    // No snapshot is stored: it is exactly this item's own folded state, and
    // duplicating every field here is what made the projection large in the
    // first place. `merge_eventless_legacy_item` rebuilds it on demand, and an
    // older snapshot must not survive a moved boundary — replaying only the
    // newer events onto stale metadata would roll the Work item back. This
    // trio is also what [`WorkItem::events_compacted_through`] reads back, so
    // the watermark needs no field of its own in `works.json`.
    item.legacy_metadata_snapshot = None;
    item.legacy_metadata_snapshot_at = Some(boundary);
    item.legacy_metadata_authoritative = true;
    dropped_events + dropped_board_refs + dropped_agents
}

fn workspace_work_event_status(event: &WorkEvent) -> WorkspaceStatusCategory {
    event.status_category.unwrap_or(match event.kind {
        WorkEventKind::Done => WorkspaceStatusCategory::Done,
        WorkEventKind::Blocked => WorkspaceStatusCategory::Blocked,
        // Pause keeps the Work incomplete (non-Done) while the agent is stopped;
        // the Idle status preserves the retained-but-not-running semantics.
        WorkEventKind::Pause => WorkspaceStatusCategory::Idle,
        // Discard does not complete the Work (status stays non-Done); the
        // terminal close is carried by the `discarded` flag (FR-352). Idle
        // mirrors the retained-but-not-running runtime status.
        WorkEventKind::Discard => WorkspaceStatusCategory::Idle,
        // Backfill materializes a Work for an existing worktree with no live
        // agent, so it surfaces as retained-but-not-running (rendered Paused).
        WorkEventKind::Backfill => WorkspaceStatusCategory::Idle,
        WorkEventKind::Start
        | WorkEventKind::Claim
        | WorkEventKind::Update
        | WorkEventKind::Handoff
        | WorkEventKind::Resume
        | WorkEventKind::Split
        | WorkEventKind::Merge
        | WorkEventKind::Pr => WorkspaceStatusCategory::Active,
    })
}

pub(crate) fn merge_workspace_pr_metadata(
    target: &mut WorkspaceExecutionContainerRef,
    source: &WorkspaceExecutionContainerRef,
) {
    if source.pr_number.is_some() && source.pr_number != target.pr_number {
        target.pr_number = source.pr_number;
        target.pr_url = source.pr_url.clone();
        target.pr_state = source.pr_state.clone();
    } else {
        if source.pr_url.is_some() {
            target.pr_url = source.pr_url.clone();
        }
        // A merged PR cannot reopen. An older shared snapshot may be
        // ingested after the machine-local merge refresh.
        if source.pr_state.is_some() && target.pr_state.as_deref() != Some("MERGED") {
            target.pr_state = source.pr_state.clone();
        }
    }
}

pub fn workspace_execution_container_same(
    left: &WorkspaceExecutionContainerRef,
    right: &WorkspaceExecutionContainerRef,
) -> bool {
    // Issue #3524 (folded into #3606): a checked-out path is the strongest
    // identity a container has. Two views of one origin can each hold a
    // worktree on the same branch name, and matching on the branch alone
    // collapses them into one row — the second worktree then has no container
    // anywhere, so prune / UI / launch can never reach it. Before #3466 the
    // split project stores hid this; consolidating them makes it reachable.
    // Only two *known and different* paths prove two containers, so a
    // path-less container still merges into the branch it names.
    if let (Some(left_path), Some(right_path)) = (&left.worktree_path, &right.worktree_path) {
        return left_path == right_path;
    }
    (left.branch.is_some() && left.branch == right.branch)
        || (left.pr_number.is_some() && left.pr_number == right.pr_number)
        || (left.pr_url.is_some() && left.pr_url == right.pr_url)
}

fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.iter().any(|existing| existing == &value) {
        values.push(value);
    }
}

/// Issue #3216: true when `session_id` is already bound to a *different* Work
/// item whose git identity conflicts with the incoming event's identity. The
/// target's recorded containers are only a fallback for identity-less events:
/// otherwise a historical match could hide a conflicting incoming container.
fn work_session_attach_conflicts(
    work_items: &[WorkItem],
    target_index: Option<usize>,
    session_id: &str,
    event_container: Option<&WorkspaceExecutionContainerRef>,
) -> bool {
    let incoming_has_identity = event_container.is_some_and(container_has_work_identity);
    let target_containers = if incoming_has_identity {
        event_container.into_iter().collect::<Vec<_>>()
    } else {
        target_index
            .and_then(|index| work_items.get(index))
            .into_iter()
            .flat_map(|item| item.execution_containers.iter())
            .collect::<Vec<_>>()
    };
    work_items.iter().enumerate().any(|(index, other)| {
        Some(index) != target_index
            && other
                .agents
                .iter()
                .any(|agent| agent.session_id == session_id)
            && work_container_identities_conflict(&other.execution_containers, &target_containers)
    })
}

/// Issue #3684: true when a Claim event would attach `session_id` to a Work
/// while the session already holds an attach on a *different* incomplete Work
/// whose container identity is the same (a same-container duplicate). Such a
/// claim is the similarity-join poison: it double-attaches the session and
/// makes `workspace.ensure` fail-closed forever. Replay-shaped kinds
/// (Resume / Backfill / Update) keep the historical attach behavior.
fn work_session_claims_same_container_duplicate(
    work_items: &[WorkItem],
    target_index: Option<usize>,
    session_id: &str,
    event_container: Option<&WorkspaceExecutionContainerRef>,
) -> bool {
    let target_containers: Vec<&WorkspaceExecutionContainerRef> = if event_container.is_some() {
        event_container.into_iter().collect()
    } else {
        target_index
            .and_then(|index| work_items.get(index))
            .into_iter()
            .flat_map(|item| item.execution_containers.iter())
            .collect()
    };
    if target_containers.is_empty() {
        return false;
    }
    work_items.iter().enumerate().any(|(index, other)| {
        Some(index) != target_index
            && other.is_incomplete()
            && other
                .agents
                .iter()
                .any(|agent| agent.session_id == session_id)
            && other.execution_containers.iter().any(|owned| {
                target_containers
                    .iter()
                    .any(|target| workspace_execution_container_same(owned, target))
            })
    })
}

fn container_has_work_identity(container: &WorkspaceExecutionContainerRef) -> bool {
    normalized_work_branch(container.branch.as_deref()).is_some()
        || container
            .worktree_path
            .as_deref()
            .is_some_and(|path| !path.as_os_str().is_empty())
}

fn work_container_identities_conflict(
    owner_containers: &[WorkspaceExecutionContainerRef],
    target_containers: &[&WorkspaceExecutionContainerRef],
) -> bool {
    let owner_branches = owner_containers
        .iter()
        .filter_map(|container| normalized_work_branch(container.branch.as_deref()))
        .collect::<Vec<_>>();
    let target_branches = target_containers
        .iter()
        .filter_map(|container| normalized_work_branch(container.branch.as_deref()))
        .collect::<Vec<_>>();
    let owner_worktrees = owner_containers
        .iter()
        .filter_map(|container| container.worktree_path.as_deref())
        .collect::<Vec<_>>();
    let target_worktrees = target_containers
        .iter()
        .filter_map(|container| container.worktree_path.as_deref())
        .collect::<Vec<_>>();

    let branch_matches = owner_branches
        .iter()
        .any(|left| target_branches.iter().any(|right| left == right));
    let worktree_matches = owner_worktrees
        .iter()
        .any(|left| target_worktrees.iter().any(|right| left == right));
    if branch_matches || worktree_matches {
        return false;
    }
    let branch_conflicts = !owner_branches.is_empty() && !target_branches.is_empty();
    let worktree_conflicts = !owner_worktrees.is_empty() && !target_worktrees.is_empty();
    branch_conflicts || worktree_conflicts
}

fn normalized_work_branch(branch: Option<&str>) -> Option<String> {
    let value = branch?.trim();
    if value.is_empty() {
        return None;
    }
    Some(value.strip_prefix("origin/").unwrap_or(value).to_string())
}

const DERIVED_PROGRESS_SUMMARY_MAX_ITEMS: usize = 6;
const DERIVED_PROGRESS_SUMMARY_EVENT_CHAR_LIMIT: usize = 600;

fn refresh_work_item_progress_summary(item: &mut WorkItem) {
    item.progress_summary = latest_event_progress_summary(item)
        .or_else(|| synthesize_progress_summary_from_events(&item.events, &item.title));
}

fn backfill_work_item_progress_summary(item: &mut WorkItem) {
    item.progress_summary = latest_event_progress_summary(item)
        .or_else(|| non_empty_clone(item.progress_summary.as_deref()))
        .or_else(|| synthesize_progress_summary_from_events(&item.events, &item.title));
}

fn latest_event_progress_summary(item: &WorkItem) -> Option<String> {
    item.events
        .iter()
        .rev()
        .find_map(|event| non_empty_clone(event.progress_summary.as_deref()))
}

fn synthesize_progress_summary_from_events(
    events: &[WorkEvent],
    item_title: &str,
) -> Option<String> {
    let mut candidates = Vec::new();
    for event in events {
        let Some(candidate) = legacy_progress_summary_candidate(event, item_title) else {
            continue;
        };
        if candidates.last() != Some(&candidate) {
            candidates.push(candidate);
        }
    }
    if candidates.is_empty() {
        return None;
    }

    let omitted = candidates
        .len()
        .saturating_sub(DERIVED_PROGRESS_SUMMARY_MAX_ITEMS);
    let selected = candidates
        .iter()
        .skip(omitted)
        .map(|value| format!("- {value}"));
    let mut lines = Vec::new();
    if omitted > 0 {
        lines.push(format!("- ... {omitted} earlier updates omitted"));
    }
    lines.extend(selected);
    Some(lines.join("\n"))
}

fn legacy_progress_summary_candidate(event: &WorkEvent, item_title: &str) -> Option<String> {
    for value in [
        event.summary.as_deref(),
        event.intent.as_deref(),
        event.next_action.as_deref(),
        event.title.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let Some(normalized) = normalize_legacy_progress_summary_text(value) else {
            continue;
        };
        if normalized == item_title {
            continue;
        }
        return Some(normalized);
    }
    None
}

fn normalize_legacy_progress_summary_text(value: &str) -> Option<String> {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let collapsed = collapsed.trim();
    if collapsed.is_empty() {
        return None;
    }
    Some(truncate_chars(
        collapsed,
        DERIVED_PROGRESS_SUMMARY_EVENT_CHAR_LIMIT,
    ))
}

fn truncate_chars(value: &str, limit: usize) -> String {
    let mut output = String::new();
    for (index, ch) in value.chars().enumerate() {
        if index == limit {
            output.push_str("...");
            return output;
        }
        output.push(ch);
    }
    output
}

pub(super) fn non_empty_clone(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// SPEC-2359 US-66 (T-529): legacy adapter aliases for the renamed Work
/// entity family. In-repo call sites are fully migrated; these exist only
/// so external consumers keep compiling. New code must use the Work names.
pub type WorkspaceWorkItem = WorkItem;
pub type WorkspaceWorkEvent = WorkEvent;
pub type WorkspaceWorkEventKind = WorkEventKind;
pub type WorkspaceWorkItemsProjection = WorkItemsProjection;
pub type WorkspaceWorkAgentRef = WorkAgentRef;
pub type WorkspaceWorkItemsCache = WorkItemsCache;
pub type WorkspaceWorkItemsRebuildOutcome = WorkItemsRebuildOutcome;

#[cfg(test)]
mod tests {

    use super::*;

    /// Issue #4508 AC-1: the inline event history of one Work item must stop
    /// growing with uptime, and the state folded from the dropped prefix must
    /// survive as authoritative metadata so nothing regresses.
    #[test]
    fn compact_inline_events_caps_history_and_preserves_folded_state() {
        let started_at = "2026-09-01T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(started_at);

        let mut start = WorkEvent::new(WorkEventKind::Start, "work-compaction", started_at);
        start.title = Some("Compaction owner".to_string());
        start.owner = Some("#4508".to_string());
        start.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/issue-4508".to_string()),
            worktree_path: None,
            pr_number: None,
            pr_url: None,
            pr_state: None,
        });
        projection.apply_event(start);

        let total = MAX_INLINE_WORK_EVENTS * 4;
        for index in 0..total {
            let mut update = WorkEvent::new(
                WorkEventKind::Update,
                "work-compaction",
                started_at + time::Duration::seconds(index as i64 + 1),
            );
            update.progress_summary = Some(format!("update {index}"));
            projection.apply_event(update);
        }

        let before = projection.work_items[0].clone();
        assert_eq!(before.events.len(), total + 1);

        let dropped = projection.compact_inline_events();
        assert_eq!(dropped, total + 1 - MAX_INLINE_WORK_EVENTS);

        let item = &projection.work_items[0];
        assert_eq!(item.events.len(), MAX_INLINE_WORK_EVENTS);
        assert_eq!(
            item.events.last().map(|event| event.id.as_str()),
            before.events.last().map(|event| event.id.as_str()),
            "compaction retains the newest events, not the oldest"
        );
        assert_eq!(item.id, before.id);
        assert_eq!(item.title, before.title);
        assert_eq!(item.owner, before.owner);
        assert_eq!(item.created_at, before.created_at);
        assert_eq!(item.updated_at, before.updated_at);
        assert_eq!(item.status_category, before.status_category);
        assert_eq!(item.execution_containers, before.execution_containers);
        assert_eq!(item.progress_summary, before.progress_summary);
        assert_eq!(
            item.events_compacted_through(),
            Some(before.updated_at),
            "the compaction watermark marks the folded-and-dropped prefix"
        );
        assert!(
            item.legacy_metadata_authoritative,
            "the folded state becomes the authoritative replay base"
        );
        assert_eq!(item.legacy_metadata_snapshot_at, Some(before.updated_at));
        assert!(
            item.legacy_metadata_snapshot.is_none(),
            "the replay base is the item itself; storing a copy of every field \
             is what made the projection large"
        );

        assert_eq!(
            projection.compact_inline_events(),
            0,
            "compaction is idempotent once the item is inside the cap"
        );
    }

    /// Issue #4508 AC-1: a compacted item that keeps receiving events stays
    /// bounded rather than climbing back to its pre-compaction size. Board and
    /// agent refs accumulate per event too, so capping only `events` would just
    /// move the growth into them.
    #[test]
    fn compact_inline_events_keeps_a_busy_work_item_bounded() {
        let started_at = "2026-09-01T00:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(started_at);
        projection.apply_event(WorkEvent::new(
            WorkEventKind::Start,
            "work-busy",
            started_at,
        ));

        let mut clock = 1i64;
        for _round in 0..8 {
            for _ in 0..MAX_INLINE_WORK_EVENTS {
                let mut event = WorkEvent::new(
                    WorkEventKind::Update,
                    "work-busy",
                    started_at + time::Duration::seconds(clock),
                );
                event.board_entry_id = Some(format!("board-{clock}"));
                event.agent_session_id = Some(format!("session-{clock}"));
                projection.apply_event(event);
                clock += 1;
            }
            projection.compact_inline_events();
            let item = &projection.work_items[0];
            assert!(
                item.events.len() <= MAX_INLINE_WORK_EVENTS,
                "inline history must stay inside the cap across rounds"
            );
            assert!(
                item.board_refs.len() <= MAX_WORK_BOARD_REFS,
                "board refs must stay inside the cap across rounds"
            );
            assert!(
                item.agents.len() <= MAX_WORK_AGENT_REFS,
                "agent refs must stay inside the cap across rounds"
            );
        }

        let item = &projection.work_items[0];
        assert_eq!(
            item.board_refs.last().map(String::as_str),
            Some(format!("board-{}", clock - 1).as_str()),
            "the newest refs are the ones kept"
        );
    }

    #[test]
    fn work_terminal_provenance_and_recovery_roundtrip_without_provider_identity() {
        let at = "2026-09-11T01:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut value =
            serde_json::to_value(WorkEvent::new(WorkEventKind::Done, "work", at)).unwrap();
        value["source_operation"] = serde_json::json!("execution.complete");
        value["authority_class"] = serde_json::json!("primary_agent");
        value["execution_generation"] = serde_json::json!("generation-1");
        let event: WorkEvent = serde_json::from_value(value.clone()).expect("read provenance");
        assert_eq!(serde_json::to_value(event).unwrap(), value);

        let mut resume =
            serde_json::to_value(WorkEvent::new(WorkEventKind::Resume, "work", at)).unwrap();
        resume["recovery"] = serde_json::json!({
            "terminal_event_id": "terminal-1", "reason": "Completion was premature"
        });
        let event: WorkEvent = serde_json::from_value(resume.clone()).expect("read recovery link");
        assert_eq!(serde_json::to_value(event).unwrap(), resume);
    }

    #[test]
    fn terminal_diagnosis_tracks_current_close_after_resume_and_ignores_later_closes() {
        let at = "2026-09-11T01:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(at);
        let first = WorkEvent::new(WorkEventKind::Done, "work", at);
        projection.apply_event(first.clone());
        projection.apply_event(WorkEvent::new(WorkEventKind::Discard, "work", at));
        assert_eq!(
            projection.work_items[0].current_terminal_event(),
            Some(&first)
        );
        assert_eq!(
            projection.work_items[0]
                .terminal_diagnosis()
                .unwrap()
                .source_operation,
            "unknown"
        );
        let mut resume = WorkEvent::new(WorkEventKind::Resume, "work", at);
        resume.status_category = Some(WorkspaceStatusCategory::Active);
        resume.recovery = Some(WorkRecoveryLink {
            terminal_event_id: first.id.clone(),
            reason: "Premature completion".to_string(),
        });
        projection.apply_event(resume);
        assert!(projection.work_items[0].terminal_diagnosis().is_none());
        let mut second = WorkEvent::new(WorkEventKind::Done, "work", at);
        WorkTerminalProvenance {
            source_operation: "execution.complete".to_string(),
            authority_class: WorkAuthorityClass::PrimaryAgent,
            execution_generation: Some("generation-2".to_string()),
        }
        .apply_to(&mut second);
        projection.apply_event(second.clone());
        projection.apply_event(WorkEvent::new(WorkEventKind::Done, "work", at));
        for index in 0..=MAX_INLINE_WORK_EVENTS {
            projection.apply_event(WorkEvent::new(
                WorkEventKind::Update,
                "work",
                at + time::Duration::seconds(index as i64 + 1),
            ));
        }
        projection.compact_inline_events();
        assert_eq!(
            projection.work_items[0].events.len(),
            MAX_INLINE_WORK_EVENTS
        );
        assert_eq!(
            projection.work_items[0].current_terminal_event(),
            Some(&second)
        );
        let diagnosis = projection.work_items[0].terminal_diagnosis().unwrap();
        assert_eq!(diagnosis.event_id.as_deref(), Some(second.id.as_str()));
        assert_eq!(diagnosis.source_operation, "execution.complete");
        assert_eq!(
            diagnosis.execution_generation.as_deref(),
            Some("generation-2")
        );
        assert!(diagnosis.recoverable);
        assert_eq!(
            diagnosis.recovery_operation.as_deref(),
            Some("workspace.reopen")
        );
    }

    #[test]
    fn terminal_diagnosis_preserves_discard_and_unknown_eventless_legacy() {
        let at = "2026-09-11T01:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(at);
        let discard = WorkEvent::new(WorkEventKind::Discard, "work", at);
        projection.apply_event(discard.clone());
        let mut resume = WorkEvent::new(WorkEventKind::Resume, "work", at);
        resume.status_category = Some(WorkspaceStatusCategory::Active);
        projection.apply_event(resume);
        projection.apply_event(WorkEvent::new(WorkEventKind::Done, "work", at));
        let item = &mut projection.work_items[0];
        assert_eq!(item.current_terminal_event(), Some(&discard));
        let diagnosis = item.terminal_diagnosis().unwrap();
        assert_eq!(diagnosis.terminal_kind, WorkEventKind::Discard);
        assert!(!diagnosis.recoverable);
        item.events.clear();
        let diagnosis = item.terminal_diagnosis().unwrap();
        assert_eq!(diagnosis.source_operation, "unknown");
        assert!(diagnosis.event_id.is_none());
        assert!(!diagnosis.recoverable);

        let mut legacy = WorkItemsProjection::empty(at);
        let mut update = WorkEvent::new(WorkEventKind::Update, "legacy-done", at);
        update.status_category = Some(WorkspaceStatusCategory::Done);
        legacy.apply_event(update);
        let diagnosis = legacy.work_items[0].terminal_diagnosis().unwrap();
        assert!(
            !diagnosis.recoverable,
            "reopen requires an explicit Done event"
        );
        assert!(diagnosis.recovery_operation.is_none());
    }

    #[test]
    fn workspace_work_events_build_hot_projection_with_lifecycle_refs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let work_items_path = temp.path().join("project-state/works.json");
        let events_path = temp.path().join("workspace/work_events.jsonl");
        let started_at = "2026-05-11T01:00:00Z".parse::<UtcTimestamp>().unwrap();
        let done_at = "2026-05-11T01:30:00Z".parse::<UtcTimestamp>().unwrap();

        let mut start = WorkEvent::new(
            WorkEventKind::Start,
            "workitem-workspace-history",
            started_at,
        );
        start.title = Some("Workspace WorkItem history".to_string());
        start.intent = Some("Group duplicate Workspace work under one WorkItem".to_string());
        start.summary = Some("Start the WorkItem lifecycle implementation.".to_string());
        start.status_category = Some(WorkspaceStatusCategory::Active);
        start.owner = Some("SPEC-2359".to_string());
        start.agent_session_id = Some("session-1".to_string());
        start.agent_id = Some("codex".to_string());
        start.display_name = Some("Codex".to_string());
        start.board_entry_id = Some("board-claim-1".to_string());
        start.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/20260510-2353".to_string()),
            worktree_path: Some(PathBuf::from("/repo/work/20260510-2353")),
            pr_number: Some(2638),
            pr_url: Some("https://github.com/akiojin/gwt/pull/2638".to_string()),
            pr_state: Some("open".to_string()),
        });
        record_workspace_work_event_paths(&work_items_path, &events_path, start)
            .expect("record start event");

        let mut done = WorkEvent::new(WorkEventKind::Done, "workitem-workspace-history", done_at);
        done.summary = Some("WorkItem lifecycle history is implemented.".to_string());
        done.status_category = Some(WorkspaceStatusCategory::Done);
        done.agent_session_id = Some("session-1".to_string());
        done.board_entry_id = Some("board-done-1".to_string());
        record_workspace_work_event_paths(&work_items_path, &events_path, done)
            .expect("record done event");

        let projection = load_workspace_work_items_from_path(&work_items_path)
            .expect("load work items")
            .expect("work items");
        assert_eq!(projection.work_items.len(), 1);
        let item = &projection.work_items[0];
        assert_eq!(item.id, "workitem-workspace-history");
        assert_eq!(item.title, "Work WorkItem history");
        assert_eq!(
            item.intent.as_deref(),
            Some("Group duplicate Workspace work under one WorkItem")
        );
        assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(item.owner.as_deref(), Some("SPEC-2359"));
        assert_eq!(item.completed_at, Some(done_at));
        assert_eq!(
            item.board_refs,
            vec!["board-claim-1".to_string(), "board-done-1".to_string()]
        );
        assert_eq!(item.agents.len(), 1);
        assert_eq!(item.agents[0].session_id, "session-1");
        assert_eq!(item.execution_containers.len(), 1);
        assert_eq!(
            item.execution_containers[0].branch.as_deref(),
            Some("work/20260510-2353")
        );
        assert_eq!(item.events.len(), 2);
        assert_eq!(item.events[0].kind, WorkEventKind::Start);
        assert_eq!(item.events[1].kind, WorkEventKind::Done);

        let event_lines = std::fs::read_to_string(&events_path).expect("event log");
        assert_eq!(event_lines.lines().count(), 2);
    }

    #[test]
    fn apply_event_merges_pr_metadata_into_matching_execution_container() {
        let t0 = "2026-08-19T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-08-19T11:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);
        let temp = tempfile::tempdir().unwrap();
        let worktree = temp.path().join("work/issue-3697");

        let mut start = WorkEvent::new(WorkEventKind::Start, "work-pr-metadata", t0);
        start.execution_container = Some(container_for_test(
            "work/issue-3697",
            worktree.to_str().unwrap(),
        ));
        start.execution_container.as_mut().unwrap().worktree_path = None;
        projection.apply_event(start);

        let mut pr = WorkEvent::new(WorkEventKind::Pr, "work-pr-metadata", t1);
        pr.execution_container = Some(WorkspaceExecutionContainerRef {
            branch: Some("work/issue-3697".to_string()),
            worktree_path: Some(worktree.clone()),
            pr_number: Some(3672),
            pr_url: Some("https://github.com/akiojin/gwt/pull/3672".to_string()),
            pr_state: Some("OPEN".to_string()),
        });
        projection.apply_event(pr.clone());

        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-pr-metadata")
            .expect("item");
        assert_eq!(
            item.execution_containers.len(),
            1,
            "same worktree must not duplicate the container"
        );
        let container = &item.execution_containers[0];
        assert_eq!(container.worktree_path.as_deref(), Some(worktree.as_path()));
        assert_eq!(container.pr_number, Some(3672));
        assert_eq!(
            container.pr_url.as_deref(),
            Some("https://github.com/akiojin/gwt/pull/3672")
        );
        assert_eq!(container.pr_state.as_deref(), Some("OPEN"));
        assert_eq!(item.events.len(), 2);
        assert_eq!(
            item.events[1]
                .execution_container
                .as_ref()
                .and_then(|container| container.pr_number),
            Some(3672),
            "the Pr event itself must carry PR metadata"
        );

        let mut later = WorkEvent::new(WorkEventKind::Pr, "work-pr-metadata", t1);
        let mut closed = container.clone();
        closed.pr_state = Some("CLOSED".to_string());
        later.execution_container = Some(closed);
        projection.apply_event(later);
        let mut update = WorkEvent::new(WorkEventKind::Update, "work-pr-metadata", t1);
        update.execution_container = Some(container_for_test(
            "work/issue-3697",
            worktree.to_str().unwrap(),
        ));
        update.execution_container.as_mut().unwrap().worktree_path = None;
        projection.apply_event(update);
        let container = &projection.work_items[0].execution_containers[0];
        assert_eq!(container.worktree_path.as_deref(), Some(worktree.as_path()));
        assert_eq!(container.pr_number, Some(3672));
        assert_eq!(container.pr_state.as_deref(), Some("CLOSED"));

        let mut merged = WorkEvent::new(WorkEventKind::Pr, "work-pr-metadata", t1);
        let mut merged_container = container.clone();
        merged_container.pr_state = Some("MERGED".to_string());
        merged.execution_container = Some(merged_container);
        projection.apply_event(merged);
        let mut stale = WorkEvent::new(WorkEventKind::Pr, "work-pr-metadata", t0);
        stale.execution_container = pr.execution_container;
        projection.apply_event(stale);
        assert_eq!(
            projection.work_items[0].execution_containers[0]
                .pr_state
                .as_deref(),
            Some("MERGED"),
            "an older snapshot for the same PR must preserve its merge"
        );
    }

    /// Issue #9838: another host's PR record says how the Work stood there.
    #[test]
    fn pr_metadata_never_moves_a_work_to_another_status() {
        let at = |hour: u32| {
            format!("2026-12-21T{hour:02}:00:00Z")
                .parse::<UtcTimestamp>()
                .unwrap()
        };
        let pr_event = |hour, status| {
            let mut pr = WorkEvent::new(WorkEventKind::Pr, "work-remote-pr", at(hour));
            pr.status_category = status;
            pr.execution_container = Some(WorkspaceExecutionContainerRef {
                branch: Some("work/issue-9838".to_string()),
                worktree_path: None,
                pr_number: Some(8852),
                pr_url: Some("https://example.test/pull/8852".to_string()),
                pr_state: Some("OPEN".to_string()),
            });
            pr
        };
        for (now, reported) in [
            (
                WorkspaceStatusCategory::Active,
                Some(WorkspaceStatusCategory::Done),
            ),
            (WorkspaceStatusCategory::Idle, None),
            (
                WorkspaceStatusCategory::Blocked,
                Some(WorkspaceStatusCategory::Active),
            ),
        ] {
            let mut projection = WorkItemsProjection::empty(at(9));
            let mut start = WorkEvent::new(WorkEventKind::Start, "work-remote-pr", at(9));
            start.status_category = Some(now);
            start.execution_container = Some(WorkspaceExecutionContainerRef {
                branch: Some("work/issue-9838".to_string()),
                worktree_path: None,
                pr_number: None,
                pr_url: None,
                pr_state: None,
            });
            projection.apply_event(start);
            let recorded = pr_event(10, reported);
            projection.apply_event(recorded.clone());

            let item = &projection.work_items[0];
            assert_eq!(item.status_category, now, "reported {reported:?}");
            assert_eq!(item.completed_at, None);
            let [container] = item.execution_containers.as_slice() else {
                panic!("one container: {:?}", item.execution_containers);
            };
            assert_eq!(container.pr_number, Some(8852));
            assert_eq!(container.pr_state.as_deref(), Some("OPEN"));
            assert_eq!(
                item.events.last(),
                Some(&recorded),
                "the record stays as it is"
            );
        }

        // Closed here stays closed. A Work known from its PR alone is not closed
        // by it, and starts when it starts here.
        let mut projection = WorkItemsProjection::empty(at(9));
        projection.apply_event(WorkEvent::new(WorkEventKind::Done, "work-remote-pr", at(9)));
        projection.apply_event(pr_event(10, Some(WorkspaceStatusCategory::Active)));
        assert_eq!(projection.work_items[0].completed_at, Some(at(9)));
        assert!(projection.work_items[0].is_terminal());
        let mut projection = WorkItemsProjection::empty(at(9));
        projection.apply_event(pr_event(10, Some(WorkspaceStatusCategory::Done)));
        assert!(!projection.work_items[0].is_terminal());
        projection.apply_event(WorkEvent::new(
            WorkEventKind::Start,
            "work-remote-pr",
            at(11),
        ));
        assert_eq!(
            projection.work_items[0].status_category,
            WorkspaceStatusCategory::Active
        );
    }

    /// Issue #9839: waiting is a state of an open Work alone.
    #[test]
    fn a_finished_work_does_not_go_on_waiting() {
        let at = |hour: u32| {
            format!("2026-12-20T{hour:02}:00:00Z")
                .parse::<UtcTimestamp>()
                .unwrap()
        };
        let event = |kind, hour| WorkEvent::new(kind, "work-finished", at(hour));
        let mut projection = WorkItemsProjection::empty(at(8));
        let mut waiting = event(WorkEventKind::Update, 9);
        waiting.intent = Some("Waiting for the check".to_string());
        waiting.summary = Some("The check waits for its turn".to_string());
        waiting.next_action = Some("Wait for the check".to_string());
        projection.apply_event(event(WorkEventKind::Start, 8));
        projection.apply_event(waiting.clone());
        let work = |projection: &WorkItemsProjection| projection.work_items[0].clone();
        assert_eq!(
            work(&projection).words_for_now(),
            Some("The check waits for its turn")
        );

        assert_eq!(
            work(&projection).next_action_for_now(),
            Some("Wait for the check")
        );

        for close in [WorkEventKind::Done, WorkEventKind::Discard] {
            let mut without_result = projection.clone();
            without_result.apply_event(event(close, 10));
            // The stop of its agent repeats what the Work said last.
            let mut stopped = event(WorkEventKind::Pause, 11);
            stopped.summary = waiting.summary.clone();
            without_result.apply_event(stopped);
            let closed = work(&without_result);
            assert_eq!(closed.words_for_now(), None, "neither words nor plan");
            assert_eq!(closed.progress_for_now(), None, "no result was recorded");
            assert_eq!(closed.next_action_for_now(), None);
            assert!(
                closed.events.contains(&waiting),
                "the history keeps what was said"
            );
        }

        let mut result = event(WorkEventKind::Update, 9);
        result.progress_summary = Some("Delivered in PR 8805".to_string());
        projection.apply_event(result);
        let mut close = event(WorkEventKind::Done, 10);
        close.status_category = Some(WorkspaceStatusCategory::Done);
        projection.apply_event(close);
        assert_eq!(
            work(&projection).words_for_now(),
            Some("Delivered in PR 8805")
        );
        let mut last = event(WorkEventKind::Update, 12);
        last.summary = Some("Merged and released".to_string());
        last.next_action = Some("Tell the owner".to_string());
        projection.apply_event(last);
        assert_eq!(
            work(&projection).words_for_now(),
            Some("Merged and released")
        );
        assert_eq!(
            work(&projection).progress_for_now(),
            Some("Delivered in PR 8805")
        );
        assert_eq!(
            work(&projection).next_action_for_now(),
            Some("Tell the owner")
        );

        // Opened again, it speaks for itself.
        let mut resumed = event(WorkEventKind::Resume, 13);
        resumed.status_category = Some(WorkspaceStatusCategory::Active);
        resumed.summary = Some("Codex is running".to_string());
        projection.apply_event(resumed);
        assert_eq!(work(&projection).words_for_now(), Some("Codex is running"));
    }

    #[test]
    fn apply_event_synthesizes_progress_summary_from_legacy_events() {
        let work_item_id = "test-item-legacy-progress";
        let t1 = "2026-06-16T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-06-16T11:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t3 = "2026-06-16T12:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut projection = WorkItemsProjection::empty(t1);

        let mut start = WorkEvent::new(WorkEventKind::Start, work_item_id, t1);
        start.title = Some("Project Tabs UX".to_string());
        start.intent = Some("Compare browser-tab and built-in tab switching UX.".to_string());
        projection.apply_event(start);

        let mut implemented = WorkEvent::new(WorkEventKind::Update, work_item_id, t2);
        implemented.intent = Some(
            "Implemented project switcher, always-confirm close, and quiet Agent completion notifications."
                .to_string(),
        );
        projection.apply_event(implemented);

        let mut verified = WorkEvent::new(WorkEventKind::Update, work_item_id, t3);
        verified.summary =
            Some("User confirmed the Project Tabs UX. Committed and pushed 275930e5a.".to_string());
        projection.apply_event(verified);

        let item = projection
            .work_items
            .iter()
            .find(|it| it.id == work_item_id)
            .expect("work item");
        let progress = item
            .progress_summary
            .as_deref()
            .expect("legacy events should synthesize progress_summary");
        assert!(progress.contains("Compare browser-tab"), "{progress}");
        assert!(
            progress.contains("Implemented project switcher"),
            "{progress}"
        );
        assert!(
            progress.contains("User confirmed the Project Tabs UX"),
            "{progress}"
        );
    }

    #[test]
    fn batch_apply_defers_derived_progress_until_one_finalization() {
        let work_item_id = "test-item-batch-progress";
        let started_at = "2026-07-28T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(started_at);

        for index in 0..256 {
            let mut event = WorkEvent::new(
                if index == 0 {
                    WorkEventKind::Start
                } else {
                    WorkEventKind::Update
                },
                work_item_id,
                started_at + time::Duration::seconds(index),
            );
            event.title = (index == 0).then(|| "Batch progress".to_string());
            event.summary = Some(format!("Completed batch step {index}"));
            assert_eq!(
                projection.apply_event_for_batch(event),
                WorkEventApplyOutcome::Applied
            );
        }

        let pending = projection
            .work_items
            .iter()
            .find(|item| item.id == work_item_id)
            .expect("pending work");
        assert_eq!(
            pending.progress_summary, None,
            "batch apply must not rescan the growing event history per event"
        );

        projection.finalize_event_batch();

        let finalized = projection
            .work_items
            .iter()
            .find(|item| item.id == work_item_id)
            .expect("finalized work");
        let progress = finalized
            .progress_summary
            .as_deref()
            .expect("batch finalization synthesizes progress");
        assert!(progress.contains("Completed batch step 255"), "{progress}");
        assert_eq!(finalized.events.len(), 256);
        assert!(
            finalized
                .events
                .windows(2)
                .all(|events| events[0].updated_at <= events[1].updated_at),
            "batch finalization restores stable event ordering"
        );
    }

    #[test]
    fn batch_apply_matches_sequential_apply_for_mixed_lifecycle_events() {
        let t1 = "2026-07-28T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-28T10:01:00Z".parse::<UtcTimestamp>().unwrap();
        let t3 = "2026-07-28T10:02:00Z".parse::<UtcTimestamp>().unwrap();
        let t4 = "2026-07-28T10:03:00Z".parse::<UtcTimestamp>().unwrap();

        // Seed an existing Work with a newer event so a later incremental
        // Backfill exercises the same out-of-order history repair as intake.
        let mut alpha_start = WorkEvent::new(WorkEventKind::Start, "work-alpha", t1);
        alpha_start.title = Some("Alpha".to_string());
        alpha_start.execution_container =
            Some(container_for_test("work/alpha", "/repo/work/alpha"));
        let mut alpha_update = WorkEvent::new(WorkEventKind::Update, "work-alpha", t3);
        alpha_update.summary = Some("Alpha is already newer than backfill".to_string());

        let mut sequential = WorkItemsProjection::empty(t1);
        sequential.apply_event(alpha_start.clone());
        sequential.apply_event(alpha_update.clone());
        let mut batched = sequential.clone();

        let mut owner_start = WorkEvent::new(WorkEventKind::Start, "work-owner", t1);
        owner_start.agent_session_id = Some("session-conflict".to_string());
        owner_start.execution_container =
            Some(container_for_test("work/owner", "/repo/work/owner"));

        let mut beta_start = WorkEvent::new(WorkEventKind::Start, "work-beta", t1);
        beta_start.title = Some("Beta".to_string());
        beta_start.agent_session_id = Some("session-beta".to_string());
        beta_start.execution_container = Some(container_for_test("work/beta", "/repo/work/beta"));

        let mut alpha_backfill = WorkEvent::new(WorkEventKind::Backfill, "work-alpha", t2);
        alpha_backfill.execution_container = Some(container_for_test(
            "work/alpha",
            "/repo/work/alpha-backfill",
        ));

        let mut beta_done = WorkEvent::new(WorkEventKind::Done, "work-beta", t2);
        beta_done.status_category = Some(WorkspaceStatusCategory::Done);

        let mut conflicting_attach = WorkEvent::new(WorkEventKind::Update, "work-beta", t2);
        conflicting_attach.agent_session_id = Some("session-conflict".to_string());
        conflicting_attach.execution_container =
            Some(container_for_test("work/beta", "/repo/work/beta"));

        let mut beta_resume = WorkEvent::new(WorkEventKind::Resume, "work-beta", t3);
        beta_resume.status_category = Some(WorkspaceStatusCategory::Active);

        let mut duplicate_first = WorkEvent::new(WorkEventKind::Start, "work-duplicate", t4);
        duplicate_first.id = "event-same-time-duplicate".to_string();
        duplicate_first.execution_container = Some(container_for_test(
            "work/duplicate",
            "/repo/work/duplicate-one",
        ));
        let mut duplicate_second = duplicate_first.clone();
        duplicate_second.execution_container = Some(container_for_test(
            "work/duplicate-copy",
            "/repo/work/duplicate-two",
        ));

        let events = vec![
            owner_start,
            beta_start,
            alpha_backfill,
            beta_done,
            conflicting_attach,
            beta_resume,
            duplicate_first,
            duplicate_second,
        ];
        let sequential_outcomes = events
            .iter()
            .cloned()
            .map(|event| sequential.apply_event(event))
            .collect::<Vec<_>>();
        let batched_outcomes = events
            .into_iter()
            .map(|event| batched.apply_event_for_batch(event))
            .collect::<Vec<_>>();
        batched.finalize_event_batch();

        assert_eq!(
            batched_outcomes, sequential_outcomes,
            "batch application must preserve acceptance and session-conflict decisions"
        );
        assert_eq!(
            batched, sequential,
            "one batch finalization must produce the exact sequential projection"
        );

        let alpha = batched
            .work_items
            .iter()
            .find(|item| item.id == "work-alpha")
            .expect("alpha");
        assert!(
            alpha
                .events
                .windows(2)
                .all(|events| events[0].updated_at <= events[1].updated_at),
            "incremental Backfill history remains chronological"
        );
        let beta = batched
            .work_items
            .iter()
            .find(|item| item.id == "work-beta")
            .expect("beta");
        assert_eq!(beta.status_category, WorkspaceStatusCategory::Active);
        assert_eq!(beta.completed_at, None);
        assert!(
            beta.agents
                .iter()
                .all(|agent| agent.session_id != "session-conflict"),
            "the conflicting session attach remains rejected"
        );
        let duplicate = batched
            .work_items
            .iter()
            .find(|item| item.id == "work-duplicate")
            .expect("same-time duplicate");
        assert_eq!(duplicate.events.len(), 2);
        assert_eq!(duplicate.execution_containers.len(), 2);
    }

    #[test]
    fn apply_event_preserves_done_against_subsequent_heartbeat() {
        let work_item_id = "test-item-preserve";
        let t1 = "2026-05-14T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-05-14T11:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut projection = WorkItemsProjection::empty(t1);

        let mut done_event = WorkEvent::new(WorkEventKind::Done, work_item_id, t1);
        done_event.status_category = Some(WorkspaceStatusCategory::Done);
        done_event.title = Some("Test work item".to_string());
        projection.apply_event(done_event);

        let item_after_done = projection
            .work_items
            .iter()
            .find(|it| it.id == work_item_id)
            .expect("done event must create work item");
        assert_eq!(
            item_after_done.status_category,
            WorkspaceStatusCategory::Done
        );
        assert_eq!(item_after_done.completed_at, Some(t1));

        let update_event = WorkEvent::new(WorkEventKind::Update, work_item_id, t2);
        assert!(
            update_event.status_category.is_none(),
            "heartbeat update event has no explicit status_category"
        );
        projection.apply_event(update_event);

        let item_after_update = projection
            .work_items
            .iter()
            .find(|it| it.id == work_item_id)
            .expect("item still exists");
        assert_eq!(
            item_after_update.status_category,
            WorkspaceStatusCategory::Done,
            "SPEC-2359 US-37: Done is a terminal state; heartbeat update with status_category=None must not regress it"
        );
        assert_eq!(
            item_after_update.completed_at,
            Some(t1),
            "initial Done timestamp must be preserved across subsequent update events"
        );
    }

    #[test]
    fn apply_event_done_then_discard_preserves_done_terminal_kind() {
        let work_item_id = "test-item-done-then-discard";
        let done_at = "2026-07-16T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let discarded_at = "2026-07-16T11:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(done_at);

        projection.apply_event(WorkEvent::new(WorkEventKind::Done, work_item_id, done_at));
        projection.apply_event(WorkEvent::new(
            WorkEventKind::Discard,
            work_item_id,
            discarded_at,
        ));

        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == work_item_id)
            .expect("Done Work");
        assert_eq!(
            (
                item.status_category,
                item.discarded,
                item.completed_at,
                item.discarded_at,
            ),
            (WorkspaceStatusCategory::Done, false, Some(done_at), None,),
            "Discard after Done must preserve the original Done terminal kind"
        );
    }

    #[test]
    fn apply_event_discard_then_done_preserves_discarded_terminal_kind() {
        let work_item_id = "test-item-discard-then-done";
        let discarded_at = "2026-07-16T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let done_at = "2026-07-16T11:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(discarded_at);

        projection.apply_event(WorkEvent::new(
            WorkEventKind::Discard,
            work_item_id,
            discarded_at,
        ));
        projection.apply_event(WorkEvent::new(WorkEventKind::Done, work_item_id, done_at));

        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == work_item_id)
            .expect("discarded Work");
        assert_eq!(
            (
                item.status_category,
                item.discarded,
                item.completed_at,
                item.discarded_at,
            ),
            (
                WorkspaceStatusCategory::Idle,
                true,
                None,
                Some(discarded_at),
            ),
            "Done after Discard must preserve the original Discarded terminal kind"
        );
    }

    #[test]
    fn apply_event_discard_marks_work_terminal_discarded() {
        // SPEC-2359 Phase W-12 Slice 4 (FR-352): a Discard event makes the Work
        // terminal-discarded (not Done) and removes it from the incomplete set.
        let work_item_id = "test-item-discard";
        let t1 = "2026-06-04T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-06-04T11:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut projection = WorkItemsProjection::empty(t1);
        let mut start = WorkEvent::new(WorkEventKind::Start, work_item_id, t1);
        start.status_category = Some(WorkspaceStatusCategory::Active);
        start.title = Some("Discardable work".to_string());
        projection.apply_event(start);

        let discard = WorkEvent::new(WorkEventKind::Discard, work_item_id, t2);
        projection.apply_event(discard);

        let item = projection
            .work_items
            .iter()
            .find(|it| it.id == work_item_id)
            .expect("item exists");
        assert!(item.discarded, "Discard event must mark the Work discarded");
        assert!(item.is_terminal(), "discarded Work is terminal");
        assert!(!item.is_incomplete(), "discarded Work is not incomplete");
        assert_ne!(
            item.status_category,
            WorkspaceStatusCategory::Done,
            "Discard is distinct from Done"
        );
        assert_eq!(
            item.completed_at, None,
            "discarded Work is not completed, so completed_at stays None"
        );
        assert_eq!(item.discarded_at, Some(t2));
    }

    #[test]
    fn apply_event_repeated_discard_keeps_earliest_timestamp() {
        let work_item_id = "test-item-discard-earliest";
        let t1 = "2026-07-16T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-07-16T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t1);

        projection.apply_event(WorkEvent::new(WorkEventKind::Discard, work_item_id, t2));
        projection.apply_event(WorkEvent::new(WorkEventKind::Discard, work_item_id, t1));

        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == work_item_id)
            .expect("discarded Work");
        assert_eq!(
            item.discarded_at,
            Some(t1),
            "out-of-order Discard replay must retain the earliest terminal timestamp"
        );
    }

    #[test]
    fn apply_event_preserves_discarded_against_subsequent_heartbeat() {
        // SPEC-2359 Phase W-12 Slice 4 (FR-352): Discarded is terminal — a later
        // heartbeat update (no explicit status_category) must not un-discard.
        let work_item_id = "test-item-discard-preserve";
        let t1 = "2026-06-04T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-06-04T11:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut projection = WorkItemsProjection::empty(t1);
        let discard = WorkEvent::new(WorkEventKind::Discard, work_item_id, t1);
        projection.apply_event(discard);
        let update = WorkEvent::new(WorkEventKind::Update, work_item_id, t2);
        projection.apply_event(update);

        let item = projection
            .work_items
            .iter()
            .find(|it| it.id == work_item_id)
            .expect("item exists");
        assert!(
            item.discarded,
            "heartbeat update must not clear the discarded terminal flag"
        );
        assert_eq!(item.discarded_at, Some(t1));
        assert!(!item.is_incomplete());
    }

    #[test]
    fn legacy_duplicate_container_provenance_remains_deserializable() {
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);
        projection.apply_event(WorkEvent::new(WorkEventKind::Start, "work-legacy", t0));
        let mut value = serde_json::to_value(&projection.work_items[0]).unwrap();
        value["duplicate_event_containers"] = serde_json::json!({
            "evt-legacy": [{
                "branch": "work/legacy",
                "worktree_path": "/repo/work/legacy"
            }]
        });

        let item: WorkItem = serde_json::from_value(value).unwrap();

        let provenance = &item.duplicate_event_containers["evt-legacy"][0];
        assert!(provenance.event().is_none());
        assert_eq!(
            provenance
                .container()
                .and_then(|container| container.branch.as_deref()),
            Some("work/legacy")
        );
    }

    #[test]
    fn apply_event_idempotent_done_keeps_first_timestamp() {
        let work_item_id = "test-item-idempotent";
        let t1 = "2026-05-14T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t2 = "2026-05-14T12:00:00Z".parse::<UtcTimestamp>().unwrap();

        let mut projection = WorkItemsProjection::empty(t1);

        let mut first_done = WorkEvent::new(WorkEventKind::Done, work_item_id, t1);
        first_done.status_category = Some(WorkspaceStatusCategory::Done);
        projection.apply_event(first_done);

        let mut second_done = WorkEvent::new(WorkEventKind::Done, work_item_id, t2);
        second_done.status_category = Some(WorkspaceStatusCategory::Done);
        projection.apply_event(second_done);

        let item = projection
            .work_items
            .iter()
            .find(|it| it.id == work_item_id)
            .expect("item exists after idempotent done");
        assert_eq!(item.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(
            item.completed_at,
            Some(t1),
            "first Done timestamp must be preserved on idempotent Done re-apply"
        );
        assert_eq!(item.updated_at, t2, "updated_at should still advance");
    }

    fn container_for_test(branch: &str, worktree: &str) -> WorkspaceExecutionContainerRef {
        WorkspaceExecutionContainerRef {
            branch: Some(branch.to_string()),
            worktree_path: Some(PathBuf::from(worktree)),
            pr_number: None,
            pr_url: None,
            pr_state: None,
        }
    }

    /// Issue #3216: reproduce the works.json corruption behind Issue #3213 —
    /// a session bound to one branch's Work must not be attached to another
    /// Work whose branch identity conflicts (FR-348: 1 session : 1 Work).
    #[test]
    fn apply_event_rejects_stray_session_attach_to_conflicting_branch_item() {
        let t0 = "2026-06-29T07:45:56Z".parse::<UtcTimestamp>().unwrap();
        let done_at = "2026-06-29T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-06-29T08:24:29Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);

        let mut owner_start = WorkEvent::new(WorkEventKind::Start, "work-work-issue-3197", t0);
        owner_start.agent_session_id = Some("session-owner".to_string());
        owner_start.execution_container = Some(container_for_test(
            "work/issue-3197",
            "/repo/work/issue-3197",
        ));
        projection.apply_event(owner_start);

        let mut other_start = WorkEvent::new(WorkEventKind::Start, "work-work-issue-3184", t0);
        other_start.agent_session_id = Some("session-other".to_string());
        other_start.title = Some("Issue 3184".to_string());
        other_start.summary = Some("Original summary".to_string());
        other_start.owner = Some("3184".to_string());
        other_start.execution_container = Some(container_for_test(
            "work/issue-3184",
            "/repo/work/issue-3184",
        ));
        projection.apply_event(other_start);

        let mut done = WorkEvent::new(WorkEventKind::Done, "work-work-issue-3184", done_at);
        done.status_category = Some(WorkspaceStatusCategory::Done);
        projection.apply_event(done);

        // The stray event: the owner's session arrives on the OTHER branch's
        // item (mis-attributed work_item_id / session pairing).
        let mut stray = WorkEvent::new(WorkEventKind::Update, "work-work-issue-3184", t1);
        stray.agent_session_id = Some("session-owner".to_string());
        stray.status_category = Some(WorkspaceStatusCategory::Active);
        stray.title = Some("Foreign title".to_string());
        stray.summary = Some("Foreign summary".to_string());
        stray.owner = Some("3197".to_string());
        stray.execution_container = Some(container_for_test(
            "work/issue-3184-stray",
            "/repo/work/issue-3184-stray",
        ));
        projection.apply_event(stray);

        let other = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-work-issue-3184")
            .expect("other item");
        assert!(
            !other
                .agents
                .iter()
                .any(|agent| agent.session_id == "session-owner"),
            "conflicting-branch item must not gain the stray session ref"
        );
        assert_eq!(other.status_category, WorkspaceStatusCategory::Done);
        assert_eq!(other.completed_at, Some(done_at));
        assert_eq!(other.updated_at, done_at);
        assert_eq!(other.title, "Issue 3184");
        assert_eq!(other.summary.as_deref(), Some("Original summary"));
        assert_eq!(other.owner.as_deref(), Some("3184"));
        assert_eq!(other.execution_containers.len(), 1);
        assert_eq!(
            other.execution_containers[0].branch.as_deref(),
            Some("work/issue-3184")
        );
        assert_eq!(other.events.len(), 2);
        assert!(!other.events.iter().any(|event| {
            event.kind == WorkEventKind::Update
                && event.agent_session_id.as_deref() == Some("session-owner")
        }));
    }

    #[test]
    fn apply_event_rejects_stray_session_before_creating_phantom_work() {
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);

        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        owner.agent_session_id = Some("session-owner".to_string());
        owner.execution_container = Some(container_for_test(
            "work/issue-3272",
            "/repo/work/issue-3272",
        ));
        projection.apply_event(owner);

        let mut stray = WorkEvent::new(WorkEventKind::Update, "work-phantom", t1);
        stray.agent_session_id = Some("session-owner".to_string());
        stray.status_category = Some(WorkspaceStatusCategory::Active);
        stray.title = Some("Foreign title".to_string());
        stray.execution_container = Some(container_for_test(
            "feature/spec-3273",
            "/repo/feature/spec-3273",
        ));
        projection.apply_event(stray);

        assert_eq!(projection.work_items.len(), 1);
        assert!(projection
            .work_items
            .iter()
            .all(|item| item.id != "work-phantom"));
    }

    #[test]
    fn incoming_container_conflict_is_not_masked_by_target_history() {
        let t0 = "2026-07-15T07:00:00Z".parse::<UtcTimestamp>().unwrap();
        let done_at = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let stray_at = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);

        let shared_container = container_for_test("work/shared", "/repo/work/shared");
        let mut owner = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        owner.agent_session_id = Some("session-owner".to_string());
        owner.execution_container = Some(shared_container.clone());
        projection.apply_event(owner);

        let mut target = WorkEvent::new(WorkEventKind::Start, "work-target", t0);
        target.agent_session_id = Some("session-target".to_string());
        target.title = Some("Original target".to_string());
        target.execution_container = Some(shared_container);
        projection.apply_event(target);
        let mut done = WorkEvent::new(WorkEventKind::Done, "work-target", done_at);
        done.status_category = Some(WorkspaceStatusCategory::Done);
        projection.apply_event(done);
        let before = projection.clone();

        let mut stray = WorkEvent::new(WorkEventKind::Update, "work-target", stray_at);
        stray.agent_session_id = Some("session-owner".to_string());
        stray.status_category = Some(WorkspaceStatusCategory::Active);
        stray.title = Some("Foreign target".to_string());
        stray.execution_container = Some(container_for_test(
            "feature/foreign",
            "/repo/feature/foreign",
        ));

        assert_eq!(
            projection.apply_event(stray),
            WorkEventApplyOutcome::RejectedSessionConflict
        );
        assert_eq!(projection, before);
    }

    /// Issue #3216 contract guard: the attach guard fires only on a genuine
    /// identity conflict. Same-branch duplicates and identity-less items keep
    /// the historical attach behavior.
    #[test]
    fn apply_event_allows_session_attach_without_identity_conflict() {
        let t0 = "2026-06-29T07:45:56Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);

        let mut owner_start = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        owner_start.agent_session_id = Some("session-shared".to_string());
        owner_start.execution_container = Some(container_for_test("work/same", "/repo/work/same"));
        projection.apply_event(owner_start);

        // Same-branch duplicate item (resume / backfill shape): attach allowed.
        let mut same_branch = WorkEvent::new(WorkEventKind::Resume, "work-duplicate", t0);
        same_branch.agent_session_id = Some("session-shared".to_string());
        same_branch.execution_container = Some(container_for_test("work/same", "/repo/work/same"));
        projection.apply_event(same_branch);

        // Identity-less item (synthesized live Work without git_details):
        // attach allowed.
        let mut identity_less = WorkEvent::new(WorkEventKind::Update, "work-session-abc", t0);
        identity_less.agent_session_id = Some("session-shared".to_string());
        projection.apply_event(identity_less);

        for id in ["work-duplicate", "work-session-abc"] {
            let item = projection
                .work_items
                .iter()
                .find(|item| item.id == id)
                .expect("item");
            assert!(
                item.agents
                    .iter()
                    .any(|agent| agent.session_id == "session-shared"),
                "{id} must keep the historical session attach behavior"
            );
        }
    }

    /// Issue #3216: attach provenance survives journal compaction by living on
    /// the WorkAgentRef itself.
    #[test]
    fn apply_event_records_attach_provenance_kind() {
        let t0 = "2026-06-29T07:45:56Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);

        let mut start = WorkEvent::new(WorkEventKind::Start, "work-provenance", t0);
        start.agent_session_id = Some("session-1".to_string());
        projection.apply_event(start);

        let item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-provenance")
            .expect("item");
        assert_eq!(item.agents[0].attached_by, Some(WorkEventKind::Start));
    }

    /// Issue #3216: existing works.json (no `attached_by`) must keep
    /// deserializing.
    #[test]
    fn work_agent_ref_deserializes_without_attached_by() {
        let json = r#"{"session_id":"s","updated_at":"2026-06-29T07:45:56Z"}"#;
        let agent: WorkAgentRef = serde_json::from_str(json).expect("deserialize legacy ref");
        assert_eq!(agent.attached_by, None);
        assert_eq!(agent.session_id, "s");
    }

    /// Issue #3684: a session already attached to one Work must not gain a
    /// second attach through a Claim event on a *same-container* sibling Work
    /// (the similarity-join poison observed on work/issue-3287: canonical
    /// start attach at launch, stale duplicate claimed 52s later, ensure then
    /// fail-closed forever).
    #[test]
    fn apply_event_rejects_same_container_duplicate_claim() {
        let t0 = "2026-08-19T00:17:18Z".parse::<UtcTimestamp>().unwrap();
        let t1 = "2026-08-19T00:18:10Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);

        let container = container_for_test("work/issue-3287", "/repo/work/issue-3287");
        let mut start = WorkEvent::new(WorkEventKind::Start, "work-canonical", t0);
        start.agent_session_id = Some("session-victim".to_string());
        start.execution_container = Some(container.clone());
        assert_eq!(
            projection.apply_event(start),
            WorkEventApplyOutcome::Applied
        );

        // Stale duplicate of the same container, created by an older id scheme.
        let mut stale = WorkEvent::new(WorkEventKind::Update, "work-duplicate", t0);
        stale.agent_session_id = Some("session-old".to_string());
        stale.title = Some("Issue #3287 の実装".to_string());
        stale.execution_container = Some(container.clone());
        assert_eq!(
            projection.apply_event(stale),
            WorkEventApplyOutcome::Applied
        );
        let before = projection.clone();

        let mut claim = WorkEvent::new(WorkEventKind::Claim, "work-duplicate", t1);
        claim.agent_session_id = Some("session-victim".to_string());
        claim.execution_container = Some(container);
        assert_eq!(
            projection.apply_event(claim),
            WorkEventApplyOutcome::RejectedSessionConflict
        );
        assert_eq!(projection, before);
    }

    /// Issue #3684 contract guard: the duplicate-claim rejection is scoped to
    /// same-container siblings. Claims onto a different container (cross-work
    /// collaboration) and first-time claims keep attaching.
    #[test]
    fn apply_event_allows_claim_to_other_container_or_first_attach() {
        let t0 = "2026-08-19T00:17:18Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);

        let mut start = WorkEvent::new(WorkEventKind::Start, "work-owner", t0);
        start.agent_session_id = Some("session-shared".to_string());
        start.execution_container = Some(container_for_test("work/same", "/repo/work/same"));
        projection.apply_event(start);

        let mut foreign = WorkEvent::new(WorkEventKind::Start, "work-foreign", t0);
        foreign.agent_session_id = Some("session-other".to_string());
        foreign.execution_container = Some(container_for_test("work/other", "/repo/work/other"));
        projection.apply_event(foreign);

        // Cross-container claims are already rejected by the Issue #3216
        // identity guard, so collaboration targets are identity-less items.
        let mut collab = WorkEvent::new(WorkEventKind::Claim, "work-session-collab", t0);
        collab.agent_session_id = Some("session-shared".to_string());
        assert_eq!(
            projection.apply_event(collab),
            WorkEventApplyOutcome::Applied
        );

        // First attach of a fresh session via Claim stays allowed.
        let mut first = WorkEvent::new(WorkEventKind::Claim, "work-owner", t0);
        first.agent_session_id = Some("session-fresh".to_string());
        first.execution_container = Some(container_for_test("work/same", "/repo/work/same"));
        assert_eq!(
            projection.apply_event(first),
            WorkEventApplyOutcome::Applied
        );
    }

    /// Issue #3684 AC-2: `detach_same_container_duplicate_claims` removes the
    /// poisoned claim-provenance ref from same-container duplicates of the
    /// canonical Work — and nothing else.
    #[test]
    fn detach_same_container_duplicate_claims_removes_only_the_poisoned_ref() {
        let t0 = "2026-08-19T00:17:18Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);
        let container = container_for_test("work/issue-3287", "/repo/work/issue-3287");

        let mut start = WorkEvent::new(WorkEventKind::Start, "work-canonical", t0);
        start.agent_session_id = Some("session-victim".to_string());
        start.execution_container = Some(container.clone());
        projection.apply_event(start);

        let mut stale = WorkEvent::new(WorkEventKind::Update, "work-duplicate", t0);
        stale.agent_session_id = Some("session-old".to_string());
        stale.execution_container = Some(container);
        projection.apply_event(stale);

        // Simulate the pre-fix poisoned store: the claim ref already exists.
        let duplicate = projection
            .work_items
            .iter_mut()
            .find(|item| item.id == "work-duplicate")
            .expect("duplicate item");
        duplicate.agents.push(WorkAgentRef {
            session_id: "session-victim".to_string(),
            agent_id: Some("claude".to_string()),
            display_name: Some("Claude Code".to_string()),
            updated_at: t0,
            attached_by: Some(WorkEventKind::Claim),
        });

        let healed =
            projection.detach_same_container_duplicate_claims("session-victim", "work-canonical");
        assert_eq!(healed, vec!["work-duplicate".to_string()]);

        let duplicate = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-duplicate")
            .expect("duplicate item");
        assert!(
            !duplicate
                .agents
                .iter()
                .any(|agent| agent.session_id == "session-victim"),
            "poisoned claim ref must be removed"
        );
        assert!(
            duplicate
                .agents
                .iter()
                .any(|agent| agent.session_id == "session-old"),
            "unrelated session refs must be kept"
        );
        let canonical = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-canonical")
            .expect("canonical item");
        assert!(
            canonical
                .agents
                .iter()
                .any(|agent| agent.session_id == "session-victim"),
            "canonical start attach must be kept"
        );
        // Idempotent: a second heal finds nothing.
        assert!(projection
            .detach_same_container_duplicate_claims("session-victim", "work-canonical")
            .is_empty());
    }

    /// Issue #3684 AC-2 fail-closed boundary: refs that are not
    /// claim-provenance, or that live on a different container, are never
    /// healed away.
    #[test]
    fn detach_same_container_duplicate_claims_keeps_non_claim_and_foreign_refs() {
        let t0 = "2026-08-19T00:17:18Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);
        let container = container_for_test("work/issue-3287", "/repo/work/issue-3287");

        let mut start = WorkEvent::new(WorkEventKind::Start, "work-canonical", t0);
        start.agent_session_id = Some("session-victim".to_string());
        start.execution_container = Some(container.clone());
        projection.apply_event(start);

        // Same container, but the session ref is start-provenance (a genuine
        // historical home, not a similarity-claim poison).
        let mut sibling = WorkEvent::new(WorkEventKind::Update, "work-sibling", t0);
        sibling.agent_session_id = Some("session-old".to_string());
        sibling.execution_container = Some(container);
        projection.apply_event(sibling);
        projection
            .work_items
            .iter_mut()
            .find(|item| item.id == "work-sibling")
            .expect("sibling item")
            .agents
            .push(WorkAgentRef {
                session_id: "session-victim".to_string(),
                agent_id: None,
                display_name: None,
                updated_at: t0,
                attached_by: Some(WorkEventKind::Start),
            });

        // Claim ref on a different container: not a duplicate of canonical.
        let mut foreign = WorkEvent::new(WorkEventKind::Update, "work-foreign", t0);
        foreign.agent_session_id = Some("session-other".to_string());
        foreign.execution_container = Some(container_for_test("work/other", "/repo/work/other"));
        projection.apply_event(foreign);
        projection
            .work_items
            .iter_mut()
            .find(|item| item.id == "work-foreign")
            .expect("foreign item")
            .agents
            .push(WorkAgentRef {
                session_id: "session-victim".to_string(),
                agent_id: None,
                display_name: None,
                updated_at: t0,
                attached_by: Some(WorkEventKind::Claim),
            });

        assert!(projection
            .detach_same_container_duplicate_claims("session-victim", "work-canonical")
            .is_empty());
        for id in ["work-sibling", "work-foreign"] {
            assert!(
                projection
                    .work_items
                    .iter()
                    .find(|item| item.id == id)
                    .expect("item")
                    .agents
                    .iter()
                    .any(|agent| agent.session_id == "session-victim"),
                "{id} ref must be kept"
            );
        }
    }

    /// Issue #4465: the real accretion shape. A stale Work keeps its *own*
    /// container and additionally picks up the container of a reused branch
    /// (measured on `work-work-issue-2359-34a6ca7a`, which held both
    /// `work/issue-2359` and `work/issue-4465`). The #3684 classifier cannot
    /// see it because not every container is foreign, so `workspace.ensure`
    /// stays ambiguous forever. Detaching the foreign *ref* — not the Work —
    /// is the repair.
    #[test]
    fn detach_foreign_container_refs_removes_only_the_accreted_ref() {
        let t0 = "2026-09-16T08:39:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkItemsProjection::empty(t0);
        let own = container_for_test("work/issue-2359", "/repo/work/issue-2359");
        let reused = container_for_test("work/issue-4465", "/repo/work/issue-4465");

        let mut canonical = WorkEvent::new(WorkEventKind::Start, "work-canonical", t0);
        canonical.agent_session_id = Some("session-new".to_string());
        canonical.execution_container = Some(reused.clone());
        projection.apply_event(canonical);

        let mut stale = WorkEvent::new(WorkEventKind::Start, "work-stale", t0);
        stale.agent_session_id = Some("session-old".to_string());
        stale.execution_container = Some(own.clone());
        projection.apply_event(stale);
        let mut accreted = WorkEvent::new(WorkEventKind::Update, "work-stale", t0);
        accreted.execution_container = Some(reused.clone());
        projection.apply_event(accreted);

        let healed = projection.detach_foreign_container_refs("work-canonical", &[], |c| {
            workspace_execution_container_same(c, &reused)
        });
        assert_eq!(healed, vec!["work-stale".to_string()]);

        let stale_item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-stale")
            .expect("stale item");
        assert_eq!(
            stale_item.execution_containers.len(),
            1,
            "only the accreted ref is detached: {:?}",
            stale_item.execution_containers
        );
        assert!(
            workspace_execution_container_same(&stale_item.execution_containers[0], &own),
            "the stale Work keeps its own container"
        );
        assert!(
            stale_item.is_incomplete() && !stale_item.discarded,
            "detaching a ref never terminalizes the Work"
        );
        let canonical_item = projection
            .work_items
            .iter()
            .find(|item| item.id == "work-canonical")
            .expect("canonical item");
        assert_eq!(
            canonical_item.execution_containers.len(),
            1,
            "the canonical Work keeps the container it owns"
        );
        // Idempotent: a second heal finds nothing.
        assert!(projection
            .detach_foreign_container_refs("work-canonical", &[], |c| {
                workspace_execution_container_same(c, &reused)
            })
            .is_empty());
    }

    /// Issue #4465 fail-closed boundaries: the canonical Work must exist, be
    /// incomplete, and itself hold the container. Otherwise nothing is
    /// detached — a missing or terminal canonical owner is not authority to
    /// strip another Work's container.
    #[test]
    fn detach_foreign_container_refs_is_fail_closed_without_a_live_canonical_owner() {
        let t0 = "2026-09-16T08:39:00Z".parse::<UtcTimestamp>().unwrap();
        let reused = container_for_test("work/issue-4465", "/repo/work/issue-4465");

        let seed = |with_canonical: bool, canonical_done: bool| {
            let mut projection = WorkItemsProjection::empty(t0);
            if with_canonical {
                let mut canonical = WorkEvent::new(WorkEventKind::Start, "work-canonical", t0);
                canonical.execution_container = Some(reused.clone());
                projection.apply_event(canonical);
                if canonical_done {
                    projection.apply_event(WorkEvent::new(
                        WorkEventKind::Done,
                        "work-canonical",
                        t0,
                    ));
                }
            }
            let mut stale = WorkEvent::new(WorkEventKind::Start, "work-stale", t0);
            stale.execution_container = Some(reused.clone());
            projection.apply_event(stale);
            projection
        };

        assert!(
            seed(false, false)
                .detach_foreign_container_refs("work-canonical", &[], |c| {
                    workspace_execution_container_same(c, &reused)
                })
                .is_empty(),
            "a missing canonical Work must not strip refs"
        );
        assert!(
            seed(true, true)
                .detach_foreign_container_refs("work-canonical", &[], |c| {
                    workspace_execution_container_same(c, &reused)
                })
                .is_empty(),
            "a terminal canonical Work must not strip refs"
        );

        // The canonical Work exists and is live, but does not hold the
        // container itself: still fail-closed.
        let mut projection = WorkItemsProjection::empty(t0);
        let mut canonical = WorkEvent::new(WorkEventKind::Start, "work-canonical", t0);
        canonical.execution_container = Some(container_for_test("work/other", "/repo/work/other"));
        projection.apply_event(canonical);
        let mut stale = WorkEvent::new(WorkEventKind::Start, "work-stale", t0);
        stale.execution_container = Some(reused.clone());
        projection.apply_event(stale);
        assert!(
            projection
                .detach_foreign_container_refs("work-canonical", &[], |c| {
                    workspace_execution_container_same(c, &reused)
                })
                .is_empty(),
            "a canonical Work that does not hold the container must not strip refs"
        );
    }
}
