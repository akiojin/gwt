//! Command decoding and event scoping for the authenticated mobile transport.

use gwt_core::repo_hash::ProjectKey;
use serde::Deserialize;

use crate::{
    mobile_host::transport::MAX_FRAME_BYTES,
    persistence::WindowPlacement,
    project_runtime::agent_dispatch::collect_running_agents,
    protocol::{AppStateView, BackendEvent, ProjectTabView, WorkspaceView},
};

/// Build a delivery candidate from one Host-selected Project tab and the current
/// pane scope. The caller still checks live authorization at send time.
pub fn build_mobile_snapshot(
    app_version: &str,
    tab: &ProjectTabView,
    authorized_project: &ProjectKey,
    source_project: &ProjectKey,
    allows_pane: impl Fn(&str) -> bool,
) -> Option<BackendEvent> {
    if source_project != authorized_project || tab.project_key != authorized_project.as_str() {
        return None;
    }

    let windows: Vec<_> = tab
        .workspace
        .windows
        .iter()
        .filter(|pane| allows_pane(&pane.id))
        .cloned()
        .map(|mut pane| {
            pane.placement = WindowPlacement::Surface;
            pane.is_pm = false;
            pane.pm_activity = None;
            pane
        })
        .collect();
    let running_agents = collect_running_agents(&windows);
    let mobile_tab = ProjectTabView {
        id: tab.id.clone(),
        project_key: tab.project_key.clone(),
        title: tab.title.clone(),
        project_root: tab.project_root.clone(),
        project_scope: tab.project_scope.clone(),
        kind: tab.kind,
        workspace: WorkspaceView {
            windows,
            work_items: Vec::new(),
        },
        running_agent_count: running_agents.len() as u32,
        running_agents,
        execution: None,
    };

    Some(BackendEvent::WorkspaceState {
        workspace: AppStateView {
            app_version: app_version.to_owned(),
            active_tab_id: Some(mobile_tab.id.clone()),
            tabs: vec![mobile_tab],
            recent_projects: Vec::new(),
        },
    })
}

/// Check whether the event is eligible for mobile delivery. The caller supplies
/// trusted Host provenance and the panes currently permitted in the authorized
/// Project. Live session authorization is checked separately at send time.
pub fn allows_backend_event(
    event: &BackendEvent,
    authorized_project: &ProjectKey,
    source_project: &ProjectKey,
    allows_pane: impl Fn(&str) -> bool,
) -> bool {
    if source_project != authorized_project {
        return false;
    }

    match event {
        BackendEvent::WorkspaceState { workspace } => {
            let [tab] = workspace.tabs.as_slice() else {
                return false;
            };
            tab.project_key == authorized_project.as_str()
                && workspace.active_tab_id.as_deref() == Some(tab.id.as_str())
                && workspace.recent_projects.is_empty()
                && tab.workspace.work_items.is_empty()
                && tab.execution.as_ref().is_none_or(|execution| {
                    execution.project_key == authorized_project.as_str()
                        && execution.operation_outcome.is_none()
                })
                && tab
                    .workspace
                    .windows
                    .iter()
                    .all(|window| window.pm_activity.is_none() && allows_pane(&window.id))
        }
        BackendEvent::TerminalOutput { id, .. }
        | BackendEvent::TerminalSnapshot { id, .. }
        | BackendEvent::TerminalPreview { id, .. } => allows_pane(id),
        _ => false,
    }
}

/// Decoded payload. The caller supplies the authenticated session and Project
/// and authorizes the command before processing it.
pub enum MobileCommand {
    SnapshotResync,
    TerminalInput {
        window: String,
        data: String,
        sequence: u64,
    },
}

#[derive(Debug, thiserror::Error)]
#[error("invalid mobile command frame")]
pub struct InvalidMobileCommand;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum WireCommand {
    SnapshotResync {},
    TerminalInput {
        window: String,
        data: String,
        sequence: String,
    },
}

/// Decode a bounded text message from the DataChannel.
pub fn decode_command(frame: &[u8], binary: bool) -> Result<MobileCommand, InvalidMobileCommand> {
    if binary || frame.len() > MAX_FRAME_BYTES {
        return Err(InvalidMobileCommand);
    }
    // Serde's internally tagged enums also accept positional arrays.
    if frame
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        != Some(b'{')
    {
        return Err(InvalidMobileCommand);
    }

    match serde_json::from_slice(frame).map_err(|_| InvalidMobileCommand)? {
        WireCommand::SnapshotResync {} => Ok(MobileCommand::SnapshotResync),
        WireCommand::TerminalInput {
            window,
            data,
            sequence,
        } => {
            if !sequence.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(InvalidMobileCommand);
            }
            let sequence = sequence.parse().map_err(|_| InvalidMobileCommand)?;
            Ok(MobileCommand::TerminalInput {
                window,
                data,
                sequence,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use gwt_core::repo_hash::ProjectKey;

    use super::{allows_backend_event, build_mobile_snapshot, decode_command, MobileCommand};
    use crate::{
        mobile_host::transport::MAX_FRAME_BYTES,
        persistence::{default_workspace_state, ProjectKind, WindowPlacement},
        project_runtime::agent_dispatch::collect_running_agents,
        protocol::{
            AppStateView, BackendEvent, HubStateView, ProjectExecutionStatusView, ProjectTabView,
            RecentProjectView, RunningAgentSummary, WorkspaceHistoryView, WorkspaceView,
        },
    };

    fn project_tab(project: &ProjectKey) -> ProjectTabView {
        ProjectTabView {
            id: "tab-1".into(),
            project_key: project.to_string(),
            title: "Project".into(),
            project_root: "/project".into(),
            project_scope: project.to_string(),
            kind: ProjectKind::Git,
            workspace: WorkspaceView {
                windows: default_workspace_state().windows,
                work_items: Vec::new(),
            },
            running_agent_count: 0,
            running_agents: Vec::new(),
            execution: None,
        }
    }

    #[test]
    fn builds_a_snapshot_from_only_the_authorized_project_and_panes() {
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let foreign = ProjectKey::parse("fedcba9876543210").unwrap();
        let mut tab = project_tab(&project);
        let allowed = &mut tab.workspace.windows[0];
        assert_eq!(allowed.id, "claude-1");
        allowed.dynamic_title = Some("Visible agent".into());
        allowed.is_pm = true;
        allowed.pm_activity = Some(crate::pm_activity::PmActivity::Starting);
        allowed.placement = WindowPlacement::IssuePreview {
            issue_window_id: "desktop-parent".into(),
            issue_number: 10,
        };
        let hidden = &mut tab.workspace.windows[1];
        hidden.dynamic_title = Some("Hidden agent".into());
        hidden.dynamic_title_detail = Some("private-branch".into());
        tab.running_agents = collect_running_agents(&tab.workspace.windows);
        tab.running_agent_count = tab.running_agents.len() as u32;
        assert_eq!(tab.running_agent_count, 2);
        tab.workspace.work_items.push(
            serde_json::from_value::<WorkspaceHistoryView>(serde_json::json!({
                "id": "work-1", "title": "Private Work", "status_category": "active",
                "created_at": "", "updated_at": "", "agents": [], "execution_containers": [],
                "board_refs": [], "related_workspace_ids": [], "events": []
            }))
            .unwrap(),
        );
        tab.execution = Some(
            serde_json::from_value::<ProjectExecutionStatusView>(serde_json::json!({
                "project_key": project.as_str(), "generation": 1, "revision": 1,
                "effective_state": "running", "start_reason": "private", "view_state": "ready",
                "lineage_summary": [], "observed_at": "", "degraded": false, "view_set_revision": 0
            }))
            .unwrap(),
        );

        let allows_pane = |id: &str| id == "claude-1";
        assert!(build_mobile_snapshot("1.0.0", &tab, &project, &foreign, allows_pane).is_none());
        let foreign_tab = project_tab(&foreign);
        assert!(
            build_mobile_snapshot("1.0.0", &foreign_tab, &project, &project, allows_pane).is_none()
        );
        let event = build_mobile_snapshot("1.0.0", &tab, &project, &project, allows_pane).unwrap();
        assert!(allows_backend_event(
            &event,
            &project,
            &project,
            allows_pane
        ));
        let BackendEvent::WorkspaceState { workspace } = event else {
            panic!("expected a workspace snapshot");
        };
        let [tab] = workspace.tabs.as_slice() else {
            panic!("expected one project tab");
        };
        assert_eq!(workspace.app_version, "1.0.0");
        assert!(tab.execution.is_none());
        let [pane] = tab.workspace.windows.as_slice() else {
            panic!("expected one permitted pane");
        };
        assert_eq!(pane.id, "claude-1");
        assert!(!pane.is_pm);
        assert_eq!(pane.placement, WindowPlacement::Surface);
        assert_eq!(tab.running_agent_count, 1);
        assert_eq!(
            tab.running_agents,
            [RunningAgentSummary {
                display_name: "Visible agent".into(),
                branch: None,
            }]
        );
    }

    #[test]
    fn allows_only_a_single_project_snapshot_with_authorized_panes() {
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let foreign = ProjectKey::parse("fedcba9876543210").unwrap();
        let mut workspace = AppStateView {
            app_version: "1.0.0".into(),
            tabs: vec![project_tab(&project)],
            active_tab_id: Some("tab-1".into()),
            recent_projects: Vec::new(),
        };
        let allows = |workspace, source| {
            allows_backend_event(
                &BackendEvent::WorkspaceState { workspace },
                &project,
                source,
                |id| id == "claude-1",
            )
        };
        assert!(!allows(workspace.clone(), &project));
        workspace.tabs[0].workspace.windows.truncate(1);
        assert!(allows(workspace.clone(), &project));
        assert!(!allows(workspace.clone(), &foreign));
        workspace.tabs.push(workspace.tabs[0].clone());
        assert!(!allows(workspace.clone(), &project));
        workspace.tabs.pop();
        workspace.recent_projects.push(RecentProjectView {
            path: "/other-project".into(),
            title: "Other Project".into(),
            kind: ProjectKind::Git,
            project_key: Some(foreign.to_string()),
        });
        assert!(!allows(workspace.clone(), &project));
        workspace.recent_projects.clear();
        workspace.tabs[0].workspace.windows[0].pm_activity =
            Some(crate::pm_activity::PmActivity::Starting);
        assert!(!allows(workspace.clone(), &project));
        workspace.tabs[0].workspace.windows[0].pm_activity = None;
        workspace.tabs[0].project_key = foreign.to_string();
        assert!(!allows(workspace, &project));
    }

    #[test]
    fn accepts_only_allowed_terminal_events_from_the_bound_project() {
        let project = ProjectKey::parse("0123456789abcdef").unwrap();
        let foreign = ProjectKey::parse("fedcba9876543210").unwrap();
        let allows = |event: &BackendEvent, source: &ProjectKey| {
            allows_backend_event(event, &project, source, |id| id == "pane-1")
        };
        let output = |id: &str| BackendEvent::TerminalOutput {
            id: id.into(),
            data_base64: "YQ==".into(),
        };
        assert!(allows(&output("pane-1"), &project));
        assert!(allows(
            &BackendEvent::TerminalSnapshot {
                id: "pane-1".into(),
                data_base64: "YQ==".into(),
            },
            &project,
        ));
        assert!(allows(
            &BackendEvent::TerminalPreview {
                id: "pane-1".into(),
                text: "a".into(),
            },
            &project,
        ));
        assert!(!allows(&output("pane-1"), &foreign));
        assert!(!allows(&output("pane-2"), &project));
        assert!(!allows(
            &BackendEvent::HubState {
                hub: HubStateView {
                    orphan_daemons: Vec::new(),
                    app_version: "1.0.0".into(),
                    projects: Vec::new(),
                    recent_projects: Vec::new(),
                },
            },
            &project,
        ));
        assert!(!allows(
            &BackendEvent::ProjectViewChallenge {
                project_key: project.to_string(),
                generation: 1,
                nonce: "private".into(),
            },
            &project,
        ));
    }

    #[test]
    fn decodes_only_the_mobile_command_payload() {
        assert!(matches!(
            decode_command(br#"{"type":"snapshot_resync"}"#, false),
            Ok(MobileCommand::SnapshotResync)
        ));
        for sequence in [0, u64::MAX] {
            let frame = format!(
                r#"{{"type":"terminal_input","window":"pane-1","data":"日本\r","sequence":"{sequence}"}}"#
            );
            assert!(matches!(
                decode_command(frame.as_bytes(), false),
                Ok(MobileCommand::TerminalInput { window, data, sequence: decoded })
                    if window == "pane-1" && data == "日本\r" && decoded == sequence
            ));
        }
    }

    #[test]
    fn rejects_binary_malformed_and_oversized_frames() {
        let snapshot = br#"{"type":"snapshot_resync"}"#;
        assert!(decode_command(snapshot, true).is_err());
        assert!(decode_command(b"{", false).is_err());
        let mut invalid_utf8 =
            br#"{"type":"terminal_input","window":"pane-1","sequence":"0","data":""#.to_vec();
        invalid_utf8.extend_from_slice(b"\xff\"}");
        assert!(decode_command(&invalid_utf8, false).is_err());

        let mut frame = snapshot.to_vec();
        frame.resize(MAX_FRAME_BYTES, b' ');
        assert!(decode_command(&frame, false).is_ok());
        frame.push(b' ');
        assert!(decode_command(&frame, false).is_err());
    }

    #[test]
    fn rejects_extra_authority_generic_commands_and_duplicate_fields() {
        for frame in [
            r#"{"type":"snapshot_resync","project":"other"}"#,
            r#"{"type":"terminal_input","window":"pane-1","data":"","sequence":"0","client":"other"}"#,
            r#"{"type":"terminal_input","window":"pane-1","data":"","sequence":"0","session":"other"}"#,
            r#"{"type":"terminal_input","window":"pane-1","data":"","sequence":"0","sequence":"1"}"#,
            r#"{"type":"snapshot_resync","type":"snapshot_resync"}"#,
            r#"{"type":"frontend_ready"}"#,
            r#"{"type":"pane_send_input","id":"pane-1","data":""}"#,
            r#"{"type":"stop_window","id":"pane-1"}"#,
            r#"{"type":"unknown"}"#,
            r#"["snapshot_resync"]"#,
            r#"["terminal_input","pane-1","","0"]"#,
        ] {
            assert!(decode_command(frame.as_bytes(), false).is_err(), "{frame}");
        }
    }

    #[test]
    fn requires_a_decimal_u64_string_for_the_sequence() {
        for sequence in [
            r#""""#,
            r#""+1""#,
            r#""-1""#,
            r#"" 1""#,
            r#""1 ""#,
            r#""1e0""#,
            r#""18446744073709551616""#,
            "1",
        ] {
            let frame = format!(
                r#"{{"type":"terminal_input","window":"pane-1","data":"","sequence":{sequence}}}"#
            );
            assert!(decode_command(frame.as_bytes(), false).is_err(), "{frame}");
        }
    }
}
