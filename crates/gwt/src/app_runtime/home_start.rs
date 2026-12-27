//! What was going on when gwt ended goes on as soon as any page of gwt is
//! open, without opening each project (project-per-browser-tab FR-PW-010).
use super::*;
use gwt::project_execution_policy::{last_opened, note_opened, ActualViewReceipt};
use gwt_core::project_execution_policy::{self as store, Choice, EffectState, Policy};
use std::collections::VecDeque;

/// Every project brings its Project Manager and its agents, so they follow one
/// another and not all at once.
const BETWEEN_PROJECTS: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct HomeStart {
    /// The tabs of the projects that were open when gwt ended.
    restored: HashMap<String, Restored>,
    pub(super) waiting: VecDeque<String>,
    pub(super) next_at: Option<Instant>,
}

struct Restored {
    /// Another choice of the person ends what was going on.
    policy_revision: u64,
    /// Whether tasks were on when last looked at. The PM and a command switch
    /// them too, and only the status tells.
    tasks_on: Option<bool>,
}

/// The policy of a project that was open when gwt ended. `None` when the
/// person closed it after they last opened it.
fn open_when_gwt_ended(root: &Path) -> Option<Policy> {
    let policy = store::load(root).ok()?;
    let opened_after = policy.choice.is_none() || last_opened(root) == Some(policy.revision);
    let settled = policy.choice != Some(Choice::Stop)
        || policy
            .last_operation()
            .is_some_and(|operation| operation.effect_state == EffectState::Confirmed);
    (opened_after && settled).then_some(policy)
}

/// "Run automatically" of the project decides, as Home and its page show it.
fn runs_by_itself(root: &Path) -> bool {
    gwt::load_scheduler_prefs(&gwt::scheduler_prefs_path_for_repo_path(root))
        .is_ok_and(|prefs| prefs.enabled)
        && gwt::pm_registry::load_pm_prefs(&gwt::pm_registry::pm_prefs_path_for_repo_path(root))
            .is_ok_and(|prefs| !prefs.settings.paused)
}

impl AppRuntime {
    /// Before this run saves its own observation over the last one.
    pub(super) fn remember_restored_projects(&mut self) {
        self.home_start.waiting.clear();
        for tab in &self.tabs {
            let Some(policy) = open_when_gwt_ended(&tab.project_root) else {
                continue;
            };
            if policy.choice.is_some() {
                let _ = note_opened(&tab.project_root, policy.revision);
            }
            self.home_start.waiting.push_back(tab.id.clone());
            self.home_start.restored.insert(
                tab.id.clone(),
                Restored {
                    policy_revision: policy.revision,
                    tasks_on: None,
                },
            );
        }
    }

    /// The person closed the project, so only opening it starts it again.
    pub(super) fn forget_restored_project(&mut self, tab_id: &str) {
        self.home_start.restored.remove(tab_id);
    }

    /// The person changed whether the project runs by itself.
    pub(super) fn look_again_at_restored_project(&mut self, tab_id: &str) {
        if self.home_start.restored.contains_key(tab_id)
            && !self.home_start.waiting.iter().any(|tab| tab == tab_id)
        {
            self.home_start.waiting.push_back(tab_id.into());
        }
    }

    /// The person stopped the project. An open page of it still holds it open.
    pub(super) fn stop_from_home(&mut self, context: &ProjectContext) -> Vec<OutboundEvent> {
        if self.goes_on_from_home(context) {
            return self.set_home_receipt(context, None).unwrap_or_default();
        }
        Vec::new()
    }

    fn goes_on_from_home(&self, context: &ProjectContext) -> bool {
        self.project_state(context)
            .is_some_and(|state| state.project_views.home.is_some())
    }

    /// `page_open`: a page of gwt is connected, whichever it is.
    pub(crate) fn follow_home(&mut self, page_open: bool, now: Instant) -> Vec<OutboundEvent> {
        let mut events = Vec::new();
        if !page_open {
            for context in self.project_contexts() {
                if self.goes_on_from_home(&context) {
                    events.extend(self.set_home_receipt(&context, None).unwrap_or_default());
                    self.look_again_at_restored_project(&context.tab_id);
                }
            }
            return events;
        }
        self.notice_switched_tasks();
        if self.home_start.next_at.is_some_and(|at| now < at) {
            return events;
        }
        while let Some(tab_id) = self.home_start.waiting.pop_front() {
            let Some(context) = self.project_context(&tab_id) else {
                continue;
            };
            let Some(revision) = self
                .home_start
                .restored
                .get(&tab_id)
                .map(|restored| restored.policy_revision)
            else {
                continue;
            };
            let root = &context.project_root;
            let receipt = (store::load(root).is_ok_and(|policy| policy.revision == revision)
                && runs_by_itself(root))
            .then(|| ActualViewReceipt {
                receipt_id: uuid::Uuid::new_v4().to_string(),
                accepted_at: gwt_core::timestamp::UtcTimestamp::now(),
                admitted_policy_revision: revision,
            });
            if self.goes_on_from_home(&context) == receipt.is_some() {
                continue;
            }
            let starts = receipt.is_some();
            match self.set_home_receipt(&context, receipt) {
                Some(more) => events.extend(more),
                // Another gwt may still be leaving, so it is asked again.
                None if starts => self.home_start.waiting.push_back(tab_id),
                None => {}
            }
            if starts {
                self.home_start.next_at = Some(now + BETWEEN_PROJECTS);
                break;
            }
        }
        events
    }

    fn notice_switched_tasks(&mut self) {
        let mut switched = Vec::new();
        for (tab_id, restored) in &self.home_start.restored {
            let tasks_on = self
                .project_context(tab_id)
                .as_ref()
                .and_then(|context| self.project_state(context))
                .and_then(|state| {
                    let status = state.scheduler_status_cache.borrow();
                    status.as_ref().map(|status| status.enabled)
                });
            if tasks_on.is_some() && tasks_on != restored.tasks_on {
                switched.push((tab_id.clone(), tasks_on));
            }
        }
        for (tab_id, tasks_on) in switched {
            self.look_again_at_restored_project(&tab_id);
            if let Some(restored) = self.home_start.restored.get_mut(&tab_id) {
                restored.tasks_on = tasks_on;
            }
        }
    }

    /// `None` when it could not be saved, and nothing starts then.
    fn set_home_receipt(
        &mut self,
        context: &ProjectContext,
        receipt: Option<ActualViewReceipt>,
    ) -> Option<Vec<OutboundEvent>> {
        let starts = receipt.is_some();
        let views = &mut self.project_state_mut(context)?.project_views;
        views.home = receipt;
        if starts {
            // A failed save revokes the receipt it carried, so a new start
            // never goes by an earlier one.
            views.last_open_receipt = views.home.clone();
        }
        if !views.views.is_empty() {
            // A page of the project is open and says all of this already.
            return Some(Vec::new());
        }
        views.revision += 1;
        let saved = self.persist_actual_project_views(context);
        let views = &mut self.project_state_mut(context)?.project_views;
        if let Err(error) = saved {
            views.home = None;
            tracing::warn!(%error, project_root = %context.project_root.display(), "a project could not go on from Home");
            return None;
        }
        views.observation_unavailable = false;
        if starts {
            tracing::info!(project_root = %context.project_root.display(), "a project goes on from Home");
            return Some(self.project_opened_events(context));
        }
        Some(vec![
            self.hub_state_broadcast(),
            OutboundEvent::project(
                context.project_key.clone(),
                BackendEvent::ProjectExecutionStatus {
                    status: self.project_execution_status(context, None),
                },
            ),
        ])
    }
}
