//! Settings > PM: how every PM of this computer is, and the standing
//! instructions they follow (settings-and-profiles FR-039, FR-040). Read when
//! a settings screen asks, never on a timer.

use gwt::{
    pm_registry,
    pm_review::{self, Place, ReviewRequest, Running},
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

struct ReviewAnswer {
    proxy: AppEventProxy,
    client_id: ClientId,
    request_id: u64,
    places: Vec<Place>,
    request: ReviewRequest,
}

impl ReviewAnswer {
    fn place(&self) -> Option<&Place> {
        let key = self.request.shown()?;
        self.places.iter().find(|place| place.project_key == key)
    }

    fn send(&self, error: Option<String>) {
        let answer = BackendEvent::PmReview {
            request_id: self.request_id,
            enabled: gwt::pm_audit::is_on(),
            projects: pm_review::rows(&self.places),
            shown: self.place().map(pm_review::show).map(Box::new),
            error,
        };
        self.proxy
            .send(UserEvent::Dispatch(vec![OutboundEvent::reply(
                &self.client_id,
                answer,
            )]));
    }

    fn review(self) {
        let error = match (&self.request, self.place()) {
            (ReviewRequest::Status { .. }, _) => None,
            (ReviewRequest::Switch { enabled, .. }, _) => pm_review::switch(*enabled).err(),
            (_, None) => Some("This project is not open any more.".into()),
            (
                ReviewRequest::Needless {
                    decision, needless, ..
                },
                Some(place),
            ) => pm_review::mark(&place.root, decision, *needless).err(),
            (ReviewRequest::Run { .. }, Some(place)) => match Running::start(&place.root) {
                None => None,
                Some(running) => {
                    let root = place.root.clone();
                    self.send(None);
                    // The shared threads are for what is over soon.
                    gwt_core::named_thread::spawn("gwt-pm-check", move || {
                        let checked = pm_review::check_now(&root);
                        drop(running);
                        if let Ok(audit) = &checked {
                            let told = crate::pm_audit_watch::told(&root, audit);
                            self.proxy
                                .send(UserEvent::Dispatch(told.into_iter().collect()));
                        }
                        self.send(checked.err());
                    });
                    return;
                }
            },
        };
        self.send(error);
    }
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
            (!detail.is_empty()).then(|| gwt::pm_hold::shown(detail))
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
        } else if let Some(limit) = self.pm_start_waits(root) {
            row.state = PmCondition::Limit;
            row.returns_at = limit.returns_at;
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

    /// How the PMs did. A check a person starts takes minutes, so it answers
    /// at once that it goes on, and again when it is over.
    pub(super) fn pm_review_events(
        &self,
        client_id: ClientId,
        request_id: u64,
        request: ReviewRequest,
    ) -> Vec<OutboundEvent> {
        let places: Vec<Place> = self
            .listed_tabs()
            .filter(|tab| tab.kind == gwt::ProjectKind::Git)
            .filter_map(|tab| {
                Some(Place {
                    project_key: self.project_key_for_tab(&tab.id)?.to_string(),
                    name: tab.title.clone(),
                    root: tab.project_root.clone(),
                })
            })
            .collect();
        let answer = ReviewAnswer {
            proxy: self.proxy.clone(),
            client_id: client_id.clone(),
            request_id,
            places,
            request,
        };
        match self.blocking_tasks.try_spawn(move || answer.review()) {
            Ok(()) => Vec::new(),
            Err(_) => vec![OutboundEvent::reply(
                client_id,
                BackendEvent::PmReview {
                    request_id,
                    enabled: gwt::pm_audit::is_on(),
                    projects: Vec::new(),
                    shown: None,
                    error: Some("gwt is busy. Try again.".into()),
                },
            )],
        }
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
