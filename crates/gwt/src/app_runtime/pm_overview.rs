//! Settings > PM: how every PM of this computer is, and the standing
//! instructions they follow (settings-and-profiles FR-039, FR-040). Read when
//! a settings screen asks, never on a timer.

use gwt::{
    pm_registry,
    protocol::{PmCondition, PmRow},
    standing_instructions::{self, StandingRequest},
};

use super::*;

/// What a PM that does not run left behind: why it could not start.
fn with_start_block(mut row: PmRow, root: &Path) -> PmRow {
    if row.state != PmCondition::Stopped {
        return row;
    }
    let prefs = pm_registry::load_pm_prefs(&pm_registry::pm_prefs_path_for_repo_path(root));
    if let Some(block) = prefs.ok().and_then(|prefs| prefs.start_block) {
        row.state = PmCondition::Blocked;
        row.detail = Some(block.reason);
        row.next_step = Some(block.required_operation);
        row.block = Some(block.kind);
    }
    row
}

impl AppRuntime {
    pub(super) fn pm_row(&self, tab: &ProjectTabRuntime) -> Option<(PmRow, PathBuf)> {
        if tab.kind != gwt::ProjectKind::Git {
            return None;
        }
        let root = &tab.project_root;
        let state = self.project_state_for_tab(&tab.id)?;
        let window = self
            .pm_session_for_root(root)
            .and_then(|session| self.live_pm_window_id(session));
        let detail = |id: &str| {
            let detail = self.window_details.get(id)?.trim();
            (!detail.is_empty()).then(|| detail.to_string())
        };
        let mut row = PmRow {
            project_key: state.context.project_key.to_string(),
            name: tab.title.clone(),
            state: PmCondition::Stopped,
            detail: None,
            next_step: None,
            block: None,
            returns_at: None,
        };
        if let Some(window) = &window {
            row.state = match self.window_status(window) {
                Some(WindowProcessStatus::Starting) => PmCondition::Starting,
                Some(WindowProcessStatus::Waiting) => PmCondition::Waiting,
                _ => PmCondition::Running,
            };
            if let Some(limit) = self.window_quota_wait(window) {
                row.state = PmCondition::Limit;
                row.returns_at = limit.returns_at;
            } else if row.state == PmCondition::Waiting {
                row.detail = detail(window);
            }
        } else if self.pm_start_in_flight(&state.context) {
            row.state = PmCondition::Starting;
        }
        Some((row, root.clone()))
    }

    pub(super) fn pm_overview_events(
        &self,
        client_id: ClientId,
        request_id: u64,
    ) -> Vec<OutboundEvent> {
        let on = self.overall_pm_is_on();
        let mut overall = None;
        let mut projects = Vec::new();
        for tab in &self.tabs {
            let row = self.pm_row(tab);
            if !tab.is_overall_pm_home() {
                projects.extend(row);
            } else if on {
                overall = row;
            }
        }
        let proxy = self.proxy.clone();
        let reply_to = client_id.clone();
        let spawned = self.blocking_tasks.try_spawn_reading(move || {
            let whole = |(row, root): (PmRow, PathBuf)| with_start_block(row, &root);
            let mut overall = overall.map(whole);
            if let Some(row) = &mut overall {
                row.name = "Overall PM".into();
            }
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &reply_to,
                BackendEvent::PmOverview {
                    request_id,
                    overall_on: on,
                    overall,
                    projects: projects.into_iter().map(whole).collect(),
                },
            )]));
        });
        if let Err(error) = spawned {
            tracing::warn!(%error, "the PMs could not be read for the settings");
        }
        Vec::new()
    }

    pub(super) fn standing_instructions_events(
        &self,
        context: Option<&ProjectContext>,
        client_id: ClientId,
        request_id: u64,
        request: StandingRequest,
    ) -> Vec<OutboundEvent> {
        let project = context.and_then(|context| self.pm_project_root(context));
        let proxy = self.proxy.clone();
        let reply_to = client_id.clone();
        let spawned = self.blocking_tasks.try_spawn(move || {
            let project = project.as_deref();
            let error = standing_instructions::apply(project, &request).err();
            proxy.send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &reply_to,
                BackendEvent::StandingInstructions {
                    request_id,
                    lists: standing_instructions::lists(project),
                    error,
                },
            )]));
        });
        match spawned {
            Ok(()) => Vec::new(),
            Err(_) => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::StandingInstructions {
                    request_id,
                    lists: Vec::new(),
                    error: Some("gwt is busy. Try again.".into()),
                },
            )],
        }
    }
}
