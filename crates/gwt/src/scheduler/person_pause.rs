//! A task whose agent was told in its terminal to stop (managed-hooks-v2
//! FR-154, FR-156). The words are read and kept by the hooks of that agent;
//! here the scheduler stops what it would do by itself: a review, a merge, a
//! new start. Nothing is closed, thrown away or undone, and it all goes on when
//! the agent is told to go on, or somebody queues the task again.
use super::*;

/// What the agent of a task was last told, as its hooks kept it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PersonPauseReading {
    /// No agent of this task runs, or its record cannot be tied to it.
    #[default]
    Unknown,
    GoesOn,
    PausedSince(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonPause {
    pub since: String,
    /// The pull request whose auto-merge gwt called off for this pause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_off: Option<u64>,
}

const PAUSED_IN_TERMINAL: &str = "Paused in its terminal";

/// What the PM is asked once a paused task goes on. gwt turned the auto-merge
/// off for the pause, and does not turn it on itself.
const WENT_ON_STEERING: &str =
    "The task was paused in its terminal and goes on. Turn auto-merge on again if it is off and the pull request should still merge.";

impl SchedulerState {
    pub fn person_pause(&self, issue_number: u64) -> Option<&PersonPause> {
        self.autonomous_record(issue_number)?.person_pause.as_ref()
    }

    pub(crate) fn observe_person_pauses(
        &mut self,
        observations: &BTreeMap<u64, SchedulerExecutionObservation>,
        now: &str,
    ) {
        for (&issue_number, observation) in observations {
            match &observation.person_pause {
                PersonPauseReading::Unknown => {}
                PersonPauseReading::PausedSince(since) => {
                    if self
                        .person_pause(issue_number)
                        .is_none_or(|pause| pause.since != *since)
                    {
                        self.autonomous_record_mut(issue_number).person_pause = Some(PersonPause {
                            since: since.clone(),
                            merge_off: None,
                        });
                        self.push_unconditional_notice(
                            "info",
                            issue_number,
                            format!("Issue #{issue_number} is paused in its terminal: no review, merge or new start until it is told to go on"),
                        );
                    }
                }
                PersonPauseReading::GoesOn => {
                    if self.person_pause(issue_number).is_none() {
                        continue;
                    }
                    let ended = self.autonomous_record_mut(issue_number).person_pause.take();
                    if ended.is_some_and(|pause| pause.merge_off.is_some()) {
                        self.request_autonomous_steering(issue_number, WENT_ON_STEERING, now);
                    }
                }
            }
        }
    }

    /// Keep the pull request of a paused task where it is: no review starts and
    /// nothing merges. `false` when the task is not paused.
    pub(crate) fn hold_paused_pull_request(&mut self, issue_number: u64, pr_number: u64) -> bool {
        let Some(pause) = self.person_pause(issue_number).cloned() else {
            return false;
        };
        if pause.merge_off != Some(pr_number) {
            // The repository may turn auto-merge on as soon as a pull request
            // opens, so this does not depend on how far the task got.
            ensure_auto_merge_disarm_effect(
                &mut self.pending_effects,
                self.effect_authority_epoch,
                &format!("pause:{issue_number}:{pr_number}:{}", pause.since),
                issue_number,
                pr_number,
            );
            self.autonomous_record_mut(issue_number)
                .person_pause
                .as_mut()
                .expect("paused above")
                .merge_off = Some(pr_number);
        }
        match self.autonomous_record(issue_number).map(|record| record.phase) {
            // The review stands. Its gate looks again when the task goes on.
            Some(AutonomousPhase::Delivering) => {
                self.set_autonomous_phase(issue_number, AutonomousPhase::Reviewing);
            }
            Some(AutonomousPhase::Reviewing) => {}
            _ => self.hold_review_dispatch(
                issue_number,
                AutonomousReviewDispatchHold {
                    reason: format!(
                        "Issue #{issue_number} is paused in its terminal since {}; no review is dispatched",
                        pause.since
                    ),
                    since: pause.since,
                    maker_waits: false,
                },
            ),
        }
        true
    }

    /// A paused task whose agent is gone stays stopped, as one stopped on its
    /// own screen, instead of starting again by itself.
    pub(crate) fn stop_paused_tasks_without_agent(&mut self, now: &str) {
        let gone: Vec<(u64, String)> = self
            .autonomous_records
            .values()
            .filter_map(|record| Some((record.issue_number, record.person_pause.clone()?.since)))
            .filter(|(number, _)| {
                !self.active_launches.contains(number)
                    && !self.process_held_issues.contains(number)
                    && self.pending_launch_delivery_id(*number).is_none()
            })
            .collect();
        for (issue_number, since) in gone {
            self.autonomous_record_mut(issue_number).person_pause = None;
            if self.merged_issues.contains(&issue_number)
                || self.issue_is_closed(issue_number)
                || self.stop_only_reason(issue_number).is_some()
            {
                continue;
            }
            self.adopt_stopped_terminal_state(issue_number, PAUSED_IN_TERMINAL);
            self.terminal_queue_remove(&[issue_number], now);
            self.record_task_stop(
                issue_number,
                TaskStopRecord {
                    by: TaskStopActor::Person,
                    at: since,
                    reason: Some(PAUSED_IN_TERMINAL.to_string()),
                    saved_commit: None,
                },
            );
            self.push_unconditional_notice(
                "info",
                issue_number,
                format!("Issue #{issue_number} was paused in its terminal and its agent is gone. It stays stopped until somebody starts it again"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-27T09:00:00Z";
    const LATER: &str = "2026-12-27T20:00:00Z";

    fn launched() -> SchedulerState {
        let mut monitor = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                launch_profiles: vec![serde_json::from_value(
                    serde_json::json!({"agent_id": "codex"}),
                )
                .unwrap()],
                ..SchedulerPrefs::default()
            },
        );
        monitor.set_gui_connected(true);
        monitor.terminal_queue_push(&[42], "operator", NOW);
        scan_scheduler_candidates(
            &mut monitor,
            &[SchedulerIssue {
                number: 42,
                author_login: None,
                title: "Issue 42".into(),
                labels: Vec::new(),
                state: SchedulerIssueState::Open,
                body: Some("## Acceptance Criteria\n- [ ] AC-1: saves\n".into()),
                url: None,
                readiness: SchedulerReadiness::NotApplicable,
                updated_at: Some(NOW.into()),
            }],
            NOW,
        );
        monitor.complete_active_launch_at(42, "tab-1::agent-42", NOW);
        monitor.set_autonomous_phase(42, AutonomousPhase::Implementing);
        monitor.record_autonomous_heartbeat(42, NOW);
        monitor
    }

    fn read(person_pause: PersonPauseReading) -> BTreeMap<u64, SchedulerExecutionObservation> {
        BTreeMap::from([(
            42,
            SchedulerExecutionObservation {
                settlement: SchedulerExecutionSettlement::Active,
                no_action: false,
                reaped_at: None,
                process_held: true,
                process_hold_proven: true,
                holder_host_dead: false,
                dead_holder_hosts: Default::default(),
                held_holder_session_id: None,
                exited_holder_session_id: None,
                person_pause,
                interrupted: false,
            },
        )])
    }

    /// scheduler FR-106: the person who cut the turn off says how it goes on.
    #[test]
    fn a_task_whose_agent_was_interrupted_is_not_stuck_until_it_is_told_to_go_on() {
        let mut monitor = launched();
        let mut seen = read(PersonPauseReading::GoesOn);
        seen.get_mut(&42).unwrap().interrupted = true;
        crate::scheduler_worker::apply_process_holds(&mut monitor, &seen);
        assert!(monitor.recover_stuck_autonomous(LATER).is_empty());
        assert!(monitor.autonomous_record(42).unwrap().steering.is_none());
        // Nothing else waits for that person, as it does for a paused task.
        assert!(!monitor.hold_paused_pull_request(42, 7));

        seen.get_mut(&42).unwrap().interrupted = false;
        crate::scheduler_worker::apply_process_holds(&mut monitor, &seen);
        assert_eq!(monitor.stuck_autonomous_issues(LATER), [42]);
    }

    #[test]
    fn a_paused_task_is_not_stuck_and_its_pull_request_waits() {
        let mut monitor = launched();
        assert_eq!(monitor.stuck_autonomous_issues(LATER), [42]);
        assert!(!monitor.hold_paused_pull_request(42, 7));

        monitor.observe_person_pauses(&read(PersonPauseReading::PausedSince(NOW.into())), NOW);
        assert!(monitor.stuck_autonomous_issues(LATER).is_empty());
        assert!(monitor.hold_paused_pull_request(42, 7));
        let record = monitor.autonomous_record(42).unwrap();
        assert_eq!(record.phase, AutonomousPhase::Implementing);
        let hold = record.review_dispatch_hold.as_ref().unwrap();
        assert!(hold.reason.contains("paused in its terminal"), "{hold:?}");
        // It outlives a restart, and a scan that cannot tell changes nothing.
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), monitor.prefs());
        monitor.observe_person_pauses(&read(PersonPauseReading::Unknown), LATER);
        assert_eq!(monitor.person_pause(42).unwrap().merge_off, Some(7));

        monitor.observe_person_pauses(&read(PersonPauseReading::GoesOn), LATER);
        assert_eq!(monitor.person_pause(42), None);
        assert!(!monitor.hold_paused_pull_request(42, 7));
    }

    #[test]
    fn a_paused_task_whose_agent_is_gone_stays_stopped_until_somebody_starts_it() {
        let mut monitor = launched();
        monitor.observe_person_pauses(&read(PersonPauseReading::PausedSince(NOW.into())), NOW);
        monitor.stop_paused_tasks_without_agent(LATER);
        assert!(monitor.person_pause(42).is_some(), "its agent is there");

        monitor.requeue_window_at("tab-1::agent-42", LATER);
        assert!(monitor.queue.contains(&42));
        monitor.stop_paused_tasks_without_agent(LATER);
        assert!(!monitor.queue.contains(&42));
        let stop = &monitor.task_stop_views()[0];
        assert_eq!(
            (stop.issue_number, stop.state, stop.by, stop.at.as_deref()),
            (
                42,
                TaskStopState::Stopped,
                Some(TaskStopActor::Person),
                Some(NOW)
            )
        );
        assert_eq!(stop.reason.as_deref(), Some("Paused in its terminal"));

        // Queued again before the scan saw that the agent is gone.
        let mut monitor = launched();
        monitor.observe_person_pauses(&read(PersonPauseReading::PausedSince(NOW.into())), NOW);
        monitor.requeue_window_at("tab-1::agent-42", LATER);
        monitor.terminal_queue_push(&[42], "operator", LATER);
        monitor.stop_paused_tasks_without_agent(LATER);
        assert!(monitor.queue.contains(&42));
        assert!(monitor.task_stop_views().is_empty());
    }
}
