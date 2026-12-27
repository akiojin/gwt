//! Who stopped a task, when and why, and the save a stop still waits for
//! (issue-monitor-autonomous-mode FR-175 and FR-176).
//!
//! The hold itself stays in `failed_issues`; this only says what the hold
//! cannot: a stop that was taken back or replaced by a new launch leaves no
//! record behind.
use super::*;
use gwt_core::timestamp::UtcTimestamp;

/// Who asked for a stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStopActor {
    Person,
    ProjectManager,
}

/// What becomes of the task once its agent has stopped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStopNext {
    /// It stays stopped until somebody puts it back into the queue.
    #[default]
    Hold,
    /// It waits at the front of the queue and goes on from there.
    QueueFront,
}

impl TaskStopNext {
    pub(crate) fn is_hold(&self) -> bool {
        *self == Self::Hold
    }
}

/// How a person wants a task to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStopHow {
    /// The agent finishes the piece of work it is on, saves it and ends.
    AfterSave,
    Now,
    /// Take back a stop that still waits for its save.
    Keep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStopRecord {
    pub by: TaskStopActor,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The commit that holds the work, when the stop waited for a save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_commit: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStopState {
    /// Asked to save; the agent still works.
    Saving,
    /// The agent did not save. It keeps running until a person decides.
    NotSaved,
    Stopped,
}

/// One stop as the task's screen and the PM read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStopView {
    pub issue_number: u64,
    pub state: TaskStopState,
    /// Missing on a stop that an older gwt recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<TaskStopActor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_commit: Option<String>,
    #[serde(default, skip_serializing_if = "TaskStopNext::is_hold")]
    pub next: TaskStopNext,
    /// Why the save has not happened yet, or did not happen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

pub(crate) const STOPPED_WITHOUT_REASON: &str = "no reason given";

/// A reason as it is shown: trimmed, and nothing when none was given.
pub(crate) fn stop_reason(reason: Option<&str>) -> Option<String> {
    reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty() && *reason != STOPPED_WITHOUT_REASON)
        .map(str::to_string)
}

impl SchedulerState {
    /// Kept until the Issue is queued, launched, merged or closed again.
    pub(crate) fn record_task_stop(&mut self, issue_number: u64, record: TaskStopRecord) {
        self.task_stops.insert(issue_number, record);
    }

    fn task_stop_still_stands(&self, issue_number: u64) -> bool {
        !self.active_launches.contains(&issue_number)
            && !self.merged_issues.contains(&issue_number)
            && !self.issue_is_closed(issue_number)
            && self
                .failed_issues
                .get(&issue_number)
                .is_none_or(|message| message.starts_with(STOP_ONLY_REASON_PREFIX))
    }

    /// Stop one exact launch and put its task at the front of the queue. Its
    /// attempts and its conversation stay, so it goes on where it stopped.
    /// Only a person's own choice of the front holds against the Project
    /// Manager (pm-agent FR-016).
    pub(crate) fn stop_to_queue_front(
        &mut self,
        target: &SchedulerStopTarget,
        by: Option<TaskStopActor>,
        now: &str,
    ) -> SchedulerStopOutcome {
        let outcome = self.stop_for_save_and_return(target, now);
        if matches!(outcome, SchedulerStopOutcome::Stopped { .. }) {
            self.queue_front(target.issue_number, by, now);
        }
        outcome
    }

    /// The end of a stop that waited for its save.
    pub(crate) fn stop_saved_task(
        &mut self,
        target: &SchedulerStopTarget,
        stop: &AgentSwitchStop,
        saved_commit: &str,
        now: &str,
    ) -> SchedulerStopOutcome {
        if stop.next == TaskStopNext::QueueFront {
            let outcome = self.stop_to_queue_front(target, stop.by, now);
            if stop.renews && matches!(outcome, SchedulerStopOutcome::Stopped { .. }) {
                self.require_fresh_launch_session(target.issue_number);
            }
            return outcome;
        }
        let outcome = self.stop_only_with_settlement(
            target,
            &format!("{} (work saved in commit {saved_commit})", stop.reason),
            now,
            SchedulerExecutionSettlement::Active,
        );
        if let (SchedulerStopOutcome::Stopped { .. }, Some(by)) = (&outcome, stop.by) {
            self.record_task_stop(
                target.issue_number,
                TaskStopRecord {
                    by,
                    at: now.to_string(),
                    reason: stop_reason(Some(&stop.reason)),
                    saved_commit: Some(saved_commit.to_string())
                        .filter(|commit| !commit.is_empty()),
                },
            );
        }
        outcome
    }

    pub(crate) fn queue_front(&mut self, issue_number: u64, by: Option<TaskStopActor>, now: &str) {
        self.terminal_queue_push(&[issue_number], "operator", now);
        if by == Some(TaskStopActor::Person) {
            self.person_moves_in_queue(issue_number, 0, now);
        } else {
            // It had started, so the place a person once chose is used up.
            self.person_placed.remove(&issue_number);
            self.terminal_queue_move(issue_number, 0, now);
        }
    }

    /// Every stop that waits for a save, and every task that stays stopped.
    pub fn task_stop_views(&self) -> Vec<TaskStopView> {
        let mut views = BTreeMap::new();
        for (&issue_number, reason) in &self.failed_issues {
            if let Some(reason) = reason.strip_prefix(STOP_ONLY_REASON_PREFIX) {
                views.insert(
                    issue_number,
                    TaskStopView {
                        issue_number,
                        state: TaskStopState::Stopped,
                        by: None,
                        at: None,
                        reason: Some(reason.to_string())
                            .filter(|reason| !reason.starts_with(STOPPED_WITHOUT_REASON)),
                        saved_commit: None,
                        next: TaskStopNext::Hold,
                        detail: None,
                    },
                );
            }
        }
        for (&issue_number, record) in &self.task_stops {
            if self.task_stop_still_stands(issue_number) {
                views.insert(
                    issue_number,
                    TaskStopView {
                        issue_number,
                        state: TaskStopState::Stopped,
                        by: Some(record.by),
                        at: Some(record.at.clone()),
                        reason: record.reason.clone(),
                        saved_commit: record.saved_commit.clone(),
                        next: TaskStopNext::Hold,
                        detail: None,
                    },
                );
            }
        }
        // The newest request of a seat is the one that counts.
        let mut asked: Vec<_> = self
            .agent_switch_intents
            .values()
            .filter_map(|intent| {
                let stop = intent
                    .stop
                    .as_ref()
                    .filter(|stop| stop.project_deadline_ms.is_none() && !stop.renews)?;
                let number = intent.source.assignment.issue_number?;
                (self.launched_windows.get(&number) == Some(&intent.source.window_id))
                    .then_some((intent, stop, number))
            })
            .collect();
        asked.sort_by(|(left, ..), (right, ..)| left.created_at.cmp(&right.created_at));
        for (intent, stop, issue_number) in asked {
            let state = match intent.stage {
                AgentSwitchStage::Requested
                | AgentSwitchStage::Checkpointing
                | AgentSwitchStage::CheckpointVerified
                | AgentSwitchStage::StoppingCurrent => TaskStopState::Saving,
                AgentSwitchStage::Failed | AgentSwitchStage::Unknown => TaskStopState::NotSaved,
                _ => {
                    views.remove(&issue_number);
                    continue;
                }
            };
            views.insert(
                issue_number,
                TaskStopView {
                    issue_number,
                    state,
                    by: stop.by,
                    at: Some(intent.created_at.clone()),
                    reason: stop_reason(Some(&stop.reason)),
                    saved_commit: intent
                        .checkpoint
                        .as_ref()
                        .map(|saved| saved.verified_head.clone()),
                    next: stop.next,
                    detail: intent.reason.clone(),
                },
            );
        }
        views.into_values().collect()
    }

    /// Records of tasks that ended some other way are dropped when saved.
    pub(super) fn kept_task_stops(&self) -> BTreeMap<u64, TaskStopRecord> {
        self.task_stops
            .iter()
            .filter(|(number, _)| {
                !self.merged_issues.contains(number) && !self.issue_is_closed(**number)
            })
            .map(|(number, record)| (*number, record.clone()))
            .collect()
    }
}

impl SchedulerPrefs {
    /// Take back every stop of this task that still waits for its save, or that
    /// the agent did not answer.
    pub(super) fn keep_task_running(&mut self, issue_number: u64) -> Result<(), String> {
        let mut kept = false;
        for intent in self.agent_switch_intents.values_mut().filter(|intent| {
            intent.source.assignment.issue_number == Some(issue_number)
                && intent
                    .stop
                    .as_ref()
                    .is_some_and(|stop| stop.project_deadline_ms.is_none())
        }) {
            if matches!(
                intent.stage,
                AgentSwitchStage::Requested
                    | AgentSwitchStage::Checkpointing
                    | AgentSwitchStage::CheckpointVerified
                    | AgentSwitchStage::Failed
            ) {
                intent.stage = AgentSwitchStage::Cancelled;
                intent.reason = Some("The stop was taken back".into());
                kept = true;
            }
        }
        kept.then_some(())
            .ok_or_else(|| "This task is not waiting to stop any more.".to_string())
    }
}

pub fn keep_task_running(project_root: &Path, issue_number: u64) -> Result<(), String> {
    change(project_root, |prefs| {
        prefs
            .keep_task_running(issue_number)
            .map_err(io::Error::other)
    })
}

/// A task whose agents a person started has no launch to revoke: it is taken
/// out of the queue, or put in front of it, and the stop is recorded.
pub fn settle_task_stopped_by_hand(
    project_root: &Path,
    issue_number: u64,
    next: TaskStopNext,
    reason: Option<&str>,
) -> Result<(), String> {
    let now = UtcTimestamp::now().to_rfc3339_seconds();
    change(project_root, |prefs| {
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
        if monitor.launch_identity(issue_number).active {
            return Err(io::Error::other(
                "The task changed before it could stop. Look at it again.",
            ));
        }
        match next {
            TaskStopNext::QueueFront => {
                monitor.queue_front(issue_number, Some(TaskStopActor::Person), &now);
            }
            TaskStopNext::Hold => {
                monitor.terminal_queue_remove(&[issue_number], &now);
                monitor.record_task_stop(
                    issue_number,
                    TaskStopRecord {
                        by: TaskStopActor::Person,
                        at: now.clone(),
                        reason: stop_reason(reason),
                        saved_commit: None,
                    },
                );
            }
        }
        *prefs = monitor.prefs();
        Ok(())
    })
}

fn change(
    project_root: &Path,
    apply: impl FnOnce(&mut SchedulerPrefs) -> io::Result<()>,
) -> Result<(), String> {
    crate::try_mutate_scheduler_prefs(
        &crate::scheduler_prefs_path_for_repo_path(project_root),
        apply,
    )
    .map(|_| ())
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-26T05:00:00Z";

    fn working_on(number: u64) -> SchedulerState {
        SchedulerState::with_prefs(
            SchedulerConfig::default(),
            SchedulerPrefs {
                enabled: true,
                launched_issues: vec![SchedulerLaunchedIssue {
                    issue_number: number,
                    window_id: "tab-1::agent-1".into(),
                }],
                ..Default::default()
            },
        )
    }

    fn target(monitor: &SchedulerState, issue_number: u64) -> SchedulerStopTarget {
        let identity = monitor.launch_identity(issue_number);
        SchedulerStopTarget {
            issue_number,
            claim_id: identity.claim_id,
            delivery_id: identity.delivery_id,
            window_id: identity.window_id,
        }
    }

    fn reopened(monitor: &SchedulerState) -> SchedulerState {
        let saved = serde_json::to_string(&monitor.prefs()).unwrap();
        SchedulerState::with_prefs(
            SchedulerConfig::default(),
            serde_json::from_str(&saved).unwrap(),
        )
    }

    /// AC-184: the record outlives a restart and another process's update, and
    /// goes with the task when it is queued again.
    #[test]
    fn a_stopped_task_keeps_who_stopped_it_until_it_is_queued_again() {
        let mut monitor = working_on(42);
        let mut other = working_on(42);
        let target = target(&monitor, 42);
        monitor.stop_only(&target, STOPPED_WITHOUT_REASON, NOW);
        let older = monitor.task_stop_views();
        assert_eq!(
            (older.len(), older[0].by, &older[0].reason),
            (1, None, &None)
        );
        monitor.record_task_stop(
            42,
            TaskStopRecord {
                by: TaskStopActor::Person,
                at: NOW.into(),
                reason: stop_reason(Some("  wrong plan ")),
                saved_commit: None,
            },
        );

        let mut monitor = reopened(&monitor);
        other.rebase_daemon_driver_prefs(&monitor.prefs());
        for monitor in [&monitor, &other] {
            let [stop] = monitor.task_stop_views().try_into().unwrap();
            assert_eq!(
                (stop.issue_number, stop.state),
                (42, TaskStopState::Stopped)
            );
            assert_eq!(stop.by, Some(TaskStopActor::Person));
            assert_eq!(stop.at.as_deref(), Some(NOW));
            assert_eq!(stop.reason.as_deref(), Some("wrong plan"));
        }
        assert_eq!(monitor.status_view().task_stops.len(), 1);

        assert!(matches!(
            monitor.requeue_failed_issue(42, "go on", NOW),
            SchedulerRequeueOutcome::Requeued { .. }
        ));
        assert!(monitor.task_stop_views().is_empty());
        assert!(monitor.prefs().task_stops.is_empty());
    }

    /// AC-189: "Put it back in the queue" starts it again; a stop that only gwt
    /// queues over stays.
    #[test]
    fn a_stopped_task_that_someone_queues_again_can_start() {
        let mut monitor = working_on(42);
        let target = target(&monitor, 42);
        monitor.stop_only(&target, STOPPED_WITHOUT_REASON, NOW);
        monitor.autonomous_record_mut(42).phase = AutonomousPhase::NeedsHuman;
        monitor.terminal_queue_push(&[42], "auto-refill", NOW);
        assert!(monitor.stop_only_reason(42).is_some());

        let mut other = reopened(&monitor);
        monitor.terminal_queue_push(&[42], "operator", NOW);
        other.rebase_daemon_driver_prefs(&monitor.prefs());
        for monitor in [&monitor, &other, &reopened(&monitor)] {
            assert!(monitor.task_stop_views().is_empty());
            assert!(!monitor.failed_issues.contains_key(&42));
            assert_ne!(
                monitor.autonomous_record(42).map(|record| record.phase),
                Some(AutonomousPhase::NeedsHuman)
            );
        }
        assert_eq!(monitor.prefs().requeue_audit.len(), 1);
    }

    /// AC-183: back in front of the queue with its attempts, and not held.
    #[test]
    fn a_task_stopped_to_the_front_waits_first_and_is_not_held() {
        let mut monitor = working_on(42);
        monitor.terminal_queue_push(&[7, 8], "operator", NOW);
        let target = target(&monitor, 42);
        let attempts = monitor.attempt_count(42);
        assert!(matches!(
            monitor.stop_to_queue_front(&target, Some(TaskStopActor::Person), NOW),
            SchedulerStopOutcome::Stopped { .. }
        ));
        let queue: Vec<_> = monitor
            .status_view()
            .terminal_queue
            .iter()
            .map(|entry| entry.number)
            .collect();
        assert_eq!(queue, [42, 7, 8]);
        assert_eq!(monitor.attempt_count(42), attempts);
        assert_eq!(monitor.active_count(), 0);
        assert!(monitor.stop_only_reason(42).is_none());
        assert!(monitor.task_stop_views().is_empty());
    }
}
