//! What was going on when gwt ended goes on as soon as any page of gwt is
//! open, without opening each project (project-per-browser-tab FR-PW-010).
use super::*;
use gwt::project_execution_policy::{last_open_receipt, ActualViewReceipt};
use gwt_core::project_execution_policy::{self as store, Choice, EffectState};
use std::collections::VecDeque;

/// Every project brings its Project Manager and its agents, so they follow one
/// another and not all at once.
const BETWEEN_PROJECTS: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct HomeStart {
    /// The tabs of the projects that were open when gwt started.
    restored: HashSet<String>,
    pub(super) waiting: VecDeque<String>,
    next_at: Option<Instant>,
}

/// "Run automatically" of the project decides, as Home and its page show it.
/// `None` when the person closed the project after they last opened it.
fn receipt_of_restored(root: &Path) -> Option<ActualViewReceipt> {
    let policy = store::load(root).ok()?;
    let open_when_gwt_ended = match policy.choice {
        None => true,
        Some(choice) => {
            last_open_receipt(root)
                .is_some_and(|receipt| receipt.admitted_policy_revision == policy.revision)
                && (choice != Choice::Stop
                    || policy
                        .last_operation()
                        .is_some_and(|operation| operation.effect_state == EffectState::Confirmed))
        }
    };
    let runs_by_itself = gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(root))
        .is_ok_and(|prefs| prefs.enabled)
        && gwt::pm_registry::load_pm_prefs(&gwt::pm_registry::pm_prefs_path_for_repo_path(root))
            .is_ok_and(|prefs| !prefs.settings.paused);
    (open_when_gwt_ended && runs_by_itself).then(|| ActualViewReceipt {
        receipt_id: uuid::Uuid::new_v4().to_string(),
        accepted_at: gwt_core::timestamp::UtcTimestamp::now(),
        admitted_policy_revision: policy.revision,
    })
}

impl AppRuntime {
    pub(super) fn remember_restored_projects(&mut self) {
        let tabs = self.tabs.iter().map(|tab| tab.id.clone());
        self.home_start.waiting = tabs.collect();
        self.home_start.restored = self.home_start.waiting.iter().cloned().collect();
    }

    /// The person closed the project, so only opening it starts it again.
    pub(super) fn forget_restored_project(&mut self, tab_id: &str) {
        self.home_start.restored.remove(tab_id);
    }

    /// The person changed whether the project runs by itself.
    pub(super) fn look_again_at_restored_project(&mut self, tab_id: &str) {
        if self.home_start.restored.contains(tab_id)
            && !self.home_start.waiting.iter().any(|tab| tab == tab_id)
        {
            self.home_start.waiting.push_back(tab_id.into());
        }
    }

    /// `page_open`: a page of gwt is connected, whichever it is.
    pub(crate) fn follow_home(&mut self, page_open: bool, now: Instant) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        if !page_open {
            for context in self.project_contexts() {
                if self
                    .project_state(&context)
                    .is_some_and(|state| state.project_views.home.is_some())
                {
                    events.extend(self.set_home_receipt(&context, None));
                    self.look_again_at_restored_project(&context.tab_id);
                }
            }
            return events;
        }
        if self.home_start.next_at.is_some_and(|at| now < at) {
            return events;
        }
        while let Some(tab_id) = self.home_start.waiting.pop_front() {
            let Some(context) = self.project_context(&tab_id) else {
                continue;
            };
            let receipt = receipt_of_restored(&context.project_root);
            let had = self
                .project_state(&context)
                .is_some_and(|state| state.project_views.home.is_some());
            if had == receipt.is_some() {
                continue;
            }
            let starts = receipt.is_some();
            events.extend(self.set_home_receipt(&context, receipt));
            if starts {
                self.home_start.next_at = Some(now + BETWEEN_PROJECTS);
                break;
            }
        }
        events
    }

    fn set_home_receipt(
        &mut self,
        context: &ProjectContext,
        receipt: Option<ActualViewReceipt>,
    ) -> Vec<OutboundEvent> {
        let starts = receipt.is_some();
        let Some(state) = self.project_state_mut(context) else {
            return Vec::new();
        };
        let views = &mut state.project_views;
        views.home = receipt;
        if !views.views.is_empty() {
            // A page of the project is open and says all of this already.
            return Vec::new();
        }
        views.revision += 1;
        if let Err(error) = self.persist_actual_project_views(context) {
            tracing::warn!(%error, project_root = %context.project_root.display(), "a project could not go on from Home");
            if let Some(state) = self.project_state_mut(context) {
                state.project_views.home = None;
            }
            return Vec::new();
        }
        if starts {
            tracing::info!(project_root = %context.project_root.display(), "a project goes on from Home");
            return self.project_opened_events(context);
        }
        vec![
            self.hub_state_broadcast(),
            OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::ProjectExecutionStatus {
                    status: self.project_execution_status(context, None),
                },
            ),
        ]
    }
}
