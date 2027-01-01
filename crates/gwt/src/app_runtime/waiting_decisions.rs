//! What waits for the person: decisions, merged tasks that only the person can
//! check, and agents that ask in their terminal (decision-queue FR-019). The menu bar counts it (tray-only-browser-front-door
//! FR-017), and the navigation marks its tasks. No page has to be open.

use gwt::cli::tray::menu::WaitingDecisions;

use super::*;

/// The newest count, and the number of the scan it came from.
#[derive(Debug, Default)]
pub(crate) struct WaitingDecisionsState {
    asked: u64,
    answered: u64,
    pub(super) now: WaitingDecisions,
    /// The tasks a decision waits about, by the folder of their project.
    pub(super) tasks: BTreeMap<PathBuf, std::collections::BTreeSet<u64>>,
}

impl AppRuntime {
    /// Count for a page that asks, unless the newest count is still on its way:
    /// every visible page asks each few seconds.
    pub(crate) fn follow_waiting_decisions(&mut self) {
        if self.waiting_decisions.asked == self.waiting_decisions.answered {
            self.scan_waiting_decisions();
        }
    }

    /// Count on a worker: the queues of the open projects, and the overall
    /// PM's own while it is on. These are the ones Home adds up.
    pub(crate) fn scan_waiting_decisions(&mut self) {
        // Two tabs of one folder share its queue, and each has its own agents.
        let mut roots = BTreeMap::<PathBuf, (usize, Vec<gwt::AskingAgentView>)>::new();
        for tab in self.listed_tabs() {
            let (checks, asking) = roots.entry(tab.project_root.clone()).or_default();
            *checks = self.own_checks_of(&tab.project_root).len();
            asking.extend(self.asking_agents_of(tab));
        }
        self.waiting_decisions.asked += 1;
        let scan = self.waiting_decisions.asked;
        let proxy = self.proxy.clone();
        let before = self.waiting_decisions.tasks.clone();
        let looks = Arc::clone(&self.task_sites.looks);
        let _ = self.blocking_tasks.try_spawn_reading(move || {
            let projects: Vec<_> = roots.keys().cloned().collect();
            if gwt::overall_pm::enabled() {
                roots.entry(gwt::overall_pm::home_root()).or_default();
            }
            let mut waiting = WaitingDecisions::default();
            let mut tasks = BTreeMap::new();
            for (root, (checks, asking)) in roots {
                let queue = gwt::pm_current::waiting_queue(&root);
                waiting.partial |= queue.is_none();
                // What could not be read now is what it was.
                let named = match &queue {
                    Some(queue) => queue.issues.clone(),
                    None => before.get(&root).cloned().unwrap_or_default(),
                };
                let queue = queue.unwrap_or_default();
                waiting.count += queue.count + checks + queue.without_its_own(asking).len();
                tasks.insert(root, named);
            }
            proxy.send(UserEvent::WaitingDecisionsCounted {
                scan,
                waiting,
                tasks,
            });
            // The same look finds what was finished since (task-site FR-020).
            looks.look(&projects, |towns| proxy.send(UserEvent::TownsRead(towns)));
        });
    }

    /// An older scan can end after a newer one; it changes nothing then. The
    /// answer is what the navigation has to change.
    pub(crate) fn waiting_decisions_counted(
        &mut self,
        scan: u64,
        waiting: WaitingDecisions,
        tasks: BTreeMap<PathBuf, std::collections::BTreeSet<u64>>,
    ) -> Vec<OutboundEvent> {
        if scan <= self.waiting_decisions.answered {
            return Vec::new();
        }
        self.waiting_decisions.answered = scan;
        self.waiting_decisions.now = waiting;
        if self.waiting_decisions.tasks == tasks {
            return Vec::new();
        }
        self.waiting_decisions.tasks = tasks;
        self.side_list_change().into_iter().collect()
    }
}
