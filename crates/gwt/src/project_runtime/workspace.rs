//! Workspace launch publication shared by runtime owners.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ActiveAgentSession {
    pub window_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub branch_name: String,
    pub display_name: String,
    pub worktree_path: PathBuf,
    pub agent_project_root: String,
    pub runtime_target: gwt_agent::LaunchRuntimeTarget,
    pub tab_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorkspaceResumeContext {
    pub title: Option<String>,
    pub owner: Option<String>,
    pub summary: Option<String>,
    pub next_action: Option<String>,
}

impl WorkspaceResumeContext {
    pub fn purpose_title(&self) -> Option<String> {
        self.title
            .as_deref()
            .or(self.summary.as_deref())
            .or(self.owner.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }
}

pub fn non_empty_workspace_text(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub fn active_agent_summary_from_session(
    session: &ActiveAgentSession,
    updated_at: chrono::DateTime<chrono::Utc>,
) -> gwt_core::workspace_projection::WorkspaceAgentSummary {
    gwt_core::workspace_projection::WorkspaceAgentSummary {
        session_id: session.session_id.clone(),
        window_id: Some(session.window_id.clone()),
        agent_id: session.agent_id.clone(),
        display_name: session.display_name.clone(),
        status_category: gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
        current_focus: None,
        title_summary: None,
        worktree_path: Some(session.worktree_path.clone()),
        branch: Some(session.branch_name.clone()),
        last_board_entry_id: None,
        last_board_entry_kind: None,
        coordination_scope: None,
        affiliation_status:
            gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Assigned,
        workspace_id: None,
        updated_at,
    }
}

#[derive(Debug, Clone, Copy)]
pub enum WorkspaceLaunchProjectionKind {
    StartWork,
    Resume { created_by_start_work: bool },
}

pub struct WorkspaceLaunchTransition<'a> {
    pub work_id: Option<String>,
    pub base_branch: Option<&'a str>,
    pub linked_issue_number: Option<u64>,
    /// Trusted execution owner (#3426). When present it overrides any
    /// presentation-derived `resume_context.owner` so the Work projection can
    /// never fork from the ECR/ledger owner kind.
    pub canonical_owner: Option<crate::cli::execution_state::ExecutionOwnerKey>,
    pub resume_context: Option<&'a WorkspaceResumeContext>,
    pub kind: WorkspaceLaunchProjectionKind,
    pub live_session_ids: &'a std::collections::HashSet<String>,
    pub now: chrono::DateTime<chrono::Utc>,
}

impl WorkspaceLaunchTransition<'_> {
    fn owner(&self) -> Option<String> {
        self.canonical_owner
            .map(workspace_owner_label)
            .or_else(|| {
                self.resume_context
                    .and_then(|context| non_empty_workspace_text(context.owner.as_deref()))
            })
            .or_else(|| {
                self.linked_issue_number
                    .map(|number| format!("Issue #{number}"))
            })
    }
}

/// Canonical Work owner label for a trusted execution owner key.
pub fn workspace_owner_label(owner: crate::cli::execution_state::ExecutionOwnerKey) -> String {
    match owner.kind {
        crate::cli::execution_state::ExecutionOwnerKind::Spec => {
            format!("SPEC-{}", owner.number)
        }
        crate::cli::execution_state::ExecutionOwnerKind::Issue => {
            format!("Issue #{}", owner.number)
        }
    }
}

impl WorkspaceLaunchProjectionKind {
    fn work_event_kind(self) -> gwt_core::workspace_projection::WorkEventKind {
        match self {
            Self::StartWork => gwt_core::workspace_projection::WorkEventKind::Start,
            Self::Resume { .. } => gwt_core::workspace_projection::WorkEventKind::Resume,
        }
    }

    fn created_by_start_work(self) -> bool {
        match self {
            Self::StartWork => true,
            Self::Resume {
                created_by_start_work,
            } => created_by_start_work,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn save_workspace_launch_projection(
    project_root: &Path,
    session: &ActiveAgentSession,
    base_branch: Option<&str>,
    linked_issue_number: Option<u64>,
    canonical_owner: Option<crate::cli::execution_state::ExecutionOwnerKey>,
    workspace_resume_context: Option<&WorkspaceResumeContext>,
    launch_kind: WorkspaceLaunchProjectionKind,
    live_session_ids: &std::collections::HashSet<String>,
) -> Result<(), String> {
    let now = chrono::Utc::now();
    gwt_core::workspace_projection::transact_workspace_state_for_work_event_root(
        project_root,
        &session.worktree_path,
        |projection, work_items, _work_items_persisted| {
            let work_event = apply_workspace_launch_for_current_work(
                project_root,
                projection,
                work_items,
                session,
                WorkspaceLaunchTransition {
                    work_id: None,
                    base_branch,
                    linked_issue_number,
                    canonical_owner,
                    resume_context: workspace_resume_context,
                    kind: launch_kind,
                    live_session_ids,
                    now,
                },
            )?;
            Ok(((), vec![work_event]))
        },
    )
    .map_err(|error| error.to_string())
}

/// Select the Work lifetime before attaching a new Session, under the same
/// transaction as launch publication (and fresh ECR activation).
pub fn apply_workspace_launch_for_current_work(
    project_root: &Path,
    projection: &mut gwt_core::workspace_projection::WorkspaceProjection,
    work_items: &gwt_core::workspace_projection::WorkItemsProjection,
    session: &ActiveAgentSession,
    mut transition: WorkspaceLaunchTransition<'_>,
) -> gwt_core::error::Result<gwt_core::workspace_projection::WorkEvent> {
    use gwt_core::workspace_projection::{
        can_upgrade_work_owner, canonical_work_id, current_work_id, successor_work_id,
        workspace_group_key_for_item, WorkEventKind,
    };
    let canonical_id = canonical_work_id(
        project_root,
        Some(&session.branch_name),
        Some(&session.worktree_path),
    );
    transition.work_id = current_work_id(
        work_items,
        project_root,
        Some(&session.branch_name),
        Some(&session.worktree_path),
    );
    let mut predecessor_id = None;
    if let Some(current) = work_items
        .work_items
        .iter()
        .find(|item| Some(&item.id) == transition.work_id.as_ref())
        .filter(|item| item.discarded || Some(&item.id) != canonical_id.as_ref())
    {
        let owner = transition.owner();
        let owner_matches = current.owner == owner
            || can_upgrade_work_owner(current.owner.as_deref(), owner.as_deref());
        // Shared Work history can include other hosts' paths. Require one
        // exact local container without dropping those historical references.
        let container_matches = current
            .execution_containers
            .iter()
            .filter(|container| {
                canonical_work_id(
                    project_root,
                    container.branch.as_deref(),
                    container.worktree_path.as_deref(),
                ) == canonical_id
                    && container.worktree_path.as_deref().is_some_and(|path| {
                        path == session.worktree_path
                            || dunce::canonicalize(path)
                                .ok()
                                .zip(dunce::canonicalize(&session.worktree_path).ok())
                                .is_some_and(|(left, right)| left == right)
                    })
            })
            .count()
            == 1;
        if !owner_matches || !container_matches {
            return Err(gwt_core::error::GwtError::Other(format!(
                "cannot launch successor of Work {}: owner or execution container mismatch",
                current.id
            )));
        }
        if work_items.work_items.iter().any(|item| {
            item.discarded
                && Some(workspace_group_key_for_item(project_root, item)) == canonical_id
                && item
                    .agents
                    .iter()
                    .any(|agent| agent.session_id == session.session_id)
        }) {
            return Err(gwt_core::error::GwtError::Other(format!(
                "Session {} belongs to a discarded Work; start a new Session for the successor",
                session.session_id
            )));
        }
        if current.discarded {
            let successor_id = successor_work_id(&current.id);
            if work_items
                .work_items
                .iter()
                .any(|item| item.id == successor_id)
            {
                return Err(gwt_core::error::GwtError::Other(format!(
                    "cannot launch successor of Work {}: successor {successor_id} has invalid lineage", current.id)));
            }
            predecessor_id = Some(current.id.clone());
            transition.work_id = Some(successor_id);
        }
    }
    let mut event = apply_workspace_launch_transition(projection, session, transition);
    if let Some(predecessor_id) = predecessor_id {
        event.kind = WorkEventKind::Start;
        event.related_work_item_id = Some(predecessor_id);
    }
    Ok(event)
}

pub fn apply_workspace_launch_transition(
    projection: &mut gwt_core::workspace_projection::WorkspaceProjection,
    session: &ActiveAgentSession,
    transition: WorkspaceLaunchTransition<'_>,
) -> gwt_core::workspace_projection::WorkEvent {
    let owner = transition.owner();
    // #3065: drop dead agent entries before computing the running-agents
    // status text. Agent launch never prunes Shell Work.
    projection.retain_live_agents_keep_shells(
        transition.live_session_ids.iter().map(String::as_str),
        transition.now,
    );
    projection.apply_launch(
        gwt_core::workspace_projection::WorkspaceLaunchUpdate {
            work_id: transition.work_id,
            title: transition
                .resume_context
                .and_then(|context| non_empty_workspace_text(context.title.as_deref())),
            summary: transition
                .resume_context
                .and_then(|context| non_empty_workspace_text(context.summary.as_deref())),
            owner,
            next_action: transition
                .resume_context
                .and_then(|context| non_empty_workspace_text(context.next_action.as_deref())),
            branch: session.branch_name.clone(),
            worktree_path: session.worktree_path.clone(),
            base_branch: transition.base_branch.map(str::to_string),
            created_by_start_work: transition.kind.created_by_start_work(),
        },
        active_agent_summary_from_session(session, transition.now),
        transition.now,
    );
    workspace_work_event_from_launch_projection(
        projection,
        session,
        transition.kind.work_event_kind(),
        transition.now,
    )
}

fn workspace_work_event_from_launch_projection(
    projection: &gwt_core::workspace_projection::WorkspaceProjection,
    session: &ActiveAgentSession,
    kind: gwt_core::workspace_projection::WorkEventKind,
    updated_at: chrono::DateTime<chrono::Utc>,
) -> gwt_core::workspace_projection::WorkEvent {
    let mut event =
        gwt_core::workspace_projection::WorkEvent::new(kind, projection.id.clone(), updated_at);
    event.title = Some(projection.title.clone());
    event.intent = projection
        .summary
        .clone()
        .or_else(|| projection.next_action.clone());
    event.summary = Some(projection.status_text.clone());
    event.status_category = Some(projection.status_category);
    event.owner = projection.owner.clone();
    event.next_action = projection.next_action.clone();
    event.agent_session_id = Some(session.session_id.clone());
    event.agent_id = Some(session.agent_id.to_string());
    event.display_name = Some(session.display_name.clone());
    event.execution_container = projection.git_details.as_ref().map(|details| {
        gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
            branch: details.branch.clone(),
            worktree_path: details.worktree_path.clone(),
            pr_number: details.pr_number,
            pr_url: details.pr_url.clone(),
            pr_state: details.pr_state.clone(),
        }
    });
    event
}

fn unassigned_agent_summary_from_session(
    session: &ActiveAgentSession,
    updated_at: chrono::DateTime<chrono::Utc>,
) -> gwt_core::workspace_projection::WorkspaceAgentSummary {
    let mut summary = active_agent_summary_from_session(session, updated_at);
    summary.affiliation_status =
        gwt_core::workspace_projection::WorkspaceAgentAffiliationStatus::Unassigned;
    summary.workspace_id = None;
    summary
}

pub fn save_start_work_workspace_projection(
    project_root: &Path,
    session: &ActiveAgentSession,
    base_branch: &str,
    linked_issue_number: Option<u64>,
    canonical_owner: Option<crate::cli::execution_state::ExecutionOwnerKey>,
    workspace_resume_context: Option<&WorkspaceResumeContext>,
    live_session_ids: &std::collections::HashSet<String>,
) -> Result<(), String> {
    if workspace_resume_context.is_none() && linked_issue_number.is_none() {
        let now = chrono::Utc::now();
        return gwt_core::workspace_projection::mutate_workspace_projection(
            project_root,
            |projection| {
                projection
                    .register_unassigned_agent(unassigned_agent_summary_from_session(session, now));
                projection.updated_at = now;
                Ok(())
            },
        )
        .map_err(|error| error.to_string());
    }
    save_workspace_launch_projection(
        project_root,
        session,
        Some(base_branch),
        linked_issue_number,
        canonical_owner,
        workspace_resume_context,
        WorkspaceLaunchProjectionKind::StartWork,
        live_session_ids,
    )
}

pub fn save_resumed_workspace_projection(
    project_root: &Path,
    session: &ActiveAgentSession,
    base_branch: Option<&str>,
    linked_issue_number: Option<u64>,
    workspace_resume_context: &WorkspaceResumeContext,
    live_session_ids: &std::collections::HashSet<String>,
) -> Result<(), String> {
    save_workspace_launch_projection(
        project_root,
        session,
        base_branch,
        linked_issue_number,
        None,
        Some(workspace_resume_context),
        WorkspaceLaunchProjectionKind::Resume {
            created_by_start_work: session.branch_name.starts_with("work/"),
        },
        live_session_ids,
    )
}

pub fn save_shell_work_projection(
    project_root: &Path,
    window_id: &str,
    worktree_path: Option<PathBuf>,
    branch: Option<String>,
    live_session_ids: &std::collections::HashSet<String>,
) -> Result<(), String> {
    let now = chrono::Utc::now();
    gwt_core::workspace_projection::mutate_workspace_projection(project_root, |projection| {
        projection.retain_live_agents_keep_shells(live_session_ids.iter().map(String::as_str), now);
        let summary = gwt_core::workspace_projection::WorkspaceAgentSummary::shell_work(
            window_id.to_string(),
            worktree_path,
            branch,
            gwt_core::workspace_projection::WorkspaceStatusCategory::Active,
            now,
        );
        projection.upsert_agent_summary(summary);
        projection.updated_at = now;
        Ok(())
    })
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_and_resume_publish_the_same_work_without_gui() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let session = ActiveAgentSession {
            window_id: "pane".into(),
            session_id: "session".into(),
            agent_id: "codex".into(),
            branch_name: "work/issue-4735".into(),
            display_name: "Codex".into(),
            worktree_path: root.clone(),
            agent_project_root: root.display().to_string(),
            runtime_target: gwt_agent::LaunchRuntimeTarget::Host,
            tab_id: "tab".into(),
        };
        let mut context = WorkspaceResumeContext {
            title: Some("Runtime ownership".into()),
            owner: Some("Issue #4735".into()),
            summary: None,
            next_action: None,
        };
        let live = std::collections::HashSet::from([session.session_id.clone()]);
        save_start_work_workspace_projection(
            &root,
            &session,
            "develop",
            Some(4735),
            Some(crate::cli::execution_state::ExecutionOwnerKey {
                kind: crate::cli::execution_state::ExecutionOwnerKind::Spec,
                number: 4735,
            }),
            Some(&context),
            &live,
        )
        .unwrap();
        let work = gwt_core::workspace_projection::load_workspace_work_items(&root)
            .unwrap()
            .unwrap()
            .work_items
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(work.owner.as_deref(), Some("SPEC-4735"));
        context.owner = work.owner;
        save_resumed_workspace_projection(
            &root,
            &session,
            Some("develop"),
            Some(4735),
            &context,
            &live,
        )
        .unwrap();
        let resumed = gwt_core::workspace_projection::load_workspace_work_items(&root)
            .unwrap()
            .unwrap();
        assert_eq!(resumed.work_items.len(), 1);
        assert_eq!(resumed.work_items[0].id, work.id);
        assert_eq!(
            resumed.work_items[0].agents[0].session_id,
            session.session_id
        );
    }
}

pub fn paused_work_record_task(
    project_root: &Path,
    session: &ActiveAgentSession,
    updated_at: chrono::DateTime<chrono::Utc>,
) -> Option<Box<dyn FnOnce() + Send + 'static>> {
    let session_id = session.session_id.trim();
    if session_id.is_empty() {
        return None;
    }
    let work_items_root = project_root.to_path_buf();
    let session_id = session_id.to_string();
    let log_session_id = session.session_id.clone();
    let fallback_branch = session.branch_name.clone();
    let fallback_worktree_path = session.worktree_path.clone();
    Some(Box::new(move || {
        let projection =
            gwt_core::workspace_projection::load_workspace_projection(&work_items_root)
                .ok()
                .flatten();
        let agent_summary = projection
            .as_ref()
            .and_then(|projection| projection.latest_agent_for_session(&session_id));
        let assigned_work_id = agent_summary
            .filter(|agent| agent.is_assigned())
            .and_then(|agent| agent.workspace_id.clone());
        let fallback_work_id = format!("work-session-{session_id}");
        // #3065: owner / summary / the title fallback must come from the
        // session's own Work item, never from the repo-shared projection.
        let agent_title = agent_summary
            .and_then(|agent| {
                agent
                    .title_summary
                    .clone()
                    .or_else(|| agent.current_focus.clone())
            })
            .filter(|value| !value.trim().is_empty());
        let board_refs = projection
            .as_ref()
            .map(|projection| projection.board_refs.clone())
            .unwrap_or_default();
        let branch = agent_summary
            .and_then(|agent| agent.branch.clone())
            .or_else(|| {
                projection
                    .as_ref()
                    .and_then(|projection| projection.git_details.as_ref())
                    .and_then(|details| details.branch.clone())
            })
            .or(Some(fallback_branch))
            .filter(|value| !value.trim().is_empty());
        let worktree_path = agent_summary
            .and_then(|agent| agent.worktree_path.clone())
            .or_else(|| {
                projection
                    .as_ref()
                    .and_then(|projection| projection.git_details.as_ref())
                    .and_then(|details| details.worktree_path.clone())
            })
            .or(Some(fallback_worktree_path));
        let git_details = projection
            .as_ref()
            .and_then(|projection| projection.git_details.clone());
        let execution_container = (branch.is_some() || worktree_path.is_some()).then(|| {
            gwt_core::workspace_projection::WorkspaceExecutionContainerRef {
                branch,
                worktree_path,
                pr_number: git_details.as_ref().and_then(|details| details.pr_number),
                pr_url: git_details
                    .as_ref()
                    .and_then(|details| details.pr_url.clone()),
                pr_state: git_details
                    .as_ref()
                    .and_then(|details| details.pr_state.clone()),
            }
        });
        let lookup_branch = execution_container
            .as_ref()
            .and_then(|container| container.branch.clone());
        let lookup_worktree = execution_container
            .as_ref()
            .and_then(|container| container.worktree_path.clone());
        // #3065: resolve identity from the session's own Work item. The
        // works.json IO already happens on this background thread for the
        // record itself, so the lookup adds no UI-loop cost.
        let works = gwt_core::workspace_projection::load_workspace_work_items(&work_items_root)
            .ok()
            .flatten();
        let work_id = assigned_work_id
            .filter(|work_id| {
                works.as_ref().is_some_and(|works| {
                    works.work_items.iter().any(|item| item.id == *work_id)
                })
            })
            .unwrap_or(fallback_work_id);
        let own_item = works.as_ref().and_then(|works| {
            gwt_core::workspace_projection::find_work_item_for_container(
                works,
                &work_items_root,
                lookup_branch.as_deref(),
                lookup_worktree.as_deref(),
            )
            .map(|item| {
                (
                    item.title.clone(),
                    item.summary.clone().or_else(|| item.intent.clone()),
                    item.owner.clone(),
                )
            })
        });
        let (item_title, summary, owner) = own_item.unwrap_or((String::new(), None, None));
        let title =
            agent_title.or_else(|| Some(item_title).filter(|value| !value.trim().is_empty()));
        if let Err(error) = gwt_core::workspace_projection::record_workspace_work_paused_event(
            &work_items_root,
            &work_id,
            title.as_deref(),
            summary.as_deref(),
            owner.as_deref(),
            &board_refs,
            execution_container,
            Some(&session_id),
            updated_at,
        ) {
            tracing::warn!(
                error = %error,
                work_items_root = %work_items_root.display(),
                session_id = %log_session_id,
                work_id = %work_id,
                "failed to persist Paused Work for stopped Agent session"
            );
        }
    }))
}

pub fn session_uses_ephemeral_worktree_for_project(
    project_root: Option<&Path>,
    session: &ActiveAgentSession,
) -> bool {
    if !crate::worktree_form::is_ephemeral_worktree_path(&session.worktree_path) {
        return false;
    }
    let Some(main_repo_path) =
        project_root.and_then(|root| gwt_git::worktree::main_worktree_root(root).ok())
    else {
        return !session.worktree_path.exists();
    };
    match gwt_git::WorktreeManager::new(&main_repo_path).list() {
        Ok(worktrees) => worktrees
            .iter()
            .find(|info| super::paths::same_worktree_path(&info.path, &session.worktree_path))
            // On a branch → a real worktree. Detached → ephemeral.
            .is_none_or(|info| info.branch.is_none()),
        // Cannot enumerate: fall back to "gone means it was ephemeral".
        Err(_) => !session.worktree_path.exists(),
    }
}

pub fn finalize_ephemeral_worktree_for_project(
    project_root: Option<&Path>,
    session: &ActiveAgentSession,
) {
    let worktree_path = session.worktree_path.as_path();
    let main_repo_path = project_root
        .and_then(|root| gwt_git::worktree::main_worktree_root(root).ok())
        .unwrap_or_else(|| worktree_path.to_path_buf());
    let manager = gwt_git::WorktreeManager::new(&main_repo_path);

    match manager.ephemeral_worktree_has_local_work_with(worktree_path, |entry| {
        super::paths::intake_hook_config_is_disposable(worktree_path, entry)
    }) {
        Ok(true) => {
            tracing::warn!(
                worktree_path = %worktree_path.display(),
                "ephemeral worktree has local work (changes, ignored files, or commits); keeping it so nothing is lost"
            );
            return;
        }
        Ok(false) => {}
        Err(error) => {
            // Fail closed: if we cannot prove the worktree is empty, keep it.
            tracing::warn!(
                worktree_path = %worktree_path.display(),
                error = %error,
                "could not determine ephemeral worktree cleanliness; keeping it"
            );
            return;
        }
    }

    if let Err(error) =
        crate::managed_assets::cleanup_worktree_with_codex_project_trust(worktree_path, || {
            manager
                .remove_force(worktree_path)
                .map_err(|error| std::io::Error::other(error.to_string()))
        })
    {
        tracing::warn!(
            worktree_path = %worktree_path.display(),
            error = %error,
            "failed to revoke Codex project trust and remove clean ephemeral worktree"
        );
    }
}
