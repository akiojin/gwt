//! What waits for the person, as the menu bar counts it: decisions, and agents
//! that ask in their terminal (tray-only-browser-front-door FR-017). No page has to be open.

use gwt::cli::tray::menu::WaitingDecisions;

use super::*;

/// The newest count, and the number of the scan it came from.
#[derive(Debug, Default)]
pub(crate) struct WaitingDecisionsState {
    asked: u64,
    answered: u64,
    pub(super) now: WaitingDecisions,
}

impl AppRuntime {
    /// Count on a worker: the queues of the open projects, and the overall
    /// PM's own while it is on. These are the ones Home adds up.
    pub(crate) fn scan_waiting_decisions(&mut self) {
        // Two tabs of one folder share its queue, and each has its own agents.
        let mut roots = BTreeMap::<PathBuf, Vec<gwt::AskingAgentView>>::new();
        for tab in self.listed_tabs() {
            let asking = roots.entry(tab.project_root.clone()).or_default();
            asking.extend(self.asking_agents_of(tab));
        }
        self.waiting_decisions.asked += 1;
        let scan = self.waiting_decisions.asked;
        let proxy = self.proxy.clone();
        let _ = self.blocking_tasks.try_spawn(move || {
            if gwt::overall_pm::enabled() {
                roots.entry(gwt::overall_pm::home_root()).or_default();
            }
            let mut waiting = WaitingDecisions::default();
            for (root, asking) in roots {
                let queue = gwt::pm_current::waiting_queue(&root);
                waiting.partial |= queue.is_none();
                let queue = queue.unwrap_or_default();
                waiting.count += queue.count + queue.without_its_own(asking).len();
            }
            proxy.send(UserEvent::WaitingDecisionsCounted { scan, waiting });
        });
    }

    /// An older scan can end after a newer one; it changes nothing then.
    pub(crate) fn waiting_decisions_counted(&mut self, scan: u64, waiting: WaitingDecisions) {
        if scan > self.waiting_decisions.answered {
            self.waiting_decisions.answered = scan;
            self.waiting_decisions.now = waiting;
        }
    }
}
