//! The decisions that wait for the person, as the menu bar shows them
//! (tray-only-browser-front-door FR-017). No page has to be open.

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
        let mut roots: Vec<_> = self
            .listed_tabs()
            .map(|tab| tab.project_root.clone())
            .collect();
        roots.sort();
        roots.dedup();
        self.waiting_decisions.asked += 1;
        let scan = self.waiting_decisions.asked;
        let proxy = self.proxy.clone();
        let _ = self.blocking_tasks.try_spawn(move || {
            if gwt::overall_pm::enabled() {
                roots.push(gwt::overall_pm::home_root());
            }
            let mut waiting = WaitingDecisions::default();
            for root in roots {
                match gwt::pm_current::waiting_decisions(&root) {
                    Some(count) => waiting.count += count,
                    None => waiting.partial = true,
                }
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
