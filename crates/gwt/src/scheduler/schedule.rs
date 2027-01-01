//! Start decisions over the canonical terminal queue (Issue #4777).
//!
//! Issue #8526: the PM, or a person, decides that an Issue starts by queueing
//! it. Nobody decides who works on it: when the work starts, gwt takes a free
//! internal slot. Until the slots leave the roster, a slot is one of its
//! implementation rows, and its ID never reaches the PM.
use super::*;
use crate::agent_names::AgentMember;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentScheduleReason {
    SameSpecContinuation,
    QueueOrder,
    AssignedByYou,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentIssueReservation {
    pub host_id: String,
    pub agent_member_id: String,
    pub issue_number: u64,
    pub reason: AgentScheduleReason,
}

/// Who decided that an Issue starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAssignmentDecider {
    Pm,
    User,
    /// Planned or running before assignments needed a decision (Issue #8526).
    CarriedOver,
}

/// The decision that one Issue may start. A launch keeps it, so a retry after
/// a host fault needs nobody. A failure of the work itself ends it, and the PM
/// decides again by queueing the Issue once more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueStartDecision {
    pub host_id: String,
    pub issue_number: u64,
    pub decided_by: AgentAssignmentDecider,
    pub decided_at: String,
    /// The reservation of the conversation that waited to be restored when the
    /// Issue was queued again: this start replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces_seat: Option<String>,
}

/// A decision saved by an earlier version, which also named a member. It still
/// says that the Issue may start, and is never written again: that version
/// reads it after a downgrade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAssignmentDecision {
    pub host_id: String,
    pub agent_member_id: String,
    pub issue_number: u64,
    pub decided_by: AgentAssignmentDecider,
    pub decided_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_gone_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentIssueSchedule {
    pub revision: u64,
    /// The slot that a pending work switch keeps for its next Issue.
    pub reservations: Vec<AgentIssueReservation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<AgentAssignmentDecision>,
    /// A new field, so that `decisions` keeps the shape earlier versions need.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub starts: Vec<IssueStartDecision>,
}

/// Why a queued Issue waits for a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAssignmentWaitCause {
    /// Nobody has decided to start it.
    Undecided,
    /// The last attempt failed because of its own work.
    WorkFailed,
}

/// A queued Issue that waits for the PM's decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAssignmentWait {
    pub issue_number: u64,
    pub cause: AgentAssignmentWaitCause,
    pub since: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

/// How many queued Issues wait for the PM's decision, and since when the
/// longest and the shortest one do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionWaits {
    pub count: usize,
    pub since: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub newest: String,
}

/// Prefix of the exclusion reason of a row that waits for a decision.
pub const ASSIGNMENT_REQUIRED: &str = "assignment_required";

impl AgentAssignmentWait {
    pub fn describe(&self) -> String {
        match self.cause {
            AgentAssignmentWaitCause::Undecided => format!(
                "{ASSIGNMENT_REQUIRED}: nobody has decided to start it (waiting since {}); the PM starts it with issue.monitor.queue.push",
                self.since
            ),
            AgentAssignmentWaitCause::WorkFailed => format!(
                "{ASSIGNMENT_REQUIRED}: the last attempt failed in its own work at {} ({}); the PM reads the failure and queues it again with issue.monitor.queue.push",
                self.since,
                self.failure.as_deref().unwrap_or("no message")
            ),
        }
    }
}

/// Prefix of the exclusion reason of an Issue that only waits for a slot.
pub(super) const NO_FREE_SLOT: &str = "no_free_slot";

/// What an operation of the earlier form answers about the member it named.
pub const MEMBER_CHOICE_NOT_USED: &str =
    "not_used: nobody chooses who works on an Issue; gwt starts it in a free slot";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentScheduleAction {
    Read,
    /// The earlier form of a start decision. The member it names is not used.
    Assign {
        issue_number: u64,
        member_id: String,
        /// The kind, level and reasoning decided with it. Omitted ones stay.
        #[serde(default, skip_serializing_if = "IssueWorkSettingsChange::is_empty")]
        settings: IssueWorkSettingsChange,
        expected_roster_revision: u64,
        expected_queue_revision: String,
        expected_schedule_revision: u64,
    },
    Reassign {
        issue_number: u64,
        source_member_id: String,
        target_member_id: String,
        expected_roster_revision: u64,
        expected_queue_revision: String,
        expected_schedule_revision: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentScheduledIssue {
    pub issue_number: u64,
    pub reason: AgentScheduleReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMemberSchedule {
    pub agent_member_id: String,
    pub issues: Vec<AgentScheduledIssue>,
    pub empty_reason: Option<String>,
    /// Issue #8526: what the PM weighs when it assigns.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub busy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy_issue_number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    /// Absent means the normal speed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<crate::agent_names::TraitSpeed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentScheduleSnapshot {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_key: String,
    pub roster_revision: u64,
    pub queue_revision: String,
    pub schedule_revision: u64,
    pub members: Vec<AgentMemberSchedule>,
    /// Queued Issues that wait for a decision, in queue order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unassigned: Vec<AgentAssignmentWait>,
    /// What each queued Issue starts with, in queue order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_work: Vec<AgentQueuedWork>,
    /// [`MEMBER_CHOICE_NOT_USED`] when the request named a member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_choice: Option<String>,
}

/// The kind, level and reasoning of one queued Issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentQueuedWork {
    pub issue_number: u64,
    #[serde(flatten)]
    pub settings: IssueWorkSettings,
}

/// Decisions kept per project. Retention also drops those of closed Issues.
const DECISION_RETENTION: usize = 512;

/// Queue entries gwt made without anybody asking for the Issue.
fn is_queued_by_gwt(queued_by: &str) -> bool {
    matches!(queued_by, "auto-refill" | "monitor" | "project stop")
}

/// Who made a queue entry, or `None` when gwt did by itself.
pub(super) fn start_decider(queued_by: &str) -> Option<AgentAssignmentDecider> {
    (!is_queued_by_gwt(queued_by)).then_some(AgentAssignmentDecider::User)
}

/// Whether a decision that the Issue starts stands: somebody queued it, and
/// its work has not failed since. An unreadable time never keeps a decision
/// that a failure may have ended.
fn start_is_decided(
    schedule: &AgentIssueSchedule,
    host: &str,
    number: u64,
    queued: Option<&SchedulerTerminalQueueEntry>,
    work_failure: Option<&AutonomousWorkFailure>,
) -> bool {
    let started = schedule
        .starts
        .iter()
        .filter(|entry| entry.issue_number == number && entry.host_id == host)
        .map(|entry| entry.decided_at.as_str());
    let assigned = schedule
        .decisions
        .iter()
        .filter(|entry| entry.issue_number == number && entry.host_id == host)
        .map(|entry| entry.decided_at.as_str());
    // An entry of an earlier version has no decision of its own.
    let queued = queued
        .filter(|entry| !is_queued_by_gwt(&entry.queued_by))
        .map(|entry| entry.queued_at.as_str());
    started.chain(assigned).chain(queued).any(|decided_at| {
        work_failure.is_none_or(|failure| {
            parse_rfc3339_utc(decided_at)
                .zip(parse_rfc3339_utc(&failure.failed_at))
                .is_some_and(|(decided, failed)| decided > failed)
        })
    })
}

fn assignment_wait(
    schedule: &AgentIssueSchedule,
    host: &str,
    queued: &SchedulerTerminalQueueEntry,
    work_failure: Option<&AutonomousWorkFailure>,
) -> Option<AgentAssignmentWait> {
    let number = queued.number;
    if start_is_decided(schedule, host, number, Some(queued), work_failure) {
        return None;
    }
    let (cause, since, failure) = match work_failure {
        Some(failure) => (
            AgentAssignmentWaitCause::WorkFailed,
            failure.failed_at.clone(),
            Some(failure.message.clone()),
        ),
        None => (
            AgentAssignmentWaitCause::Undecided,
            queued.queued_at.clone(),
            None,
        ),
    };
    Some(AgentAssignmentWait {
        issue_number: number,
        cause,
        since,
        failure,
    })
}

impl AgentIssueSchedule {
    pub(super) fn validate(&self) -> Result<(), String> {
        let mut owners = BTreeSet::new();
        for reservation in &self.reservations {
            if reservation.host_id.is_empty()
                || reservation.agent_member_id.is_empty()
                || reservation.issue_number == 0
                || !owners.insert(reservation.issue_number)
            {
                return Err("Agent schedule contains an ambiguous Issue owner; read issue.monitor.schedule.read before retrying".into());
            }
        }
        Ok(())
    }

    pub(crate) fn consume(&mut self, host: &str, number: u64) -> io::Result<()> {
        self.keep_reservations_as_starts();
        let before = self.reservations.len();
        self.reservations
            .retain(|entry| entry.host_id != host || entry.issue_number != number);
        if before != self.reservations.len() {
            self.advance()?;
        }
        Ok(())
    }

    fn has_decision(&self, host: &str, number: u64) -> bool {
        self.starts
            .iter()
            .map(|entry| (&entry.host_id, entry.issue_number))
            .chain(
                self.decisions
                    .iter()
                    .map(|entry| (&entry.host_id, entry.issue_number)),
            )
            .any(|(decided_on, decided)| decided_on == host && decided == number)
    }

    /// Record one decision, replacing the Issue's earlier one.
    pub(super) fn decide_start(&mut self, decision: IssueStartDecision) {
        self.starts
            .retain(|entry| entry.issue_number != decision.issue_number);
        self.starts.push(decision);
    }

    /// Forget the oldest decisions beyond the retained history. One whose
    /// Issue is queued or running (`standing`) still lets it start, so it stays
    /// however many there are.
    fn forget_old_starts(&mut self, standing: &BTreeSet<u64>) {
        let mut excess = self
            .starts
            .iter()
            .filter(|entry| !standing.contains(&entry.issue_number))
            .count()
            .saturating_sub(DECISION_RETENTION);
        self.starts.retain(|entry| {
            let forget = excess > 0 && !standing.contains(&entry.issue_number);
            excess -= usize::from(forget);
            !forget
        });
    }

    /// The other host whose queue holds the Issue and its decision.
    pub(super) fn scheduled_elsewhere<'a>(
        &'a self,
        queues: &BTreeMap<String, SchedulerTerminalQueue>,
        host: &str,
        number: u64,
    ) -> Option<&'a str> {
        let reserved = self
            .reservations
            .iter()
            .filter(|entry| entry.issue_number == number)
            .map(|entry| entry.host_id.as_str());
        let started = self
            .starts
            .iter()
            .filter(|entry| entry.issue_number == number)
            .map(|entry| entry.host_id.as_str())
            .filter(|owner| {
                queues
                    .get(*owner)
                    .is_some_and(|queue| queue.entries.iter().any(|entry| entry.number == number))
            });
        reserved.chain(started).find(|owner| *owner != host)
    }

    /// A plan written before Issue #8526 carries no decision. It was already
    /// decided, so it stands and the running schedule does not stop.
    fn keep_reservations_as_starts(&mut self) {
        let carried: Vec<_> = self
            .reservations
            .iter()
            .filter(|entry| !self.has_decision(&entry.host_id, entry.issue_number))
            .map(|entry| (entry.host_id.clone(), entry.issue_number))
            .collect();
        for (host, number) in carried {
            self.carry_over(&host, number);
        }
    }

    fn carry_over(&mut self, host: &str, issue_number: u64) {
        self.decide_start(IssueStartDecision {
            host_id: host.into(),
            issue_number,
            decided_by: AgentAssignmentDecider::CarriedOver,
            decided_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            replaces_seat: None,
        });
    }

    /// Moving a queue to this host asks nobody again.
    pub(super) fn move_starts(&mut self, from: &str, to: &str, movable: &BTreeSet<u64>) {
        self.keep_reservations_as_starts();
        for start in &mut self.starts {
            if start.host_id == from && movable.contains(&start.issue_number) {
                start.host_id = to.into();
            }
        }
        let assigned: Vec<_> = self
            .decisions
            .iter()
            .filter(|entry| {
                entry.host_id == from
                    && movable.contains(&entry.issue_number)
                    && !self.has_decision(to, entry.issue_number)
            })
            .map(|entry| IssueStartDecision {
                host_id: to.into(),
                issue_number: entry.issue_number,
                decided_by: entry.decided_by,
                decided_at: entry.decided_at.clone(),
                replaces_seat: None,
            })
            .collect();
        for start in assigned {
            self.decide_start(start);
        }
    }

    pub(super) fn advance(&mut self) -> io::Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Agent schedule revision exhausted"))?;
        Ok(())
    }
}

/// The reservation of this project's conversation on the Issue that waits to
/// be restored.
fn waiting_seat<'a>(
    roster: Option<&'a crate::agent_names::AgentRoster>,
    project: Option<&str>,
    number: u64,
) -> Option<&'a crate::agent_names::AgentMemberAssignment> {
    roster?.members.iter().find_map(|member| {
        member.assignment.as_ref().filter(|assignment| {
            assignment.role == crate::agent_names::AgentAssignmentRole::Implementation
                && assignment.issue_number == Some(number)
                && assignment.is_waiting_seat()
                && assignment
                    .project_key
                    .as_deref()
                    .is_none_or(|key| project == Some(key))
        })
    })
}

impl SchedulerPrefs {
    pub fn agent_schedule_queue_revision(&self) -> String {
        let queues: BTreeMap<_, _> = self
            .terminal_queues
            .iter()
            .map(|(host, queue)| {
                (
                    host,
                    self.urgent_queue
                        .projection(queue, &self.priority_order, self.priority_launch_now)
                        .entries
                        .into_iter()
                        .map(|entry| entry.number)
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        format!(
            "queue-v1:{:x}",
            Sha256::digest(serde_json::to_vec(&queues).expect("queue order serializes"))
        )
    }

    pub(super) fn scheduled_issue_has_pending_claim(&self, number: u64) -> bool {
        self.pending_effects.iter().any(|effect| {
            matches!(&effect.payload, SchedulerEffectPayload::AcquireClaim { issue_number, .. } if *issue_number == number)
        })
    }

    pub(super) fn scheduled_issue_in_flight(&self, number: u64) -> bool {
        self.launching_issues
            .iter()
            .any(|entry| entry.issue_number == number)
            || self
                .pending_launch_deliveries
                .iter()
                .any(|entry| entry.issue_number == number)
            || self
                .launched_issues
                .iter()
                .any(|entry| entry.issue_number == number)
            || self
                .agent_roster
                .iter()
                .flat_map(|roster| &roster.members)
                .any(|member| {
                    member.assignment.as_ref().is_some_and(|assignment| {
                        assignment.issue_number == Some(number)
                            // Nothing runs for a seat that waits for its restore.
                            && !assignment.is_waiting_seat()
                            && assignment.project_key.as_deref().is_none_or(|key| {
                                self.agent_registry_project_key.as_deref() == Some(key)
                            })
                    })
                })
    }

    fn agent_schedule_snapshot(&self, host: &str) -> io::Result<AgentScheduleSnapshot> {
        let roster = self.agent_roster.as_ref().ok_or_else(|| {
            io::Error::other(
                "Agent roster is not initialized; read issue.monitor.schedule.read before retrying",
            )
        })?;
        self.agent_issue_schedule
            .validate()
            .map_err(io::Error::other)?;
        let members = roster
            .members
            .iter()
            .filter(|member| member.implementation_eligible())
            .map(|member| {
                let issues: Vec<_> = self
                    .agent_issue_schedule
                    .reservations
                    .iter()
                    .filter(|entry| {
                        entry.host_id == host && entry.agent_member_id == member.agent_member_id
                    })
                    .map(|entry| AgentScheduledIssue {
                        issue_number: entry.issue_number,
                        reason: entry.reason,
                    })
                    .collect();
                AgentMemberSchedule {
                    agent_member_id: member.agent_member_id.clone(),
                    empty_reason: issues.is_empty().then(|| "No queued issue".into()),
                    issues,
                    busy: member.assignment.is_some(),
                    busy_issue_number: member
                        .assignment
                        .as_ref()
                        .and_then(|assignment| assignment.issue_number),
                    unavailable_reason: None,
                    speed: member.traits.speed,
                }
            })
            .collect();
        Ok(AgentScheduleSnapshot {
            project_key: String::new(),
            roster_revision: roster.revision,
            queue_revision: self.agent_schedule_queue_revision(),
            schedule_revision: self.agent_issue_schedule.revision,
            members,
            unassigned: self.assignment_waits(host),
            queued_work: self
                .terminal_queues
                .get(host)
                .into_iter()
                .flat_map(|queue| &queue.entries)
                .map(|entry| AgentQueuedWork {
                    issue_number: entry.number,
                    settings: self.issue_work_settings(entry.number),
                })
                .collect(),
            member_choice: None,
        })
    }

    /// Save the settings that came with an assignment, if there were any. A
    /// changed value is a new schedule, so an instruction built from the one
    /// before is refused.
    pub(crate) fn decide_work_settings(
        &mut self,
        issue_number: u64,
        change: &IssueWorkSettingsChange,
        decided_by: AgentAssignmentDecider,
    ) -> Result<(), String> {
        if change.is_empty() {
            return Ok(());
        }
        let author = match decided_by {
            AgentAssignmentDecider::Pm => WorkSettingsAuthor::Pm,
            AgentAssignmentDecider::User | AgentAssignmentDecider::CarriedOver => {
                WorkSettingsAuthor::Person
            }
        };
        let before = self.issue_work_settings(issue_number);
        self.set_issue_work_settings(issue_number, change.clone(), author)?;
        if self.issue_work_settings(issue_number) == before {
            return Ok(());
        }
        self.agent_issue_schedule
            .advance()
            .map_err(|error| error.to_string())
    }

    fn work_failure(&self, number: u64) -> Option<&AutonomousWorkFailure> {
        self.autonomous_records
            .iter()
            .find(|record| record.issue_number == number)
            .and_then(|record| record.work_failure.as_ref())
    }

    /// This host's queued Issues without a standing decision, in queue order.
    fn assignment_waits(&self, host: &str) -> Vec<AgentAssignmentWait> {
        if self.agent_roster.is_none() {
            return Vec::new();
        }
        self.projected_queue(host)
            .iter()
            .filter(|entry| {
                !self.scheduled_issue_in_flight(entry.number)
                    && !self.scheduled_issue_has_pending_claim(entry.number)
                    && !self
                        .agent_issue_schedule
                        .reservations
                        .iter()
                        .any(|reservation| reservation.issue_number == entry.number)
            })
            .filter_map(|entry| {
                assignment_wait(
                    &self.agent_issue_schedule,
                    host,
                    entry,
                    self.work_failure(entry.number),
                )
            })
            .collect()
    }

    fn projected_queue(&self, host: &str) -> Vec<SchedulerTerminalQueueEntry> {
        self.terminal_queues
            .get(host)
            .map(|queue| {
                self.urgent_queue
                    .projection(queue, &self.priority_order, self.priority_launch_now)
                    .entries
            })
            .unwrap_or_default()
    }

    /// Whether the Issue is queued here and somebody decided to start it.
    pub(crate) fn queued_issue_is_decided(&self, host: &str, number: u64) -> bool {
        self.queued_entry(host, number).is_some_and(|queued| {
            start_is_decided(
                &self.agent_issue_schedule,
                host,
                number,
                Some(queued),
                self.work_failure(number),
            )
        })
    }

    fn queued_entry(&self, host: &str, number: u64) -> Option<&SchedulerTerminalQueueEntry> {
        self.terminal_queues
            .get(host)?
            .entries
            .iter()
            .find(|entry| entry.number == number)
    }

    /// Decide that a queued Issue starts. The earlier form of the operations
    /// comes here; whom it named is left out.
    fn decide_queued_issue(
        &mut self,
        host: &str,
        issue_number: u64,
        decided_by: AgentAssignmentDecider,
    ) -> io::Result<()> {
        if self.queued_entry(host, issue_number).is_none() {
            return Err(io::Error::other(format!("Issue #{issue_number} is not queued on this host; add it with issue.monitor.queue.push")));
        }
        if self.agent_switch_intents.values().any(|intent| {
            intent.has_admission_pin() && intent.request.target_issue_number == Some(issue_number)
        }) {
            return Err(io::Error::other("Issue is the target of a pending work switch; wait for the switch or resume its saved source work"));
        }
        if self.scheduled_issue_in_flight(issue_number)
            || self.scheduled_issue_has_pending_claim(issue_number)
        {
            return Err(io::Error::other("Issue already claiming, launching or running; read issue.monitor.schedule.read and retry"));
        }
        if self
            .agent_issue_schedule
            .scheduled_elsewhere(&self.terminal_queues, host, issue_number)
            .is_some()
        {
            return Err(io::Error::other("Issue is scheduled on another host; read issue.monitor.schedule.read on its queue owner"));
        }
        let replaces_seat = waiting_seat(
            self.agent_roster.as_ref(),
            self.agent_registry_project_key.as_deref(),
            issue_number,
        )
        .map(|seat| seat.reservation_id.clone());
        self.agent_issue_schedule.decide_start(IssueStartDecision {
            host_id: host.into(),
            issue_number,
            decided_by,
            decided_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            replaces_seat,
        });
        self.agent_issue_schedule.advance()
    }

    /// Keep this host's plans in queue order; other hosts' plans stay as saved.
    fn sort_reservations(&mut self, host: &str) {
        let order: BTreeMap<_, _> = self
            .projected_queue(host)
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.number, index))
            .collect();
        self.agent_issue_schedule
            .reservations
            .sort_by_cached_key(|entry| {
                (
                    entry.host_id.clone(),
                    if entry.host_id == host {
                        order
                            .get(&entry.issue_number)
                            .copied()
                            .unwrap_or(usize::MAX)
                    } else {
                        0
                    },
                )
            });
    }
}

/// Issue #7027: why a registered member cannot take automatic work, or `None`
/// when a pooled profile is bound to it with its own tool. Whether that tool
/// starts stays with the launch path, which resolves the exact command.
fn automatic_member_ineligibility(
    pool: &[SchedulerLaunchProfile],
    member: &AgentMember,
) -> Option<String> {
    let Some(profile) = SchedulerPrefs::legacy_member_profile(pool, member) else {
        return Some("not_in_launch_profiles".into());
    };
    if member
        .agent_id
        .as_deref()
        .and_then(normalize_scheduler_provider)
        != normalize_scheduler_provider(&profile.agent_id)
    {
        return Some(format!(
            "tool_mismatch(profile {}, member {})",
            profile.agent_id,
            member.agent_id.as_deref().unwrap_or("none")
        ));
    }
    None
}

/// Bring the plan in line with the queue. Only a pending work switch keeps a
/// slot for its next Issue; every other queued Issue takes one when it starts.
fn reconcile(prefs: &mut SchedulerPrefs, host: &str) -> io::Result<()> {
    if prefs.agent_roster.is_none() {
        return Ok(());
    }
    prefs
        .agent_issue_schedule
        .validate()
        .map_err(io::Error::other)?;
    prefs.agent_issue_schedule.keep_reservations_as_starts();
    prefs.keep_running_issues_as_starts(host);
    prefs.forget_old_starts();
    let queue: BTreeSet<u64> = prefs
        .terminal_queues
        .get(host)
        .map(|queue| queue.entries.iter().map(|entry| entry.number).collect())
        .unwrap_or_default();
    let pins: BTreeMap<u64, String> = prefs
        .agent_switch_intents
        .values()
        .filter(|intent| intent.has_admission_pin() && intent.source.assignment.host_id == host)
        .filter_map(|intent| {
            Some((
                intent.request.target_issue_number?,
                intent.request.member_id.clone(),
            ))
        })
        .collect();
    let before = prefs.agent_issue_schedule.reservations.clone();
    let mut reservations: Vec<_> = before
        .iter()
        .filter(|entry| {
            let number = entry.issue_number;
            if entry.host_id != host {
                return prefs.queued_entry(&entry.host_id, number).is_some();
            }
            queue.contains(&number)
                && !prefs.scheduled_issue_in_flight(number)
                && (prefs.scheduled_issue_has_pending_claim(number)
                    || pins.get(&number) == Some(&entry.agent_member_id))
        })
        .cloned()
        .collect();
    for (number, member) in pins {
        if !queue.contains(&number)
            || prefs.scheduled_issue_in_flight(number)
            || prefs.scheduled_issue_has_pending_claim(number)
            || reservations
                .iter()
                .any(|entry| entry.issue_number == number)
        {
            continue;
        }
        reservations.push(AgentIssueReservation {
            host_id: host.into(),
            agent_member_id: member,
            issue_number: number,
            reason: AgentScheduleReason::QueueOrder,
        });
    }
    prefs.agent_issue_schedule.reservations = reservations;
    prefs.sort_reservations(host);
    if prefs.agent_issue_schedule.reservations != before {
        prefs.agent_issue_schedule.advance()?;
    }
    Ok(())
}

impl SchedulerPrefs {
    fn forget_old_starts(&mut self) {
        let standing = self
            .terminal_queues
            .values()
            .flat_map(|queue| queue.entries.iter().map(|entry| entry.number))
            .chain(
                self.agent_roster
                    .iter()
                    .flat_map(|roster| &roster.members)
                    .filter_map(|member| member.assignment.as_ref()?.issue_number),
            )
            .collect();
        self.agent_issue_schedule.forget_old_starts(&standing);
    }

    /// A launch started before Issue #8526 consumed its plan without leaving a
    /// decision. Keep one, so a host fault still retries it.
    fn keep_running_issues_as_starts(&mut self, host: &str) {
        let running: Vec<_> =
            self.agent_roster
                .iter()
                .flat_map(|roster| &roster.members)
                .filter_map(|member| {
                    let assignment = member.assignment.as_ref()?;
                    let number = assignment.issue_number?;
                    (assignment.role == crate::agent_names::AgentAssignmentRole::Implementation
                        && assignment.delivery_id.is_some()
                        && (assignment.host_id.is_empty() || assignment.host_id == host)
                        && assignment.project_key.as_deref().is_none_or(|key| {
                            self.agent_registry_project_key.as_deref() == Some(key)
                        })
                        && !self.agent_issue_schedule.has_decision(host, number))
                    .then_some(number)
                })
                .collect();
        for number in running {
            self.agent_issue_schedule.carry_over(host, number);
        }
    }

    /// Whether a saved conversation's own slot is busy with another Issue, so
    /// the conversation cannot go on there.
    pub fn slot_works_on_another_issue(&self, slot: &str, number: u64) -> bool {
        self.agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .any(|member| {
                member.agent_member_id == slot
                    && member
                        .assignment
                        .as_ref()
                        .is_some_and(|assignment| assignment.issue_number != Some(number))
            })
    }
}

pub fn mutate_project_agent_schedule(
    root: &Path,
    sessions_dir: &Path,
    action: AgentScheduleAction,
) -> Result<AgentScheduleSnapshot, String> {
    mutate_project_agent_schedule_with_probe(root, sessions_dir, action, |profile| {
        check_member_runner(root, profile)
    })
}

// Run probes outside the preferences transaction: a slow runner must not hold
// the shared queue/roster lock. No health failure expires into a successful probe,
// and a scan over unchanged configuration starts no process (Issue #8121).
fn check_member_runner(root: &Path, profile: &SchedulerLaunchProfile) -> Result<(), String> {
    let Some(descriptor) = gwt_agent::builtin_agent_descriptor_for_command(&profile.agent_id)
    else {
        return Ok(());
    };
    let mut config = gwt_agent::AgentLaunchBuilder::new(descriptor.id.clone())
        .working_dir(root)
        .runtime_target(profile.runtime_target)
        .build();
    gwt_agent::LaunchEnvironment::for_project(
        &gwt_core::paths::gwt_config_path(),
        root,
        config.runtime_target,
    )?
    .with_project_root(root)
    .apply_to_config(&mut config);
    gwt_agent::check_idle_host_runner_health(&mut config)
}

/// Probe the runners of the idle members.
fn member_runner_health(
    prefs: &SchedulerPrefs,
    mut probe: impl FnMut(&SchedulerLaunchProfile) -> Result<(), String>,
) -> BTreeMap<String, String> {
    let mut failures = BTreeMap::new();
    let mut probes = BTreeMap::new();
    let Some(roster) = prefs.agent_roster.as_ref() else {
        return failures;
    };
    let pool = prefs.launch_profile_pool();
    let Ok(store) = crate::execution_environments::load_for_work() else {
        return failures;
    };
    for member in &roster.members {
        // An existing assignment (including one on another host) retains its
        // delivery authority; only a future local launch is inspected.
        if !member.implementation_eligible() || member.assignment.is_some() {
            continue;
        }
        let id = &member.agent_member_id;
        // Members of the same tool/runtime share this installed runner. Retry
        // a failed probe next snapshot, rather than once per member this pass.
        let mut check = |profile: &SchedulerLaunchProfile| {
            use crate::execution_environments::companies::started_tool;
            let started = started_tool(&store, &profile.agent_id);
            let key = format!("{started}:{:?}", profile.runtime_target);
            probes
                .entry(key)
                .or_insert_with(|| {
                    probe(&SchedulerLaunchProfile {
                        agent_id: started.to_owned(),
                        ..profile.clone()
                    })
                })
                .clone()
        };
        let mut rejected = None;
        let profile = prefs.member_candidate_with_store(&store, &pool, member, None, |tool| {
            let candidate = prefs.member_candidate_on_environment(&pool, id, tool);
            match check(&candidate) {
                Ok(()) => true,
                Err(error) => {
                    rejected = Some(error);
                    false
                }
            }
        });
        let error = match profile {
            Some(profile) => check(&profile).err(),
            None => rejected,
        };
        if let Some(error) = error {
            failures.insert(id.clone(), format!("runner_health_check_failed: {error}"));
        }
    }
    failures
}

fn mutate_project_agent_schedule_with_probe(
    root: &Path,
    sessions_dir: &Path,
    action: AgentScheduleAction,
    probe: impl FnMut(&SchedulerLaunchProfile) -> Result<(), String>,
) -> Result<AgentScheduleSnapshot, String> {
    let path = crate::scheduler_prefs_path_for_repo_path(root);
    let reading = matches!(action, AgentScheduleAction::Read);
    if reading {
        crate::agent_names::read_project_roster(root, sessions_dir)?;
    }
    let host = crate::process::current_hostname();
    let check_revisions = |prefs: &SchedulerPrefs, roster: u64, queue: &str, schedule: u64| {
        let current = prefs.agent_schedule_snapshot(&host)?;
        if current.roster_revision != roster
            || current.queue_revision != queue
            || current.schedule_revision != schedule
        {
            return Err(io::Error::other(format!("Agent schedule changed: expected roster={roster}, queue={queue}, schedule={schedule}; current roster={}, queue={}, schedule={}; read issue.monitor.schedule.read and retry", current.roster_revision, current.queue_revision, current.schedule_revision)));
        }
        Ok(())
    };
    let decided_by = if crate::cli::caller_is_registered_pm(root) {
        AgentAssignmentDecider::Pm
    } else {
        AgentAssignmentDecider::User
    };
    let (saved, _) = crate::try_mutate_scheduler_prefs(&path, |prefs| match &action {
        AgentScheduleAction::Read => reconcile(prefs, &host),
        AgentScheduleAction::Assign {
            issue_number,
            member_id: _,
            settings,
            expected_roster_revision,
            expected_queue_revision,
            expected_schedule_revision,
        } => {
            check_revisions(
                prefs,
                *expected_roster_revision,
                expected_queue_revision,
                *expected_schedule_revision,
            )?;
            prefs.decide_queued_issue(&host, *issue_number, decided_by)?;
            prefs
                .decide_work_settings(*issue_number, settings, decided_by)
                .map_err(io::Error::other)
        }
        AgentScheduleAction::Reassign {
            issue_number,
            source_member_id: _,
            target_member_id: _,
            expected_roster_revision,
            expected_queue_revision,
            expected_schedule_revision,
        } => {
            check_revisions(
                prefs,
                *expected_roster_revision,
                expected_queue_revision,
                *expected_schedule_revision,
            )?;
            prefs.decide_queued_issue(&host, *issue_number, decided_by)
        }
    })
    .map_err(|error| error.to_string())?;
    let readback = load_scheduler_prefs(&path).map_err(|error| error.to_string())?;
    let accepted = saved
        .agent_schedule_snapshot(&host)
        .map_err(|error| error.to_string())?;
    let mut canonical = readback
        .agent_schedule_snapshot(&host)
        .map_err(|error| error.to_string())?;
    if accepted != canonical {
        return Err("Agent schedule changed during readback; read issue.monitor.schedule.read before retrying (the previous move may already be saved)".into());
    }
    canonical.project_key = gwt_core::paths::project_scope_hash(root).to_string();
    if reading {
        // Runner probes stay outside the prefs transaction: they only inform
        // the reader, and a slow one must not hold the shared queue and roster
        // lock.
        let unavailable = readback.member_unavailability(probe);
        for member in &mut canonical.members {
            member.unavailable_reason = unavailable.get(&member.agent_member_id).cloned();
        }
    } else {
        canonical.member_choice = Some(MEMBER_CHOICE_NOT_USED.into());
    }
    Ok(canonical)
}

impl SchedulerPrefs {
    /// Idle members that could not start now, with the reason.
    fn member_unavailability(
        &self,
        probe: impl FnMut(&SchedulerLaunchProfile) -> Result<(), String>,
    ) -> BTreeMap<String, String> {
        let mut unavailable = member_runner_health(self, probe);
        let pool = self.launch_profile_pool();
        let bound = self.environment_tools().is_none()
            && pool
                .first()
                .is_some_and(|profile| profile.agent_member_id.is_some());
        if !bound {
            return unavailable;
        }
        for member in self
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter(|member| member.implementation_eligible() && member.assignment.is_none())
        {
            let id = &member.agent_member_id;
            if let Some(reason) = automatic_member_ineligibility(&pool, member) {
                unavailable.entry(id.clone()).or_insert(reason);
            }
        }
        unavailable
    }
}

fn selected_member_tool_exclusion(
    profiles: &[SchedulerLaunchProfile],
    member: Option<&AgentMember>,
    member_id: &str,
) -> Option<String> {
    profiles
        .first()
        .filter(|profile| profile.agent_member_id.is_some())?;
    let Some(member) = member else {
        return Some(format!("selected member {member_id} is absent"));
    };
    let Some(selected) = SchedulerPrefs::legacy_member_profile(profiles, member) else {
        return Some(format!("missing selected profile for member {member_id}"));
    };
    let expected = normalize_scheduler_provider(&selected.agent_id);
    let current = member
        .agent_id
        .as_deref()
        .and_then(normalize_scheduler_provider);
    if current != expected {
        return Some(format!(
            "provider mismatch: expected selected provider {}; current member provider {}",
            expected.as_deref().unwrap_or(&selected.agent_id),
            current.as_deref().unwrap_or("unknown")
        ));
    }
    None
}

impl SchedulerState {
    pub fn synchronize_agent_issue_schedule(&mut self, root: &Path) -> io::Result<()> {
        self.synchronize_agent_issue_schedule_with_probe(root, |profile| {
            check_member_runner(root, profile)
        })
    }

    fn synchronize_agent_issue_schedule_with_probe(
        &mut self,
        root: &Path,
        probe: impl FnMut(&SchedulerLaunchProfile) -> Result<(), String>,
    ) -> io::Result<()> {
        if self.agent_roster.is_none() {
            return Ok(());
        }
        let sessions = gwt_core::paths::gwt_sessions_dir();
        // Refresh exact physical occupancy through the existing roster transaction.
        self.agent_roster = Some(
            crate::agent_names::read_project_roster(root, &sessions).map_err(io::Error::other)?,
        );
        if self
            .agent_roster
            .as_ref()
            .is_some_and(|roster| matches!(roster.schema_version, 2 | 3))
        {
            self.agent_registry_project_key =
                Some(gwt_core::paths::project_scope_hash(root).to_string());
        }
        let mut prefs = self.prefs();
        self.agent_schedule_source = Some((
            prefs.agent_issue_schedule.clone(),
            prefs.agent_schedule_queue_revision(),
            prefs
                .agent_roster
                .as_ref()
                .expect("roster initialized")
                .revision,
        ));
        let host = crate::process::current_hostname();
        reconcile(&mut prefs, &host)?;
        // A slot matters only while something waits to start in it.
        let startable = prefs.terminal_queues.get(&host).is_some_and(|queue| {
            queue.entries.iter().any(|entry| {
                !prefs.scheduled_issue_in_flight(entry.number)
                    && prefs.queued_issue_is_decided(&host, entry.number)
            })
        });
        self.agent_schedule_ineligible = if startable {
            member_runner_health(&prefs, probe)
        } else {
            BTreeMap::new()
        };
        self.agent_issue_schedule = prefs.agent_issue_schedule;
        Ok(())
    }

    /// This host's queued Issues that wait for the PM's decision, in order.
    pub fn assignment_waits(&self) -> Vec<AgentAssignmentWait> {
        let active: BTreeSet<_> = self.active_issue_numbers().into_iter().collect();
        self.local_terminal_queue_numbers()
            .into_iter()
            .filter(|number| {
                !active.contains(number)
                    && self
                        .autonomous_record(*number)
                        .is_none_or(|record| record.phase != AutonomousPhase::NeedsHuman)
            })
            .filter_map(|number| self.assignment_wait(number))
            .collect()
    }

    /// The same waits as one count, for the strip and the Tasks screen.
    pub(super) fn decision_waits(&self) -> Option<DecisionWaits> {
        let waits = self.assignment_waits();
        let times = || waits.iter().map(|wait| &wait.since);
        Some(DecisionWaits {
            count: waits.len(),
            since: times()
                .min_by_key(|since| parse_rfc3339_utc(since))?
                .clone(),
            newest: times()
                .max_by_key(|since| parse_rfc3339_utc(since))?
                .clone(),
        })
    }

    /// Why nobody's decision lets this queued Issue start, or `None` when one
    /// does or the project has no slots of its own.
    pub fn assignment_wait(&self, number: u64) -> Option<AgentAssignmentWait> {
        self.agent_roster.as_ref()?;
        let host = crate::process::current_hostname();
        if self.scheduled_agent_member_id(number).is_some()
            || self
                .pending_launch_deliveries
                .iter()
                .any(|delivery| delivery.issue_number == number)
        {
            return None;
        }
        let queued = self
            .terminal_queues
            .get(&host)?
            .entries
            .iter()
            .find(|entry| entry.number == number)?;
        assignment_wait(
            &self.agent_issue_schedule,
            &host,
            queued,
            self.autonomous_record(number)
                .and_then(|record| record.work_failure.as_ref()),
        )
    }

    /// Whether somebody's decision lets this queued Issue start.
    pub(super) fn start_is_decided(&self, number: u64) -> bool {
        let host = crate::process::current_hostname();
        let queued = self
            .terminal_queues
            .get(&host)
            .and_then(|queue| queue.entries.iter().find(|entry| entry.number == number));
        queued.is_some()
            && start_is_decided(
                &self.agent_issue_schedule,
                &host,
                number,
                queued,
                self.autonomous_record(number)
                    .and_then(|record| record.work_failure.as_ref()),
            )
    }

    /// Record that `decided_by` queued the Issues, which starts them as soon
    /// as a slot is free.
    pub(super) fn decide_starts(
        &mut self,
        numbers: &[u64],
        decided_by: AgentAssignmentDecider,
        now: &str,
    ) {
        let host = crate::process::current_hostname();
        for &number in numbers {
            if self
                .agent_issue_schedule
                .scheduled_elsewhere(&self.terminal_queues, &host, number)
                .is_some()
            {
                continue;
            }
            let replaces_seat = self
                .waiting_seat(number)
                .map(|seat| seat.reservation_id.clone());
            self.agent_issue_schedule.decide_start(IssueStartDecision {
                host_id: host.clone(),
                issue_number: number,
                decided_by,
                decided_at: now.into(),
                replaces_seat,
            });
        }
        if let Err(error) = self.agent_issue_schedule.advance() {
            tracing::warn!(%error, "Issues: the start decisions keep their revision");
        }
    }

    fn waiting_seat(&self, number: u64) -> Option<&crate::agent_names::AgentMemberAssignment> {
        waiting_seat(
            self.agent_roster.as_ref(),
            self.agent_registry_project_key.as_deref(),
            number,
        )
    }

    /// Whether the Issue was queued again after its conversation began to wait
    /// to be restored, which starts it over.
    fn replaces_waiting_seat(&self, seat: &str, number: u64) -> bool {
        self.agent_issue_schedule.starts.iter().any(|entry| {
            entry.issue_number == number && entry.replaces_seat.as_deref() == Some(seat)
        })
    }

    /// The slot this Issue starts in, chosen at the last moment. The one that
    /// worked on it before comes first, so that its conversation can go on.
    pub(super) fn free_slot_for(&self, number: u64) -> Option<String> {
        let slots = self.free_slots(&SharedPrefs::new(), number);
        slots
            .iter()
            .find(|slot| slot.last_issue_number == Some(number))
            .or_else(|| slots.iter().find(|slot| slot.assignment.is_none()))
            .or_else(|| slots.first())
            .map(|slot| slot.agent_member_id.clone())
    }

    /// The slots that could take this Issue now.
    fn free_slots(&self, prefs: &SharedPrefs, number: u64) -> Vec<&AgentMember> {
        let idle: Vec<_> = self
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter(|slot| self.slot_is_idle_for(slot, number))
            .collect();
        if idle.is_empty() {
            return idle;
        }
        let shared = self.shared_prefs(prefs);
        let uses_environment = shared
            .environment_tools_in(prefs.environments.store())
            .is_some();
        let bound = self
            .launch_profiles
            .first()
            .is_some_and(|profile| profile.agent_member_id.is_some());
        let profiles =
            (uses_environment || bound).then(|| self.shared_launch_profiles(prefs, number));
        let startable = profiles.as_ref().map(|profiles| {
            let ids = profiles.iter().filter_map(|p| p.agent_member_id.as_deref());
            ids.collect::<std::collections::HashSet<_>>()
        });
        idle.into_iter()
            .filter(|slot| {
                let id = slot.agent_member_id.as_str();
                !self.agent_schedule_ineligible.contains_key(id)
                    && startable.as_ref().is_none_or(|ids| ids.contains(id))
            })
            .collect()
    }

    fn slot_is_idle_for(&self, slot: &AgentMember, number: u64) -> bool {
        let id = slot.agent_member_id.as_str();
        slot.implementation_eligible()
            && slot.assignment.as_ref().is_none_or(|assignment| {
                self.waiting_seat(number)
                    .is_some_and(|seat| seat.reservation_id == assignment.reservation_id)
                    && self.replaces_waiting_seat(&assignment.reservation_id, number)
            })
            && !self.pending_launch_deliveries.iter().any(|delivery| {
                delivery.issue_number != number && delivery.agent_member_id.as_deref() == Some(id)
            })
            && !self.agent_has_other_pending_claim(number, id)
            && !self.member_nominated_for_other_issue(id, number)
            && !self.agent_switch_intents.values().any(|intent| {
                intent
                    .admission_exclusion(Some(number), Some(id), false)
                    .is_some()
            })
    }

    /// How many free slots other Issues take first: they are being claimed or
    /// started, and have not taken their slot yet.
    fn slots_spoken_for(&self, number: u64) -> usize {
        let seated: BTreeSet<_> = self
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter_map(|slot| slot.assignment.as_ref()?.issue_number)
            .collect();
        let claims = self
            .pending_effects
            .iter()
            .filter_map(|effect| match &effect.payload {
                SchedulerEffectPayload::AcquireClaim { issue_number, .. } => Some(*issue_number),
                _ => None,
            })
            // The claims behind this Issue's own wait for it.
            .take_while(|claimed| *claimed != number);
        self.pending_launch_deliveries
            .iter()
            .map(|delivery| delivery.issue_number)
            .chain(
                self.pending_launches
                    .iter()
                    .filter(|request| {
                        request.launch_session_strategy
                            != SchedulerLaunchSessionStrategy::ExplicitAlongside
                    })
                    .map(|request| request.issue_number),
            )
            .chain(claims)
            .filter(|other| {
                *other != number
                    && !seated.contains(other)
                    && self.scheduled_agent_member_id(*other).is_none()
            })
            .collect::<BTreeSet<_>>()
            .len()
    }

    /// Why no slot takes this Issue now, or `None` when one does.
    fn slot_exclusion(&self, prefs: &SharedPrefs, number: u64) -> Option<String> {
        if let Some(seat) = self
            .waiting_seat(number)
            .filter(|seat| !self.replaces_waiting_seat(&seat.reservation_id, number))
        {
            return Some(format!("waiting_for_restore: the conversation {} on this Issue waits to be restored; queue the Issue again with issue.monitor.queue.push to start over", seat.session_id.as_deref().unwrap_or("(unknown)")));
        }
        // Nothing says yet that the work on it ended, so nobody starts it again.
        let seated = self.agent_roster.iter().flat_map(|roster| &roster.members);
        if seated
            .filter_map(|slot| slot.assignment.as_ref())
            .any(|assignment| {
                assignment.issue_number == Some(number)
                    && !assignment.is_waiting_seat()
                    && assignment
                        .project_key
                        .as_deref()
                        .is_none_or(|key| self.agent_registry_project_key.as_deref() == Some(key))
            })
        {
            return Some(
                "seat_held: an earlier launch on this Issue still holds its slot; it starts when that launch has ended".into(),
            );
        }
        if self.free_slots(prefs, number).len() > self.slots_spoken_for(number) {
            return None;
        }
        let idle: Vec<_> = self
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter(|slot| self.slot_is_idle_for(slot, number))
            .collect();
        if idle.len() <= self.slots_spoken_for(number) {
            return Some(format!(
                "{NO_FREE_SLOT}: every slot is in use; the Issue starts when one is free"
            ));
        }
        let shared = self.shared_prefs(prefs);
        let mut reasons: BTreeSet<String> = idle
            .iter()
            .filter_map(|slot| {
                self.agent_schedule_ineligible
                    .get(&slot.agent_member_id)
                    .cloned()
            })
            .collect();
        let tools = shared.unavailable_tools_reason(number);
        if !tools.is_empty() {
            reasons.insert(tools);
        }
        let offered = shared.environment_tools_in(prefs.environments.store());
        if offered.is_none() {
            reasons
                .extend(idle.iter().filter_map(|slot| {
                    automatic_member_ineligibility(&self.launch_profiles, slot)
                }));
        }
        Some(format!(
            "no_tool_can_start: no tool can start this Issue now: {}",
            if reasons.is_empty() && offered.is_some_and(|tools| tools.is_empty()) {
                // Also where it chose only accounts gwt no longer works with
                // (tools-and-accounts FR-055).
                "this project has no account and tool that can start work. Look in Tools and accounts, and at This project in gwt's Settings".into()
            } else if reasons.is_empty() {
                "no launch profile is ready".into()
            } else {
                reasons.into_iter().collect::<Vec<_>>().join("; ")
            }
        ))
    }

    pub fn scheduled_agent_member_id(&self, number: u64) -> Option<&str> {
        self.pending_launch_deliveries
            .iter()
            .find(|delivery| delivery.issue_number == number)
            .and_then(|delivery| delivery.agent_member_id.as_deref())
            .or_else(|| {
                self.saved_switch_resume(number)
                    .map(|intent| intent.request.member_id.as_str())
            })
            .or_else(|| {
                self.agent_issue_schedule
                    .reservations
                    .iter()
                    .find(|entry| {
                        entry.issue_number == number
                            && entry.host_id == crate::process::current_hostname()
                    })
                    .map(|entry| entry.agent_member_id.as_str())
            })
    }

    pub(super) fn rebase_agent_issue_schedule(&mut self, disk: &SchedulerPrefs) {
        // Keep this scan's plan only while all its inputs still match; a
        // concurrent assignment always wins on disk.
        let current = self.prefs();
        let keep = self
            .agent_schedule_source
            .as_ref()
            .is_some_and(|(schedule, queue, roster)| {
                *schedule == disk.agent_issue_schedule
                    && *queue == current.agent_schedule_queue_revision()
                    && current
                        .agent_roster
                        .as_ref()
                        .is_some_and(|current| current.revision == *roster)
            });
        if !keep {
            self.agent_issue_schedule = disk.agent_issue_schedule.clone();
            self.agent_schedule_source = None;
        }
    }

    fn agent_has_other_pending_claim(&self, number: u64, member_id: &str) -> bool {
        self.pending_effects.iter().any(|effect| {
            matches!(&effect.payload, SchedulerEffectPayload::AcquireClaim { issue_number, .. }
                if *issue_number != number && self.scheduled_agent_member_id(*issue_number) == Some(member_id))
        })
    }

    pub fn agent_schedule_launch_exclusion(&self, number: u64) -> Option<String> {
        self.agent_schedule_launch_exclusion_in(&SharedPrefs::new(), number)
    }

    pub(super) fn agent_schedule_launch_exclusion_in(
        &self,
        prefs: &SharedPrefs,
        number: u64,
    ) -> Option<String> {
        if let Some(known) = prefs.exclusions.borrow().get(&number) {
            return known.clone();
        }
        let exclusion = self.read_agent_schedule_launch_exclusion(prefs, number);
        prefs
            .exclusions
            .borrow_mut()
            .insert(number, exclusion.clone());
        exclusion
    }

    fn read_agent_schedule_launch_exclusion(
        &self,
        prefs: &SharedPrefs,
        number: u64,
    ) -> Option<String> {
        #[cfg(test)]
        SCHEDULE_READS.set(SCHEDULE_READS.get() + 1);
        if self
            .agent_roster
            .as_ref()
            .is_some_and(|roster| roster.implementation_enabled_count() == 0)
        {
            return Some("No implementation members are available: registered Agents are configured or reserved as PM; raise Tasks at once in Settings, under Tasks".into());
        }
        let host = crate::process::current_hostname();
        if let Some(foreign) =
            self.agent_issue_schedule
                .scheduled_elsewhere(&self.terminal_queues, &host, number)
        {
            return Some(format!("scheduled_on_other_host: expected host={foreign}, current host={host}; if {foreign} is an earlier name of this computer or a computer that is gone, move its queue here with scheduler.queue.adopt (terminal: {foreign})"));
        }
        if let Some(intent) = self.saved_switch_resume(number) {
            let member_id = &intent.request.member_id;
            let delivery = self.pending_launch_deliveries.iter().find(|delivery| {
                delivery.issue_number == number
                    && delivery.agent_member_id.as_ref() == Some(member_id)
            });
            let exact_delivery = delivery.is_some_and(|delivery| {
                intent.resume_delivery_id.as_ref() == Some(&delivery.delivery_id)
            });
            let member_available = self
                .agent_roster
                .iter()
                .flat_map(|roster| &roster.members)
                .any(|member| {
                    member.agent_member_id == *member_id
                        && member.implementation_eligible()
                        && member.assignment.as_ref().is_none_or(|assignment| {
                            exact_delivery
                                && assignment.issue_number == Some(number)
                                && assignment.project_key == self.agent_registry_project_key
                                && assignment.delivery_id == intent.resume_delivery_id
                        })
                });
            let fixed_assignment = self.agent_issue_schedule.reservations.iter().any(|entry| {
                entry.issue_number == number && entry.reason == AgentScheduleReason::AssignedByYou
            });
            let reserved_elsewhere = self.pending_launch_deliveries.iter().any(|delivery| {
                delivery.issue_number != number
                    && delivery.agent_member_id.as_ref() == Some(member_id)
            }) || self.agent_switch_intents.values().any(|other| {
                other.request.operation_id != intent.request.operation_id
                    && other
                        .admission_exclusion(Some(number), Some(member_id), false)
                        .is_some()
            });
            let available = intent.source.assignment.host_id == host
                && (intent.stage == AgentSwitchStage::Returned || exact_delivery)
                && member_available
                && !fixed_assignment
                && !reserved_elsewhere
                && !self.agent_has_other_pending_claim(number, member_id)
                && !self.agent_schedule_ineligible.contains_key(member_id)
                && !self.shared_launch_profiles(prefs, number).is_empty();
            return (!available)
                .then(|| "Saved Work is waiting for its original Agent and launch profile".into());
        }
        if let Some(reason) = self.agent_switch_intents.values().find_map(|intent| {
            intent.admission_exclusion(Some(number), self.scheduled_agent_member_id(number), false)
        }) {
            return Some(reason);
        }
        // Legacy direct requests do not belong to the saved queue. A filtered
        // queued row still needs a plan and never becomes a legacy request.
        let legacy = self.agent_roster.is_none()
            || !self
                .stored_local_terminal_queue_numbers()
                .any(|queued| queued == number)
            || self.pending_launch_deliveries.iter().any(|delivery| {
                delivery.issue_number == number && delivery.agent_member_id.is_none()
            });
        let id = match self.scheduled_agent_member_id(number) {
            Some(id) => id,
            None if legacy => return None,
            None => {
                return self
                    .assignment_wait(number)
                    .map(|wait| wait.describe())
                    .or_else(|| self.slot_exclusion(prefs, number));
            }
        };
        if let Some(reason) = self.agent_schedule_ineligible.get(id) {
            return Some(format!(
                "scheduled_member_unavailable: scheduled member {id} not eligible: {reason}"
            ));
        }
        let member = self.agent_roster.as_ref().and_then(|roster| {
            roster
                .members
                .iter()
                .find(|member| member.agent_member_id == id)
        });
        let uses_environment = self
            .shared_prefs(prefs)
            .environment_tools_in(prefs.environments.store())
            .is_some();
        let tool_matches = (!uses_environment
            && self
                .launch_profiles
                .first()
                .is_none_or(|profile| profile.agent_member_id.is_none()))
            || self
                .shared_launch_profiles(prefs, number)
                .iter()
                .any(|profile| profile.agent_member_id.as_deref() == Some(id));
        // Issue #7027 AC-3: name why the scheduled member itself cannot launch.
        let own = member
            .filter(|_| !tool_matches)
            .and_then(|member| automatic_member_ineligibility(&self.launch_profiles, member))
            .map(|reason| format!("; scheduled member {id} not eligible: {reason}"))
            .unwrap_or_default();
        if !uses_environment {
            if let Some(reason) = selected_member_tool_exclusion(&self.launch_profiles, member, id)
            {
                return Some(format!("scheduled_member_unavailable: {reason}{own}"));
            }
        }
        let available = tool_matches
            && member.is_some_and(|member| {
                member.implementation_eligible()
                    && match &member.assignment {
                        None => true,
                        Some(assignment) => {
                            assignment.issue_number == Some(number)
                                && assignment.project_key.as_deref().is_none_or(|key| {
                                    self.agent_registry_project_key.as_deref() == Some(key)
                                })
                                && (assignment.host_id.is_empty() || assignment.host_id == host)
                                && (assignment.is_waiting_seat()
                                    && self
                                        .replaces_waiting_seat(&assignment.reservation_id, number)
                                    || assignment.delivery_id.as_ref().is_some_and(|id| {
                                        self.pending_launch_deliveries.iter().any(|delivery| {
                                            delivery.issue_number == number
                                                && delivery.delivery_id == *id
                                                && delivery.agent_member_id.as_deref()
                                                    == Some(member.agent_member_id.as_str())
                                        })
                                    }))
                        }
                    }
            })
            && !self.pending_launch_deliveries.iter().any(|delivery| {
                delivery.issue_number != number && delivery.agent_member_id.as_deref() == Some(id)
            })
            && !self.agent_has_other_pending_claim(number, id)
            && !self.member_nominated_for_other_issue(id, number);
        let current = member
            .map(|member| {
                format!(
                    "assignment={:?}",
                    member
                        .assignment
                        .as_ref()
                        .map(|assignment| (&assignment.host_id, assignment.issue_number))
                )
            })
            .unwrap_or_else(|| "absent".into());
        let tools = self.shared_prefs(prefs).unavailable_tools_reason(number);
        let tools = match tools.as_str() {
            "" => String::new(),
            reason => format!("; no tool can start this Issue now: {reason}"),
        };
        let current = format!("{current}{own}{tools}");
        (!available).then(|| format!("scheduled_member_unavailable: expected local idle member {id}; current {current} (including pending claims/deliveries)"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_names::AgentRoster;
    fn mutate_project_agent_schedule(
        root: &Path,
        sessions: &Path,
        action: AgentScheduleAction,
    ) -> Result<AgentScheduleSnapshot, String> {
        super::mutate_project_agent_schedule_with_probe(root, sessions, action, |_| Ok(()))
    }
    /// A project of an earlier version with a plan: 41 and 43 on the first
    /// member, 42 on the second. It carries over as decided.
    fn fixture() -> (
        tempfile::TempDir,
        gwt_core::test_support::ScopedGwtHome,
        std::path::PathBuf,
        std::path::PathBuf,
        AgentRoster,
    ) {
        let (temp, home, root, sessions, roster) = unassigned_fixture();
        let host = crate::process::current_hostname();
        crate::try_mutate_scheduler_prefs(
            &crate::scheduler_prefs_path_for_repo_path(&root),
            |prefs| {
                for (issue_number, member) in [(41, 0), (42, 1), (43, 0)] {
                    prefs
                        .agent_issue_schedule
                        .reservations
                        .push(AgentIssueReservation {
                            host_id: host.clone(),
                            agent_member_id: roster.members[member].agent_member_id.clone(),
                            issue_number,
                            reason: AgentScheduleReason::QueueOrder,
                        });
                }
                Ok(())
            },
        )
        .unwrap();
        (temp, home, root, sessions, roster)
    }
    /// Two slots and three Issues that an earlier version queued by itself, so
    /// nobody has decided to start them.
    fn unassigned_fixture() -> (
        tempfile::TempDir,
        gwt_core::test_support::ScopedGwtHome,
        std::path::PathBuf,
        std::path::PathBuf,
        AgentRoster,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        let roster = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Resize { size: 2 },
            None,
        )
        .unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.terminal_queues.insert(
                crate::process::current_hostname(),
                SchedulerTerminalQueue {
                    entries: [41, 42, 43]
                        .into_iter()
                        .map(|number| SchedulerTerminalQueueEntry {
                            number,
                            queued_at: "2026-10-25T00:00:00Z".into(),
                            queued_by: "auto-refill".into(),
                            priority: None,
                            priority_reason: None,
                            assigned_by: None,
                            assigned_at: None,
                        })
                        .collect(),
                    last_seen_at: None,
                },
            );
            Ok(())
        })
        .unwrap();
        (temp, home, root, sessions, roster)
    }
    fn assign_action(
        snapshot: &AgentScheduleSnapshot,
        issue_number: u64,
        member: &str,
    ) -> AgentScheduleAction {
        AgentScheduleAction::Assign {
            issue_number,
            member_id: member.into(),
            settings: IssueWorkSettingsChange::default(),
            expected_roster_revision: snapshot.roster_revision,
            expected_queue_revision: snapshot.queue_revision.clone(),
            expected_schedule_revision: snapshot.schedule_revision,
        }
    }

    /// The PM queues the Issues, in this project's saved preferences.
    fn pm_queues(root: &Path, numbers: &[u64]) {
        let path = crate::scheduler_prefs_path_for_repo_path(root);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            decide(prefs, numbers);
            Ok(())
        })
        .unwrap();
    }

    fn decide(prefs: &mut SchedulerPrefs, numbers: &[u64]) {
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
        monitor.terminal_queue_push_decided(
            numbers,
            "operation",
            Some(AgentAssignmentDecider::Pm),
            &gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        );
        *prefs = monitor.prefs();
    }

    fn starts(prefs: &SchedulerPrefs) -> Vec<(u64, AgentAssignmentDecider)> {
        prefs
            .agent_issue_schedule
            .starts
            .iter()
            .map(|start| (start.issue_number, start.decided_by))
            .collect()
    }

    fn occupy(root: &Path, sessions: &Path, slot: &str, number: u64) {
        crate::agent_names::reserve_project_member(
            root,
            sessions,
            &format!("work-{number}"),
            Some(number),
            None,
            None,
            Some(slot),
        )
        .unwrap();
    }

    fn cold_monitor(root: &Path) -> SchedulerState {
        SchedulerState::with_prefs(
            SchedulerConfig::default(),
            load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root)).unwrap(),
        )
    }

    /// Free slots and a queue decide nothing. An Issue gwt queued by itself
    /// waits, however often the scan runs, until the PM queues it.
    #[test]
    fn only_what_somebody_queued_starts_in_a_free_slot() {
        use crate::scheduler_worker::SPEC_OWNER_PROBES;
        let (_temp, _home, root, sessions, _roster) = unassigned_fixture();
        let mut monitor = cold_monitor(&root);
        for _ in 0..3 {
            monitor
                .synchronize_agent_issue_schedule_with_probe(&root, |_| {
                    panic!("no runner is probed while nothing waits to start")
                })
                .unwrap();
        }
        assert!(
            SPEC_OWNER_PROBES.take().is_empty(),
            "a scan reads no Session history"
        );
        for number in [41, 42, 43] {
            let reason = monitor.agent_schedule_launch_exclusion(number).unwrap();
            assert!(reason.starts_with(ASSIGNMENT_REQUIRED), "{reason}");
            assert!(reason.contains("2026-10-25T00:00:00Z"), "{reason}");
        }
        assert_eq!(
            monitor
                .assignment_waits()
                .iter()
                .map(|wait| (wait.issue_number, wait.cause))
                .collect::<Vec<_>>(),
            [41, 42, 43].map(|number| (number, AgentAssignmentWaitCause::Undecided))
        );
        assert_eq!(
            monitor.status_view().decision_waits,
            Some(DecisionWaits {
                count: 3,
                since: "2026-10-25T00:00:00Z".into(),
                newest: "2026-10-25T00:00:00Z".into(),
            })
        );
        let queues = monitor.terminal_queues.values_mut();
        let mut queued = queues.flat_map(|queue| &mut queue.entries);
        queued.find(|entry| entry.number == 43).unwrap().queued_at = "2026-10-27T00:00:00Z".into();
        let waits = monitor.status_view().decision_waits.unwrap();
        assert_eq!(waits.since, "2026-10-25T00:00:00Z");
        assert_eq!(waits.newest, "2026-10-27T00:00:00Z");

        pm_queues(&root, &[42]);
        let mut monitor = cold_monitor(&root);
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert_eq!(monitor.agent_schedule_launch_exclusion(42), None);
        assert!(monitor.agent_schedule_launch_exclusion(41).is_some());
        assert_eq!(starts(&monitor.prefs()), [(42, AgentAssignmentDecider::Pm)]);
        assert!(
            monitor.prefs().agent_issue_schedule.reservations.is_empty(),
            "no slot is held before the work starts"
        );
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert_eq!(
            read.unassigned
                .iter()
                .map(|wait| wait.issue_number)
                .collect::<Vec<_>>(),
            [41, 43]
        );
    }

    /// One slot is enough, and whatever an earlier version saved about it never
    /// refuses an Issue.
    #[test]
    fn one_slot_of_any_kind_takes_every_issue() {
        use crate::agent_names::{AgentRosterAction, AgentTraits, PresetKind};
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        for action in [
            AgentRosterAction::Remove {
                member_id: roster.members[1].agent_member_id.clone(),
            },
            AgentRosterAction::SetTraits {
                member_id: roster.members[0].agent_member_id.clone(),
                traits: AgentTraits {
                    preset_kind: Some(PresetKind::Verification),
                    ..Default::default()
                },
            },
        ] {
            let revision = crate::agent_names::read_project_roster(&root, &sessions)
                .unwrap()
                .revision;
            crate::agent_names::mutate_project_roster(&root, &sessions, action, Some(revision))
                .unwrap();
        }
        pm_queues(&root, &[41, 42, 43]);
        let mut monitor = cold_monitor(&root);
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(monitor.assignment_waits().is_empty());
        for number in [41, 42, 43] {
            assert_eq!(monitor.agent_schedule_launch_exclusion(number), None);
            assert_eq!(
                monitor.free_slot_for(number).as_ref(),
                Some(&roster.members[0].agent_member_id)
            );
        }
    }

    /// What the work starts with belongs to the Issue, so it stays however
    /// often the start is decided again.
    #[test]
    fn an_assignment_carries_the_settings_of_the_issue() {
        use crate::agent_names::{PresetKind, Proficiency, TraitReasoningLevel};
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        let mut read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert!(read
            .queued_work
            .iter()
            .all(|work| !work.settings.level_decided && !work.settings.reasoning_decided));
        for (member, change) in [
            (0, serde_json::json!({"kind": "design", "level": "level_2"})),
            (1, serde_json::json!({})),
            (1, serde_json::json!({"reasoning": "max"})),
        ] {
            read = mutate_project_agent_schedule(
                &root,
                &sessions,
                AgentScheduleAction::Assign {
                    issue_number: 42,
                    member_id: roster.members[member].agent_member_id.clone(),
                    settings: serde_json::from_value(change).unwrap(),
                    expected_roster_revision: read.roster_revision,
                    expected_queue_revision: read.queue_revision.clone(),
                    expected_schedule_revision: read.schedule_revision,
                },
            )
            .unwrap();
            let work = read.queued_work.iter().find(|work| work.issue_number == 42);
            let settings = &work.unwrap().settings;
            assert_eq!(settings.kind, Some(PresetKind::Design));
            assert_eq!(settings.level, Proficiency::Level2);
        }
        // Settings alone are a decision too: a second instruction built from
        // the same reading must not silently replace the first.
        let assign = |read: &AgentScheduleSnapshot, level: &str| {
            mutate_project_agent_schedule(
                &root,
                &sessions,
                AgentScheduleAction::Assign {
                    issue_number: 42,
                    member_id: roster.members[1].agent_member_id.clone(),
                    settings: serde_json::from_value(serde_json::json!({"level": level})).unwrap(),
                    expected_roster_revision: read.roster_revision,
                    expected_queue_revision: read.queue_revision.clone(),
                    expected_schedule_revision: read.schedule_revision,
                },
            )
        };
        let raised = assign(&read, "level_3").unwrap();
        assert!(assign(&read, "level_1").is_err());
        assert!(assign(&raised, "level_3").is_ok());
        let saved =
            load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root)).unwrap();
        assert_eq!(saved.issue_work_settings(42).level, Proficiency::Level3);
        assert_eq!(
            saved.issue_work_settings(42).reasoning,
            TraitReasoningLevel::Max
        );
        assert_eq!(saved.work_settings.len(), 1, "41 and 43 stay undecided");
    }

    /// AC-006: the earlier form of the operations only decides that the Issue
    /// starts, and says that the member it named was not used.
    #[test]
    fn an_operation_that_names_a_member_only_starts_the_issue() {
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        let slot = |index: usize| roster.members[index].agent_member_id.as_str();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert_eq!(read.member_choice, None);
        // Whom it names does not matter, not even whether that member exists.
        let action = assign_action(&read, 42, "nobody");
        let assigned = mutate_project_agent_schedule(&root, &sessions, action.clone()).unwrap();
        let reassigned = mutate_project_agent_schedule(
            &root,
            &sessions,
            move_action(&assigned, 41, slot(1), slot(0)),
        )
        .unwrap();
        for reply in [&assigned, &reassigned] {
            assert_eq!(reply.member_choice.as_deref(), Some(MEMBER_CHOICE_NOT_USED));
        }
        assert_eq!(
            reassigned
                .unassigned
                .iter()
                .map(|wait| wait.issue_number)
                .collect::<Vec<_>>(),
            [43]
        );
        // The second slot takes 42 while the first one is busy.
        occupy(&root, &sessions, slot(0), 99);
        let saved = fs::read(&path).unwrap();
        assert!(mutate_project_agent_schedule(&root, &sessions, action)
            .unwrap_err()
            .contains("Agent schedule changed"));
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert!(
            mutate_project_agent_schedule(&root, &sessions, assign_action(&read, 77, slot(0)))
                .unwrap_err()
                .contains("not queued")
        );
        assert_eq!(fs::read(&path).unwrap(), saved, "a refusal writes nothing");

        let monitor = cold_monitor(&root);
        assert_eq!(monitor.agent_schedule_launch_exclusion(42), None);
        assert_eq!(monitor.free_slot_for(42).as_deref(), Some(slot(1)));
        let prefs = load_scheduler_prefs(&path).unwrap();
        assert_eq!(
            starts(&prefs),
            [42, 41].map(|number| (number, AgentAssignmentDecider::User))
        );
        assert!(prefs.agent_issue_schedule.reservations.is_empty());
        assert!(prefs.agent_issue_schedule.decisions.is_empty());
    }

    /// AC-013: what this version saves is a new field. The one an earlier
    /// version reads keeps what it had, in the shape that version needs.
    #[test]
    fn an_earlier_version_still_reads_its_decisions() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct EarlierDecision {
            host_id: String,
            agent_member_id: String,
            issue_number: u64,
            decided_by: String,
            decided_at: String,
        }
        #[derive(Deserialize)]
        struct EarlierSchedule {
            revision: u64,
            #[allow(dead_code)]
            reservations: Vec<AgentIssueReservation>,
            decisions: Vec<EarlierDecision>,
        }
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let host = crate::process::current_hostname();
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.agent_issue_schedule.decisions = vec![AgentAssignmentDecision {
                host_id: host.clone(),
                // Removed since: an earlier version waited here for the PM.
                agent_member_id: "gone".into(),
                issue_number: 41,
                decided_by: AgentAssignmentDecider::Pm,
                decided_at: "2026-12-20T00:00:00Z".into(),
                member_gone_at: Some("2026-12-21T00:00:00Z".into()),
            }];
            Ok(())
        })
        .unwrap();
        let decisions = || {
            let saved: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            serde_json::to_string(&saved["agent_issue_schedule"]["decisions"]).unwrap()
        };
        let before = decisions();
        assert_eq!(
            cold_monitor(&root).agent_schedule_launch_exclusion(41),
            None,
            "the decision still starts the Issue, whoever it named"
        );
        pm_queues(&root, &[41, 42]);
        occupy(&root, &sessions, &roster.members[0].agent_member_id, 42);
        mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        crate::agent_names::release_project_member(
            &root,
            &sessions,
            &roster.members[0].agent_member_id,
            "work-42",
        )
        .unwrap();
        mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert_eq!(decisions(), before);
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let earlier: EarlierSchedule =
            serde_json::from_value(saved["agent_issue_schedule"].clone()).unwrap();
        assert!(earlier.revision > 0);
        assert!(earlier
            .decisions
            .iter()
            .all(|decision| !decision.agent_member_id.is_empty()));
    }

    #[test]
    fn a_work_failure_waits_until_the_issue_is_queued_again() {
        let (_temp, _home, root, sessions, _roster) = unassigned_fixture();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let fail = |failed_at: &str| {
            crate::try_mutate_scheduler_prefs(&path, |prefs| {
                let mut record = AutonomousIssueRecord::new(41);
                record.work_failure = Some(AutonomousWorkFailure {
                    failed_at: failed_at.into(),
                    message: "the review rejected the change".into(),
                    session_id: None,
                });
                prefs.autonomous_records = vec![record];
                Ok(())
            })
            .unwrap();
        };
        pm_queues(&root, &[41]);
        fail("2999-01-01T00:00:00Z");
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let wait = &read.unassigned[0];
        assert_eq!(wait.issue_number, 41);
        assert_eq!(wait.cause, AgentAssignmentWaitCause::WorkFailed);
        assert_eq!(wait.since, "2999-01-01T00:00:00Z");
        let reason = cold_monitor(&root)
            .agent_schedule_launch_exclusion(41)
            .unwrap();
        assert!(
            reason.contains("the review rejected the change"),
            "{reason}"
        );

        // Queueing it again is later than the failure, so it stands.
        fail("2020-01-01T00:00:00Z");
        pm_queues(&root, &[41]);
        assert_eq!(
            cold_monitor(&root).agent_schedule_launch_exclusion(41),
            None
        );
    }

    /// The switch must not strand what already runs: plans and running Issues
    /// saved before decisions existed start again without the PM.
    #[test]
    fn issue_8526_an_upgraded_project_keeps_its_plans_and_running_issues() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let host = crate::process::current_hostname();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "running-43",
            Some(43),
            None,
            Some("delivery-43"),
            Some(&roster.members[0].agent_member_id),
        )
        .unwrap();
        let mut prefs = load_scheduler_prefs(&path).unwrap();
        // The older version consumed the plan and kept no decision.
        prefs.agent_issue_schedule.starts.clear();
        assert_eq!(prefs.agent_issue_schedule.reservations.len(), 2);
        super::reconcile(&mut prefs, &host).unwrap();
        assert!(
            prefs.agent_issue_schedule.reservations.is_empty(),
            "a plan keeps no slot busy any more"
        );
        let monitor =
            |prefs: &SchedulerPrefs| SchedulerState::with_prefs(Default::default(), prefs.clone());
        assert_eq!(monitor(&prefs).agent_schedule_launch_exclusion(41), None);
        assert!(monitor(&prefs)
            .agent_schedule_launch_exclusion(43)
            .unwrap()
            .starts_with("seat_held"));
        // Its host dies: the Issue starts again by itself.
        prefs.agent_roster.as_mut().unwrap().members[0].assignment = None;
        super::reconcile(&mut prefs, &host).unwrap();
        assert_eq!(monitor(&prefs).agent_schedule_launch_exclusion(43), None);
        let mut carried = starts(&prefs);
        carried.sort_by_key(|(number, _)| *number);
        assert_eq!(
            carried,
            [41, 42, 43].map(|number| (number, AgentAssignmentDecider::CarriedOver))
        );
    }

    /// Only the decisions nothing waits for are history. A queued Issue keeps
    /// its own however many came after it.
    #[test]
    fn issue_8526_trimming_old_decisions_keeps_the_queued_ones() {
        let (_temp, _home, root, _sessions, _roster) = fixture();
        let host = crate::process::current_hostname();
        let mut prefs =
            load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root)).unwrap();
        super::reconcile(&mut prefs, &host).unwrap();
        let standing = prefs.agent_issue_schedule.starts.clone();
        assert_eq!(standing.len(), 3);
        for number in 1000..1000 + super::DECISION_RETENTION as u64 + 5 {
            prefs.agent_issue_schedule.decide_start(IssueStartDecision {
                issue_number: number,
                ..standing[0].clone()
            });
        }
        super::reconcile(&mut prefs, &host).unwrap();
        let starts = &prefs.agent_issue_schedule.starts;
        assert_eq!(starts.len(), super::DECISION_RETENTION + 3);
        assert_eq!(starts[..3], standing);
        assert_eq!(starts[3].issue_number, 1005, "the oldest go first");
    }

    /// The PM is woken by the reason on the row, which the stored inbox does
    /// not carry.
    #[test]
    fn issue_8526_the_inbox_for_the_pm_names_the_waits() {
        let (_temp, _home, root, _sessions, _roster) = unassigned_fixture();
        let mut prefs =
            load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root)).unwrap();
        decide(&mut prefs, &[41]);
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        monitor.inbox = [41, 42]
            .map(|number| {
                serde_json::from_value(serde_json::json!({
                    "issue": {"number": number, "title": "work", "labels": [], "state": "open"},
                    "state": "queued",
                }))
                .unwrap()
            })
            .into();
        let rows = monitor.inbox_with_assignment_waits();
        assert_eq!(rows[0].exclusion_reason, None);
        assert!(rows[1]
            .exclusion_reason
            .as_deref()
            .unwrap()
            .starts_with(super::ASSIGNMENT_REQUIRED));
    }

    #[test]
    fn issue_8651_ledger_failure_is_not_an_empty_history() {
        let (_temp, _home, root, _, _) = fixture();
        let unreadable = root.join("not-a-directory");
        fs::write(&unreadable, "bad ledger").unwrap();
        assert!(crate::agent_names::resolve_spec_history(
            &root,
            &unreadable,
            &BTreeSet::from([900]),
            |_| Ok(None)
        )
        .is_err());
    }

    fn move_action(
        snapshot: &AgentScheduleSnapshot,
        number: u64,
        from: &str,
        to: &str,
    ) -> AgentScheduleAction {
        AgentScheduleAction::Reassign {
            issue_number: number,
            source_member_id: from.into(),
            target_member_id: to.into(),
            expected_roster_revision: snapshot.roster_revision,
            expected_queue_revision: snapshot.queue_revision.clone(),
            expected_schedule_revision: snapshot.schedule_revision,
        }
    }

    fn install_switch_pin(root: &Path, member: &str, stage: AgentSwitchStage, exited: bool) {
        crate::try_mutate_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(root), |prefs| {
            let operation = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
            let intent = serde_json::from_value(serde_json::json!({
                "request":{"operation_id":operation,"member_id":member,"expected_roster_revision":1,"target_issue_number":41},
                "source":{"assignment":{"reservation_id":"old-reservation","session_id":"old-session","issue_number":99,"host_id":crate::process::current_hostname(),"host_pid":1,"host_started_at":2},
                    "window_id":"old-window","claim_id":"old-claim","confirmation":{"window_id":"old-window","claim_id":"old-claim","confirmed_at":"2026-10-26T00:00:00Z"}},
                "stage":stage,"runtime_exit_confirmed":exited,
                "checkpoint":{"verified_head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","work_id":"saved-work","board_entry_id":"handoff"}
            })).unwrap();
            prefs.agent_switch_intents.insert(operation.into(), intent);
            Ok(())
        }).unwrap();
    }

    #[test]
    fn foreign_project_owner_numbers_do_not_consume_local_queue_entries() {
        let (_temp, _home, root, _sessions, roster) = fixture();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let host = crate::process::current_hostname();
        let mut prefs = load_scheduler_prefs(&path).unwrap();
        prefs.agent_registry_project_key = Some("bbbbbbbbbbbbbbbb".into());
        prefs
            .terminal_queues
            .get_mut(&host)
            .unwrap()
            .entries
            .retain(|entry| entry.number == 42);
        super::reconcile(&mut prefs, &host).unwrap();
        let foreign = serde_json::from_value(serde_json::json!({
            "reservation_id":"foreign-reservation", "session_id":"foreign-session",
            "project_key":"aaaaaaaaaaaaaaaa", "issue_number":42, "spec_number":null,
            "delivery_id":"foreign-delivery", "host_id":host,
            "host_pid":1, "host_started_at":2
        }))
        .unwrap();
        prefs.agent_roster.as_mut().unwrap().members[0].assignment = Some(foreign);
        let foreign_member = prefs.agent_roster.as_ref().unwrap().members[0].clone();
        assert!(
            !prefs.scheduled_issue_in_flight(42),
            "another project running its Issue 42 does not run this project's Issue 42"
        );
        super::reconcile(&mut prefs, &host).unwrap();
        let monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
        assert_eq!(monitor.agent_schedule_launch_exclusion(42), None);
        assert_eq!(
            monitor.free_slot_for(42).as_ref(),
            Some(&roster.members[1].agent_member_id),
            "the slot another project works in is not free"
        );
        assert_eq!(
            prefs.agent_roster.as_ref().unwrap().members[0],
            foreign_member
        );

        prefs.agent_roster.as_mut().unwrap().members[0]
            .assignment
            .as_mut()
            .unwrap()
            .project_key = Some("bbbbbbbbbbbbbbbb".into());
        assert!(
            prefs.scheduled_issue_in_flight(42),
            "a genuine local assignment still consumes the local owner"
        );
        assert!(
            SchedulerState::with_prefs(SchedulerConfig::default(), prefs)
                .agent_schedule_launch_exclusion(42)
                .unwrap()
                .starts_with("seat_held"),
            "a free slot does not start the same Issue twice"
        );
    }

    #[test]
    fn agent_switch_pin_fences_monitor_admission_and_target_reassignment() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let snapshot =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let member = &roster.members[0].agent_member_id;
        install_switch_pin(&root, member, AgentSwitchStage::StoppingCurrent, false);
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let prefs = load_scheduler_prefs(&path).unwrap();
        let mut automatic = prefs.clone();
        let operation = automatic
            .agent_switch_intents
            .keys()
            .next()
            .unwrap()
            .clone();
        automatic
            .agent_switch_intents
            .get_mut(&operation)
            .unwrap()
            .stage = AgentSwitchStage::Checkpointing;
        let assignment = automatic.agent_switch_intents[&operation]
            .source
            .assignment
            .clone();
        automatic.agent_roster.as_mut().unwrap().members[0].assignment = Some(assignment);
        let host = crate::process::current_hostname();
        let owner = |prefs: &SchedulerPrefs, number| {
            prefs
                .agent_issue_schedule
                .reservations
                .iter()
                .find(|entry| entry.issue_number == number)
                .unwrap()
                .agent_member_id
                .clone()
        };
        super::reconcile(&mut automatic, &host).unwrap();
        assert!(
            automatic.agent_issue_schedule.reservations.is_empty(),
            "nothing is held while the current work may still go on"
        );
        let mut prefs = prefs;
        super::reconcile(&mut prefs, &host).unwrap();
        assert_eq!(owner(&prefs, 41), *member, "the switch keeps its target");
        assert_eq!(prefs.agent_issue_schedule.reservations.len(), 1);

        let monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
        assert!(
            monitor.agent_schedule_launch_exclusion(41).is_some(),
            "the selected target must wait for physical exit"
        );
        for number in [42, 43] {
            assert_eq!(monitor.agent_schedule_launch_exclusion(number), None);
            assert_eq!(
                monitor.free_slot_for(number).as_ref(),
                Some(&roster.members[1].agent_member_id),
                "the freed slot is pinned against the other queued Issues"
            );
        }
        let before = fs::read(&path).unwrap();
        assert!(mutate_project_agent_schedule(
            &root,
            &sessions,
            move_action(&snapshot, 41, member, &roster.members[1].agent_member_id)
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        let mut launching = prefs;
        let pin = launching.agent_switch_intents.values_mut().next().unwrap();
        pin.stage = AgentSwitchStage::LaunchingNext;
        pin.runtime_exit_confirmed = true;
        assert!(
            SchedulerState::with_prefs(SchedulerConfig::default(), launching.clone())
                .agent_schedule_launch_exclusion(41)
                .is_none()
        );
        launching
            .agent_issue_schedule
            .reservations
            .iter_mut()
            .find(|entry| entry.issue_number == 41)
            .unwrap()
            .agent_member_id = roster.members[1].agent_member_id.clone();
        assert!(
            SchedulerState::with_prefs(SchedulerConfig::default(), launching)
                .agent_schedule_launch_exclusion(41)
                .is_some(),
            "moving a reservation cannot bypass the pinned member"
        );
        install_switch_pin(&root, member, AgentSwitchStage::Unknown, true);
        let monitor = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            load_scheduler_prefs(&path).unwrap(),
        );
        assert!(monitor.agent_schedule_launch_exclusion(41).is_some());
        mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert_eq!(
            load_scheduler_prefs(&path)
                .unwrap()
                .agent_issue_schedule
                .reservations
                .iter()
                .find(|entry| entry.issue_number == 41)
                .unwrap()
                .agent_member_id,
            *member,
            "reconciliation must retain the pinned target's member"
        );
    }

    #[test]
    fn agent_switch_pin_reaches_physical_reservation_and_allows_only_explicit_saved_resume() {
        let (_temp, _home, root, sessions, roster) = fixture();
        mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let member = &roster.members[0].agent_member_id;
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        install_switch_pin(&root, member, AgentSwitchStage::StoppingCurrent, false);
        let before = fs::read(&path).unwrap();
        assert!(crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "other",
            Some(43),
            None,
            None,
            Some(member)
        )
        .is_err());
        assert!(crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "target",
            Some(41),
            None,
            None,
            None
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        install_switch_pin(&root, member, AgentSwitchStage::LaunchingNext, true);
        let next = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "target",
            Some(41),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(next.agent_member_id, *member);
        crate::agent_names::release_project_member(&root, &sessions, member, "target").unwrap();
        install_switch_pin(&root, member, AgentSwitchStage::Unknown, false);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            let source = prefs
                .agent_switch_intents
                .values()
                .next()
                .unwrap()
                .source
                .assignment
                .clone();
            prefs.agent_roster.as_mut().unwrap().members[0].assignment = Some(source);
            Ok(())
        })
        .unwrap();
        let uncertain = fs::read(&path).unwrap();
        assert!(crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "resume",
            Some(99),
            None,
            None,
            Some(member)
        )
        .is_err());
        assert_eq!(
            fs::read(&path).unwrap(),
            uncertain,
            "an unobserved source Session cannot be cleared by the resume exception"
        );
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.agent_roster.as_mut().unwrap().members[0].assignment = None;
            Ok(())
        })
        .unwrap();
        for (stage, reservation) in [
            (AgentSwitchStage::Unknown, "saved-unknown"),
            (AgentSwitchStage::LaunchingNext, "saved-waiting"),
        ] {
            install_switch_pin(&root, member, stage, false);
            let monitor = SchedulerState::with_prefs(
                SchedulerConfig::default(),
                load_scheduler_prefs(&path).unwrap(),
            );
            assert!(monitor
                .agent_schedule_launch_exclusion(41)
                .is_some_and(|reason| reason.contains("agent_switch_pending")));
            assert!(
                crate::agent_names::reserve_project_member(
                    &root,
                    &sessions,
                    "automatic-target",
                    Some(41),
                    None,
                    None,
                    None
                )
                .is_err(),
                "automatic admission still requires physical exit receipt"
            );
            let resumed = crate::agent_names::reserve_project_member(
                &root,
                &sessions,
                reservation,
                Some(99),
                None,
                None,
                Some(member),
            )
            .unwrap();
            assert_eq!(resumed.agent_member_id, *member);
            let saved = load_scheduler_prefs(&path).unwrap();
            let pin = saved.agent_switch_intents.values().next().unwrap();
            assert_eq!(pin.stage, AgentSwitchStage::Failed);
            assert!(!pin.runtime_exit_confirmed && pin.checkpoint.is_some());
            crate::agent_names::release_project_member(&root, &sessions, member, reservation)
                .unwrap();
        }
        install_switch_pin(&root, member, AgentSwitchStage::Unknown, true);
        assert!(crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "wrong-member",
            Some(99),
            None,
            None,
            Some(&roster.members[1].agent_member_id)
        )
        .is_err());
        assert!(crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "wrong-issue",
            Some(43),
            None,
            None,
            Some(member)
        )
        .is_err());
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.launching_issues.push(SchedulerLaunchingIssue {
                issue_number: 41,
                claimed_at: None,
            });
            Ok(())
        })
        .unwrap();
        assert!(crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "target-in-flight",
            Some(99),
            None,
            None,
            Some(member)
        )
        .is_err());
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.launching_issues.clear();
            prefs
                .agent_issue_schedule
                .reservations
                .push(AgentIssueReservation {
                    host_id: crate::process::current_hostname(),
                    agent_member_id: member.clone(),
                    issue_number: 99,
                    reason: AgentScheduleReason::QueueOrder,
                });
            prefs.agent_issue_schedule.revision = u64::MAX;
            Ok(())
        })
        .unwrap();
        assert!(crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "failed-commit",
            Some(99),
            None,
            None,
            Some(member)
        )
        .is_err());
        assert_eq!(
            load_scheduler_prefs(&path)
                .unwrap()
                .agent_switch_intents
                .values()
                .next()
                .unwrap()
                .stage,
            AgentSwitchStage::Unknown
        );
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.agent_issue_schedule.revision = 1;
            Ok(())
        })
        .unwrap();
        let resumed = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "resume",
            Some(99),
            None,
            None,
            Some(member),
        )
        .unwrap();
        assert_eq!(resumed.name, roster.members[0].name);
        let saved = load_scheduler_prefs(&path).unwrap();
        let pin = saved.agent_switch_intents.values().next().unwrap();
        assert_eq!(
            pin.stage,
            AgentSwitchStage::Failed,
            "only a committed explicit source reservation releases the pin"
        );
        assert!(pin.runtime_exit_confirmed && pin.checkpoint.is_some());
    }
    #[test]
    fn issue_6413_deleted_session_assignment_recovers_on_the_next_schedule_scan() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let member = &roster.members[0].agent_member_id;
        crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "closed-window",
            Some(41),
            None,
            None,
            Some(member),
        )
        .unwrap();
        let mut session =
            gwt_agent::Session::new(&root, "work/issue-41", gwt_agent::AgentId::Codex);
        session.update_status(gwt_agent::AgentStatus::Idle);
        session.save(&sessions).unwrap();
        crate::agent_names::bind_project_member_session(
            &root,
            member,
            "closed-window",
            &session.id,
        )
        .unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let mut monitor = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            load_scheduler_prefs(&path).unwrap(),
        );
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(monitor
            .agent_schedule_launch_exclusion(41)
            .unwrap()
            .starts_with("seat_held"));
        // A deleted window can leave its assignment behind while the GUI host lives.
        fs::remove_file(sessions.join(format!("{}.toml", session.id))).unwrap();
        let handshake = gwt_agent::active_launch_handshake_path(&sessions, &session.id);
        fs::create_dir_all(handshake.parent().unwrap()).unwrap();
        fs::write(&handshake, b"preparing or unreadable").unwrap();
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(monitor.agent_schedule_launch_exclusion(41).is_some());
        fs::remove_file(handshake).unwrap();
        let runtime = gwt_agent::runtime_state_path(&sessions, &session.id);
        fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        fs::write(&runtime, b"unreadable runtime still fences reuse").unwrap();
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(monitor.agent_schedule_launch_exclusion(41).is_some());
        fs::remove_file(runtime).unwrap();
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(
            monitor.agent_schedule_launch_exclusion(41).is_none(),
            "a removed Session without runtime or launch evidence must not strand the queue head"
        );
    }

    /// Issue #7351 (#6526): a vanished window leaves a readable runtime sidecar
    /// whose PTY child has exited. The queued Issue must not stay
    /// `seat_held` forever, while a live child still fences reuse.
    #[test]
    fn issue_7351_vanished_session_with_exited_runtime_sidecar_recovers_the_plan() {
        const TEST: &str = "scheduler::schedule::tests::issue_7351_vanished_session_with_exited_runtime_sidecar_recovers_the_plan";
        if std::env::var_os("GWT_SCHEDULE_CHILD_WAIT").is_some() {
            use std::io::Read;
            let _ = std::io::stdin().read_to_end(&mut Vec::new());
            return;
        }
        struct OwnedChild(std::process::Child);
        impl Drop for OwnedChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let (_temp, _home, root, sessions, roster) = fixture();
        let member = &roster.members[0].agent_member_id;
        crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "vanished-window",
            Some(41),
            None,
            None,
            Some(member),
        )
        .unwrap();
        let mut session =
            gwt_agent::Session::new(&root, "work/issue-41", gwt_agent::AgentId::Codex);
        session.update_status(gwt_agent::AgentStatus::Running);
        session.save(&sessions).unwrap();
        crate::agent_names::bind_project_member_session(
            &root,
            member,
            "vanished-window",
            &session.id,
        )
        .unwrap();
        let mut child = OwnedChild(
            gwt_core::process::resolved_command(gwt_core::process::ProcessPlanRequest::new(
                std::env::current_exe().unwrap(),
            ))
            .unwrap()
            .args(["--exact", TEST])
            .env("GWT_SCHEDULE_CHILD_WAIT", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
        );
        let mut runtime = gwt_agent::SessionRuntimeState::new(gwt_agent::AgentStatus::Running);
        runtime.host_started_at = crate::process::host_process_start_time(std::process::id());
        runtime.child_pid = Some(child.0.id());
        runtime.child_started_at = crate::process::host_process_start_time(child.0.id());
        runtime.runtime_incarnation = Some(3);
        assert!(runtime.child_started_at.is_some());
        let sidecar = gwt_agent::runtime_state_path(&sessions, &session.id);
        runtime.save(&sidecar).unwrap();
        // The window vanishes: its Session file is gone, the sidecar remains.
        fs::remove_file(sessions.join(format!("{}.toml", session.id))).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let mut monitor = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            load_scheduler_prefs(&path).unwrap(),
        );
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(
            monitor
                .agent_schedule_launch_exclusion(41)
                .is_some_and(|reason| reason.starts_with("seat_held")),
            "a live PTY child still fences the reservation"
        );
        drop(child.0.stdin.take());
        assert!(child.0.wait().unwrap().success());
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(
            monitor.agent_schedule_launch_exclusion(41).is_none(),
            "an exited child's sidecar must not strand the queued Issue"
        );
    }

    #[test]
    fn issue_6749_a_free_slot_of_another_tool_starts_with_its_own_profile() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            let members = &mut prefs.agent_roster.as_mut().unwrap().members;
            members[0].agent_id = Some("codex".into());
            members[1].agent_id = Some("claude".into());
            let mut profiles: Vec<SchedulerLaunchProfile> = members
                .iter()
                .map(|member| {
                    serde_json::from_value(serde_json::json!({
                        "agent_id": member.agent_id,
                        "agent_member_id": member.agent_member_id,
                        "model": member.name,
                        "skip_permissions": member.agent_id.as_deref() == Some("claude")
                    }))
                    .unwrap()
                })
                .collect();
            profiles[1].reasoning = Some("high".into());
            profiles[1].runtime_target = gwt_agent::LaunchRuntimeTarget::Docker;
            profiles[1].docker_service = Some("app".into());
            prefs.set_launch_profile_pool(profiles);
            Ok(())
        })
        .unwrap();
        let saved_profiles = load_scheduler_prefs(&path).unwrap().launch_profile_pool();
        // The slot of the first profile is busy, so the other one is free.
        occupy(&root, &sessions, &roster.members[0].agent_member_id, 99);
        // A cold GUI/daemon restores the saved queue.
        let mut prefs = load_scheduler_prefs(&path).unwrap();
        prefs.enabled = true;
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        let member = &monitor.agent_roster.as_ref().unwrap().members[1];
        assert!(member.assignment.is_none());
        assert_eq!(monitor.agent_schedule_launch_exclusion(41), None);
        let profiles = monitor.prefs().registered_launch_profiles_for_issue(41);
        assert_eq!(profiles.len(), 1);
        assert_eq!(monitor.prefs().launch_profile_pool(), saved_profiles);
        assert_eq!(profiles[0].reasoning.as_deref(), Some("high"));
        assert_eq!(
            profiles[0].runtime_target,
            gwt_agent::LaunchRuntimeTarget::Docker
        );
        assert_eq!(profiles[0].docker_service.as_deref(), Some("app"));
        assert_eq!(profiles[0].agent_id, "claude");
        assert_eq!(
            profiles[0].model.as_deref(),
            Some(roster.members[1].name.as_str())
        );
        let now = "2026-11-04T15:40:00Z";
        assert!(
            monitor
                .permission_readiness_block_for_launch(41, now)
                .is_none(),
            "permission readiness must check the reserved profile rather than the primary"
        );
        assert_eq!(
            select_launch_profile(&profiles, &BTreeMap::new(), None, now).selected,
            Some(0)
        );
        let mut prefs = monitor.prefs();
        prefs
            .provider_quota_holds
            .insert("claude".into(), "2026-11-05T00:00:00Z".into());
        let held = SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone());
        assert!(
            !held.retry_ready_for_saved_profile(41, now),
            "the reserved provider's hold still prevents claims"
        );
        prefs.provider_quota_holds.clear();
        prefs.pending_launch_deliveries.push(serde_json::from_value(serde_json::json!({
            "agent_member_id":profiles[0].agent_member_id, "delivery_id":"delivery-41", "issue_number":41,
            "branch_name":"work/issue-41", "linked_issue_kind":crate::LinkedIssueKind::Issue,
            "claim_id":"claim-41", "created_at":now
        })).unwrap());
        prefs.agent_issue_schedule.reservations.clear();
        assert_eq!(
            prefs.registered_launch_profiles_for_issue(41),
            profiles,
            "consuming the reservation must retain exact delivery replay"
        );
        prefs.agent_roster.as_mut().unwrap().members[1].agent_id = Some("codex".into());
        assert!(
            prefs.registered_launch_profiles_for_issue(41).is_empty(),
            "a member's fixed tool must match its profile"
        );
        prefs.agent_roster.as_mut().unwrap().members[1].agent_id = Some("claude".into());
        prefs.set_launch_profile_pool(vec![prefs.launch_profile_pool()[0].clone()]);
        assert!(
            prefs.registered_launch_profiles_for_issue(41).is_empty(),
            "an unselected exact member must not fall back to the primary"
        );
        monitor.set_source_repository(Some(("example", "project")));
        monitor.set_gui_connected(true);
        monitor.record_candidate(SchedulerIssue {
            author_login: None,
            number: 41,
            title: "Queued work".into(),
            labels: Vec::new(),
            state: SchedulerIssueState::Open,
            body: None,
            url: None,
            readiness: SchedulerReadiness::NotApplicable,
            updated_at: Some(now.into()),
        });
        assert_eq!(monitor.next_launch_request(now).unwrap().issue_number, 41);
    }

    #[test]
    fn a_start_decision_is_atomic_and_stale_observations_preserve_bytes() {
        let (_temp, _home, root, sessions, _roster) = unassigned_fixture();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let before =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert_eq!(
            before.project_key,
            gwt_core::paths::project_scope_hash(&root).to_string(),
            "canonical schedules identify their project before the UI can mutate them"
        );
        let action = assign_action(&before, 41, "any");
        mutate_project_agent_schedule(&root, &sessions, action.clone()).unwrap();
        let bytes = fs::read(&path).unwrap();
        let error = mutate_project_agent_schedule(&root, &sessions, action).unwrap_err();
        assert!(
            error.contains("expected roster=")
                && error.contains("current roster=")
                && error.contains("issue.monitor.schedule.read"),
            "{error}"
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        let cold = cold_monitor(&root);
        assert_eq!(
            starts(&cold.prefs()),
            [(41, AgentAssignmentDecider::User)],
            "a cold load keeps who decided"
        );
        let mut legacy_state = serde_json::to_value(cold).unwrap();
        assert!(legacy_state.get("agent_schedule_source").is_none());
        legacy_state
            .as_object_mut()
            .unwrap()
            .remove("agent_issue_schedule");
        assert!(serde_json::from_value::<SchedulerState>(legacy_state).is_ok());
        let current =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let action = assign_action(&current, 42, "any");
        let task_home = gwt_core::test_support::gwt_home_override().expect("isolated user home");
        let outcomes = std::thread::scope(|scope| {
            let decide = || {
                scope.spawn(|| {
                    let _home = gwt_core::test_support::ScopedGwtHome::set(&task_home);
                    mutate_project_agent_schedule(&root, &sessions, action.clone())
                })
            };
            let (first, second) = (decide(), decide());
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_eq!(
            outcomes.iter().filter(|result| result.is_ok()).count(),
            1,
            "{outcomes:?}"
        );
    }

    /// Queue order fills the free slots. When none is left, the rest wait for
    /// one, whichever becomes free.
    #[test]
    fn an_issue_waits_only_while_every_slot_is_busy() {
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        pm_queues(&root, &[41, 42, 43]);
        let slot = |index: usize| roster.members[index].agent_member_id.clone();
        occupy(&root, &sessions, &slot(0), 98);
        let monitor = cold_monitor(&root);
        assert_eq!(monitor.agent_schedule_launch_exclusion(41), None);
        assert_eq!(monitor.free_slot_for(41), Some(slot(1)));

        occupy(&root, &sessions, &slot(1), 99);
        let monitor = cold_monitor(&root);
        assert!(monitor
            .agent_schedule_launch_exclusion(41)
            .unwrap()
            .starts_with(NO_FREE_SLOT));
        assert_eq!(monitor.free_slot_for(41), None);
        assert!(
            monitor.assignment_waits().is_empty(),
            "a full project is nothing for the PM to decide"
        );
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert!(read.members.iter().all(|slot| slot.busy));

        crate::agent_names::release_project_member(&root, &sessions, &slot(0), "work-98").unwrap();
        let monitor = cold_monitor(&root);
        assert_eq!(monitor.free_slot_for(41), Some(slot(0)));
    }

    /// The slot that worked on the Issue comes first, so its conversation can
    /// go on. Busy with something else, it is not waited for.
    #[test]
    fn a_retry_prefers_the_slot_that_worked_on_the_issue() {
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        pm_queues(&root, &[41, 42]);
        let slot = |index: usize| roster.members[index].agent_member_id.clone();
        occupy(&root, &sessions, &slot(1), 41);
        crate::agent_names::release_project_member(&root, &sessions, &slot(1), "work-41").unwrap();
        let monitor = cold_monitor(&root);
        assert_eq!(monitor.free_slot_for(41), Some(slot(1)));
        assert_eq!(monitor.free_slot_for(42), Some(slot(0)));
        occupy(&root, &sessions, &slot(1), 99);
        let prefs = cold_monitor(&root).prefs();
        assert_eq!(cold_monitor(&root).free_slot_for(41), Some(slot(0)));
        assert!(prefs.slot_works_on_another_issue(&slot(1), 41));
        assert!(!prefs.slot_works_on_another_issue(&slot(1), 99));
        assert!(!prefs.slot_works_on_another_issue(&slot(0), 41));
    }

    /// FR-011: a conversation that waits to be restored keeps its Issue, and a
    /// scan never starts a second one beside it. Queueing it again does.
    #[test]
    fn a_waiting_conversation_is_replaced_only_when_the_issue_is_queued_again() {
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        pm_queues(&root, &[41]);
        occupy(&root, &sessions, &roster.members[0].agent_member_id, 41);
        let mut prefs = cold_monitor(&root).prefs();
        prefs.agent_roster.as_mut().unwrap().members[0]
            .assignment
            .as_mut()
            .unwrap()
            .restore = serde_json::from_value(
            serde_json::json!({"session_id": "old-session", "state": "waiting"}),
        )
        .unwrap();
        let monitor =
            |prefs: &SchedulerPrefs| SchedulerState::with_prefs(Default::default(), prefs.clone());
        assert!(monitor(&prefs)
            .agent_schedule_launch_exclusion(41)
            .unwrap()
            .starts_with("waiting_for_restore"));
        decide(&mut prefs, &[41]);
        assert_eq!(monitor(&prefs).agent_schedule_launch_exclusion(41), None);
        // With every other slot busy, its own one starts it over.
        let mut busy = prefs.agent_roster.as_ref().unwrap().members[0]
            .assignment
            .clone()
            .unwrap();
        busy.restore = None;
        busy.issue_number = Some(99);
        busy.reservation_id = "work-99".into();
        prefs.agent_roster.as_mut().unwrap().members[1].assignment = Some(busy);
        assert_eq!(monitor(&prefs).agent_schedule_launch_exclusion(41), None);
        assert_eq!(
            monitor(&prefs).free_slot_for(41).as_ref(),
            Some(&roster.members[0].agent_member_id)
        );
        // Another conversation that waits later is not covered by that.
        prefs.agent_roster.as_mut().unwrap().members[0]
            .assignment
            .as_mut()
            .unwrap()
            .reservation_id = "later".into();
        assert!(monitor(&prefs)
            .agent_schedule_launch_exclusion(41)
            .is_some());
    }

    #[test]
    fn agent_schedule_queue_revision_rejects_without_a_write() {
        let (_temp, _home, root, sessions, _roster) = unassigned_fixture();
        let snapshot =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs
                .terminal_queues
                .get_mut(&crate::process::current_hostname())
                .unwrap()
                .entries
                .reverse();
            Ok(())
        })
        .unwrap();
        let changed = fs::read(&path).unwrap();
        let stale = move_action(&snapshot, 41, "any", "other");
        assert!(mutate_project_agent_schedule(&root, &sessions, stale)
            .unwrap_err()
            .contains("queue="));
        assert_eq!(fs::read(&path).unwrap(), changed);
    }

    /// A claim on its way takes a slot before it has one, so the Issues behind
    /// it never start in the same one.
    #[test]
    fn a_pending_claim_counts_against_the_free_slots() {
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        pm_queues(&root, &[41, 42, 43]);
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            for number in [41, 42] {
                prefs.pending_effects.push(PendingSchedulerEffect::prepared(
                    format!("claim-{number}"),
                    0,
                    SchedulerEffectPayload::AcquireClaim {
                        issue_number: number,
                        claim_id: format!("claim-{number}"),
                        owner: "host/session".into(),
                        heartbeat_at: "2026-10-25T00:00:00Z".into(),
                        expires_at: "2026-10-25T01:00:00Z".into(),
                        launched_work_id: None,
                        bundle: Vec::new(),
                    },
                ));
            }
            Ok(())
        })
        .unwrap();
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let before = fs::read(&path).unwrap();
        assert!(
            mutate_project_agent_schedule(&root, &sessions, assign_action(&read, 41, "any"))
                .is_err(),
            "a claim under way already carries its decision"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        let monitor = cold_monitor(&root);
        for number in [41, 42] {
            assert_eq!(monitor.agent_schedule_launch_exclusion(number), None);
        }
        assert!(monitor
            .agent_schedule_launch_exclusion(43)
            .unwrap()
            .starts_with(NO_FREE_SLOT));

        // One slot goes away: the first claim still finishes, the second waits.
        occupy(&root, &sessions, &roster.members[1].agent_member_id, 99);
        let monitor = cold_monitor(&root);
        assert_eq!(monitor.agent_schedule_launch_exclusion(41), None);
        assert!(monitor.agent_schedule_launch_exclusion(42).is_some());
    }

    #[test]
    fn agent_schedule_keeps_exact_materialized_delivery_replay() {
        let (_temp, _home, root, sessions, roster) = fixture();
        mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "reserve-41",
            Some(41),
            None,
            Some("delivery-41"),
            Some(&roster.members[0].agent_member_id),
        )
        .unwrap();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let mut prefs = load_scheduler_prefs(&path).unwrap();
        let delivery: PendingSchedulerLaunchDelivery = serde_json::from_value(serde_json::json!({
            "agent_member_id":roster.members[0].agent_member_id, "delivery_id":"delivery-41", "issue_number":41,
            "branch_name":"work/issue-41", "linked_issue_kind":crate::LinkedIssueKind::Issue,
            "claim_id":"claim-41", "created_at":"2026-10-25T00:00:00Z", "materialized_window_id":"tab::pane"
        })).unwrap();
        prefs.pending_launch_deliveries.push(delivery.clone());
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        monitor.set_source_repository(Some(("fixture", "queue")));
        assert!(
            monitor.can_materialize_delivery(&delivery, Some("tab::pane")),
            "the exact installed delivery can be acknowledged"
        );
        assert!(
            monitor.agent_schedule_launch_exclusion(41).is_none(),
            "the exact current delivery remains usable"
        );
        assert_eq!(
            monitor.free_slot_for(43).as_ref(),
            Some(&roster.members[1].agent_member_id),
            "a different Issue starts in another slot"
        );
    }

    #[test]
    fn agent_schedule_adopted_queue_takes_its_decisions_along() {
        let (_temp, _home, root, sessions, _) = fixture();
        mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let host = crate::process::current_hostname();
        let mut prefs =
            load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root)).unwrap();
        let queue = prefs.terminal_queues.remove(&host).unwrap();
        prefs.terminal_queues.insert("old-host".into(), queue);
        for entry in &mut prefs.agent_issue_schedule.starts {
            entry.host_id = "old-host".into();
        }
        super::reconcile(&mut prefs, &host).unwrap();
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        assert!(
            monitor
                .agent_schedule_launch_exclusion(41)
                .unwrap()
                .contains("scheduled_on_other_host"),
            "an intact foreign queue keeps ownership"
        );
        assert_eq!(
            monitor.adopt_terminal_queue("old-host", "2026-10-25T00:00:00Z"),
            3
        );
        let mut adopted = monitor.prefs();
        super::reconcile(&mut adopted, &host).unwrap();
        assert!(
            adopted
                .agent_issue_schedule
                .starts
                .iter()
                .all(|entry| entry.host_id == host),
            "canonical queue adoption leaves no foreign decision behind"
        );
        let restored = SchedulerState::with_prefs(SchedulerConfig::default(), adopted);
        assert!(restored.agent_schedule_launch_exclusion(41).is_none());
    }
    /// Issue #7027: claude (busy, primary) + three idle codex members in the
    /// pool, an idle grok member outside it, and two Issues planned on claude.
    fn issue_7027_busy_plan() -> (
        tempfile::TempDir,
        gwt_core::test_support::ScopedGwtHome,
        AgentRoster,
        SchedulerPrefs,
    ) {
        let (temp, home, root, sessions, _) = fixture();
        let roster = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Resize { size: 5 },
            None,
        )
        .unwrap();
        let busy = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "busy",
            Some(99),
            None,
            None,
            Some(&roster.members[0].agent_member_id),
        )
        .unwrap();
        let host = crate::process::current_hostname();
        let mut prefs =
            load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(&root)).unwrap();
        let members = &mut prefs.agent_roster.as_mut().unwrap().members;
        members[0] = busy;
        for (member, tool) in members
            .iter_mut()
            .zip(["claude", "codex", "codex", "codex", "grok"])
        {
            member.agent_id = Some(tool.into());
        }
        let profiles = members[..4]
            .iter()
            .map(|member| {
                serde_json::from_value(serde_json::json!({
                    "agent_id": member.agent_id, "agent_member_id": member.agent_member_id
                }))
                .unwrap()
            })
            .collect();
        prefs.set_launch_profile_pool(profiles);
        let queue = prefs.terminal_queues.get_mut(&host).unwrap();
        queue.entries.retain(|entry| entry.number != 43);
        prefs.agent_issue_schedule.reservations = [41, 42]
            .map(|number| AgentIssueReservation {
                host_id: host.clone(),
                agent_member_id: roster.members[0].agent_member_id.clone(),
                issue_number: number,
                reason: AgentScheduleReason::QueueOrder,
            })
            .to_vec();
        super::reconcile(&mut prefs, &host).unwrap();
        (temp, home, roster, prefs)
    }

    #[test]
    fn issue_7027_idle_slots_of_another_tool_launch_with_their_own_profile() {
        let (_temp, _home, roster, prefs) = issue_7027_busy_plan();
        let monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        for number in [41, 42] {
            assert_eq!(monitor.agent_schedule_launch_exclusion(number), None);
            assert_eq!(
                monitor.free_slot_for(number).as_ref(),
                Some(&roster.members[1].agent_member_id)
            );
            let profiles = monitor.prefs().registered_launch_profiles_for_issue(number);
            assert_eq!(profiles.len(), 3);
            assert!(profiles.iter().all(|profile| profile.agent_id == "codex"));
        }
    }

    #[test]
    fn configured_environment_starts_a_slot_without_a_saved_profile() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        let host = crate::process::current_hostname();
        let mut prefs = load_scheduler_prefs(&path).unwrap();
        let mut saved = SchedulerLaunchProfile::for_tool("codex");
        saved.agent_member_id = Some(roster.members[0].agent_member_id.clone());
        prefs.set_launch_profile_pool(vec![saved]);
        prefs.execution_environments = vec![ProjectExecutionEnvironment {
            environment_id: "claude".into(),
            tool: "claude".into(),
            ..Default::default()
        }];

        let omitted = &roster.members[1].agent_member_id;
        let health = prefs.member_unavailability(|profile| {
            assert_eq!(profile.agent_id, "claude");
            Err("runner check failed".into())
        });
        assert!(health.contains_key(omitted));

        super::reconcile(&mut prefs, &host).unwrap();
        occupy(&root, &sessions, &roster.members[0].agent_member_id, 99);
        prefs.agent_roster = load_scheduler_prefs(&path).unwrap().agent_roster;
        let monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        assert_eq!(monitor.free_slot_for(42).as_ref(), Some(omitted));
        assert_eq!(monitor.agent_schedule_launch_exclusion(42), None);
        let candidates = monitor.prefs().registered_launch_profiles_for_issue(42);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].agent_id, "claude");
        assert_eq!(
            candidates[0].agent_member_id.as_deref(),
            Some(omitted.as_str())
        );
    }

    #[test]
    fn issue_7027_the_pm_reads_why_each_idle_member_cannot_start() {
        let (_temp, _home, roster, mut prefs) = issue_7027_busy_plan();
        // The codex members now run grok, which their pooled profiles do not.
        for member in &mut prefs.agent_roster.as_mut().unwrap().members[1..4] {
            member.agent_id = Some("grok".into());
        }
        let unavailable = prefs.member_unavailability(|_| Ok(()));
        for member in &roster.members[1..4] {
            assert_eq!(
                unavailable[&member.agent_member_id],
                "tool_mismatch(profile codex, member grok)"
            );
        }
        assert_eq!(
            unavailable[&roster.members[4].agent_member_id],
            "not_in_launch_profiles"
        );
    }

    #[test]
    fn issue_7181_runner_health_uses_active_profile_path() {
        let (_temp, _home, root, _sessions, _roster) = fixture();
        let bin = root.join("profile-bin");
        fs::create_dir_all(&bin).unwrap();
        let runner = bin.join(if cfg!(windows) { "agy.cmd" } else { "agy" });
        fs::write(
            &runner,
            if cfg!(windows) {
                "@echo off\r\necho 1.2.3\r\necho profile>profile-probe\r\nexit /b 0\r\n"
            } else {
                "#!/bin/sh\nprintf '1.2.3\\n'\nprintf profile > profile-probe\n"
            },
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&runner, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut settings = gwt_config::Settings::default();
        settings
            .profiles
            .set_env_var("default", "PATH", bin.to_str().unwrap())
            .unwrap();
        settings.save(&gwt_core::paths::gwt_config_path()).unwrap();
        let profile = serde_json::from_value(serde_json::json!({"agent_id":"agy"})).unwrap();
        // test-hygiene: allow-production-probe-deadline Verify the scheduler probes the real fixture runner selected only by the active profile PATH.
        check_member_runner(&root, &profile).unwrap();
        assert!(root.join("profile-probe").is_file());
    }

    #[test]
    fn issue_7181_a_failed_runner_holds_the_issues_until_a_probe_succeeds() {
        let (_temp, _home, root, _sessions, _roster) = fixture();
        let path = crate::scheduler_prefs_path_for_repo_path(&root);
        crate::try_mutate_scheduler_prefs(&path, |prefs| {
            prefs.launch_profile = Some(SchedulerLaunchProfile::for_tool("codex"));
            Ok(())
        })
        .unwrap();
        let mut monitor = cold_monitor(&root);
        let mut probes = 0;
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| {
                probes += 1;
                Err("installed runner failed its health check".into())
            })
            .unwrap();
        assert_eq!(probes, 1, "members of one tool share one probe");
        for number in [41, 42] {
            let reason = monitor.agent_schedule_launch_exclusion(number).unwrap();
            assert!(reason.contains("runner_health_check_failed"), "{reason}");
        }
        assert!(
            monitor.assignment_waits().is_empty(),
            "a host fault does not ask the PM again"
        );
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert_eq!(monitor.agent_schedule_launch_exclusion(42), None);
    }

    /// Issue #9052: the level belongs to the Issue, so a slot is free whatever
    /// its tool offers, and the Issue that cannot start says why.
    #[test]
    fn an_issue_whose_level_no_tool_offers_waits_with_that_reason() {
        let (temp, _home, _roster, mut prefs) = issue_7027_busy_plan();
        let catalog = temp.path().join("models_cache.json");
        std::fs::write(
            &catalog,
            r#"{"models":[{"slug":"gpt-8-terra","visibility":"list"}]}"#,
        )
        .unwrap();
        let _catalog = crate::launch_wizard::codex_models::test_override::set(catalog);
        crate::execution_environments::mutate(|store| {
            store.register_account("codex");
            Ok(())
        })
        .unwrap();
        assert!(member_runner_health(&prefs, |_| Ok(())).is_empty());
        let waits = |prefs: &SchedulerPrefs| {
            SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone())
                .agent_schedule_launch_exclusion(41)
        };
        let reason = waits(&prefs).unwrap();
        assert!(
            reason.contains("Codex lists no sol model, which Level 2 needs"),
            "{reason}"
        );
        prefs
            .set_issue_work_settings(
                41,
                serde_json::from_value(serde_json::json!({"level": "level_1"})).unwrap(),
                WorkSettingsAuthor::Pm,
            )
            .unwrap();
        assert_eq!(waits(&prefs), None);
    }

    #[test]
    fn issue_7181_an_unhealthy_slot_is_passed_over() {
        let (_temp, _home, roster, prefs) = issue_7027_busy_plan();
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        let broken = "runner_health_check_failed: broken installed runner";
        let mut fail = |index: usize| {
            monitor
                .agent_schedule_ineligible
                .insert(roster.members[index].agent_member_id.clone(), broken.into());
            (
                monitor.free_slot_for(41),
                monitor.agent_schedule_launch_exclusion(41),
            )
        };
        assert_eq!(
            fail(1),
            (Some(roster.members[2].agent_member_id.clone()), None)
        );
        fail(2);
        let (slot, reason) = fail(3);
        assert_eq!(slot, None);
        let reason = reason.unwrap();
        assert!(reason.starts_with("no_tool_can_start"), "{reason}");
        assert!(reason.contains(broken), "{reason}");
        assert!(
            reason.contains("not_in_launch_profiles"),
            "the fifth slot names its own reason: {reason}"
        );
        assert!(
            roster
                .members
                .iter()
                .all(|slot| !reason.contains(&slot.agent_member_id)),
            "a slot is never named: {reason}"
        );
    }

    /// tools-and-accounts FR-055: a project that chose only an account gwt no
    /// longer works with waits, and is told what to choose again.
    #[test]
    fn a_project_without_an_account_it_can_use_says_where_to_choose() {
        let (_temp, _home, _roster, mut prefs) = issue_7027_busy_plan();
        for tool in ["qwen", "zcode"] {
            prefs.execution_environments = vec![crate::ProjectExecutionEnvironment {
                environment_id: tool.into(),
                tool: tool.into(),
                ..Default::default()
            }];
            let reason = SchedulerState::with_prefs(SchedulerConfig::default(), prefs.clone())
                .agent_schedule_launch_exclusion(41)
                .unwrap();
            assert!(reason.starts_with("no_tool_can_start"), "{reason}");
            assert!(
                reason.contains("Look in Tools and accounts, and at This project"),
                "{reason}"
            );
        }
    }

    /// Issue #7171 AC-1/AC-3: one provider's quota hold leaves the slots of the
    /// other tools; the queue is held only when every pooled tool is held.
    #[test]
    fn issue_7171_head_provider_hold_does_not_hold_other_tool_members() {
        let (_temp, _home, _roster, prefs) = issue_7027_busy_plan();
        let mut monitor = SchedulerState::with_prefs(SchedulerConfig::default(), prefs);
        let now = "2026-11-13T03:00:00Z";
        monitor
            .provider_quota_holds
            .insert("claude".into(), "2026-11-19T03:15:00Z".into());
        assert_eq!(monitor.launch_admission_hold_at(now), None);
        assert!(monitor.provider_quota_hold_at(now).is_none());
        for number in [41, 42] {
            assert!(monitor.retry_ready_for_saved_profile(number, now));
        }
        monitor
            .provider_quota_holds
            .insert("codex".into(), "2026-11-19T03:15:00Z".into());
        assert_eq!(
            monitor.launch_admission_hold_at(now),
            Some(SchedulerStallReason::QuotaHold)
        );
    }
}
