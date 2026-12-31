//! Frontend user-action audit logging split out of `app_runtime/mod.rs`
//! for SPEC-3064 Phase 1 (Pass 1).
//!
//! Owns:
//! - [`FrontendUserActionLog`] — the sanitized, fixed-field record emitted
//!   under the `gwt_ui_action` tracing target
//! - [`frontend_user_action_log`] — the [`FrontendEvent`] -> log-record
//!   mapping (high-volume / sensitive events return `None`)
//! - [`log_frontend_user_action`] — the dispatch-side entry point
//!
//! Behavior-preserving move: field sanitization rules (control-char strip,
//! 160-char cap, URL authority redaction, 12-item value summaries) are
//! unchanged.

use gwt::LaunchWizardAction;

use super::{AppRuntime, FrontendEvent};

#[derive(Default)]
pub(super) struct FrontendUserActionLog {
    pub(super) action: &'static str,
    pub(super) surface: &'static str,
    pub(super) window_id: String,
    pub(super) ui_target: String,
    pub(super) profile_name: String,
    pub(super) env_keys: String,
    pub(super) env_var_count: usize,
    pub(super) disabled_env_count: usize,
    pub(super) agent_id: String,
    pub(super) count: usize,
    pub(super) mode: String,
    pub(super) forced: bool,
}

impl FrontendUserActionLog {
    fn new(action: &'static str, surface: &'static str) -> Self {
        Self {
            action,
            surface,
            ..Default::default()
        }
    }

    fn window(mut self, id: &str) -> Self {
        self.window_id = sanitize_ui_action_field(id);
        self
    }

    fn target(mut self, value: impl AsRef<str>) -> Self {
        self.ui_target = sanitize_ui_action_field(value.as_ref());
        self
    }

    fn profile(mut self, name: impl AsRef<str>) -> Self {
        self.profile_name = sanitize_ui_action_field(name.as_ref());
        self
    }

    fn agent(mut self, id: impl AsRef<str>) -> Self {
        self.agent_id = sanitize_ui_action_field(id.as_ref());
        self
    }

    fn mode(mut self, value: impl AsRef<str>) -> Self {
        self.mode = sanitize_ui_action_field(value.as_ref());
        self
    }

    fn count(mut self, value: usize) -> Self {
        self.count = value;
        self
    }

    fn force(mut self, value: bool) -> Self {
        self.forced = value;
        self
    }

    fn env_keys<'a>(mut self, values: impl IntoIterator<Item = &'a str>) -> Self {
        let keys: Vec<_> = values.into_iter().collect();
        self.env_var_count = keys.len();
        self.env_keys = summarize_ui_action_values(keys);
        self
    }

    fn disabled_env_count(mut self, value: usize) -> Self {
        self.disabled_env_count = value;
        self
    }
}

fn sanitize_ui_action_field(value: &str) -> String {
    gwt::perf::sanitize_ui_action_field(value)
}

fn sanitize_ui_action_url(value: &str) -> String {
    let sanitized = sanitize_ui_action_field(value);
    let Some((scheme, rest)) = sanitized.split_once("://") else {
        return sanitized;
    };
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default();
    if authority.is_empty() {
        sanitized
    } else {
        format!("{scheme}://{authority}")
    }
}

fn summarize_ui_action_values<'a>(values: impl IntoIterator<Item = &'a str>) -> String {
    let mut items: Vec<String> = values
        .into_iter()
        .map(sanitize_ui_action_field)
        .filter(|value| !value.is_empty())
        .collect();
    items.sort();
    items.dedup();
    let truncated = items.len() > 12;
    items.truncate(12);
    let mut summary = items.join(",");
    if truncated {
        if !summary.is_empty() {
            summary.push_str(",...");
        } else {
            summary.push_str("...");
        }
    }
    summary
}

pub(super) fn frontend_user_action_log(event: &FrontendEvent) -> Option<FrontendUserActionLog> {
    let log = match event {
        FrontendEvent::RestartWedgedOwner { .. } => {
            FrontendUserActionLog::new("restart_wedged_owner", "project")
        }
        FrontendEvent::RepairProjectRecord { .. } => {
            FrontendUserActionLog::new("repair_project_record", "project")
        }
        FrontendEvent::RefreshOrphanDaemons => {
            FrontendUserActionLog::new("refresh_orphan_daemons", "project")
        }
        FrontendEvent::ReapOrphanDaemon { .. } => {
            FrontendUserActionLog::new("reap_orphan_daemon", "project")
        }
        FrontendEvent::SetClosedProjectListed { listed, .. } => {
            FrontendUserActionLog::new("set_closed_project_listed", "project")
                .mode(if *listed { "listed" } else { "off_list" })
        }
        FrontendEvent::FrontendReady => FrontendUserActionLog::new("frontend_ready", "app"),
        FrontendEvent::RetryWorkspaceStateLoad => {
            FrontendUserActionLog::new("retry_workspace_state_load", "workspace")
        }
        FrontendEvent::RestoreWorkspaceStateCopy { .. } => {
            FrontendUserActionLog::new("restore_workspace_state_copy", "workspace")
        }
        FrontendEvent::SetClaudeAccountUsageEnabled { enabled } => {
            FrontendUserActionLog::new("set_claude_account_usage_enabled", "usage")
                .mode(if *enabled { "on" } else { "off" })
        }
        FrontendEvent::AgentRoster { .. } => FrontendUserActionLog::new("agent_roster", "agents"),
        FrontendEvent::AgentSchedule { .. } => {
            FrontendUserActionLog::new("agent_schedule", "agents")
        }
        FrontendEvent::AgentSwitch { .. } => FrontendUserActionLog::new("agent_switch", "agents"),
        FrontendEvent::RefreshUsage => FrontendUserActionLog::new("refresh_usage", "usage"),
        FrontendEvent::OpenProjectDialog => {
            FrontendUserActionLog::new("open_project_dialog", "project")
        }
        FrontendEvent::SelectCloneProjectParent => {
            FrontendUserActionLog::new("select_clone_project_parent", "project")
        }
        FrontendEvent::GithubRepositorySearch { query } => {
            FrontendUserActionLog::new("github_repository_search", "project").count(query.len())
        }
        FrontendEvent::PutUnderGit { github_name, .. } => {
            FrontendUserActionLog::new("put_under_git", "project").mode(if github_name.is_some() {
                "github"
            } else {
                "local"
            })
        }
        FrontendEvent::CloneProjectStart {
            url, parent_path, ..
        } => FrontendUserActionLog::new("clone_project_start", "project")
            .count(url.len())
            .mode(parent_path),
        FrontendEvent::ReopenRecentProject { path, .. } => {
            FrontendUserActionLog::new("reopen_recent_project", "project").target(path)
        }
        FrontendEvent::PreviewCloseProject { project_key, .. } => {
            FrontendUserActionLog::new("preview_close_project", "project").target(project_key)
        }
        FrontendEvent::ConfirmCloseProject { token, .. } => {
            FrontendUserActionLog::new("confirm_close_project", "project")
                .target(&token.project_key)
        }
        FrontendEvent::CancelCloseProject { token } => {
            FrontendUserActionLog::new("cancel_close_project", "project").target(&token.project_key)
        }
        FrontendEvent::CreateWindow { preset, .. } => {
            FrontendUserActionLog::new("create_window", "window").target(format!("{preset:?}"))
        }
        FrontendEvent::FocusWindow { id, .. } => {
            FrontendUserActionLog::new("focus_window", "window").window(id)
        }
        FrontendEvent::CycleFocus { direction, .. } => {
            FrontendUserActionLog::new("cycle_focus", "window").mode(format!("{direction:?}"))
        }
        FrontendEvent::ActivateWindowTab { id } => {
            FrontendUserActionLog::new("activate_window_tab", "window").window(id)
        }
        FrontendEvent::PlaceAgentWindowInKanban {
            id,
            board_id,
            lane_id,
            ..
        } => FrontendUserActionLog::new("place_agent_window_in_kanban", "window")
            .window(id)
            .target(format!("{board_id}:{lane_id:?}")),
        FrontendEvent::MoveAgentKanbanCard {
            id,
            board_id,
            lane_id,
            ..
        } => FrontendUserActionLog::new("move_agent_kanban_card", "window")
            .window(id)
            .target(format!("{board_id}:{lane_id:?}")),
        FrontendEvent::UndockAgentWindow { id, .. } => {
            FrontendUserActionLog::new("undock_agent_window", "window").window(id)
        }
        FrontendEvent::DockAgentWindowToIssue { id } => {
            FrontendUserActionLog::new("dock_agent_window_to_issue", "window").window(id)
        }
        FrontendEvent::SetAgentKanbanCardCollapsed { id, collapsed } => {
            FrontendUserActionLog::new("set_agent_kanban_card_collapsed", "window")
                .window(id)
                .mode(collapsed.to_string())
        }
        FrontendEvent::UpdateTerminalGrid { id, .. } => {
            FrontendUserActionLog::new("update_terminal_grid", "terminal").window(id)
        }
        FrontendEvent::UseTerminalHere { id } => {
            FrontendUserActionLog::new("use_terminal_here", "terminal").window(id)
        }
        FrontendEvent::LoadTerminalSnapshots { ids } => {
            FrontendUserActionLog::new("load_terminal_snapshots", "terminal").count(ids.len())
        }
        FrontendEvent::ListWindows => FrontendUserActionLog::new("list_windows", "window"),
        FrontendEvent::ListFleetPanes => FrontendUserActionLog::new("list_fleet_panes", "window"),
        FrontendEvent::CloseWindow { id, .. } => {
            FrontendUserActionLog::new("close_window", "window").window(id)
        }
        FrontendEvent::CloseFleetPane { id, .. } => {
            FrontendUserActionLog::new("close_fleet_pane", "window").window(id)
        }
        FrontendEvent::RecoverRestoredWindow { id, .. } => {
            FrontendUserActionLog::new("recover_restored_window", "window").window(id)
        }
        FrontendEvent::StopWindow { id } => {
            FrontendUserActionLog::new("stop_window", "window").window(id)
        }
        FrontendEvent::AddFollowUpTask { issue_number, .. } => {
            FrontendUserActionLog::new("add_follow_up_task", "issue")
                .target(format!("#{issue_number}"))
        }
        FrontendEvent::StopTask {
            issue_number, how, ..
        } => FrontendUserActionLog::new("stop_task", "issue")
            .target(format!("#{issue_number}"))
            .mode(match how {
                gwt::scheduler::TaskStopHow::AfterSave => "after_save",
                gwt::scheduler::TaskStopHow::Now => "now",
                gwt::scheduler::TaskStopHow::Keep => "keep",
            }),
        FrontendEvent::RestartWindow { id } => {
            FrontendUserActionLog::new("restart_window", "window").window(id)
        }
        FrontendEvent::LoadBranches { id } => {
            FrontendUserActionLog::new("load_branches", "branches").window(id)
        }
        FrontendEvent::RequestRemoteStartWorkBranches { id } => {
            FrontendUserActionLog::new("request_remote_start_work_branches", "branches").window(id)
        }
        FrontendEvent::RunBranchCleanup {
            id,
            branches,
            delete_remote,
            force_filesystem_delete,
            ..
        } => FrontendUserActionLog::new("run_branch_cleanup", "branches")
            .window(id)
            .target(summarize_ui_action_values(
                branches.iter().map(String::as_str),
            ))
            .count(branches.len())
            .mode(if *delete_remote {
                "delete_remote"
            } else {
                "local_only"
            })
            .force(*force_filesystem_delete),
        FrontendEvent::RunWorkspaceCleanup {
            branch,
            delete_remote,
            force_filesystem_delete,
            ..
        } => FrontendUserActionLog::new("run_workspace_cleanup", "workspace")
            .target(branch)
            .count(1)
            .mode(if *delete_remote {
                "delete_remote"
            } else {
                "local_only"
            })
            .force(*force_filesystem_delete),
        FrontendEvent::SyncBranchCleanup { id, .. } => {
            FrontendUserActionLog::new("sync_branch_cleanup", "branches").window(id)
        }
        FrontendEvent::ClearBranchCleanupStatus { id, .. } => {
            FrontendUserActionLog::new("clear_branch_cleanup_status", "branches").window(id)
        }
        FrontendEvent::LoadBoard { id, all } => FrontendUserActionLog::new("load_board", "board")
            .window(id)
            .mode(if *all { "all" } else { "workspace" }),
        FrontendEvent::LoadBoardHistory { id, all, limit, .. } => {
            FrontendUserActionLog::new("load_board_history", "board")
                .window(id)
                .count(*limit)
                .mode(if *all { "all" } else { "workspace" })
        }
        FrontendEvent::PostBoardEntry {
            id,
            entry_kind,
            body,
            ..
        } => FrontendUserActionLog::new("post_board_entry", "board")
            .window(id)
            .mode(format!("{entry_kind:?}"))
            .count(body.len()),
        FrontendEvent::RetryBoardSharing { project_root, .. } => {
            FrontendUserActionLog::new("retry_board_sharing", "settings").target(project_root)
        }
        FrontendEvent::OpenBoardOriginAgent {
            id,
            origin_session_id,
            ..
        } => FrontendUserActionLog::new("open_board_origin_agent", "board")
            .window(id)
            .target(origin_session_id),
        FrontendEvent::LoadProfile { id } => {
            FrontendUserActionLog::new("load_profile", "profile").window(id)
        }
        FrontendEvent::SelectProfile { id, profile_name } => {
            FrontendUserActionLog::new("select_profile", "profile")
                .window(id)
                .profile(profile_name)
        }
        FrontendEvent::CreateProfile { id, name } => {
            FrontendUserActionLog::new("create_profile", "profile")
                .window(id)
                .profile(name)
        }
        FrontendEvent::SetActiveProfile { id, profile_name } => {
            FrontendUserActionLog::new("set_active_profile", "profile")
                .window(id)
                .profile(profile_name)
        }
        FrontendEvent::SaveProfile {
            id,
            name,
            env_vars,
            disabled_env,
            ..
        } => FrontendUserActionLog::new("save_profile", "profile")
            .window(id)
            .profile(name)
            .env_keys(env_vars.iter().map(|entry| entry.key.as_str()))
            .disabled_env_count(disabled_env.len()),
        FrontendEvent::DeleteProfile { id, profile_name } => {
            FrontendUserActionLog::new("delete_profile", "profile")
                .window(id)
                .profile(profile_name)
        }
        FrontendEvent::ExportLogs { id, .. } => {
            FrontendUserActionLog::new("export_logs", "logs").window(id)
        }
        FrontendEvent::LoadLogs { id, .. } => {
            FrontendUserActionLog::new("load_logs", "logs").window(id)
        }
        FrontendEvent::LoadKnowledgeBridge {
            id,
            knowledge_kind,
            refresh,
            ..
        } => FrontendUserActionLog::new("load_knowledge_bridge", "knowledge")
            .window(id)
            .mode(format!("{knowledge_kind:?}"))
            .force(*refresh),
        FrontendEvent::SearchKnowledgeBridge {
            id,
            knowledge_kind,
            query,
            ..
        } => FrontendUserActionLog::new("search_knowledge_bridge", "knowledge")
            .window(id)
            .mode(format!("{knowledge_kind:?}"))
            .count(query.len()),
        FrontendEvent::SearchProjectIndex {
            id,
            query,
            scopes,
            worktree_hash,
            ..
        } => FrontendUserActionLog::new("search_project_index", "index")
            .window(id)
            .mode(summarize_ui_action_values(
                scopes.iter().map(|scope| scope.as_str()),
            ))
            .agent(worktree_hash.as_deref().unwrap_or_default())
            .count(query.len()),
        FrontendEvent::RequestWorkAdvisory { id, query, .. } => {
            FrontendUserActionLog::new("request_work_advisory", "launch")
                .window(id)
                .count(query.len())
        }
        FrontendEvent::SelectKnowledgeBridgeEntry {
            id,
            knowledge_kind,
            number,
            ..
        } => FrontendUserActionLog::new("select_knowledge_bridge_entry", "knowledge")
            .window(id)
            .mode(format!("{knowledge_kind:?}"))
            .target(number.to_string()),
        FrontendEvent::EditIssueSubtask { id, number, .. } => {
            FrontendUserActionLog::new("edit_issue_subtask", "knowledge")
                .window(id)
                .target(number.to_string())
        }
        FrontendEvent::EditIssue { id, number, .. } => {
            FrontendUserActionLog::new("edit_issue", "knowledge")
                .window(id)
                .target(number.to_string())
        }
        FrontendEvent::RebuildIndexCell {
            project_root,
            scope,
            worktree_hash,
        } => FrontendUserActionLog::new("rebuild_index_cell", "index")
            .target(project_root)
            .mode(format!("{scope:?}"))
            .agent(worktree_hash.as_deref().unwrap_or_default()),
        FrontendEvent::RefreshIndexStatus { project_root } => {
            FrontendUserActionLog::new("refresh_index_status", "index").target(project_root)
        }
        FrontendEvent::OpenIssueLaunchWizard { id, issue_number } => {
            FrontendUserActionLog::new("open_issue_launch_wizard", "launch")
                .window(id)
                .target(issue_number.to_string())
        }
        FrontendEvent::OpenStartWorkInAgentKanban { board_id, lane_id } => {
            FrontendUserActionLog::new("open_start_work_in_agent_kanban", "launch")
                .window(board_id)
                .mode(format!("{lane_id:?}"))
        }
        FrontendEvent::OpenAgentKanbanLaunchWizard { board_id, lane_id } => {
            FrontendUserActionLog::new("open_agent_kanban_launch_wizard", "launch")
                .window(board_id)
                .mode(format!("{lane_id:?}"))
        }
        FrontendEvent::ResumeWorkspace { source, .. } => {
            FrontendUserActionLog::new("resume_workspace", "workspace").mode(format!("{source:?}"))
        }
        FrontendEvent::ListResumableAgents { workspace_id, .. } => {
            FrontendUserActionLog::new("list_resumable_agents", "workspace")
                .target(workspace_id.as_deref().unwrap_or_default())
        }
        FrontendEvent::ResumeWorkspaceAgent { session_id, .. } => {
            FrontendUserActionLog::new("resume_workspace_agent", "workspace").target(session_id)
        }
        FrontendEvent::ReplyToTaskNote { issue_number, .. } => {
            FrontendUserActionLog::new("reply_to_task_note", "workspace")
                .target(issue_number.to_string())
        }
        FrontendEvent::StartByHand { ask } => FrontendUserActionLog::new("start_by_hand", "launch")
            .target(
                ask.issue_number
                    .map(|number| number.to_string())
                    .unwrap_or_default(),
            ),
        FrontendEvent::SaveStartNote { issue_number, .. } => {
            FrontendUserActionLog::new("save_start_note", "workspace")
                .target(issue_number.to_string())
        }
        FrontendEvent::ReportMergedCheck {
            issue_number,
            works,
            ..
        } => FrontendUserActionLog::new("report_merged_check", "workspace")
            .target(issue_number.to_string())
            .mode(if *works { "works" } else { "fails" }),
        FrontendEvent::StageSessionFiles {
            session_id, files, ..
        } => FrontendUserActionLog::new("stage_session_files", "workspace")
            .target(session_id)
            .mode(files.len().to_string()),
        FrontendEvent::ContinueSession {
            operation_id,
            session_id,
            ..
        } => FrontendUserActionLog::new("continue_session", "workspace")
            .target(session_id)
            .mode(operation_id),
        FrontendEvent::ContinueWork {
            operation_id,
            work_id,
            ..
        } => FrontendUserActionLog::new("continue_work", "workspace")
            .target(work_id)
            .mode(operation_id),
        FrontendEvent::ResumeBranchLatestAgent {
            id, branch_name, ..
        } => FrontendUserActionLog::new("resume_branch_latest_agent", "launch")
            .window(id)
            .target(branch_name),
        FrontendEvent::OpenLaunchWizard {
            id,
            branch_name,
            linked_issue_number,
        } => FrontendUserActionLog::new("open_launch_wizard", "launch")
            .window(id)
            .target(branch_name)
            .count(linked_issue_number.unwrap_or_default() as usize),
        FrontendEvent::OpenActiveWorkLaunchWizard {
            branch_name,
            linked_issue_number,
        } => FrontendUserActionLog::new("open_active_work_launch_wizard", "launch")
            .target(branch_name)
            .count(linked_issue_number.unwrap_or_default() as usize),
        FrontendEvent::LaunchWizardAction { action, .. } => {
            let mut log = FrontendUserActionLog::new("launch_wizard_action", "launch")
                .mode(AppRuntime::launch_wizard_action_label(action));
            match action {
                LaunchWizardAction::SetAgent { agent_id } => {
                    log = log.agent(agent_id);
                }
                LaunchWizardAction::SetBranchName { value }
                | LaunchWizardAction::SetBranchType { prefix: value }
                | LaunchWizardAction::SetModel { model: value }
                | LaunchWizardAction::SetReasoning { reasoning: value }
                | LaunchWizardAction::SetExecutionMode { mode: value }
                | LaunchWizardAction::SetDockerService { service: value } => {
                    log = log.target(value);
                }
                LaunchWizardAction::SubmitText { value }
                | LaunchWizardAction::SetInitialPrompt { value } => {
                    log = log.count(value.len());
                }
                LaunchWizardAction::SetSkipPermissions { enabled }
                | LaunchWizardAction::SetFastMode { enabled }
                | LaunchWizardAction::SetCodexFastMode { enabled } => {
                    log = log.force(*enabled);
                }
                LaunchWizardAction::SetLinkedIssue { issue_number } => {
                    log = log.target(issue_number.to_string());
                }
                _ => {}
            }
            log
        }
        FrontendEvent::CheckForUpdates => FrontendUserActionLog::new("check_for_updates", "update"),
        FrontendEvent::ApplyUpdate => FrontendUserActionLog::new("apply_update", "update"),
        FrontendEvent::ApplyUpdateStart => {
            FrontendUserActionLog::new("apply_update_start", "update")
        }
        FrontendEvent::CancelUpdateDownload { .. } => {
            FrontendUserActionLog::new("cancel_update_download", "update")
        }
        FrontendEvent::ApplyUpdateLater => {
            FrontendUserActionLog::new("apply_update_later", "update")
        }
        FrontendEvent::ApplyUpdateRestartNow => {
            FrontendUserActionLog::new("apply_update_restart_now", "update")
        }
        FrontendEvent::GetUpdateRestartImpact { .. } => {
            FrontendUserActionLog::new("get_update_restart_impact", "update")
        }
        FrontendEvent::ApplyUpdateWhenIdle => {
            FrontendUserActionLog::new("apply_update_when_idle", "update")
        }
        FrontendEvent::CancelUpdateAutoApply => {
            FrontendUserActionLog::new("cancel_update_auto_apply", "update")
        }
        FrontendEvent::OpenUpdateLog { log_path } => {
            FrontendUserActionLog::new("open_update_log", "update")
                .target(log_path.as_deref().unwrap_or_default())
        }
        FrontendEvent::OpenServerUrl { .. } => {
            FrontendUserActionLog::new("open_server_url", "status")
        }
        FrontendEvent::ListCustomAgents => {
            FrontendUserActionLog::new("list_custom_agents", "custom_agents")
        }
        FrontendEvent::ListSupportedAgents => {
            FrontendUserActionLog::new("list_supported_agents", "settings")
        }
        FrontendEvent::MaintainSupportedAgent { agent_id, .. } => {
            FrontendUserActionLog::new("maintain_supported_agent", "settings").agent(agent_id)
        }
        FrontendEvent::ListAgentVersions { agent_id } => {
            FrontendUserActionLog::new("list_agent_versions", "settings").agent(agent_id)
        }
        FrontendEvent::KeepAgentVersion { agent_id, .. } => {
            FrontendUserActionLog::new("keep_agent_version", "settings").agent(agent_id)
        }
        FrontendEvent::UseOfficialAgent { agent_id } => {
            FrontendUserActionLog::new("use_official_agent", "settings").agent(agent_id)
        }
        FrontendEvent::SetAgentAutoUpdate { agent_id, enabled } => {
            let mut log = FrontendUserActionLog::new("set_agent_auto_update", "settings");
            if let Some(agent_id) = agent_id {
                log = log.agent(agent_id);
            }
            match enabled {
                Some(enabled) => log.force(*enabled),
                None => log,
            }
        }
        FrontendEvent::ListCustomAgentPresets => {
            FrontendUserActionLog::new("list_custom_agent_presets", "custom_agents")
        }
        FrontendEvent::AddCustomAgentFromPreset { input } => {
            FrontendUserActionLog::new("add_custom_agent_from_preset", "custom_agents")
                .agent(&input.id)
                .profile(&input.display_name)
        }
        FrontendEvent::UpdateCustomAgent { agent } => {
            FrontendUserActionLog::new("update_custom_agent", "custom_agents")
                .agent(&agent.id)
                .profile(&agent.display_name)
                .env_keys(agent.env.keys().map(String::as_str))
        }
        FrontendEvent::DeleteCustomAgent { agent_id } => {
            FrontendUserActionLog::new("delete_custom_agent", "custom_agents").agent(agent_id)
        }
        FrontendEvent::TestBackendConnection { base_url, .. } => {
            FrontendUserActionLog::new("test_backend_connection", "custom_agents")
                .target(sanitize_ui_action_url(base_url))
        }
        FrontendEvent::ListAgentBackends { agent } => {
            FrontendUserActionLog::new("list_agent_backends", "agent_backends")
                .agent(agent.as_str())
        }
        FrontendEvent::SaveFirstRunSetup { pm_member_id, .. } => {
            let action = FrontendUserActionLog::new("save_first_run_setup", "first_run_setup");
            match pm_member_id {
                Some(member_id) => action.target(member_id.clone()),
                None => action,
            }
        }
        // What the person wrote about their agents stays out of the log.
        FrontendEvent::StartFirstRunSetup { crew } => {
            FrontendUserActionLog::new("start_first_run_setup", "first_run_setup")
                .target(format!("agents:{}", crew.agents.len()))
        }
        FrontendEvent::StartToolSignIn { tool } => {
            FrontendUserActionLog::new("start_tool_sign_in", "first_run_setup").agent(tool)
        }
        // The name and email address stay out of the log.
        FrontendEvent::SaveGitIdentity { .. } => {
            FrontendUserActionLog::new("save_git_identity", "first_run_setup")
        }
        FrontendEvent::StartGithubSignIn { .. } => {
            FrontendUserActionLog::new("start_github_sign_in", "first_run_setup")
        }
        FrontendEvent::GithubApps { .. } => {
            FrontendUserActionLog::new("github_apps", "agent_settings")
        }
        FrontendEvent::AddExecutionEnvironment { via_tool, .. } => {
            FrontendUserActionLog::new("add_execution_environment", "execution_environments")
                .agent(via_tool)
        }
        FrontendEvent::UpdateExecutionEnvironment { environment_id, .. } => {
            FrontendUserActionLog::new("update_execution_environment", "execution_environments")
                .target(environment_id.clone())
        }
        FrontendEvent::DeleteExecutionEnvironment { environment_id } => {
            FrontendUserActionLog::new("delete_execution_environment", "execution_environments")
                .target(environment_id.clone())
        }
        FrontendEvent::ChangeContainer { change, .. } => {
            FrontendUserActionLog::new("change_container", "containers").mode(change.action.name())
        }
        FrontendEvent::DeleteTheme { number, .. } => {
            FrontendUserActionLog::new("delete_theme", "themes").target(number.to_string())
        }
        FrontendEvent::ChangeTheme { number, change, .. } => FrontendUserActionLog::new(
            match change {
                gwt::themes::ThemeChange::Describe { .. } => "describe_theme",
                gwt::themes::ThemeChange::Stop => "stop_theme",
                gwt::themes::ThemeChange::Restart => "restart_theme",
                gwt::themes::ThemeChange::Unfinished { .. } => "unfinished_theme",
            },
            "themes",
        )
        .target(number.to_string()),
        FrontendEvent::SetProjectAccounts { account_ids } => FrontendUserActionLog::new(
            if account_ids.is_some() {
                "choose_project_accounts"
            } else {
                "use_computer_accounts"
            },
            "execution_environments",
        ),
        FrontendEvent::SetProjectRunsOn { .. } => {
            FrontendUserActionLog::new("choose_where_tasks_run", "execution_environments")
        }
        FrontendEvent::SetProjectEnvironmentDocker { environment_id, .. } => {
            FrontendUserActionLog::new("set_project_environment_docker", "execution_environments")
                .target(environment_id.clone())
        }
        FrontendEvent::SetPmExecutionEnvironments { .. } => {
            FrontendUserActionLog::new("set_pm_execution_environments", "execution_environments")
        }
        FrontendEvent::SetAgentExecutionEnvironments { member_id, .. } => {
            FrontendUserActionLog::new("set_agent_execution_environments", "execution_environments")
                .target(member_id.clone())
        }
        FrontendEvent::AddAgentBackend { agent, profile } => {
            FrontendUserActionLog::new("add_agent_backend", "agent_backends")
                .agent(agent.as_str())
                .profile(&profile.id)
        }
        FrontendEvent::UpdateAgentBackend { agent, id, .. } => {
            FrontendUserActionLog::new("update_agent_backend", "agent_backends")
                .agent(agent.as_str())
                .profile(id)
        }
        FrontendEvent::DeleteAgentBackend { agent, id } => {
            FrontendUserActionLog::new("delete_agent_backend", "agent_backends")
                .agent(agent.as_str())
                .profile(id)
        }
        FrontendEvent::TestAgentBackendConnection {
            agent, base_url, ..
        } => FrontendUserActionLog::new("test_agent_backend_connection", "agent_backends")
            .agent(agent.as_str())
            .target(sanitize_ui_action_url(base_url)),
        FrontendEvent::StartMigration { tab_id, recover } => {
            let action = match recover {
                None => "start_migration",
                Some(gwt::LayoutRecovery::Restore) => "restore_migration",
                Some(gwt::LayoutRecovery::Keep) => "keep_migration",
            };
            FrontendUserActionLog::new(action, "migration").target(tab_id)
        }
        FrontendEvent::SkipMigration { tab_id } => {
            FrontendUserActionLog::new("skip_migration", "migration").target(tab_id)
        }
        FrontendEvent::QuitMigration { tab_id } => {
            FrontendUserActionLog::new("quit_migration", "migration").target(tab_id)
        }
        FrontendEvent::GetSystemSettings => {
            FrontendUserActionLog::new("get_system_settings", "settings")
        }
        FrontendEvent::GetNotificationSettings => {
            FrontendUserActionLog::new("get_notification_settings", "settings")
        }
        FrontendEvent::UpdateNotificationSettings { .. } => {
            FrontendUserActionLog::new("update_notification_settings", "settings")
        }
        FrontendEvent::MarkNotices { .. } => FrontendUserActionLog::new("mark_notices", "home"),
        FrontendEvent::GetUpdateSettings => {
            FrontendUserActionLog::new("get_update_settings", "update")
        }
        // The text of a report never enters the action log.
        FrontendEvent::BugReport { request, .. } => {
            use gwt::cli::user_report::BugReportRequest;
            FrontendUserActionLog::new("bug_report", "feedback").mode(match request {
                BugReportRequest::Open => "open",
                BugReportRequest::Preview { .. } => "preview",
                BugReportRequest::Send { .. } => "send",
                BugReportRequest::Show { .. } => "show",
                BugReportRequest::Resend { .. } => "resend",
                BugReportRequest::Check { .. } => "check",
                BugReportRequest::Follow { .. } => "follow",
            })
        }
        FrontendEvent::GetHookDoctor { repair, .. } => {
            FrontendUserActionLog::new("get_hook_doctor", "settings").mode(if *repair {
                "repair"
            } else {
                "audit"
            })
        }
        FrontendEvent::UpdateUserHooks { change, .. } => {
            FrontendUserActionLog::new("update_user_hooks", "settings").mode(match change {
                gwt::user_hooks::UserHookChange::Register { .. } => "register",
                gwt::user_hooks::UserHookChange::Remove { .. } => "remove",
                gwt::user_hooks::UserHookChange::Switch { .. } => "switch",
            })
        }
        // The text of a memory never enters the action log.
        FrontendEvent::ProjectMemory { change, .. } => {
            use gwt_core::project_memory::MemoryChange;
            FrontendUserActionLog::new("project_memory", "settings").mode(match change {
                None => "list",
                Some(MemoryChange::Edit { .. }) => "edit",
                Some(MemoryChange::Forget { .. }) => "forget",
                Some(MemoryChange::Restore(_)) => "restore",
            })
        }
        FrontendEvent::GetBoardAuthStatus => {
            FrontendUserActionLog::new("get_board_auth_status", "settings")
        }
        FrontendEvent::BoardProviderSignIn { provider } => {
            FrontendUserActionLog::new("board_provider_sign_in", "settings").target(provider)
        }
        FrontendEvent::BoardProviderSignOut { provider } => {
            FrontendUserActionLog::new("board_provider_sign_out", "settings").target(provider)
        }
        FrontendEvent::UpdateBoardProviderConfig { provider, .. } => {
            FrontendUserActionLog::new("update_board_provider_config", "settings").target(provider)
        }
        FrontendEvent::UpdateBoardOauthPort { port } => {
            FrontendUserActionLog::new("update_board_oauth_port", "settings")
                .target(port.to_string())
        }
        FrontendEvent::UpdateBoardDiscussions { enabled, .. } => {
            FrontendUserActionLog::new("update_board_discussions", "settings")
                .target(format!("{enabled:?}"))
        }
        FrontendEvent::GetProjectBoardConfig { project_root } => {
            FrontendUserActionLog::new("get_project_board_config", "settings").target(project_root)
        }
        FrontendEvent::UpdateProjectBoardConfig { project_root, .. } => {
            FrontendUserActionLog::new("update_project_board_config", "settings")
                .target(project_root)
        }
        FrontendEvent::UpdateSystemSettings {
            language,
            codex_trust_managed_hooks,
            ..
        } => FrontendUserActionLog::new("update_system_settings", "settings")
            .target(language.as_deref().unwrap_or_default())
            .force(codex_trust_managed_hooks.unwrap_or(false)),
        FrontendEvent::DeveloperMode { request, .. } => {
            FrontendUserActionLog::new("developer_mode", "settings").mode(request.name())
        }
        FrontendEvent::Team { request, .. } => {
            FrontendUserActionLog::new("team", "settings").mode(request.name())
        }
        FrontendEvent::OwnMachines { request, .. } => {
            FrontendUserActionLog::new("own_machines", "settings").mode(request.name())
        }
        FrontendEvent::PmReview { request, .. } => {
            FrontendUserActionLog::new("pm_review", "settings").mode(request.name())
        }
        FrontendEvent::StandingInstructions { request, .. } => {
            FrontendUserActionLog::new("standing_instructions", "settings").mode(request.name())
        }
        FrontendEvent::GetMachineSettings => {
            FrontendUserActionLog::new("get_machine_settings", "settings")
        }
        FrontendEvent::LookAtProjectsFolder { .. } => {
            FrontendUserActionLog::new("look_at_projects_folder", "settings")
        }
        FrontendEvent::UpdateMachineSettings { .. } => {
            FrontendUserActionLog::new("update_machine_settings", "settings")
        }
        FrontendEvent::GetAutostartStatus => {
            FrontendUserActionLog::new("get_autostart_status", "settings")
        }
        FrontendEvent::UpdateAutostart { enabled } => {
            FrontendUserActionLog::new("update_autostart", "settings").force(*enabled)
        }
        FrontendEvent::SaveUiTrace { trace } => {
            let entries = trace.entries().map(|entries| entries.len()).unwrap_or(0);
            FrontendUserActionLog::new("save_ui_trace", "diagnostics")
                .target(trace.session_id().unwrap_or_default())
                .count(entries)
        }
        FrontendEvent::OpenReleaseNotes { focus_version, .. } => {
            FrontendUserActionLog::new("open_release_notes", "release_notes")
                .target(focus_version.as_deref().unwrap_or_default())
        }
        FrontendEvent::ApplyUpdateToVersion { version } => {
            FrontendUserActionLog::new("apply_update_to_version", "update").target(version)
        }
        FrontendEvent::CloseWork {
            work_id,
            close_kind,
        } => FrontendUserActionLog::new("close_work", "workspace")
            .target(format!("{work_id} ({close_kind})")),
        // SPEC-3050: log the injection request without its text payload —
        // the injected line lands in the PTY transcript anyway.
        FrontendEvent::PaneName { .. } => return None,
        FrontendEvent::PaneSendInput { session_id, .. } => {
            FrontendUserActionLog::new("pane_send_input", "terminal").target(session_id)
        }
        FrontendEvent::AnswerAgentQuestion { session_id, .. } => {
            FrontendUserActionLog::new("answer_agent_question", "terminal").target(session_id)
        }
        FrontendEvent::HomePmSend { project_key, .. } => {
            FrontendUserActionLog::new("home_pm_send", "pm").target(project_key)
        }
        FrontendEvent::StartOverallPm { .. } => {
            FrontendUserActionLog::new("start_overall_pm", "pm")
        }
        FrontendEvent::HomeMessageMove { message_id, .. } => {
            FrontendUserActionLog::new("home_message_move", "pm").target(message_id)
        }
        FrontendEvent::HomeMessageCancel { message_id, .. } => {
            FrontendUserActionLog::new("home_message_cancel", "pm").target(message_id)
        }
        FrontendEvent::HomeAnswerDecision { decision_id, .. } => {
            FrontendUserActionLog::new("home_answer_decision", "pm").target(decision_id)
        }
        FrontendEvent::HomeDeferDecision { decision_id, .. } => {
            FrontendUserActionLog::new("home_defer_decision", "pm").target(decision_id)
        }
        FrontendEvent::HomeReopenDecision { decision_id, .. } => {
            FrontendUserActionLog::new("home_reopen_decision", "pm").target(decision_id)
        }
        FrontendEvent::ReopenPmRequestTask { id, .. } => {
            FrontendUserActionLog::new("reopen_pm_request_task", "pm").window(id)
        }
        FrontendEvent::CancelPmRequestTask { id, .. } => {
            FrontendUserActionLog::new("cancel_pm_request_task", "pm").window(id)
        }
        FrontendEvent::UpdatePmRequestTask { id, .. } => {
            FrontendUserActionLog::new("update_pm_request_task", "pm").window(id)
        }
        FrontendEvent::CompletePmRequestTask { id, .. } => {
            FrontendUserActionLog::new("complete_pm_request_task", "pm").window(id)
        }
        FrontendEvent::PmPaneSendInput { window_id, .. } => {
            FrontendUserActionLog::new("pm_pane_send_input", "terminal").target(window_id)
        }
        // The answer text stays out of the action log, like pane input.
        FrontendEvent::AnswerDecision {
            id, decision_id, ..
        } => FrontendUserActionLog::new("answer_decision", "pm")
            .window(id)
            .target(decision_id),
        FrontendEvent::DeferDecision {
            id, decision_id, ..
        } => FrontendUserActionLog::new("defer_decision", "pm")
            .window(id)
            .target(decision_id),
        FrontendEvent::ReopenDecision {
            id, decision_id, ..
        } => FrontendUserActionLog::new("reopen_decision", "pm")
            .window(id)
            .target(decision_id),
        FrontendEvent::SetSchedulerEnabled { enabled } => {
            FrontendUserActionLog::new("set_issue_monitor_enabled", "issue_monitor")
                .mode(if *enabled { "on" } else { "off" })
        }
        FrontendEvent::SetProjectAutonomy {
            force_stop: Some(_),
            ..
        } => FrontendUserActionLog::new("set_project_autonomy", "project").mode("force_stop"),
        FrontendEvent::SetProjectAutonomy { running, .. } => {
            FrontendUserActionLog::new("set_project_autonomy", "project").mode(if *running {
                "start"
            } else {
                "stop"
            })
        }
        FrontendEvent::SetSchedulerAutonomousMode { enabled } => {
            FrontendUserActionLog::new("set_issue_monitor_autonomous_mode", "issue_monitor")
                .mode(if *enabled { "on" } else { "off" })
        }
        FrontendEvent::SetUpdateHours { hours } => {
            FrontendUserActionLog::new("set_update_hours", "update").mode(match hours {
                gwt::update_settings::UpdateHours::Any => "any",
                gwt::update_settings::UpdateHours::Night => "night",
            })
        }
        FrontendEvent::SetProjectBaseBranch { branch } => {
            FrontendUserActionLog::new("set_project_base_branch", "project").mode(
                if branch.is_some() {
                    "chosen"
                } else {
                    "automatic"
                },
            )
        }
        FrontendEvent::TakeBackBypassAnswer { .. } => {
            FrontendUserActionLog::new("take_back_bypass_answer", "accounts")
        }
        FrontendEvent::ProjectTrust { take_back: true } => {
            FrontendUserActionLog::new("take_back_project_trust", "project")
        }
        FrontendEvent::SetProjectMark { mark, picture } => {
            FrontendUserActionLog::new("set_project_mark", "project").mode(if picture.is_some() {
                "picture"
            } else if mark.is_some() {
                "own"
            } else {
                "automatic"
            })
        }
        FrontendEvent::SetAutoApplyUpdates { enabled } => {
            FrontendUserActionLog::new("set_auto_apply_updates", "update").mode(if *enabled {
                "on"
            } else {
                "off"
            })
        }
        FrontendEvent::SchedulerProfilesSet { profiles, .. } => {
            FrontendUserActionLog::new("issue_monitor_profiles_set", "issue_monitor")
                .target(profiles.len().to_string())
        }
        FrontendEvent::SetSchedulerMaxActiveAgents { max_active_agents } => {
            FrontendUserActionLog::new("set_issue_monitor_max_active_agents", "issue_monitor")
                .target(
                    max_active_agents.map_or_else(|| "auto".to_string(), |value| value.to_string()),
                )
        }
        FrontendEvent::SetSchedulerDeliveryLimits { .. } => {
            FrontendUserActionLog::new("set_issue_monitor_delivery_limits", "issue_monitor")
        }
        FrontendEvent::GetRepositoryLabels { refresh } => {
            FrontendUserActionLog::new("get_repository_labels", "issue_monitor").mode(if *refresh {
                "refresh"
            } else {
                "cached"
            })
        }
        FrontendEvent::ReorderSchedulerIssues { issue_numbers } => {
            FrontendUserActionLog::new("reorder_issue_monitor_issues", "issue_monitor")
                .target(issue_numbers.len().to_string())
        }
        FrontendEvent::SchedulerQueuePush { issue_numbers, .. } => {
            FrontendUserActionLog::new("issue_monitor_queue_push", "issue_monitor")
                .target(issue_numbers.len().to_string())
        }
        FrontendEvent::SchedulerQueueRemove { issue_numbers } => {
            FrontendUserActionLog::new("issue_monitor_queue_remove", "issue_monitor")
                .target(issue_numbers.len().to_string())
        }
        FrontendEvent::SchedulerQueueAdopt { .. } => {
            FrontendUserActionLog::new("issue_monitor_queue_adopt", "issue_monitor")
        }
        FrontendEvent::SchedulerQueueMove { issue_number, .. } => {
            FrontendUserActionLog::new("issue_monitor_queue_move", "issue_monitor")
                .target(issue_number.to_string())
        }
        FrontendEvent::OpenScheduler => {
            FrontendUserActionLog::new("open_issue_monitor", "issue_monitor")
        }
        FrontendEvent::ListScheduler => {
            FrontendUserActionLog::new("list_issue_monitor", "issue_monitor")
        }
        FrontendEvent::AddTask { task, queue, .. } => {
            FrontendUserActionLog::new("add_task", "issue_monitor")
                .mode(if *queue { "queue" } else { "register" })
                .count(task.title.len())
        }
        // Issue #3628 (AC-3): an operator recovery that changes launch
        // eligibility is exactly the kind of deliberate action worth a record.
        FrontendEvent::SchedulerRequeue { issue_number } => {
            FrontendUserActionLog::new("issue_monitor_requeue", "issue_monitor")
                .target(issue_number.to_string())
        }
        FrontendEvent::SchedulerConfigureIssue { issue_number, .. } => {
            FrontendUserActionLog::new("issue_monitor_configure_issue", "issue_monitor")
                .target(issue_number.to_string())
        }
        FrontendEvent::SchedulerConfigureProfile => {
            FrontendUserActionLog::new("issue_monitor_configure_profile", "issue_monitor")
        }
        // SPEC-3431 FR-018: the PM launcher is a deliberate user action worth
        // logging; it carries no project credentials or conversation content.
        FrontendEvent::OpenPmAgent { .. } => FrontendUserActionLog::new("open_pm_agent", "pm"),
        // SPEC-3431 FR-026: PM settings changes are deliberate, low-frequency
        // user actions; the agent/model they select is not sensitive.
        FrontendEvent::SetPmAutoStart { enabled } => {
            FrontendUserActionLog::new("set_pm_auto_start", "pm").mode(if *enabled {
                "on"
            } else {
                "off"
            })
        }
        FrontendEvent::SetPmLoopInterval { loop_interval_secs } => {
            FrontendUserActionLog::new("set_pm_loop_interval", "pm")
                .target(loop_interval_secs.to_string())
        }
        FrontendEvent::SetPmPaused { paused } => FrontendUserActionLog::new("set_pm_paused", "pm")
            .mode(if *paused { "paused" } else { "active" }),
        FrontendEvent::SetPmLaunchProfile {
            agent_id, model, ..
        } => FrontendUserActionLog::new("set_pm_launch_profile", "pm")
            .agent(agent_id)
            .target(model.as_deref().unwrap_or_default()),
        FrontendEvent::GetPmRepair { .. } => FrontendUserActionLog::new("get_pm_repair", "pm"),
        FrontendEvent::RepairPmRegistration { .. } => {
            FrontendUserActionLog::new("repair_pm_registration", "pm")
        }
        FrontendEvent::RestartPmAgent { .. } => {
            FrontendUserActionLog::new("restart_pm_agent", "pm")
        }
        // These events can contain high-volume, high-frequency, or sensitive
        // payloads. They are handled by more specific logs or diagnostics.
        FrontendEvent::StartupAutoResumeReady { .. }
        | FrontendEvent::ProjectAggregateAck { .. }
        | FrontendEvent::ProjectClientAttention { .. }
        | FrontendEvent::NativeNotificationPermission { .. }
        | FrontendEvent::StartupFirstFrame { .. }
        | FrontendEvent::StartupTerminalReady { .. }
        | FrontendEvent::AgentSchedulerScanNow { .. }
        | FrontendEvent::TerminalInput { .. }
        | FrontendEvent::LoadPmConversation { .. }
        | FrontendEvent::LoadHomeConversation { .. }
        | FrontendEvent::LoadToday { .. }
        | FrontendEvent::LoadSessionHistory { .. }
        | FrontendEvent::LoadSessionWork { .. }
        | FrontendEvent::LoadTaskNotes { .. }
        | FrontendEvent::LoadStartByHand { .. }
        | FrontendEvent::LoadTaskTokens { .. }
        | FrontendEvent::LoadStartNote { .. }
        | FrontendEvent::LoadMergedChecks { .. }
        | FrontendEvent::LoadDecisionCounts { .. }
        | FrontendEvent::LoadPmOverview { .. }
        | FrontendEvent::LoadFinishedWork { .. }
        | FrontendEvent::LoadThemes { .. }
        | FrontendEvent::Repository { .. }
        | FrontendEvent::LoadContainers { .. }
        | FrontendEvent::LoadSpecs { .. }
        | FrontendEvent::LoadLandedMetric { .. }
        | FrontendEvent::LoadPmReports { .. }
        | FrontendEvent::LoadPmRequestTask { .. }
        | FrontendEvent::GetSchedulerProfiles
        | FrontendEvent::GetExecutionEnvironments
        | FrontendEvent::AddPoolAccount { .. }
        | FrontendEvent::SignInPoolAccount { .. }
        | FrontendEvent::SaveCopilotAccount { .. }
        | FrontendEvent::SaveApiKeyAccount { .. }
        | FrontendEvent::ModelServer { .. }
        | FrontendEvent::MovePoolAccount { .. }
        | FrontendEvent::UsePoolAccount { .. }
        | FrontendEvent::SetAccountOrder { .. }
        | FrontendEvent::SetAccountUsed { .. }
        | FrontendEvent::RenamePoolAccount { .. }
        | FrontendEvent::DeletePoolAccount { .. }
        | FrontendEvent::ResumeNextPoolAccount { .. }
        | FrontendEvent::PoolAccountLoginInput { .. }
        | FrontendEvent::ClosePoolAccountLogin { .. }
        | FrontendEvent::GetProjectEnvironmentSet
        | FrontendEvent::ListProjectPictures
        | FrontendEvent::GetProjectBaseBranch
        | FrontendEvent::ProjectTrust { take_back: false }
        | FrontendEvent::SetProjectEnvironmentSet { .. }
        | FrontendEvent::GetFirstRunSetup { .. }
        | FrontendEvent::GetSetupChecks
        | FrontendEvent::InspectProject { .. }
        | FrontendEvent::FindProjectFolders
        | FrontendEvent::PasteImage { .. }
        | FrontendEvent::PasteImageUploaded { .. }
        | FrontendEvent::AttachmentUploadFailed { .. }
        | FrontendEvent::AttachFiles { .. }
        | FrontendEvent::ReportKnowledgeError { .. }
        | FrontendEvent::ProjectViewReady { .. }
        | FrontendEvent::GetProjectExecutionStatus { .. }
        // Asked for every second while the list is open.
        | FrontendEvent::LoadCommandOutput { .. }
        | FrontendEvent::CheckKnowledgeRevision { .. } => return None,
    };
    Some(log)
}

pub(super) fn log_frontend_user_action(client_id: &str, event: &FrontendEvent) {
    let Some(log) = frontend_user_action_log(event) else {
        return;
    };
    tracing::info!(
        target: "gwt_ui_action",
        client_id = %client_id,
        action = %log.action,
        surface = %log.surface,
        window_id = %log.window_id,
        ui_target = %log.ui_target,
        profile_name = %log.profile_name,
        env_keys = %log.env_keys,
        env_var_count = log.env_var_count as u64,
        disabled_env_count = log.disabled_env_count as u64,
        agent_id = %log.agent_id,
        count = log.count as u64,
        mode = %log.mode,
        forced = log.forced,
        "frontend user action"
    );
}
