//! Prepare watcher membership changes and their wire payload off the GUI loop.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use super::super::title_sync::{
    resolve_workspace_projection_title_updates, WorkspaceTitleUpdate, WorkspaceWindowTitles,
};
use super::{ActiveAgentSession, BackendEvent, ProjectContext};

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceProjectionPatchInput {
    pub(crate) context: ProjectContext,
    pub(crate) revision: u64,
    pub(crate) cached: Option<WatcherCachedProjection>,
    pub(crate) fresh: Box<gwt_core::workspace_projection::WorkspaceProjection>,
    pub(crate) sessions: Vec<ActiveAgentSession>,
    pub(crate) windows: WorkspaceWindowTitles,
    pub(crate) running_windows: HashSet<String>,
    pub(crate) agent_names: HashMap<String, String>,
    pub(crate) window_generations: HashMap<String, u64>,
}

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceProjectionPatchPrepared {
    pub(crate) context: ProjectContext,
    pub(crate) revision: u64,
    pub(crate) projection: gwt::ActiveWorkProjectionView,
    pub(crate) title_updates: Vec<WorkspaceTitleUpdate>,
    pub(crate) title_baselines: WorkspaceWindowTitles,
    pub(crate) window_generations: HashMap<String, u64>,
    pub(crate) payload: Arc<str>,
    history_routes: Vec<(AgentSlot, AgentSlot)>,
}

#[derive(Debug, Clone, Copy)]
enum AgentSlot {
    Assigned(usize),
    Unassigned(usize),
    Root {
        work: usize,
        agent: usize,
    },
    Child {
        work: usize,
        child: usize,
        agent: usize,
    },
}

impl AgentSlot {
    fn nested(self) -> bool {
        matches!(self, Self::Root { .. } | Self::Child { .. })
    }

    fn agent(
        self,
        projection: &mut gwt::ActiveWorkProjectionView,
    ) -> &mut gwt::ActiveWorkAgentView {
        match self {
            Self::Assigned(agent) => &mut projection.agents[agent],
            Self::Unassigned(agent) => &mut projection.unassigned_agents[agent],
            Self::Root { work, agent } => &mut projection.active_works[work].agents[agent],
            Self::Child { work, child, agent } => {
                &mut projection.active_works[work].works[child].agents[agent]
            }
        }
    }

    fn location(self, view: &gwt::ActiveWorkProjectionView) -> (Option<&str>, Option<&str>) {
        match self {
            Self::Assigned(_) | Self::Unassigned(_) => (None, None),
            Self::Root { work, .. } => (Some(&view.active_works[work].id), None),
            Self::Child { work, child, .. } => (
                Some(&view.active_works[work].id),
                Some(&view.active_works[work].works[child].id),
            ),
        }
    }
}

fn visit_slots<'a>(
    view: &'a gwt::ActiveWorkProjectionView,
    mut visit: impl FnMut(AgentSlot, &'a gwt::ActiveWorkAgentView),
) {
    for (index, agent) in view.agents.iter().enumerate() {
        visit(AgentSlot::Assigned(index), agent);
    }
    for (index, agent) in view.unassigned_agents.iter().enumerate() {
        visit(AgentSlot::Unassigned(index), agent);
    }
    for (work, row) in view.active_works.iter().enumerate() {
        for (index, agent) in row.agents.iter().enumerate() {
            visit(AgentSlot::Root { work, agent: index }, agent);
        }
        for (child, row) in row.works.iter().enumerate() {
            for (index, agent) in row.agents.iter().enumerate() {
                visit(
                    AgentSlot::Child {
                        work,
                        child,
                        agent: index,
                    },
                    agent,
                );
            }
        }
    }
}

#[derive(Debug, Clone)]
struct HistorySource {
    slot: AgentSlot,
    work_id: Option<String>,
    child_id: Option<String>,
    has_history: bool,
}

#[derive(Debug, Clone, Default)]
struct WatcherHistories {
    assigned: HashMap<String, VecDeque<HistorySource>>,
    nested: HashMap<String, VecDeque<HistorySource>>,
}

impl WatcherHistories {
    fn capture(view: &gwt::ActiveWorkProjectionView) -> Self {
        let mut history = Self::default();
        visit_slots(view, |slot, agent| {
            if !agent.sessions.is_empty() {
                history
                    .pool(slot)
                    .entry(agent.session_id.clone())
                    .or_default();
            }
        });
        if history.assigned.is_empty() && history.nested.is_empty() {
            return history;
        }
        // Keep empty siblings of a session with history so duplicate occurrences
        // still match in their original order when a member moves.
        visit_slots(view, |slot, agent| {
            if let Some(sources) = history.pool(slot).get_mut(&agent.session_id) {
                let (work, child) = slot.location(view);
                sources.push_back(HistorySource {
                    slot,
                    work_id: work.map(str::to_owned),
                    child_id: child.map(str::to_owned),
                    has_history: !agent.sessions.is_empty(),
                });
            }
        });
        history
    }

    fn pool(&mut self, slot: AgentSlot) -> &mut HashMap<String, VecDeque<HistorySource>> {
        if slot.nested() {
            &mut self.nested
        } else {
            &mut self.assigned
        }
    }

    fn routes(mut self, view: &gwt::ActiveWorkProjectionView) -> Vec<(AgentSlot, AgentSlot)> {
        let mut routes = Vec::new();
        if self.assigned.is_empty() && self.nested.is_empty() {
            return routes;
        }
        visit_slots(view, |slot, agent| {
            let Some(sources) = self.pool(slot).get_mut(&agent.session_id) else {
                return;
            };
            let location = slot.location(view);
            let same = sources.iter().position(|source| {
                (source.work_id.as_deref(), source.child_id.as_deref()) == location
            });
            if let Some(source) = sources.remove(same.unwrap_or(0)) {
                if source.has_history {
                    routes.push((source.slot, slot));
                }
            }
        });
        routes
    }
}

/// The GUI retains the histories. Only bounded membership and the locations
/// needed to move existing histories cross to the watcher worker.
#[derive(Debug, Clone)]
pub(crate) struct WatcherCachedProjection {
    pub(super) projection: gwt::ActiveWorkProjectionView,
    histories: WatcherHistories,
}

impl WatcherCachedProjection {
    pub(super) fn capture(view: &gwt::ActiveWorkProjectionView) -> Self {
        Self {
            projection: super::bounded_active_work_projection_snapshot(view, Vec::new()),
            histories: WatcherHistories::capture(view),
        }
    }
}

pub(crate) fn prepare_workspace_projection_patch(
    input: WorkspaceProjectionPatchInput,
) -> Result<WorkspaceProjectionPatchPrepared, String> {
    gwt_core::repo_hash::with_repo_identity_memo(|_| {
        prepare_workspace_projection_patch_inner(input)
    })
}

fn prepare_workspace_projection_patch_inner(
    mut input: WorkspaceProjectionPatchInput,
) -> Result<WorkspaceProjectionPatchPrepared, String> {
    input
        .fresh
        .reconcile_shell_status(|id| input.running_windows.contains(id), None);
    let mut seen_windows = HashSet::new();
    let mut title_updates = resolve_workspace_projection_title_updates(
        &input.context.project_root,
        &input.fresh,
        &input.sessions,
        &input.windows,
    )
    .into_iter()
    .rev()
    .filter(|(id, _, _)| seen_windows.insert(id.clone()))
    .collect::<Vec<_>>();
    // One window can resolve from several agent summaries. Compare its final
    // intended title against the original baseline exactly once at commit.
    title_updates.reverse();
    let title_baselines = title_updates
        .iter()
        .filter_map(|(id, _, _)| {
            input
                .windows
                .get(id)
                .map(|titles| (id.clone(), titles.clone()))
        })
        .collect();
    let window_generations = title_updates
        .iter()
        .filter_map(|(id, _, _)| {
            input
                .window_generations
                .get(id)
                .map(|generation| (id.clone(), *generation))
        })
        .collect();
    let (mut projection, histories) = match input.cached {
        Some(cached) => {
            let mut projection = cached.projection;
            super::merge_workspace_projection_membership_cache_only(
                &mut projection,
                &input.context.project_root,
                *input.fresh,
            );
            (projection, cached.histories)
        }
        None => {
            let mut projection = super::active_work_projection_from_saved_with_journal(
                *input.fresh,
                Vec::new(),
                Vec::new(),
                None,
            );
            super::assign_and_merge_workspace_groups_cache_only(
                &mut projection.active_works,
                &input.context.project_root,
            );
            (projection, WatcherHistories::default())
        }
    };
    super::attach_agent_names(&mut projection, &input.agent_names);
    let history_routes = histories.routes(&projection);
    // Both construction paths own bounded membership. The commit restores
    // histories only after this payload has been serialized.
    let event = BackendEvent::ActiveWorkProjectionPatch {
        projection: Box::new(projection),
    };
    let (payload, _) = super::serialize_active_work_projection_event_with(&event, |event| {
        serde_json::to_string(event).map_err(|error| error.to_string())
    })?;
    let BackendEvent::ActiveWorkProjectionPatch { projection } = event else {
        unreachable!("serialized an Active Work projection patch");
    };
    Ok(WorkspaceProjectionPatchPrepared {
        context: input.context,
        revision: input.revision,
        projection: *projection,
        title_updates,
        title_baselines,
        window_generations,
        payload,
        history_routes,
    })
}

impl WorkspaceProjectionPatchPrepared {
    /// Call only after checking the captured project context and cache revision.
    /// All matching and routing was done by the worker; GUI work only moves Vecs.
    pub(crate) fn restore_histories(&mut self, cached: &mut gwt::ActiveWorkProjectionView) {
        self.projection.works = std::mem::take(&mut cached.works);
        self.projection.journal_entries = std::mem::take(&mut cached.journal_entries);
        for &(source, destination) in &self.history_routes {
            destination.agent(&mut self.projection).sessions =
                std::mem::take(&mut source.agent(cached).sessions);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::workspace_projection::{
        WorkspaceAgentAffiliationStatus, WorkspaceAgentSummary, WorkspaceProjection,
        WorkspaceStatusCategory,
    };

    #[test]
    fn watcher_preserves_shell_history_and_uses_live_pty_status() {
        let root = std::path::PathBuf::from("/repo");
        let mut fresh = WorkspaceProjection::default_for_project(&root);
        let saved_at = gwt_core::timestamp::UtcTimestamp::from_unix_seconds(1234).unwrap();
        for id in ["live", "exited"] {
            fresh.agents.push(WorkspaceAgentSummary::shell_work(
                id,
                Some(root.clone()),
                None,
                WorkspaceStatusCategory::Active,
                saved_at,
            ));
        }
        let mut input = WorkspaceProjectionPatchInput {
            context: ProjectContext {
                tab_id: "tab-1".into(),
                project_key: gwt_core::repo_hash::compute_repo_hash("https://example.test/repo"),
                generation: 1,
                project_root: root,
            },
            revision: 1,
            cached: None,
            fresh: Box::new(fresh),
            sessions: Vec::new(),
            windows: HashMap::new(),
            running_windows: HashSet::from(["live".to_string()]),
            agent_names: HashMap::new(),
            window_generations: HashMap::new(),
        };
        for _ in 0..2 {
            let view = prepare_workspace_projection_patch(input.clone())
                .unwrap()
                .projection;
            assert_eq!(view.active_agents, 1);
            let exited = view
                .agents
                .iter()
                .find(|a| a.session_id == "exited")
                .unwrap();
            assert_eq!(exited.status_category, "idle");
            assert_eq!(exited.updated_at, saved_at.to_rfc3339());
            input.cached = Some(WatcherCachedProjection::capture(&view));
        }
    }

    #[test]
    fn prepared_watcher_patch_moves_each_duplicate_history_slot_without_cloning() {
        let project_root = std::path::PathBuf::from("/repo");
        let mut fresh = WorkspaceProjection::default_for_project(&project_root);
        fresh.agents.push(WorkspaceAgentSummary {
            session_id: "session-live".to_string(),
            window_id: Some("tab-1::agent-1".to_string()),
            agent_id: "codex".to_string(),
            display_name: "Codex".to_string(),
            status_category: WorkspaceStatusCategory::Active,
            current_focus: Some("Worker preparation".to_string()),
            title_summary: Some("Fresh title".to_string()),
            worktree_path: Some(project_root.clone()),
            branch: Some("work/live".to_string()),
            last_board_entry_id: None,
            last_board_entry_kind: None,
            coordination_scope: None,
            affiliation_status: WorkspaceAgentAffiliationStatus::Assigned,
            workspace_id: None,
            updated_at: gwt_core::timestamp::UtcTimestamp::now(),
        });
        let mut cached = super::super::active_work_projection_from_saved_with_journal(
            fresh.clone(),
            Vec::new(),
            Vec::new(),
            None,
        );
        super::super::assign_and_merge_workspace_groups_cache_only(
            &mut cached.active_works,
            &project_root,
        );
        let mut histories = Vec::new();
        visit_slots(&cached, |slot, _| histories.push(slot));
        assert_eq!(
            histories.len(),
            3,
            "one session occurs in top/root/child slots"
        );
        for &slot in &histories {
            slot.agent(&mut cached).sessions = vec![gwt::WorkspaceHistorySessionView {
                agent_session_id: "conversation-live".to_string(),
                started_at: "2026-10-07T00:00:00Z".to_string(),
                is_active: true,
                resumable: true,
            }];
        }
        let allocations = histories
            .iter()
            .map(|slot| slot.agent(&mut cached).sessions.as_ptr())
            .collect::<Vec<_>>();
        fresh.agents[0].status_category = WorkspaceStatusCategory::Blocked;
        let context = ProjectContext {
            tab_id: "tab-1".to_string(),
            project_key: gwt_core::repo_hash::compute_repo_hash("https://example.test/repo"),
            generation: 1,
            project_root,
        };
        let mut prepared = prepare_workspace_projection_patch(WorkspaceProjectionPatchInput {
            context,
            revision: 3,
            cached: Some(WatcherCachedProjection::capture(&cached)),
            fresh: Box::new(fresh),
            sessions: Vec::new(),
            windows: HashMap::new(),
            running_windows: HashSet::new(),
            agent_names: HashMap::new(),
            window_generations: HashMap::new(),
        })
        .expect("prepare patch");
        assert!(prepared.payload.contains("active_work_projection_patch"));
        assert!(!prepared.payload.contains("conversation-live"));
        prepared.restore_histories(&mut cached);
        for (&slot, &allocation) in histories.iter().zip(&allocations) {
            assert_eq!(
                slot.agent(&mut prepared.projection).sessions.as_ptr(),
                allocation
            );
            assert_eq!(slot.agent(&mut prepared.projection).sessions.len(), 1);
            assert!(slot.agent(&mut cached).sessions.is_empty());
        }
    }
}
