//! What waits for the person: decisions, merged tasks that only the person can
//! check, and agents that ask in their terminal (decision-queue FR-019). The menu bar counts it (tray-only-browser-front-door
//! FR-017), and the navigation marks its tasks. No page has to be open.

use gwt::{cli::tray::menu::WaitingDecisions, task_state::TaskNotes};

use super::*;

/// The newest count, and the number of the scan it came from.
#[derive(Debug, Default)]
pub(crate) struct WaitingDecisionsState {
    asked: u64,
    answered: u64,
    pub(super) now: WaitingDecisions,
    /// What is written about the tasks, by the folder of their project.
    pub(super) tasks: BTreeMap<PathBuf, TaskNotes>,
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
        type Asked = (
            usize,
            Vec<gwt::AskingAgentView>,
            std::collections::BTreeSet<u64>,
        );
        let mut roots = BTreeMap::<PathBuf, Asked>::new();
        for tab in self.listed_tabs() {
            let (checks, asking, left) = roots.entry(tab.project_root.clone()).or_default();
            *checks = self.own_checks_of(&tab.project_root).len();
            asking.extend(self.asking_agents_of(tab));
            left.extend(self.failures_out_of_the_queue(tab));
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
            for (root, (checks, asking, left)) in roots {
                let queue = gwt::pm_current::waiting_queue(&root);
                waiting.partial |= queue.is_none();
                let named = gwt::pm_current::task_notes(&root, before.get(&root), &left);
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
        tasks: BTreeMap<PathBuf, TaskNotes>,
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
        self.side_list_change()
    }
}
