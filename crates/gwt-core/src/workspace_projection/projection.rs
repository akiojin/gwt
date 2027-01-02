//! The materialized [`WorkspaceProjection`] "current state" model: the
//! projection struct, its git/cleanup context types, the update payload
//! structs, and every owned state-transition method (status category
//! changes, agent merge/assign/retain rules, launch/start composition).

use crate::timestamp::UtcTimestamp;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::coordination::{BoardEntry, BoardEntryKind};

use super::*;

/// Git execution context of a Workspace: branch, worktree path, base branch,
/// and the linked PR snapshot. Populated by Start Work / Launch
/// materialization and refreshed when PR state is polled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitDetails {
    pub branch: Option<String>,
    pub worktree_path: Option<PathBuf>,
    pub base_branch: Option<String>,
    pub pr_number: Option<u64>,
    pub pr_state: Option<String>,
    #[serde(default)]
    pub pr_url: Option<String>,
    #[serde(default)]
    pub pr_created_at: Option<UtcTimestamp>,
    pub created_by_start_work: bool,
    pub created_at: UtcTimestamp,
}

/// SPEC-2359 Phase U-6 (FR-131): sentinel default for `created_at` when a
/// legacy `workspace.json` is read without the field present. The retroactive
/// migration in `workspace_projection_migration` detects this value and
/// backfills from the oldest event timestamp or `updated_at`. Using the
/// UNIX_EPOCH sentinel (instead of `UtcTimestamp::now()`) keeps deserialization
/// deterministic for tests and avoids "this workspace was created at
/// startup" lies for legacy data.
pub fn workspace_projection_default_created_at() -> UtcTimestamp {
    UtcTimestamp::UNIX_EPOCH
}

/// Why a branch/worktree pair is offered for cleanup: its Workspace reached
/// Done, its PR merged, or it has no effective changes from the base.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceCleanupReason {
    WorkspaceDone,
    PrMerged,
    NoChanges,
}

impl WorkspaceCleanupReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceDone => "workspace_done",
            Self::PrMerged => "pr_merged",
            Self::NoChanges => "no_changes",
        }
    }
}

/// One branch/worktree pair proposed to the cleanup UI, with the reason and
/// the default remote-delete decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCleanupCandidate {
    pub branch: String,
    pub worktree_path: Option<PathBuf>,
    pub reason: WorkspaceCleanupReason,
    pub default_delete_remote: bool,
    #[serde(default)]
    pub remote_delete_available: bool,
}

/// Materialized "current state" view of one Workspace (title, status,
/// agents, git details). Persisted per project and consumed by the GUI; the
/// Board stays the coordination/history log while this projection tracks the
/// present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceProjection {
    pub id: String,
    pub project_root: PathBuf,
    pub title: String,
    pub status_category: WorkspaceStatusCategory,
    pub status_text: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub progress_summary: Option<String>,
    pub owner: Option<String>,
    pub next_action: Option<String>,
    pub agents: Vec<WorkspaceAgentSummary>,
    pub git_details: Option<GitDetails>,
    pub board_refs: Vec<String>,
    pub updated_at: UtcTimestamp,
    /// SPEC-2359 Phase U-6 (FR-131, FR-135, FR-143): Workspace creation
    /// timestamp, distinct from `updated_at`. Legacy files without the
    /// field deserialize to UNIX_EPOCH via
    /// [`workspace_projection_default_created_at`]; the retroactive
    /// migration backfills the actual value from event timestamps or
    /// `updated_at`.
    #[serde(default = "workspace_projection_default_created_at")]
    pub created_at: UtcTimestamp,
    /// SPEC-2359 Phase U-6 (FR-131, FR-135): identifier of the Agent or
    /// user that created the Workspace, used for the Detail pane
    /// "Created by @..." line. None for legacy data; the migration
    /// backfills from the first agent's `agent_id` when available.
    #[serde(default)]
    pub creator: Option<String>,
    /// SPEC-2359 Phase U-6 (FR-131, FR-132, FR-139): high-level lifecycle
    /// stage derived from events + status_category via
    /// `recompute_lifecycle_stage`. Defaults to `Planning` for legacy
    /// data; the migration recomputes from actual state on first load.
    #[serde(default)]
    pub lifecycle_stage: WorkspaceLifecycleStage,
    /// SPEC-2359 Phase U-6 (FR-131, FR-141): separate from `status_text`,
    /// `blocked_reason` carries the Board entry body that triggered the
    /// Blocked state so the Detail pane can render a dedicated section
    /// instead of mixing it into the status line.
    #[serde(default)]
    pub blocked_reason: Option<String>,
    /// SPEC-2359 Phase U-6 (FR-131, FR-133, FR-146): GitHub Issues linked
    /// to this Workspace, rendered as `#Issue-N` chips in Kanban Card
    /// preview / Detail pane.
    #[serde(default)]
    pub linked_issues: Vec<WorkspaceIssueLink>,
    /// SPEC-2359 Phase U-6 (FR-131, FR-133, FR-146): GitHub PRs linked
    /// to this Workspace, rendered as `#PR-N` chips with optional state
    /// (open / merged / closed) hint.
    #[serde(default)]
    pub linked_prs: Vec<WorkspacePrLink>,
    /// SPEC-2359 Phase U-6 (FR-131, FR-138): freeform tags (e.g.
    /// "bugfix", "onboarding"). Rendered as `#tag` chips in Kanban Card
    /// preview / Detail pane.
    #[serde(default)]
    pub tags: Vec<String>,
    /// SPEC-2359 Phase U-6 (FR-131, FR-138): optional self-reported
    /// progress percentage (0-100). The Detail pane renders a progress
    /// bar when set, hides the section when None.
    #[serde(default)]
    pub progress_pct: Option<u8>,
}

impl WorkspaceProjection {
    fn latest_agent_index_for_session(&self, session_id: &str) -> Option<usize> {
        self.agents
            .iter()
            .enumerate()
            .filter(|(_, agent)| agent.session_id == session_id)
            .max_by(|(_, left), (_, right)| {
                left.updated_at
                    .cmp(&right.updated_at)
                    .then_with(|| stable_agent_key(left).cmp(&stable_agent_key(right)))
            })
            .map(|(index, _)| index)
    }

    pub fn latest_agent_for_session(&self, session_id: &str) -> Option<&WorkspaceAgentSummary> {
        self.latest_agent_index_for_session(session_id)
            .map(|index| &self.agents[index])
    }

    pub fn latest_agent_for_session_mut(
        &mut self,
        session_id: &str,
    ) -> Option<&mut WorkspaceAgentSummary> {
        let index = self.latest_agent_index_for_session(session_id)?;
        self.agents.get_mut(index)
    }

    pub(crate) fn latest_agents(&self) -> impl Iterator<Item = &WorkspaceAgentSummary> {
        // Single pass over `agents`: keep the winning row per `session_id`
        // using the same ordering as `latest_agent_index_for_session`
        // (newest `updated_at`, then `stable_agent_key`, and the later row
        // on a full tie, matching `Iterator::max_by`). The previous
        // implementation rescanned the whole vec once per row, which is
        // O(n^2) and burns a core on large projections (Issue #8121).
        let mut winner_by_session: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for (index, agent) in self.agents.iter().enumerate() {
            match winner_by_session.get(agent.session_id.as_str()) {
                None => {
                    winner_by_session.insert(agent.session_id.as_str(), index);
                }
                Some(&winner_index) => {
                    let winner = &self.agents[winner_index];
                    let ordering = agent
                        .updated_at
                        .cmp(&winner.updated_at)
                        .then_with(|| stable_agent_key(agent).cmp(&stable_agent_key(winner)));
                    if ordering != std::cmp::Ordering::Less {
                        winner_by_session.insert(agent.session_id.as_str(), index);
                    }
                }
            }
        }
        let winner_indices: std::collections::HashSet<usize> =
            winner_by_session.into_values().collect();
        self.agents
            .iter()
            .enumerate()
            .filter(move |(index, _)| winner_indices.contains(index))
            .map(|(_, agent)| agent)
    }

    pub fn default_for_project(project_root: impl Into<PathBuf>) -> Self {
        let now = UtcTimestamp::now();
        Self {
            id: Uuid::new_v4().to_string(),
            project_root: project_root.into(),
            title: "Work".to_string(),
            status_category: WorkspaceStatusCategory::Unknown,
            status_text: "No active work".to_string(),
            summary: None,
            progress_summary: None,
            owner: None,
            next_action: None,
            agents: Vec::new(),
            git_details: None,
            board_refs: Vec::new(),
            updated_at: now,
            // SPEC-2359 Phase U-6: a freshly created projection has a
            // real `created_at` timestamp (not the legacy sentinel).
            // `lifecycle_stage` starts at `Planning` and is recomputed by
            // `recompute_lifecycle_stage` as events accumulate.
            created_at: now,
            creator: None,
            lifecycle_stage: WorkspaceLifecycleStage::Planning,
            blocked_reason: None,
            linked_issues: Vec::new(),
            linked_prs: Vec::new(),
            tags: Vec::new(),
            progress_pct: None,
        }
    }

    pub fn effective_status_category(&self) -> WorkspaceStatusCategory {
        if self
            .assigned_agents()
            .any(|agent| agent.status_category == WorkspaceStatusCategory::Blocked)
        {
            return WorkspaceStatusCategory::Blocked;
        }
        if self
            .assigned_agents()
            .any(|agent| agent.status_category == WorkspaceStatusCategory::Active)
        {
            return WorkspaceStatusCategory::Active;
        }
        self.status_category
    }

    pub fn unassigned_agents(&self) -> impl Iterator<Item = &WorkspaceAgentSummary> {
        self.latest_agents().filter(|agent| agent.is_unassigned())
    }

    pub fn assigned_agents(&self) -> impl Iterator<Item = &WorkspaceAgentSummary> {
        self.latest_agents().filter(|agent| agent.is_assigned())
    }

    pub fn register_unassigned_agent(&mut self, mut agent: WorkspaceAgentSummary) {
        agent.affiliation_status = WorkspaceAgentAffiliationStatus::Unassigned;
        agent.workspace_id = None;
        if let Some(existing) = self.latest_agent_for_session_mut(&agent.session_id) {
            *existing = agent;
        } else {
            self.agents.push(agent);
        }
    }

    pub fn record_board_milestone(&mut self, entry: &BoardEntry) {
        self.record_board_milestone_with_state_cutoff(entry, None);
    }

    pub fn record_board_milestone_with_state_cutoff(
        &mut self,
        entry: &BoardEntry,
        state_cutoff: Option<UtcTimestamp>,
    ) {
        // What is kept here goes into the history of the Work, a tracked file.
        let entry = &BoardEntry {
            body: crate::public_identity::hide_private_places(&entry.body),
            ..entry.clone()
        };
        if !self.board_refs.iter().any(|id| id == &entry.id) {
            self.board_refs.push(entry.id.clone());
        }
        let (origin_agent_is_unassigned, entry_is_current_for_origin) = entry
            .origin_session_id
            .as_deref()
            .and_then(|session_id| self.latest_agent_for_session(session_id))
            .map(|agent| (agent.is_unassigned(), entry.updated_at >= agent.updated_at))
            .unwrap_or((false, true));
        let entry_is_current_for_state =
            state_cutoff.is_none_or(|cutoff| entry.updated_at >= cutoff);

        if !origin_agent_is_unassigned && entry_is_current_for_origin && entry_is_current_for_state
        {
            if let Some(owner) = entry.related_owners.first() {
                self.owner = Some(owner.clone());
            }

            match entry.kind {
                BoardEntryKind::Blocked => {
                    self.status_category = WorkspaceStatusCategory::Blocked;
                    self.status_text = entry.body.clone();
                    self.next_action = Some("Resolve blocker".to_string());
                    // SPEC-2359 Phase U-6 (FR-141): persist the entry body as
                    // a dedicated `blocked_reason` so the Detail pane can
                    // surface it separately from `status_text` (which other
                    // entry kinds overwrite). Trimmed empty bodies are
                    // ignored so manual `workspace.update` calls can still
                    // populate via `params.blocked_reason` instead.
                    let trimmed = entry.body.trim();
                    if !trimmed.is_empty() {
                        self.blocked_reason = Some(trimmed.to_string());
                    }
                }
                BoardEntryKind::Next => {
                    self.next_action = Some(entry.body.clone());
                    if self.status_category == WorkspaceStatusCategory::Unknown {
                        self.status_category = WorkspaceStatusCategory::Active;
                    }
                }
                BoardEntryKind::Status
                | BoardEntryKind::Claim
                | BoardEntryKind::Handoff
                | BoardEntryKind::Decision => {
                    self.status_category = WorkspaceStatusCategory::Active;
                    self.status_text = entry.body.clone();
                    // SPEC-2359 Phase U-6 (FR-140): backfill the Workspace
                    // summary from milestone bodies when previously absent
                    // so Workspace Overview Detail pane never renders the
                    // placeholder for in-progress work that has at least one
                    // status / claim / handoff / decision recorded.
                    if self.summary.as_deref().is_none_or(|s| s.trim().is_empty()) {
                        let trimmed = entry.body.trim();
                        if !trimmed.is_empty() {
                            self.summary = Some(trimmed.to_string());
                        }
                    }
                }
                BoardEntryKind::Request | BoardEntryKind::Impact | BoardEntryKind::Question => {}
            }
        }

        if let Some(session_id) = entry.origin_session_id.as_deref() {
            if let Some(agent) = self.latest_agent_for_session_mut(session_id) {
                if entry_is_current_for_state && entry.updated_at >= agent.updated_at {
                    agent.last_board_entry_id = Some(entry.id.clone());
                    agent.last_board_entry_kind = Some(entry.kind.clone());
                    agent.coordination_scope = coordination_scope_for_entry(entry);
                    agent.current_focus = Some(entry.body.clone());
                    agent.updated_at = entry.updated_at;
                    match entry.kind {
                        BoardEntryKind::Blocked => {
                            agent.status_category = WorkspaceStatusCategory::Blocked;
                        }
                        BoardEntryKind::Status
                        | BoardEntryKind::Claim
                        | BoardEntryKind::Handoff
                        | BoardEntryKind::Decision => {
                            agent.status_category = WorkspaceStatusCategory::Active;
                        }
                        BoardEntryKind::Next
                        | BoardEntryKind::Request
                        | BoardEntryKind::Impact
                        | BoardEntryKind::Question => {}
                    }
                }
            }
        }

        if entry.updated_at > self.updated_at {
            self.updated_at = entry.updated_at;
        }
    }

    /// The projection is shared per repository, and every agent reports into it.
    /// What an agent of another Work says is about that Work alone.
    fn describes_another_work_than(&self, session_id: Option<&str>) -> bool {
        session_id
            .and_then(|session_id| self.latest_agent_for_session(session_id))
            .filter(|agent| !agent.is_unassigned())
            .and_then(|agent| agent.workspace_id.as_deref())
            .is_some_and(|work_id| work_id != self.id)
    }

    fn apply_own_words(&mut self, update: &WorkspaceProjectionUpdate) {
        if let Some(title) = update
            .title
            .as_ref()
            .filter(|value| !value.trim().is_empty())
        {
            self.title = title.clone();
        }
        if let Some(category) = update.status_category {
            self.status_category = category;
        }
        if let Some(status_text) = update
            .status_text
            .as_ref()
            .filter(|value| !value.trim().is_empty())
        {
            self.status_text = status_text.clone();
        }
        if let Some(summary) = update
            .summary
            .as_ref()
            .filter(|value| !value.trim().is_empty())
        {
            self.summary = Some(summary.clone());
            if update.status_text.is_none() {
                self.status_text = summary.clone();
            }
        }
        if let Some(progress_summary) = update
            .progress_summary
            .as_ref()
            .filter(|value| !value.trim().is_empty())
        {
            self.progress_summary = Some(progress_summary.clone());
        }
        if let Some(owner) = update
            .owner
            .as_ref()
            .filter(|value| !value.trim().is_empty())
        {
            self.owner = Some(owner.clone());
        }
        if let Some(next_action) = update.next_action.as_ref() {
            self.next_action = (!next_action.trim().is_empty()).then_some(next_action.clone());
        }
    }

    pub fn apply_update(
        &mut self,
        update: WorkspaceProjectionUpdate,
        updated_at: UtcTimestamp,
    ) -> WorkspaceJournalEntry {
        if !self.describes_another_work_than(update.agent_session_id.as_deref()) {
            self.apply_own_words(&update);
        }
        if let Some(session_id) = update.agent_session_id.as_deref() {
            let focus = update
                .agent_current_focus
                .as_ref()
                .filter(|value| !value.trim().is_empty())
                .cloned();
            let title_summary = update
                .agent_title_summary
                .as_ref()
                .filter(|value| !value.trim().is_empty())
                .cloned();
            if let Some(agent) = self.latest_agent_for_session_mut(session_id) {
                if let Some(focus) = focus {
                    agent.current_focus = Some(focus);
                    agent.updated_at = updated_at;
                }
                if let Some(title_summary) = title_summary {
                    agent.title_summary = Some(title_summary);
                    agent.updated_at = updated_at;
                }
            } else if focus.is_some() || title_summary.is_some() {
                // SPEC-2359 Phase U-6: upsert a minimal stub for sessions
                // that the launch flow / SessionStart hook has not yet
                // registered. Without this, `workspace.update` with
                // `params.title_summary = X` would silently drop the update
                // — see the regression tests in this module for the contract.
                self.agents.push(WorkspaceAgentSummary {
                    session_id: session_id.to_string(),
                    window_id: None,
                    agent_id: String::new(),
                    display_name: String::new(),
                    status_category: WorkspaceStatusCategory::Active,
                    current_focus: focus,
                    title_summary,
                    worktree_path: None,
                    branch: None,
                    last_board_entry_id: None,
                    last_board_entry_kind: None,
                    coordination_scope: None,
                    affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
                    workspace_id: None,
                    updated_at,
                });
            }
        }
        self.updated_at = updated_at;

        WorkspaceJournalEntry {
            id: Uuid::new_v4().to_string(),
            project_root: self.project_root.clone(),
            title: update.title,
            status_category: update.status_category,
            status_text: update.status_text,
            owner: update.owner,
            next_action: update.next_action,
            summary: update.summary,
            progress_summary: update.progress_summary,
            agent_session_id: update.agent_session_id,
            agent_current_focus: update.agent_current_focus,
            agent_title_summary: update.agent_title_summary,
            updated_at,
        }
    }

    pub fn remove_agent_session(
        &mut self,
        session_id: &str,
        window_id: Option<&str>,
        updated_at: UtcTimestamp,
    ) -> bool {
        let before = self.agents.len();
        self.agents.retain(|agent| {
            if let Some(expected) = window_id {
                return !(agent.session_id == session_id
                    && agent.window_id.as_deref() == Some(expected));
            }
            agent.session_id != session_id
        });
        let removed = self.agents.len() != before;
        if removed {
            self.updated_at = updated_at;
            if !self.has_current_agents() {
                self.transition_to_idle(updated_at);
            }
        }
        removed
    }

    /// SPEC-2359 Phase W-14 (US-70 / FR-375): true when at least one assigned
    /// agent is currently driving this Work (Active or Blocked). Unassigned
    /// or idle agents do not count.
    pub fn has_current_agents(&self) -> bool {
        self.assigned_agents().any(|agent| {
            matches!(
                agent.status_category,
                WorkspaceStatusCategory::Active | WorkspaceStatusCategory::Blocked
            )
        })
    }

    /// The single Idle transition rule: Idle category, "No active work"
    /// status text, cleared next action.
    fn transition_to_idle(&mut self, updated_at: UtcTimestamp) {
        self.status_category = WorkspaceStatusCategory::Idle;
        self.status_text = "No active work".to_string();
        self.next_action = None;
        self.updated_at = updated_at;
    }

    /// SPEC-2359 Phase W-14 (US-70 / FR-375): the agent merge rule. Updates
    /// the summary stored for `summary.session_id` (or inserts it). A stored
    /// `Blocked` status is never overwritten by a non-Blocked upsert, `None`
    /// incoming identity fields never clear stored values, and `updated_at`
    /// never rewinds.
    pub fn upsert_agent_summary(&mut self, summary: WorkspaceAgentSummary) {
        if let Some(existing) = self.latest_agent_for_session_mut(&summary.session_id) {
            existing.agent_id = summary.agent_id;
            existing.window_id = summary.window_id;
            existing.display_name = summary.display_name;
            existing.worktree_path = summary.worktree_path;
            existing.branch = summary.branch;
            if existing.status_category != WorkspaceStatusCategory::Blocked {
                existing.status_category = summary.status_category;
            }
            if summary.current_focus.is_some() {
                existing.current_focus = summary.current_focus;
            }
            if summary.last_board_entry_id.is_some() {
                existing.last_board_entry_id = summary.last_board_entry_id;
            }
            if summary.last_board_entry_kind.is_some() {
                existing.last_board_entry_kind = summary.last_board_entry_kind;
            }
            if summary.coordination_scope.is_some() {
                existing.coordination_scope = summary.coordination_scope;
            }
            if summary.title_summary.is_some() {
                existing.title_summary = summary.title_summary;
            }
            existing.affiliation_status = summary.affiliation_status;
            existing.workspace_id = summary.workspace_id;
            if summary.updated_at > existing.updated_at {
                existing.updated_at = summary.updated_at;
            }
        } else {
            self.agents.push(summary);
        }
    }

    /// SPEC-2359 Phase W-14 (US-70 / FR-375): drop agents whose session is no
    /// longer live and apply the Idle transition when no assigned Active or
    /// Blocked agent remains. A projection that still has current agents is
    /// left untouched.
    pub fn retain_live_agents<'a>(
        &mut self,
        live_session_ids: impl IntoIterator<Item = &'a str>,
        updated_at: UtcTimestamp,
    ) {
        self.retain_live_works(live_session_ids, std::iter::empty(), updated_at);
    }

    /// SPEC-2359 US-80 (FR-429): kind-aware liveness retain. Agent-backed Works
    /// are judged by the live agent-session set; Shell Works (which carry a
    /// window id in `session_id`, not an agent session) are judged by the live
    /// shell-window set. This prevents an agent launch in another worktree —
    /// whose save only knows live agent sessions — from silently pruning a
    /// still-running Shell Work.
    pub fn retain_live_works<'a, 'b>(
        &mut self,
        live_agent_sessions: impl IntoIterator<Item = &'a str>,
        live_shell_windows: impl IntoIterator<Item = &'b str>,
        updated_at: UtcTimestamp,
    ) {
        let live_agents: std::collections::HashSet<&str> =
            live_agent_sessions.into_iter().collect();
        let live_shells: std::collections::HashSet<&str> = live_shell_windows.into_iter().collect();
        self.agents.retain(|agent| {
            if agent.is_shell_work() {
                live_shells.contains(agent.session_id.as_str())
            } else {
                live_agents.contains(agent.session_id.as_str())
            }
        });
        if !self.has_current_agents() {
            self.transition_to_idle(updated_at);
        }
    }

    /// SPEC-2359 US-80 (FR-429): the retain an agent-launch save uses. It knows
    /// the live agent-session set but has no authority over shell liveness, so
    /// it prunes dead agents while keeping every Shell Work intact. Shell Works
    /// are pruned only by their own PTY / window lifecycle, never by an
    /// unrelated agent launch in another worktree.
    pub fn retain_live_agents_keep_shells<'a>(
        &mut self,
        live_agent_sessions: impl IntoIterator<Item = &'a str>,
        updated_at: UtcTimestamp,
    ) {
        let shell_ids: Vec<String> = self
            .agents
            .iter()
            .filter(|agent| agent.is_shell_work())
            .map(|agent| agent.session_id.clone())
            .collect();
        self.retain_live_works(
            live_agent_sessions,
            shell_ids.iter().map(String::as_str),
            updated_at,
        );
    }

    /// SPEC-2359 US-80 (FR-428): reconcile every Shell Work's runtime status
    /// from live PTY presence at view time. A Shell Work has no agent hook
    /// telemetry, so its status is derived from whether its window's PTY is
    /// still running: live → `Active`; otherwise (PTY exited in-session, or no
    /// window after a restart) → `Idle`, so it leaves the Active lane and reads
    /// as paused / done. Applied to a loaded projection at broadcast time, never
    /// persisted, so the displayed status always tracks the real PTY state.
    /// A presence snapshot has no transition timestamp. Keep the last activity
    /// time unless the caller observed the transition itself.
    pub fn reconcile_shell_status(
        &mut self,
        is_live_shell: impl Fn(&str) -> bool,
        transition_at: impl Into<Option<UtcTimestamp>>,
    ) {
        let transition_at = transition_at.into();
        for agent in self.agents.iter_mut() {
            if !agent.is_shell_work() {
                continue;
            }
            let desired = if is_live_shell(agent.session_id.as_str()) {
                WorkspaceStatusCategory::Active
            } else {
                WorkspaceStatusCategory::Idle
            };
            if agent.status_category != desired {
                agent.status_category = desired;
                if let Some(updated_at) = transition_at {
                    agent.updated_at = updated_at;
                }
            }
        }
    }

    /// SPEC-2359 Phase W-14 (US-70 / FR-375): reset the projection to the
    /// idle "no current work" identity for a project tab, clearing the
    /// work-specific identity fields alongside the Idle transition.
    pub fn reset_idle_identity(&mut self, tab_title: &str, updated_at: UtcTimestamp) {
        let title = tab_title.trim();
        self.title = if title.is_empty() {
            "Project Work".to_string()
        } else {
            format!("{title} Work")
        };
        self.summary = None;
        self.progress_summary = None;
        self.owner = None;
        self.git_details = None;
        self.board_refs.clear();
        self.transition_to_idle(updated_at);
    }

    /// SPEC-2359 Phase W-14 (US-70 / FR-375): clear the git execution
    /// details (after a worktree cleanup) and apply the Idle transition.
    pub fn clear_git_details_to_idle(&mut self, updated_at: UtcTimestamp) {
        self.git_details = None;
        self.transition_to_idle(updated_at);
    }

    /// SPEC-2359 Phase W-14 (US-70 / FR-375): the assign rule. Marks the
    /// agent session as assigned to `workspace_id` and Active, merging the
    /// optional identity fields only when provided. Returns false when the
    /// session is unknown.
    pub fn assign_agent(
        &mut self,
        session_id: &str,
        workspace_id: &str,
        current_focus: Option<String>,
        title_summary: Option<String>,
        updated_at: UtcTimestamp,
    ) -> bool {
        let Some(agent) = self.latest_agent_for_session_mut(session_id) else {
            return false;
        };
        agent.affiliation_status = WorkspaceAgentAffiliationStatus::Assigned;
        agent.workspace_id = Some(workspace_id.to_string());
        agent.status_category = WorkspaceStatusCategory::Active;
        if current_focus.is_some() {
            agent.current_focus = current_focus;
        }
        if title_summary.is_some() {
            agent.title_summary = title_summary;
        }
        agent.updated_at = updated_at;
        true
    }

    /// SPEC-2359 Phase W-14 (US-70 / FR-375): reflect an agent launch
    /// (Start Work / Resume) into the projection — the Active transition,
    /// agent assignment, running-agents status text, and git details
    /// composition with base-branch fallback.
    pub fn apply_launch(
        &mut self,
        launch: WorkspaceLaunchUpdate,
        mut agent: WorkspaceAgentSummary,
        now: UtcTimestamp,
    ) {
        if let Some(work_id) = launch.work_id {
            if work_id != self.id {
                // #3065: this projection is shared per repository. A launch
                // that re-points it at a different Work must not inherit the
                // previous Work's identity — otherwise the stale owner/title
                // is replayed into the new Work's event log on every resume.
                self.owner = None;
                self.summary = None;
                self.progress_summary = None;
                self.next_action = None;
                // Session assignments are repository-wide authority, not part
                // of the selected Work's display identity. Other live Works
                // must retain their assignments across launch and restore.
            }
            self.id = work_id;
        }
        self.title = launch.title.unwrap_or_else(|| "Start Work".to_string());
        self.status_category = WorkspaceStatusCategory::Active;
        self.next_action = launch
            .next_action
            .or_else(|| Some("Check Board for latest updates".to_string()));
        if let Some(summary) = launch.summary {
            self.summary = Some(summary);
        }
        if let Some(owner) = launch.owner {
            self.owner = Some(owner);
        }
        let display_name = agent.display_name.clone();
        agent.affiliation_status = WorkspaceAgentAffiliationStatus::Assigned;
        agent.workspace_id = Some(self.id.clone());
        self.upsert_agent_summary(agent);
        let active_agents = self
            .assigned_agents()
            .filter(|agent| agent.workspace_id.as_deref().is_none_or(|id| id == self.id))
            .filter(|agent| agent.status_category == WorkspaceStatusCategory::Active)
            .count();
        self.status_text = if active_agents == 1 {
            format!("{display_name} is running")
        } else {
            format!("{active_agents} active agents")
        };
        let previous_base_branch = self
            .git_details
            .as_ref()
            .and_then(|details| details.base_branch.clone());
        self.git_details = Some(GitDetails {
            branch: Some(launch.branch),
            worktree_path: Some(launch.worktree_path),
            base_branch: launch.base_branch.or(previous_base_branch),
            pr_number: None,
            pr_state: None,
            pr_url: None,
            pr_created_at: None,
            created_by_start_work: launch.created_by_start_work,
            created_at: now,
        });
        self.updated_at = now;
    }

    /// SPEC-2359 Phase W-14 (US-70 / FR-375): apply the Active identity of a
    /// newly started Work (the CLI `workspace create` / `ensure` paths).
    pub fn start_work(&mut self, start: WorkspaceStartUpdate, now: UtcTimestamp) {
        self.drop_foreign_git_details(&start.workspace_id, &[]);
        if self.id != start.workspace_id {
            self.progress_summary = None;
        }
        self.id = start.workspace_id;
        self.title = start.title;
        self.status_category = WorkspaceStatusCategory::Active;
        self.status_text = start
            .status_text
            .unwrap_or_else(|| "Workspace created".to_string());
        self.summary = start.summary;
        self.owner = start.owner;
        self.next_action = Some(start.next_action);
        self.updated_at = now;
    }

    /// SPEC-2359 Phase W-14 (US-70 / FR-375): point the projection at an
    /// existing Work item (the CLI `workspace join` / selection paths).
    pub fn apply_work_item(&mut self, item: &WorkItem, updated_at: UtcTimestamp) {
        self.drop_foreign_git_details(&item.id, &item.execution_containers);
        self.id = item.id.clone();
        self.title = item.title.clone();
        self.status_category = item.status_category;
        self.status_text = item
            .summary
            .clone()
            .or_else(|| item.intent.clone())
            .unwrap_or_else(|| "Workspace selected".to_string());
        self.summary = item.summary.clone().or_else(|| item.intent.clone());
        self.progress_summary = item.progress_summary.clone();
        self.owner = item.owner.clone();
        self.updated_at = updated_at;
    }

    /// The projection is shared per repository. Pointing it at another Work
    /// must not leave the previous Work's branch and PR behind, or a merge or
    /// cleanup of that branch closes the wrong Work.
    fn drop_foreign_git_details(
        &mut self,
        next_id: &str,
        next_containers: &[WorkspaceExecutionContainerRef],
    ) {
        if self.id == next_id {
            return;
        }
        let describes_next = self.git_details.as_ref().is_some_and(|details| {
            canonical_work_id(
                &self.project_root,
                details.branch.as_deref(),
                details.worktree_path.as_deref(),
            )
            .as_deref()
                == Some(next_id)
                || (details.branch.is_some()
                    && next_containers
                        .iter()
                        .any(|container| container.branch == details.branch))
        });
        if !describes_next {
            self.git_details = None;
        }
    }

    pub fn cleanup_candidate(
        &self,
        branch_has_live_agent: bool,
    ) -> Option<WorkspaceCleanupCandidate> {
        if branch_has_live_agent {
            return None;
        }
        let details = self.git_details.as_ref()?;
        if !details.created_by_start_work {
            return None;
        }
        let branch = details.branch.as_ref()?.trim();
        if !branch.starts_with("work/") {
            return None;
        }
        let reason = if details
            .pr_state
            .as_deref()
            .is_some_and(|state| state.eq_ignore_ascii_case("merged"))
        {
            WorkspaceCleanupReason::PrMerged
        } else if self.status_category == WorkspaceStatusCategory::Done {
            WorkspaceCleanupReason::WorkspaceDone
        } else {
            return None;
        };

        Some(WorkspaceCleanupCandidate {
            branch: branch.to_string(),
            worktree_path: details.worktree_path.clone(),
            reason,
            default_delete_remote: false,
            remote_delete_available: false,
        })
    }
}

fn stable_agent_key(agent: &WorkspaceAgentSummary) -> String {
    serde_json::to_string(agent).unwrap_or_default()
}

/// Partial update applied to a [`WorkspaceProjection`] (e.g. from
/// `workspace.update`); `None` fields keep their current values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceProjectionUpdate {
    pub title: Option<String>,
    pub status_category: Option<WorkspaceStatusCategory>,
    pub status_text: Option<String>,
    pub owner: Option<String>,
    pub next_action: Option<String>,
    pub summary: Option<String>,
    pub progress_summary: Option<String>,
    pub agent_session_id: Option<String>,
    pub agent_current_focus: Option<String>,
    pub agent_title_summary: Option<String>,
}

/// SPEC-2359 Phase W-14 (US-70 / FR-375): parameters for
/// [`WorkspaceProjection::apply_launch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceLaunchUpdate {
    /// Canonical work id; `None` keeps the current projection id.
    pub work_id: Option<String>,
    /// Resume title; `None` falls back to "Start Work".
    pub title: Option<String>,
    /// Resume summary; `None` keeps the current summary.
    pub summary: Option<String>,
    /// Owner label (resume owner or "Issue #N"); `None` keeps the current owner.
    pub owner: Option<String>,
    /// Next action; `None` falls back to "Check Board for latest updates".
    pub next_action: Option<String>,
    pub branch: String,
    pub worktree_path: PathBuf,
    /// Launch base branch; `None` falls back to the previous git details.
    pub base_branch: Option<String>,
    pub created_by_start_work: bool,
}

/// SPEC-2359 Phase W-14 (US-70 / FR-375): parameters for
/// [`WorkspaceProjection::start_work`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceStartUpdate {
    pub workspace_id: String,
    pub title: String,
    /// Display status; `None` falls back to "Workspace created".
    pub status_text: Option<String>,
    pub summary: Option<String>,
    pub owner: Option<String>,
    pub next_action: String,
}

/// One append-only journal record of a Workspace update, kept alongside the
/// projection so state changes remain auditable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceJournalEntry {
    pub id: String,
    pub project_root: PathBuf,
    pub title: Option<String>,
    pub status_category: Option<WorkspaceStatusCategory>,
    pub status_text: Option<String>,
    pub owner: Option<String>,
    pub next_action: Option<String>,
    pub summary: Option<String>,
    #[serde(default)]
    pub progress_summary: Option<String>,
    pub agent_session_id: Option<String>,
    pub agent_current_focus: Option<String>,
    pub agent_title_summary: Option<String>,
    pub updated_at: UtcTimestamp,
}

fn coordination_scope_for_entry(entry: &BoardEntry) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(owner) = entry.related_owners.first() {
        parts.push(owner.clone());
    }
    if let Some(topic) = entry.related_topics.first() {
        if !parts.iter().any(|part| part == topic) {
            parts.push(topic.clone());
        }
    }
    if parts.is_empty() {
        entry.origin_branch.clone()
    } else {
        Some(parts.join(" / "))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn effective_status_prioritizes_blocked_agents_over_active_projection() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.status_category = WorkspaceStatusCategory::Active;
        projection.status_text = "Still describing the current task".to_string();
        projection.agents.push(WorkspaceAgentSummary {
            session_id: "sess-1".to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Blocked,
            current_focus: None,
            title_summary: None,
            worktree_path: None,
            branch: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: UtcTimestamp::now(),
        });

        assert_eq!(
            projection.effective_status_category(),
            WorkspaceStatusCategory::Blocked
        );
        assert_eq!(
            projection.status_text, "Still describing the current task",
            "category derivation must not overwrite the display status text"
        );
    }

    #[test]
    fn effective_status_uses_active_agent_before_idle_projection() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.status_category = WorkspaceStatusCategory::Idle;
        projection.agents.push(WorkspaceAgentSummary {
            session_id: "sess-1".to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: None,
            title_summary: None,
            worktree_path: None,
            branch: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: UtcTimestamp::now(),
        });

        assert_eq!(
            projection.effective_status_category(),
            WorkspaceStatusCategory::Active
        );
    }

    #[test]
    fn cleanup_candidate_requires_done_or_merged_start_work_workspace_branch() {
        let created_at = "2026-05-07T02:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.status_category = WorkspaceStatusCategory::Done;
        projection.git_details = Some(GitDetails {
            branch: Some("work/20260507-0200".to_string()),
            worktree_path: Some(PathBuf::from("/repo/work/20260507-0200")),
            base_branch: Some("origin/main".to_string()),
            pr_number: Some(2525),
            pr_state: None,
            pr_url: None,
            pr_created_at: None,
            created_by_start_work: true,
            created_at,
        });

        let candidate = projection
            .cleanup_candidate(false)
            .expect("done Start Work workspace should be cleanable");

        assert_eq!(candidate.branch, "work/20260507-0200");
        assert_eq!(
            candidate.worktree_path.as_deref(),
            Some(Path::new("/repo/work/20260507-0200"))
        );
        assert_eq!(candidate.reason, WorkspaceCleanupReason::WorkspaceDone);
        assert!(!candidate.default_delete_remote);

        projection.status_category = WorkspaceStatusCategory::Active;
        projection
            .git_details
            .as_mut()
            .expect("git details")
            .pr_state = Some("merged".to_string());
        let merged = projection
            .cleanup_candidate(false)
            .expect("merged PR should trigger cleanup candidate");
        assert_eq!(merged.reason, WorkspaceCleanupReason::PrMerged);
    }

    #[test]
    fn cleanup_candidate_preserves_non_workspace_or_active_branches() {
        let created_at = "2026-05-07T02:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.status_category = WorkspaceStatusCategory::Done;
        projection.git_details = Some(GitDetails {
            branch: Some("feature/manual".to_string()),
            worktree_path: Some(PathBuf::from("/repo/feature/manual")),
            base_branch: Some("origin/main".to_string()),
            pr_number: None,
            pr_state: None,
            pr_url: None,
            pr_created_at: None,
            created_by_start_work: true,
            created_at,
        });
        assert_eq!(projection.cleanup_candidate(false), None);

        projection.git_details.as_mut().expect("git details").branch =
            Some("work/20260507-0200".to_string());
        assert_eq!(
            projection.cleanup_candidate(true),
            None,
            "live Agent sessions must suppress destructive cleanup prompts"
        );

        projection
            .git_details
            .as_mut()
            .expect("git details")
            .created_by_start_work = false;
        assert_eq!(projection.cleanup_candidate(false), None);
    }

    #[test]
    fn board_milestone_records_ref_id_and_copies_current_text() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let mut entry = BoardEntry::new(
            crate::coordination::AuthorKind::Agent,
            "codex",
            BoardEntryKind::Status,
            "Implementation reached verify",
            None,
            None,
            vec!["start-work".to_string()],
            vec!["SPEC-2359".to_string()],
        );
        entry.id = "board-entry-1".to_string();

        projection.record_board_milestone(&entry);
        entry.body = "Edited later".to_string();

        assert_eq!(projection.board_refs, vec!["board-entry-1".to_string()]);
        assert_eq!(projection.status_text, "Implementation reached verify");
        assert_eq!(projection.owner.as_deref(), Some("SPEC-2359"));
        assert!(!projection
            .board_refs
            .iter()
            .any(|value| value.contains("Implementation reached verify")));
    }

    #[test]
    fn board_milestone_updates_next_and_blocked_state_without_replay() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let mut next = BoardEntry::new(
            crate::coordination::AuthorKind::Agent,
            "codex",
            BoardEntryKind::Next,
            "Run frontend smoke",
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        next.id = "next-1".to_string();
        projection.record_board_milestone(&next);

        assert_eq!(
            projection.next_action.as_deref(),
            Some("Run frontend smoke")
        );
        assert_eq!(projection.status_category, WorkspaceStatusCategory::Active);

        let mut blocked = BoardEntry::new(
            crate::coordination::AuthorKind::Agent,
            "codex",
            BoardEntryKind::Blocked,
            "Waiting for release signing",
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        blocked.id = "blocked-1".to_string();
        projection.record_board_milestone(&blocked);

        assert_eq!(projection.status_category, WorkspaceStatusCategory::Blocked);
        assert_eq!(projection.status_text, "Waiting for release signing");
        assert_eq!(projection.next_action.as_deref(), Some("Resolve blocker"));
        assert_eq!(
            projection.board_refs,
            vec!["next-1".to_string(), "blocked-1".to_string()]
        );
    }

    #[test]
    fn board_milestone_restores_blocked_agent_to_active_on_progress() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(WorkspaceAgentSummary {
            session_id: "sess-1".to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: None,
            title_summary: None,
            worktree_path: None,
            branch: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: UtcTimestamp::now(),
        });
        let mut blocked = BoardEntry::new(
            crate::coordination::AuthorKind::Agent,
            "codex",
            BoardEntryKind::Blocked,
            "Waiting for credentials",
            None,
            None,
            Vec::new(),
            Vec::new(),
        )
        .with_origin_session_id("sess-1");
        blocked.id = "blocked-1".to_string();
        projection.record_board_milestone(&blocked);

        let mut status = BoardEntry::new(
            crate::coordination::AuthorKind::Agent,
            "codex",
            BoardEntryKind::Status,
            "Credentials are configured",
            None,
            None,
            Vec::new(),
            Vec::new(),
        )
        .with_origin_session_id("sess-1");
        status.id = "status-1".to_string();
        projection.record_board_milestone(&status);

        assert_eq!(
            projection.agents[0].status_category,
            WorkspaceStatusCategory::Active
        );
        assert_eq!(
            projection.agents[0].current_focus.as_deref(),
            Some("Credentials are configured")
        );
        assert_eq!(
            projection.effective_status_category(),
            WorkspaceStatusCategory::Active
        );
    }

    #[test]
    fn board_milestone_never_updates_agent_title_summary_from_board_entry() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(WorkspaceAgentSummary {
            session_id: "sess-1".to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: None,
            title_summary: None,
            worktree_path: None,
            branch: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: UtcTimestamp::now(),
        });
        let mut entry_value = serde_json::to_value(
            BoardEntry::new(
                crate::coordination::AuthorKind::Agent,
                "codex",
                BoardEntryKind::Status,
                "Implementing the title-summary contract across Board, Workspace, runtime, and frontend surfaces",
                None,
                None,
                Vec::new(),
                Vec::new(),
            )
            .with_origin_session_id("sess-1"),
        )
        .expect("entry json");
        entry_value["title_summary"] = serde_json::json!("Title summary contract");
        let entry: BoardEntry = serde_json::from_value(entry_value).expect("board entry");

        projection.record_board_milestone(&entry);
        let agent_json = serde_json::to_value(&projection.agents[0]).expect("agent json");

        assert_eq!(
            projection.agents[0].current_focus.as_deref(),
            Some(
                "Implementing the title-summary contract across Board, Workspace, runtime, and frontend surfaces"
            )
        );
        assert_eq!(
            agent_json.pointer("/title_summary"),
            None,
            "Board title_summary is legacy history metadata and must not update live agent purpose"
        );
    }

    #[test]
    fn board_milestone_next_keeps_blocked_agent_blocked() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(WorkspaceAgentSummary {
            session_id: "sess-1".to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: None,
            title_summary: None,
            worktree_path: None,
            branch: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: UtcTimestamp::now(),
        });
        let mut blocked = BoardEntry::new(
            crate::coordination::AuthorKind::Agent,
            "codex",
            BoardEntryKind::Blocked,
            "Waiting for credentials",
            None,
            None,
            Vec::new(),
            Vec::new(),
        )
        .with_origin_session_id("sess-1");
        blocked.id = "blocked-1".to_string();
        projection.record_board_milestone(&blocked);

        let mut next = BoardEntry::new(
            crate::coordination::AuthorKind::Agent,
            "codex",
            BoardEntryKind::Next,
            "Try a different credential source",
            None,
            None,
            Vec::new(),
            Vec::new(),
        )
        .with_origin_session_id("sess-1");
        next.id = "next-1".to_string();
        projection.record_board_milestone(&next);

        assert_eq!(
            projection.agents[0].status_category,
            WorkspaceStatusCategory::Blocked
        );
        assert_eq!(
            projection.effective_status_category(),
            WorkspaceStatusCategory::Blocked
        );
        assert_eq!(projection.status_text, "Waiting for credentials");
        assert_eq!(
            projection.next_action.as_deref(),
            Some("Try a different credential source")
        );
    }

    #[test]
    fn board_milestone_records_agent_coordination_kind_and_scope() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(WorkspaceAgentSummary {
            session_id: "sess-1".to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: None,
            title_summary: None,
            worktree_path: None,
            branch: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: UtcTimestamp::now(),
        });
        let mut handoff = BoardEntry::new(
            crate::coordination::AuthorKind::Agent,
            "codex",
            BoardEntryKind::Handoff,
            "Implementation complete; reviewer should check visual states",
            None,
            None,
            vec!["workspace-ux".to_string()],
            vec!["SPEC-2359".to_string()],
        )
        .with_origin_session_id("sess-1");
        handoff.id = "handoff-1".to_string();

        projection.record_board_milestone(&handoff);

        assert_eq!(
            projection.agents[0].last_board_entry_kind,
            Some(BoardEntryKind::Handoff)
        );
        assert_eq!(
            projection.agents[0].coordination_scope.as_deref(),
            Some("SPEC-2359 / workspace-ux")
        );
        assert_eq!(
            projection.agents[0].current_focus.as_deref(),
            Some("Implementation complete; reviewer should check visual states")
        );
    }

    #[test]
    fn latest_agent_for_session_equal_timestamp_is_vector_order_independent() {
        let updated_at = "2026-07-16T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut row_a = us70_agent(
            "duplicate-session",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        row_a.agent_id = "agent-a".to_string();
        row_a.display_name = "Agent A".to_string();
        row_a.current_focus = Some("Focus A".to_string());
        row_a.workspace_id = Some("work-a".to_string());
        row_a.updated_at = updated_at;

        let mut row_b = row_a.clone();
        row_b.agent_id = "agent-b".to_string();
        row_b.display_name = "Agent B".to_string();
        row_b.current_focus = Some("Focus B".to_string());
        row_b.workspace_id = Some("work-b".to_string());

        let mut ab = WorkspaceProjection::default_for_project("/repo");
        ab.agents = vec![row_a.clone(), row_b.clone()];
        let mut ba = WorkspaceProjection::default_for_project("/repo");
        ba.agents = vec![row_b, row_a];

        assert_eq!(
            ab.latest_agent_for_session("duplicate-session"),
            ba.latest_agent_for_session("duplicate-session"),
            "equal-time duplicate Session rows must use a stable row-content tie-break"
        );
    }

    #[test]
    fn old_board_milestone_does_not_rewind_latest_duplicate_session_row() {
        let replayed_at = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let work_a_at = "2026-07-15T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let work_b_at = "2026-07-15T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkspaceProjection::default_for_project("/repo");

        let mut work_a = us70_agent(
            "duplicate-session",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        work_a.workspace_id = Some("work-a".to_string());
        work_a.current_focus = Some("Work A".to_string());
        work_a.updated_at = work_a_at;

        let mut work_b = work_a.clone();
        work_b.workspace_id = Some("work-b".to_string());
        work_b.current_focus = Some("Work B".to_string());
        work_b.updated_at = work_b_at;
        projection.agents = vec![work_a, work_b];
        projection.owner = Some("work-b-owner".to_string());
        projection.status_category = WorkspaceStatusCategory::Blocked;
        projection.status_text = "Work B status".to_string();
        projection.summary = Some("Work B summary".to_string());
        projection.updated_at = work_b_at;

        let mut replayed = BoardEntry::new(
            crate::coordination::AuthorKind::Agent,
            "codex",
            BoardEntryKind::Status,
            "Old Board status",
            None,
            None,
            Vec::new(),
            vec!["work-a-owner".to_string()],
        )
        .with_origin_session_id("duplicate-session");
        replayed.updated_at = replayed_at;

        projection.record_board_milestone(&replayed);

        assert_eq!(projection.agents[1].updated_at, work_b_at);
        assert_eq!(
            projection
                .latest_agent_for_session("duplicate-session")
                .and_then(|agent| agent.workspace_id.as_deref()),
            Some("work-b")
        );
        assert_eq!(projection.owner.as_deref(), Some("work-b-owner"));
        assert_eq!(projection.status_category, WorkspaceStatusCategory::Blocked);
        assert_eq!(projection.status_text, "Work B status");
        assert_eq!(projection.summary.as_deref(), Some("Work B summary"));
        assert_eq!(projection.updated_at, work_b_at);
        assert!(projection.board_refs.iter().any(|id| id == &replayed.id));
    }

    #[test]
    fn apply_update_upserts_minimal_agent_when_session_id_not_present() {
        // SPEC-2359 Phase U-6 (real root cause fix): `workspace.update` with
        // `params.agent_session` and `params.title_summary` must not silently
        // drop the update when the session is not yet in `projection.agents[]`. The
        // OLD installed gwtd lacks the SessionStart hook registration path
        // (Phase U-3) so `apply_update` is the only point where this CLI
        // path can guarantee the agent is registered.
        let updated_at = "2026-05-15T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        assert!(projection.agents.is_empty());

        let journal = projection.apply_update(
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: None,
                progress_summary: None,
                agent_session_id: Some("session-new".to_string()),
                agent_current_focus: Some("focus".to_string()),
                agent_title_summary: Some("title from upsert".to_string()),
            },
            updated_at,
        );

        assert_eq!(projection.agents.len(), 1, "upsert must add the agent");
        let agent = &projection.agents[0];
        assert_eq!(agent.session_id, "session-new");
        assert_eq!(agent.title_summary.as_deref(), Some("title from upsert"));
        assert_eq!(agent.current_focus.as_deref(), Some("focus"));
        assert!(agent.is_unassigned());
        assert_eq!(agent.updated_at, updated_at);
        // Journal entry should still carry the requested fields.
        assert_eq!(journal.agent_session_id.as_deref(), Some("session-new"));
        assert_eq!(
            journal.agent_title_summary.as_deref(),
            Some("title from upsert"),
        );
        assert_eq!(journal.agent_current_focus.as_deref(), Some("focus"));
    }

    #[test]
    fn apply_update_preserves_existing_agent_when_session_id_matches() {
        // Upsert MUST NOT clobber pre-existing agent fields when the
        // session already exists in projection.agents (launch flow already
        // registered it with richer state). Only title_summary /
        // current_focus from the update should change.
        let updated_at = "2026-05-15T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(WorkspaceAgentSummary {
            session_id: "session-launched".to_string(),
            window_id: Some("tab-1::agent-1".to_string()),
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: Some("old focus".to_string()),
            title_summary: Some("old title".to_string()),
            worktree_path: Some(std::path::PathBuf::from("/repo")),
            branch: Some("work/x".to_string()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: Some("ws-1".to_string()),
            updated_at,
        });

        projection.apply_update(
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: None,
                progress_summary: None,
                agent_session_id: Some("session-launched".to_string()),
                agent_current_focus: None,
                agent_title_summary: Some("new title".to_string()),
            },
            updated_at,
        );

        assert_eq!(projection.agents.len(), 1, "must not duplicate");
        let agent = &projection.agents[0];
        // title_summary updated
        assert_eq!(agent.title_summary.as_deref(), Some("new title"));
        // everything else preserved
        assert_eq!(agent.window_id.as_deref(), Some("tab-1::agent-1"));
        assert_eq!(agent.agent_id, "codex");
        assert_eq!(agent.display_name, "Codex");
        assert_eq!(agent.current_focus.as_deref(), Some("old focus"));
        assert_eq!(
            agent.worktree_path.as_deref(),
            Some(std::path::Path::new("/repo"))
        );
        assert_eq!(agent.branch.as_deref(), Some("work/x"));
        assert_eq!(agent.workspace_id.as_deref(), Some("ws-1"));
        assert!(agent.is_assigned());
    }

    #[test]
    fn apply_update_targets_latest_duplicate_session_row() {
        let old_at = "2026-07-15T08:00:00Z".parse::<UtcTimestamp>().unwrap();
        let current_at = "2026-07-15T09:00:00Z".parse::<UtcTimestamp>().unwrap();
        let update_at = "2026-07-15T10:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let mut stale = WorkspaceAgentSummary {
            session_id: "session-duplicate".to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: Some("stale focus".to_string()),
            title_summary: None,
            worktree_path: None,
            branch: Some("feature/stale".to_string()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
            workspace_id: None,
            updated_at: old_at,
        };
        let mut current = stale.clone();
        current.current_focus = Some("current focus".to_string());
        current.branch = Some("feature/current".to_string());
        current.affiliation_status = WorkspaceAgentAffiliationStatus::Assigned;
        current.workspace_id = Some("work-current".to_string());
        current.updated_at = current_at;
        projection.agents.append(&mut vec![stale.clone(), current]);

        projection.apply_update(
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: None,
                progress_summary: None,
                agent_session_id: Some("session-duplicate".to_string()),
                agent_current_focus: Some("new focus".to_string()),
                agent_title_summary: None,
            },
            update_at,
        );

        stale = projection.agents[0].clone();
        assert_eq!(stale.current_focus.as_deref(), Some("stale focus"));
        assert_eq!(stale.updated_at, old_at);
        let current = &projection.agents[1];
        assert_eq!(current.current_focus.as_deref(), Some("new focus"));
        assert_eq!(current.updated_at, update_at);
        assert!(current.is_assigned());
        assert_eq!(current.workspace_id.as_deref(), Some("work-current"));
    }

    #[test]
    fn apply_update_upsert_records_journal_entry_with_same_shape() {
        // Journal entries from the upsert path must have the same shape as
        // entries from the pre-existing-agent path so downstream consumers
        // (UI, broadcasts) cannot tell them apart.
        let updated_at = "2026-05-15T12:00:00Z".parse::<UtcTimestamp>().unwrap();
        let mut projection = WorkspaceProjection::default_for_project("/repo");

        let journal = projection.apply_update(
            WorkspaceProjectionUpdate {
                title: None,
                status_category: None,
                status_text: None,
                owner: None,
                next_action: None,
                summary: None,
                progress_summary: None,
                agent_session_id: Some("session-stub".to_string()),
                agent_current_focus: None,
                agent_title_summary: Some("stub title".to_string()),
            },
            updated_at,
        );

        assert!(!journal.id.is_empty());
        assert_eq!(journal.project_root, projection.project_root);
        assert_eq!(journal.agent_session_id.as_deref(), Some("session-stub"));
        assert_eq!(journal.agent_title_summary.as_deref(), Some("stub title"));
        assert_eq!(journal.agent_current_focus, None);
        assert_eq!(journal.updated_at, updated_at);
    }

    #[test]
    fn unassigned_agent_is_not_effective_active_workspace_status() {
        let mut projection = WorkspaceProjection::default_for_project("/tmp/repo");
        projection.register_unassigned_agent(WorkspaceAgentSummary {
            session_id: "session-unassigned".to_string(),
            window_id: Some("tab-1:agent-1".to_string()),
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: None,
            title_summary: None,
            worktree_path: None,
            branch: Some("work/20260511-0100".to_string()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Unassigned,
            workspace_id: None,
            updated_at: UtcTimestamp::now(),
        });

        assert_eq!(projection.unassigned_agents().count(), 1);
        assert_eq!(
            projection.effective_status_category(),
            WorkspaceStatusCategory::Unknown,
            "Unassigned Agents must not make a Workspace active"
        );
    }

    #[test]
    fn stopped_agent_is_removed_from_current_projection_without_losing_summary() {
        let now = UtcTimestamp::now();
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.status_category = WorkspaceStatusCategory::Active;
        projection.status_text = "Codex is running".to_string();
        projection.next_action = Some("Review output".to_string());
        projection.summary = Some("Keep this user-facing work summary.".to_string());
        projection.agents.push(WorkspaceAgentSummary {
            session_id: "session-1".to_string(),
            window_id: Some("tab-1::agent-1".to_string()),
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: Some("Investigating".to_string()),
            title_summary: None,
            worktree_path: None,
            branch: Some("work/20260506-1652".to_string()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: now,
        });

        assert!(projection.remove_agent_session("session-1", Some("tab-1::agent-1"), now));

        assert!(projection.agents.is_empty());
        assert_eq!(projection.status_category, WorkspaceStatusCategory::Idle);
        assert_eq!(projection.status_text, "No active work");
        assert_eq!(projection.next_action, None);
        assert_eq!(
            projection.summary.as_deref(),
            Some("Keep this user-facing work summary.")
        );
    }

    #[test]
    fn stopped_window_cleanup_preserves_same_session_replacement() {
        let now = UtcTimestamp::now();
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let mut old = us70_agent(
            "session-1",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        old.window_id = Some("tab-1::agent-old".to_string());
        let mut live = old.clone();
        live.window_id = Some("tab-1::agent-live".to_string());
        live.updated_at += time::Duration::seconds(1);
        projection.agents.extend([old, live]);

        assert!(projection.remove_agent_session("session-1", Some("tab-1::agent-old"), now));

        assert_eq!(projection.agents.len(), 1);
        assert_eq!(
            projection.agents[0].window_id.as_deref(),
            Some("tab-1::agent-live")
        );
        assert_eq!(
            projection.effective_status_category(),
            WorkspaceStatusCategory::Active
        );
    }

    #[test]
    fn stopped_window_cleanup_preserves_new_session_in_reused_window() {
        let now = UtcTimestamp::now();
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let mut old = us70_agent(
            "session-old",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        old.window_id = Some("tab-1::agent-reused".to_string());
        let mut live = old.clone();
        live.session_id = "session-live".to_string();
        live.updated_at += time::Duration::seconds(1);
        projection.agents.extend([old, live]);

        assert!(projection.remove_agent_session("session-old", Some("tab-1::agent-reused"), now));

        assert_eq!(projection.agents.len(), 1);
        assert_eq!(projection.agents[0].session_id, "session-live");
        assert_eq!(
            projection.effective_status_category(),
            WorkspaceStatusCategory::Active
        );
    }

    fn us70_agent(
        session_id: &str,
        status_category: WorkspaceStatusCategory,
        affiliation_status: WorkspaceAgentAffiliationStatus,
    ) -> WorkspaceAgentSummary {
        WorkspaceAgentSummary {
            session_id: session_id.to_string(),
            window_id: None,
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category,
            current_focus: None,
            title_summary: None,
            worktree_path: None,
            branch: None,
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status,
            workspace_id: None,
            updated_at: UtcTimestamp::from_unix_seconds(1_000).unwrap(),
        }
    }

    #[test]
    fn upsert_agent_summary_preserves_blocked_status_and_merges_fields() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let mut blocked = us70_agent(
            "sess-1",
            WorkspaceStatusCategory::Blocked,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        blocked.current_focus = Some("blocked focus".to_string());
        projection.agents.push(blocked);

        let mut incoming = us70_agent(
            "sess-1",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        incoming.display_name = "Codex 2".to_string();
        incoming.updated_at = UtcTimestamp::from_unix_seconds(2_000).unwrap();
        projection.upsert_agent_summary(incoming);

        let agent = &projection.agents[0];
        assert_eq!(
            agent.status_category,
            WorkspaceStatusCategory::Blocked,
            "Blocked must not be overwritten by a non-Blocked upsert"
        );
        assert_eq!(agent.display_name, "Codex 2");
        assert_eq!(
            agent.current_focus.as_deref(),
            Some("blocked focus"),
            "a None incoming focus must not clear the stored focus"
        );
        assert_eq!(
            agent.updated_at,
            UtcTimestamp::from_unix_seconds(2_000).unwrap()
        );
    }

    #[test]
    fn upsert_agent_summary_inserts_new_sessions_and_never_rewinds_updated_at() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let mut first = us70_agent(
            "sess-1",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        first.updated_at = UtcTimestamp::from_unix_seconds(2_000).unwrap();
        projection.upsert_agent_summary(first);
        assert_eq!(projection.agents.len(), 1);

        let mut stale = us70_agent(
            "sess-1",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        stale.updated_at = UtcTimestamp::from_unix_seconds(500).unwrap();
        projection.upsert_agent_summary(stale);
        assert_eq!(
            projection.agents[0].updated_at,
            UtcTimestamp::from_unix_seconds(2_000).unwrap(),
            "an older upsert must not rewind updated_at"
        );
    }

    #[test]
    fn retain_live_agents_transitions_to_idle_when_no_assigned_agent_remains() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.status_category = WorkspaceStatusCategory::Active;
        projection.status_text = "Codex is running".to_string();
        projection.next_action = Some("Keep going".to_string());
        projection.agents.push(us70_agent(
            "dead",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        ));

        let now = UtcTimestamp::from_unix_seconds(3_000).unwrap();
        projection.retain_live_agents(["live-other"], now);

        assert!(projection.agents.is_empty());
        assert_eq!(projection.status_category, WorkspaceStatusCategory::Idle);
        assert_eq!(projection.status_text, "No active work");
        assert_eq!(projection.next_action, None);
        assert_eq!(projection.updated_at, now);
    }

    fn shell_work(session_id: &str) -> WorkspaceAgentSummary {
        let mut shell = us70_agent(
            session_id,
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        shell.agent_id = SHELL_WORK_AGENT_ID.to_string();
        shell.display_name = "Shell".to_string();
        shell
    }

    #[test]
    fn retain_live_works_keeps_shell_by_live_window_and_drops_dead_agent() {
        // SPEC-2359 US-80 / FR-429: launching an agent saves the projection with
        // the live agent-session set, which never contains Shell window ids. A
        // Shell Work must survive that retain while its window is still live,
        // even though a since-stopped agent in another worktree is pruned.
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(shell_work("tab-1:shell-3"));
        projection.agents.push(us70_agent(
            "dead-agent",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        ));

        let now = UtcTimestamp::from_unix_seconds(4_000).unwrap();
        projection.retain_live_works(["live-other"], ["tab-1:shell-3"], now);

        assert_eq!(projection.agents.len(), 1);
        assert!(projection.agents[0].is_shell_work());
        assert_eq!(projection.agents[0].session_id, "tab-1:shell-3");
    }

    #[test]
    fn retain_live_agents_keep_shells_prunes_dead_agent_but_keeps_shell() {
        // SPEC-2359 US-80 / FR-429: an agent launch in another worktree saves
        // the projection knowing only live agent sessions. It must drop the
        // since-stopped agent yet keep the running Shell Work untouched.
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(shell_work("tab-1:shell-3"));
        projection.agents.push(us70_agent(
            "dead-agent",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        ));
        projection.agents.push(us70_agent(
            "live-agent",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        ));

        let now = UtcTimestamp::from_unix_seconds(5_000).unwrap();
        projection.retain_live_agents_keep_shells(["live-agent"], now);

        assert_eq!(projection.agents.len(), 2);
        assert!(projection.agents.iter().any(|a| a.is_shell_work()));
        assert!(projection
            .agents
            .iter()
            .any(|a| a.session_id == "live-agent"));
        assert!(!projection
            .agents
            .iter()
            .any(|a| a.session_id == "dead-agent"));
    }

    #[test]
    fn reconcile_shell_status_active_when_live_idle_when_not() {
        // SPEC-2359 US-80 / FR-428: a live shell window stays Active; a shell
        // whose PTY is gone (restart or exit) drops out of the Active lane.
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(shell_work("tab-1:shell-live"));
        projection.agents.push(shell_work("tab-1:shell-dead"));
        projection.agents.push(us70_agent(
            "agent-1",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        ));

        let now = UtcTimestamp::from_unix_seconds(6_000).unwrap();
        projection.reconcile_shell_status(|id| id == "tab-1:shell-live", now);

        let live = projection
            .agents
            .iter()
            .find(|a| a.session_id == "tab-1:shell-live")
            .unwrap();
        let dead = projection
            .agents
            .iter()
            .find(|a| a.session_id == "tab-1:shell-dead")
            .unwrap();
        let agent = projection
            .agents
            .iter()
            .find(|a| a.session_id == "agent-1")
            .unwrap();
        assert_eq!(live.status_category, WorkspaceStatusCategory::Active);
        assert_eq!(dead.status_category, WorkspaceStatusCategory::Idle);
        assert_eq!(
            agent.status_category,
            WorkspaceStatusCategory::Active,
            "agent rows are untouched by shell reconciliation"
        );
    }

    #[test]
    fn retain_live_works_drops_shell_when_window_not_live() {
        // A Shell Work whose window is gone (e.g. after the PTY exited) is
        // pruned just like a dead agent.
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(shell_work("tab-1:shell-9"));

        let now = UtcTimestamp::from_unix_seconds(4_000).unwrap();
        projection.retain_live_works(["some-agent"], std::iter::empty(), now);

        assert!(projection.agents.is_empty());
    }

    #[test]
    fn retain_live_agents_keeps_active_state_while_assigned_agent_lives() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let before = projection.updated_at;
        projection.status_category = WorkspaceStatusCategory::Active;
        projection.status_text = "Codex is running".to_string();
        projection.agents.push(us70_agent(
            "live",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        ));

        projection.retain_live_agents(["live"], UtcTimestamp::from_unix_seconds(3_000).unwrap());

        assert_eq!(projection.agents.len(), 1);
        assert_eq!(projection.status_category, WorkspaceStatusCategory::Active);
        assert_eq!(projection.status_text, "Codex is running");
        assert_eq!(
            projection.updated_at, before,
            "a live projection must not be touched by retain"
        );
    }

    #[test]
    fn assign_agent_marks_assigned_active_and_merges_identity() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.agents.push(us70_agent(
            "sess-1",
            WorkspaceStatusCategory::Idle,
            WorkspaceAgentAffiliationStatus::Unassigned,
        ));

        let now = UtcTimestamp::from_unix_seconds(4_000).unwrap();
        assert!(projection.assign_agent(
            "sess-1",
            "work-abc",
            Some("focus".to_string()),
            None,
            now
        ));
        let agent = &projection.agents[0];
        assert!(agent.is_assigned());
        assert_eq!(agent.workspace_id.as_deref(), Some("work-abc"));
        assert_eq!(agent.status_category, WorkspaceStatusCategory::Active);
        assert_eq!(agent.current_focus.as_deref(), Some("focus"));
        assert_eq!(
            agent.title_summary, None,
            "a None title_summary must not overwrite"
        );
        assert_eq!(agent.updated_at, now);

        assert!(
            !projection.assign_agent("unknown", "work-abc", None, None, now),
            "assigning an unknown session must report false"
        );
    }

    #[test]
    fn apply_launch_composes_active_projection_with_defaults() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.git_details = Some(GitDetails {
            branch: Some("work/old".to_string()),
            worktree_path: None,
            base_branch: Some("origin/develop".to_string()),
            pr_number: None,
            pr_state: None,
            pr_url: None,
            pr_created_at: None,
            created_by_start_work: false,
            created_at: UtcTimestamp::from_unix_seconds(10).unwrap(),
        });

        let agent = us70_agent(
            "sess-1",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Unassigned,
        );
        let now = UtcTimestamp::from_unix_seconds(5_000).unwrap();
        projection.apply_launch(
            WorkspaceLaunchUpdate {
                work_id: Some("work-foo-12345678".to_string()),
                title: None,
                summary: None,
                owner: Some("Issue #42".to_string()),
                next_action: None,
                branch: "work/foo".to_string(),
                worktree_path: PathBuf::from("/wt"),
                base_branch: None,
                created_by_start_work: true,
            },
            agent,
            now,
        );

        assert_eq!(projection.id, "work-foo-12345678");
        assert_eq!(projection.title, "Start Work");
        assert_eq!(projection.status_category, WorkspaceStatusCategory::Active);
        assert_eq!(
            projection.next_action.as_deref(),
            Some("Check Board for latest updates")
        );
        assert_eq!(projection.owner.as_deref(), Some("Issue #42"));
        assert_eq!(projection.status_text, "Codex is running");
        let details = projection.git_details.as_ref().expect("git details");
        assert_eq!(details.branch.as_deref(), Some("work/foo"));
        assert_eq!(details.worktree_path.as_deref(), Some(Path::new("/wt")));
        assert_eq!(
            details.base_branch.as_deref(),
            Some("origin/develop"),
            "base branch must fall back to the previous git details"
        );
        assert!(details.created_by_start_work);
        let stored = &projection.agents[0];
        assert!(stored.is_assigned());
        assert_eq!(stored.workspace_id.as_deref(), Some("work-foo-12345678"));
        assert_eq!(projection.updated_at, now);
    }

    #[test]
    fn apply_launch_reports_multiple_active_agents() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let mut resident = us70_agent(
            "sess-0",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        resident.workspace_id = Some("work-foo-12345678".to_string());
        projection.agents.push(resident);

        let agent = us70_agent(
            "sess-1",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Unassigned,
        );
        projection.apply_launch(
            WorkspaceLaunchUpdate {
                work_id: Some("work-foo-12345678".to_string()),
                title: Some("Resume Work".to_string()),
                summary: Some("resume summary".to_string()),
                owner: None,
                next_action: Some("Pick up review".to_string()),
                branch: "work/foo".to_string(),
                worktree_path: PathBuf::from("/wt"),
                base_branch: Some("origin/main".to_string()),
                created_by_start_work: false,
            },
            agent,
            UtcTimestamp::from_unix_seconds(6_000).unwrap(),
        );

        assert_eq!(projection.title, "Resume Work");
        assert_eq!(projection.summary.as_deref(), Some("resume summary"));
        assert_eq!(projection.next_action.as_deref(), Some("Pick up review"));
        assert_eq!(projection.status_text, "2 active agents");
        assert_eq!(
            projection
                .git_details
                .as_ref()
                .and_then(|details| details.base_branch.as_deref()),
            Some("origin/main")
        );
    }

    #[test]
    fn start_work_applies_active_identity_with_defaults() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let now = UtcTimestamp::from_unix_seconds(7_000).unwrap();
        projection.start_work(
            WorkspaceStartUpdate {
                workspace_id: "workspace-1".to_string(),
                title: "New Work".to_string(),
                status_text: None,
                summary: Some("focus text".to_string()),
                owner: Some("SPEC-1".to_string()),
                next_action: "Coordinate on Board before implementation".to_string(),
            },
            now,
        );

        assert_eq!(projection.id, "workspace-1");
        assert_eq!(projection.title, "New Work");
        assert_eq!(projection.status_category, WorkspaceStatusCategory::Active);
        assert_eq!(projection.status_text, "Workspace created");
        assert_eq!(projection.summary.as_deref(), Some("focus text"));
        assert_eq!(projection.owner.as_deref(), Some("SPEC-1"));
        assert_eq!(
            projection.next_action.as_deref(),
            Some("Coordinate on Board before implementation")
        );
        assert_eq!(projection.updated_at, now);
    }

    #[test]
    fn apply_work_item_copies_status_fields() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        let now = UtcTimestamp::from_unix_seconds(8_000).unwrap();
        let item = WorkItem {
            id: "item-1".to_string(),
            title: "Item Title".to_string(),
            intent: Some("intent text".to_string()),
            summary: None,
            progress_summary: None,
            status_category: WorkspaceStatusCategory::Blocked,
            owner: Some("Issue #7".to_string()),
            created_at: now,
            updated_at: now,
            completed_at: None,
            agents: Vec::new(),
            execution_containers: Vec::new(),
            board_refs: Vec::new(),
            related_work_item_ids: Vec::new(),
            events: Vec::new(),
            legacy_metadata_snapshot: None,
            legacy_metadata_authoritative: false,
            legacy_metadata_snapshot_at: None,
            duplicate_event_containers: Default::default(),
            discarded: false,
            discarded_at: None,
        };

        projection.apply_work_item(&item, now);

        assert_eq!(projection.id, "item-1");
        assert_eq!(projection.title, "Item Title");
        assert_eq!(projection.status_category, WorkspaceStatusCategory::Blocked);
        assert_eq!(projection.status_text, "intent text");
        assert_eq!(projection.summary.as_deref(), Some("intent text"));
        assert_eq!(projection.owner.as_deref(), Some("Issue #7"));
        assert_eq!(projection.updated_at, now);
    }

    #[test]
    fn reset_idle_identity_clears_identity_and_transitions_to_idle() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.status_category = WorkspaceStatusCategory::Active;
        projection.status_text = "Codex is running".to_string();
        projection.summary = Some("summary".to_string());
        projection.owner = Some("owner".to_string());
        projection.next_action = Some("next".to_string());
        projection.board_refs.push("board-1".to_string());

        let now = UtcTimestamp::from_unix_seconds(9_000).unwrap();
        projection.reset_idle_identity("My Repo", now);

        assert_eq!(projection.title, "My Repo Work");
        assert_eq!(projection.status_category, WorkspaceStatusCategory::Idle);
        assert_eq!(projection.status_text, "No active work");
        assert_eq!(projection.summary, None);
        assert_eq!(projection.owner, None);
        assert_eq!(projection.next_action, None);
        assert_eq!(projection.git_details, None);
        assert!(projection.board_refs.is_empty());
        assert_eq!(projection.updated_at, now);

        projection.reset_idle_identity("  ", now);
        assert_eq!(
            projection.title, "Project Work",
            "a blank tab title must fall back to Project Work"
        );
    }

    #[test]
    fn clear_git_details_to_idle_clears_details_and_transitions() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.status_category = WorkspaceStatusCategory::Active;
        projection.status_text = "Codex is running".to_string();
        projection.next_action = Some("next".to_string());
        projection.git_details = Some(GitDetails {
            branch: Some("work/foo".to_string()),
            worktree_path: None,
            base_branch: None,
            pr_number: None,
            pr_state: None,
            pr_url: None,
            pr_created_at: None,
            created_by_start_work: false,
            created_at: UtcTimestamp::from_unix_seconds(10).unwrap(),
        });

        let now = UtcTimestamp::from_unix_seconds(10_000).unwrap();
        projection.clear_git_details_to_idle(now);

        assert_eq!(projection.git_details, None);
        assert_eq!(projection.status_category, WorkspaceStatusCategory::Idle);
        assert_eq!(projection.status_text, "No active work");
        assert_eq!(projection.next_action, None);
        assert_eq!(projection.updated_at, now);
    }

    #[test]
    fn has_current_agents_requires_assigned_active_or_blocked() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        assert!(!projection.has_current_agents());

        projection.agents.push(us70_agent(
            "unassigned",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Unassigned,
        ));
        assert!(
            !projection.has_current_agents(),
            "unassigned agents must not count"
        );

        projection.agents.push(us70_agent(
            "idle",
            WorkspaceStatusCategory::Idle,
            WorkspaceAgentAffiliationStatus::Assigned,
        ));
        assert!(
            !projection.has_current_agents(),
            "assigned idle agents must not count"
        );

        projection.agents.push(us70_agent(
            "blocked",
            WorkspaceStatusCategory::Blocked,
            WorkspaceAgentAffiliationStatus::Assigned,
        ));
        assert!(projection.has_current_agents());
    }

    #[test]
    fn duplicate_session_derived_state_uses_only_latest_row() {
        let older = UtcTimestamp::from_unix_seconds(10_000).unwrap();
        let newer = UtcTimestamp::from_unix_seconds(20_000).unwrap();
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.status_category = WorkspaceStatusCategory::Idle;

        let mut stale = us70_agent(
            "duplicate-session",
            WorkspaceStatusCategory::Blocked,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        stale.workspace_id = Some("work-stale".to_string());
        stale.updated_at = older;

        let mut current = us70_agent(
            "duplicate-session",
            WorkspaceStatusCategory::Idle,
            WorkspaceAgentAffiliationStatus::Unassigned,
        );
        current.updated_at = newer;
        projection.agents = vec![stale, current];

        assert_eq!(projection.assigned_agents().count(), 0);
        assert_eq!(projection.unassigned_agents().count(), 1);
        assert!(!projection.has_current_agents());
        assert_eq!(
            projection.effective_status_category(),
            WorkspaceStatusCategory::Idle
        );
    }

    // #3065: a launch that re-points the shared projection at a DIFFERENT
    // work item must not inherit the previous work's identity (owner /
    // summary / next_action). Session assignments remain repository-wide.
    #[test]
    fn apply_launch_does_not_inherit_identity_across_work_items() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.id = "work-old-11111111".to_string();
        projection.owner = Some("SPEC-2359".to_string());
        projection.summary = Some("old summary".to_string());
        projection.progress_summary = Some("old progress".to_string());
        projection.next_action = Some("old next action".to_string());
        let mut resident = us70_agent(
            "sess-old",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Assigned,
        );
        resident.workspace_id = Some("work-old-11111111".to_string());
        projection.agents.push(resident);

        let agent = us70_agent(
            "sess-new",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Unassigned,
        );
        projection.apply_launch(
            WorkspaceLaunchUpdate {
                work_id: Some("work-new-22222222".to_string()),
                title: None,
                summary: None,
                owner: None,
                next_action: None,
                branch: "work/new".to_string(),
                worktree_path: PathBuf::from("/wt-new"),
                base_branch: None,
                created_by_start_work: false,
            },
            agent,
            UtcTimestamp::from_unix_seconds(8_000).unwrap(),
        );

        assert_eq!(projection.id, "work-new-22222222");
        assert_eq!(
            projection.owner, None,
            "owner must not leak across work items"
        );
        assert_eq!(
            projection.summary, None,
            "summary must not leak across work items"
        );
        assert_eq!(
            projection.progress_summary, None,
            "progress must not leak across work items"
        );
        assert_eq!(
            projection.next_action.as_deref(),
            Some("Check Board for latest updates"),
            "next action falls back to the default, not the previous work's"
        );
        assert_eq!(
            projection
                .latest_agent_for_session("sess-old")
                .and_then(|agent| agent.workspace_id.as_deref()),
            Some("work-old-11111111"),
            "launching another Work must preserve the existing Session's authority"
        );
        assert_eq!(projection.status_text, "Codex is running");
    }

    // The agents of the other Works go on reporting after a launch.
    #[test]
    fn what_another_works_agent_reports_stays_out_of_this_one() {
        let now = UtcTimestamp::from_unix_seconds(8_040).unwrap();
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.id = "work-new-22222222".to_string();
        for (session, work) in [
            ("sess-new", "work-new-22222222"),
            ("sess-old", "work-old-11111111"),
        ] {
            let mut agent = us70_agent(
                session,
                WorkspaceStatusCategory::Active,
                WorkspaceAgentAffiliationStatus::Assigned,
            );
            agent.workspace_id = Some(work.to_string());
            projection.agents.push(agent);
        }
        let report = |session: &str, words: &str| WorkspaceProjectionUpdate {
            title: Some(words.to_string()),
            status_category: None,
            status_text: None,
            owner: None,
            next_action: Some(words.to_string()),
            summary: None,
            progress_summary: Some(words.to_string()),
            agent_session_id: Some(session.to_string()),
            agent_current_focus: Some(words.to_string()),
            agent_title_summary: None,
        };
        projection.apply_update(report("sess-new", "mine"), now);
        let entry = projection.apply_update(report("sess-old", "theirs"), now);
        assert_eq!(projection.title, "mine");
        assert_eq!(projection.progress_summary.as_deref(), Some("mine"));
        assert_eq!(projection.next_action.as_deref(), Some("mine"));
        assert_eq!(entry.progress_summary.as_deref(), Some("theirs"));
        assert_eq!(
            projection
                .latest_agent_for_session("sess-old")
                .and_then(|agent| agent.current_focus.as_deref()),
            Some("theirs"),
            "it stands on that agent alone"
        );
    }

    // The branch and PR of the previous Work must not survive a switch to
    // another Work, whichever way the switch is made.
    #[test]
    fn switching_work_does_not_keep_the_previous_works_git_details() {
        let now = UtcTimestamp::from_unix_seconds(8_050).unwrap();
        let on_work_a = || {
            let mut projection = WorkspaceProjection::default_for_project("/repo");
            projection.apply_launch(
                WorkspaceLaunchUpdate {
                    work_id: Some("work-a-11111111".to_string()),
                    title: None,
                    summary: None,
                    owner: None,
                    next_action: None,
                    branch: "work/a".to_string(),
                    worktree_path: PathBuf::from("/wt-a"),
                    base_branch: None,
                    created_by_start_work: true,
                },
                us70_agent(
                    "sess-a",
                    WorkspaceStatusCategory::Active,
                    WorkspaceAgentAffiliationStatus::Unassigned,
                ),
                now,
            );
            projection
        };
        let start = |workspace_id: &str| WorkspaceStartUpdate {
            workspace_id: workspace_id.to_string(),
            title: "Next".to_string(),
            status_text: None,
            summary: None,
            owner: None,
            next_action: "Continue".to_string(),
        };

        let mut created = on_work_a();
        created.start_work(start("work-b-22222222"), now);
        assert_eq!(created.git_details, None);

        let mut works = WorkItemsProjection::empty(now);
        for (id, branch) in [
            ("work-b-22222222", "work/b"),
            ("work-successor-a", "work/a"),
        ] {
            let mut event = WorkEvent::new(WorkEventKind::Start, id, now);
            event.execution_container = Some(WorkspaceExecutionContainerRef {
                branch: Some(branch.to_string()),
                worktree_path: None,
                pr_number: None,
                pr_url: None,
                pr_state: None,
            });
            works.apply_event(event);
        }
        let item = |id: &str| works.work_items.iter().find(|item| item.id == id).unwrap();
        let mut joined = on_work_a();
        joined.apply_work_item(item("work-b-22222222"), now);
        assert_eq!(joined.git_details, None);

        let mut same_branch = on_work_a();
        same_branch.apply_work_item(item("work-successor-a"), now);
        assert!(same_branch.git_details.is_some());
        let mut same_work = on_work_a();
        same_work.start_work(start("work-a-11111111"), now);
        assert!(same_work.git_details.is_some());
    }

    // #3065: resuming the SAME work item keeps the inherited identity —
    // the boundary only applies across different work ids.
    #[test]
    fn apply_launch_keeps_identity_for_same_work_item() {
        let mut projection = WorkspaceProjection::default_for_project("/repo");
        projection.id = "work-foo-12345678".to_string();
        projection.owner = Some("Issue #42".to_string());
        projection.summary = Some("kept summary".to_string());

        let agent = us70_agent(
            "sess-1",
            WorkspaceStatusCategory::Active,
            WorkspaceAgentAffiliationStatus::Unassigned,
        );
        projection.apply_launch(
            WorkspaceLaunchUpdate {
                work_id: Some("work-foo-12345678".to_string()),
                title: None,
                summary: None,
                owner: None,
                next_action: None,
                branch: "work/foo".to_string(),
                worktree_path: PathBuf::from("/wt"),
                base_branch: None,
                created_by_start_work: false,
            },
            agent,
            UtcTimestamp::from_unix_seconds(8_100).unwrap(),
        );

        assert_eq!(projection.owner.as_deref(), Some("Issue #42"));
        assert_eq!(projection.summary.as_deref(), Some("kept summary"));
    }
}
