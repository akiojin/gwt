//! Member assignments over the canonical terminal queue (Issue #4777).
//!
//! Issue #8526: the PM decides which member takes each queued Issue. This
//! module keeps that decision and carries it out; it never chooses a member.
//! What it would have chosen is only shown to the PM as a recommendation.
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

/// Who decided an assignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAssignmentDecider {
    Pm,
    User,
    /// Planned or running before assignments needed a decision (Issue #8526).
    CarriedOver,
}

/// The standing decision for one Issue. A launch consumes the reservation but
/// keeps this, so a retry after a host fault returns to the same member. A
/// failure of the work itself ends it, and the PM decides again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAssignmentDecision {
    pub host_id: String,
    pub agent_member_id: String,
    pub issue_number: u64,
    pub decided_by: AgentAssignmentDecider,
    pub decided_at: String,
    /// When the member was first seen to be gone, which is when the wait for a
    /// new decision began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_gone_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentIssueSchedule {
    pub revision: u64,
    pub reservations: Vec<AgentIssueReservation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<AgentAssignmentDecision>,
}

/// Why a queued Issue has no member yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentAssignmentWaitCause {
    /// Nobody was assigned yet.
    Undecided,
    /// The last attempt failed because of its own work.
    WorkFailed,
    /// The assigned member is no longer registered.
    MemberGone,
}

/// A queued Issue that waits for the PM's assignment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAssignmentWait {
    pub issue_number: u64,
    pub cause: AgentAssignmentWaitCause,
    pub since: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    /// The member of the ended decision, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_member_id: Option<String>,
    /// Shown to the PM only; the scheduler never acts on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_member_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<AgentScheduleReason>,
}

/// Prefix of the exclusion reason of a row that waits for an assignment.
pub const ASSIGNMENT_REQUIRED: &str = "assignment_required";

impl AgentAssignmentWait {
    pub fn describe(&self) -> String {
        let next =
            "the PM decides with issue.monitor.schedule.read and issue.monitor.schedule.assign";
        match self.cause {
            AgentAssignmentWaitCause::Undecided => {
                format!("{ASSIGNMENT_REQUIRED}: no member is assigned (waiting since {}); {next}", self.since)
            }
            AgentAssignmentWaitCause::WorkFailed => format!(
                "{ASSIGNMENT_REQUIRED}: the last attempt failed in its own work at {} ({}); {next} whether the same or another member retries",
                self.since,
                self.failure.as_deref().unwrap_or("no message")
            ),
            AgentAssignmentWaitCause::MemberGone => {
                format!("{ASSIGNMENT_REQUIRED}: the assigned member is no longer registered (waiting since {}); {next}", self.since)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentScheduleAction {
    Read,
    /// Decide or change the member of a queued Issue.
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
    /// Queued Issues that wait for an assignment, in queue order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unassigned: Vec<AgentAssignmentWait>,
    /// What each queued Issue starts with, in queue order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_work: Vec<AgentQueuedWork>,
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

/// The standing decision, unless the work failed after it was made. An
/// unreadable time never keeps a decision that a failure may have ended.
fn standing_decision<'a>(
    schedule: &'a AgentIssueSchedule,
    host: &str,
    number: u64,
    work_failure: Option<&AutonomousWorkFailure>,
) -> Option<&'a AgentAssignmentDecision> {
    schedule.decision(host, number).filter(|decision| {
        work_failure.is_none_or(|failure| {
            parse_rfc3339_utc(&decision.decided_at)
                .zip(parse_rfc3339_utc(&failure.failed_at))
                .is_some_and(|(decided, failed)| decided > failed)
        })
    })
}

fn assignment_wait(
    schedule: &AgentIssueSchedule,
    roster: &crate::agent_names::AgentRoster,
    host: &str,
    queued: &IssueMonitorTerminalQueueEntry,
    work_failure: Option<&AutonomousWorkFailure>,
) -> Option<AgentAssignmentWait> {
    let number = queued.number;
    let previous = schedule.decision(host, number);
    let registered = |id: &str| {
        roster
            .members
            .iter()
            .any(|member| member.agent_member_id == id && !member.left_out)
    };
    let standing = standing_decision(schedule, host, number, work_failure);
    if standing.is_some_and(|decision| registered(&decision.agent_member_id)) {
        return None;
    }
    let (cause, since, failure) = match (standing, work_failure) {
        (None, Some(failure)) => (
            AgentAssignmentWaitCause::WorkFailed,
            failure.failed_at.clone(),
            Some(failure.message.clone()),
        ),
        (Some(decision), _) => (
            AgentAssignmentWaitCause::MemberGone,
            decision
                .member_gone_at
                .clone()
                .unwrap_or_else(|| queued.queued_at.clone()),
            None,
        ),
        (None, None) => (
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
        previous_member_id: previous.map(|decision| decision.agent_member_id.clone()),
        recommended_member_id: None,
        recommendation: None,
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
        self.keep_reservations_as_decisions();
        let before = self.reservations.len();
        self.reservations
            .retain(|entry| entry.host_id != host || entry.issue_number != number);
        if before != self.reservations.len() {
            self.advance()?;
        }
        Ok(())
    }

    fn decision(&self, host: &str, number: u64) -> Option<&AgentAssignmentDecision> {
        self.decisions
            .iter()
            .find(|entry| entry.issue_number == number && entry.host_id == host)
    }

    /// Record one decision, replacing the Issue's earlier one.
    fn decide(&mut self, decision: AgentAssignmentDecision) {
        self.decisions
            .retain(|entry| entry.issue_number != decision.issue_number);
        self.decisions.push(decision);
    }

    /// Forget the oldest decisions beyond the retained history. One whose
    /// Issue is queued or running (`standing`) still decides who takes it, so
    /// it stays however many there are.
    fn forget_old_decisions(&mut self, standing: &BTreeSet<u64>) {
        let mut excess = self
            .decisions
            .iter()
            .filter(|entry| !standing.contains(&entry.issue_number))
            .count()
            .saturating_sub(DECISION_RETENTION);
        self.decisions.retain(|entry| {
            let forget = excess > 0 && !standing.contains(&entry.issue_number);
            excess -= usize::from(forget);
            !forget
        });
    }

    /// Note when each decided member left, and forget it when it is back.
    fn note_gone_members(&mut self, registered: &BTreeSet<String>) {
        for decision in &mut self.decisions {
            if registered.contains(&decision.agent_member_id) {
                decision.member_gone_at = None;
            } else {
                decision
                    .member_gone_at
                    .get_or_insert_with(|| gwt_core::timestamp::UtcTimestamp::now().to_rfc3339());
            }
        }
    }

    /// A plan written before Issue #8526 carries no decision. It was already
    /// decided, so it stands and the running schedule does not stop.
    pub(super) fn keep_reservations_as_decisions(&mut self) {
        let carried: Vec<_> = self
            .reservations
            .iter()
            .filter(|entry| self.decision(&entry.host_id, entry.issue_number).is_none())
            .cloned()
            .collect();
        for entry in carried {
            self.decide(AgentAssignmentDecision {
                host_id: entry.host_id,
                agent_member_id: entry.agent_member_id,
                issue_number: entry.issue_number,
                decided_by: AgentAssignmentDecider::CarriedOver,
                decided_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                member_gone_at: None,
            });
        }
    }

    fn advance(&mut self) -> io::Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Agent schedule revision exhausted"))?;
        Ok(())
    }
}

impl IssueMonitorPrefs {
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
            matches!(&effect.payload, IssueMonitorEffectPayload::AcquireClaim { issue_number, .. } if *issue_number == number)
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

    /// This host's queued Issues without a standing assignment, in queue order.
    fn assignment_waits(&self, host: &str) -> Vec<AgentAssignmentWait> {
        let Some(roster) = &self.agent_roster else {
            return Vec::new();
        };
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
                    roster,
                    host,
                    entry,
                    self.work_failure(entry.number),
                )
            })
            .collect()
    }

    fn projected_queue(&self, host: &str) -> Vec<IssueMonitorTerminalQueueEntry> {
        self.terminal_queues
            .get(host)
            .map(|queue| {
                self.urgent_queue
                    .projection(queue, &self.priority_order, self.priority_launch_now)
                    .entries
            })
            .unwrap_or_default()
    }

    /// Refuse a member that no assignment can name, before any other effect.
    pub(crate) fn check_assignable_member(&self, member_id: &str) -> io::Result<()> {
        self.agent_roster
            .as_ref()
            .is_some_and(|roster| {
                roster.members.iter().any(|member| {
                    member.agent_member_id == member_id && member.implementation_eligible()
                })
            })
            .then_some(())
            .ok_or_else(|| {
                io::Error::other(format!("Agent {member_id} is not a registered implementation member; read issue.monitor.schedule.read and choose one"))
            })
    }

    /// Whether the member may take the Issue, before anything is written for
    /// it: `true` when it already has it. Membership of the queue is the
    /// caller's to check.
    pub(crate) fn check_issue_assignment(
        &self,
        host: &str,
        issue_number: u64,
        member_id: &str,
    ) -> io::Result<bool> {
        if self.agent_switch_intents.values().any(|intent| {
            intent.has_admission_pin() && intent.request.target_issue_number == Some(issue_number)
        }) {
            return Err(io::Error::other("Switch target is pinned to its selected member; wait for the switch or resume its saved source work"));
        }
        if self.scheduled_issue_in_flight(issue_number)
            || self.scheduled_issue_has_pending_claim(issue_number)
        {
            return Err(io::Error::other("Issue already claiming, launching or running; read issue.monitor.schedule.read and retry"));
        }
        let target = self
            .agent_roster
            .as_ref()
            .and_then(|roster| {
                roster
                    .members
                    .iter()
                    .find(|member| member.agent_member_id == member_id)
            })
            .ok_or_else(|| {
                io::Error::other(
                    "Target Agent member is absent; read issue.monitor.schedule.read and retry",
                )
            })?;
        if !target.implementation_eligible()
            || target.assignment.as_ref().is_some_and(|assignment| {
                !assignment.host_id.is_empty() && assignment.host_id != host
            })
        {
            return Err(io::Error::other("Target Agent must be eligible for implementation and belong to this host; read issue.monitor.schedule.read and choose a local member"));
        }
        let current = self
            .agent_issue_schedule
            .reservations
            .iter()
            .find(|entry| entry.issue_number == issue_number);
        if current.is_some_and(|entry| entry.host_id != host) {
            return Err(io::Error::other("Issue is scheduled on another host; read issue.monitor.schedule.read on its queue owner"));
        }
        if current.is_some_and(|entry| entry.agent_member_id == member_id) {
            return Ok(true);
        }
        let override_set = crate::execution_environments::load()
            .is_ok_and(|store| store.agent_priority_ids(member_id).is_some());
        if self.environment_tools().is_none() && !override_set {
            if let Some(reason) =
                selected_member_tool_exclusion(&self.launch_profile_pool(), Some(target), member_id)
            {
                return Err(io::Error::other(format!("Target Agent {member_id}: {reason}; read issue.monitor.schedule.read and choose a matching selected member")));
            }
        }
        Ok(false)
    }

    /// Assign a queued Issue that has not started. Shared by every caller that
    /// carries a decision of the PM or the user.
    pub(crate) fn assign_queued_issue(
        &mut self,
        host: &str,
        issue_number: u64,
        member_id: &str,
        decided_by: AgentAssignmentDecider,
    ) -> io::Result<()> {
        if !self.terminal_queues.get(host).is_some_and(|queue| {
            queue
                .entries
                .iter()
                .any(|entry| entry.number == issue_number)
        }) {
            return Err(io::Error::other(format!("Issue #{issue_number} is not queued on this host; add it with issue.monitor.queue.push")));
        }
        if self.check_issue_assignment(host, issue_number, member_id)? {
            return Ok(());
        }
        let schedule = &mut self.agent_issue_schedule;
        schedule
            .reservations
            .retain(|entry| entry.issue_number != issue_number);
        schedule.reservations.push(AgentIssueReservation {
            host_id: host.into(),
            agent_member_id: member_id.into(),
            issue_number,
            reason: AgentScheduleReason::AssignedByYou,
        });
        schedule.decide(AgentAssignmentDecision {
            host_id: host.into(),
            agent_member_id: member_id.into(),
            issue_number,
            decided_by,
            decided_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
            member_gone_at: None,
        });
        self.sort_reservations(host);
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
    pool: &[IssueMonitorLaunchProfile],
    member: &AgentMember,
) -> Option<String> {
    let Some(profile) = IssueMonitorPrefs::legacy_member_profile(pool, member) else {
        return Some("not_in_launch_profiles".into());
    };
    if member
        .agent_id
        .as_deref()
        .and_then(normalize_issue_monitor_provider)
        != normalize_issue_monitor_provider(&profile.agent_id)
    {
        return Some(format!(
            "tool_mismatch(profile {}, member {})",
            profile.agent_id,
            member.agent_id.as_deref().unwrap_or("none")
        ));
    }
    None
}

/// Carry out the standing decisions; reservations never acquire claims or
/// authorize launches. An Issue without one stays unassigned.
fn reconcile(prefs: &mut IssueMonitorPrefs, host: &str) -> io::Result<()> {
    if prefs.agent_roster.is_none() {
        return Ok(());
    }
    prefs
        .agent_issue_schedule
        .validate()
        .map_err(io::Error::other)?;
    prefs.agent_issue_schedule.keep_reservations_as_decisions();
    prefs.keep_running_members_as_decisions(host);
    prefs.settle_decision_history();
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
                return prefs
                    .terminal_queues
                    .get(&entry.host_id)
                    .is_some_and(|queue| {
                        queue.entries.iter().any(|queued| queued.number == number)
                    });
            }
            queue.contains(&number)
                && !prefs.scheduled_issue_in_flight(number)
                && (prefs.scheduled_issue_has_pending_claim(number)
                    || pins.get(&number) == Some(&entry.agent_member_id)
                    || prefs.standing_member(host, number) == Some(&entry.agent_member_id))
        })
        .cloned()
        .collect();
    for number in queue {
        if prefs.scheduled_issue_in_flight(number)
            || prefs.scheduled_issue_has_pending_claim(number)
            || reservations
                .iter()
                .any(|entry| entry.issue_number == number)
        {
            continue;
        }
        let (member, reason) = match (pins.get(&number), prefs.standing_member(host, number)) {
            (Some(member), _) => (member.clone(), AgentScheduleReason::QueueOrder),
            // Back to its member after a launch. Only a new decision is
            // `AssignedByYou`, which a saved switch resume must not override.
            (None, Some(member)) => (member.clone(), AgentScheduleReason::QueueOrder),
            (None, None) => continue,
        };
        reservations.push(AgentIssueReservation {
            host_id: host.into(),
            agent_member_id: member,
            issue_number: number,
            reason,
        });
    }
    prefs.agent_issue_schedule.reservations = reservations;
    prefs.sort_reservations(host);
    if prefs.agent_issue_schedule.reservations != before {
        prefs.agent_issue_schedule.advance()?;
    }
    Ok(())
}

impl IssueMonitorPrefs {
    /// The registered member of the Issue's standing decision.
    fn standing_member(&self, host: &str, number: u64) -> Option<&String> {
        let decision = standing_decision(
            &self.agent_issue_schedule,
            host,
            number,
            self.work_failure(number),
        )?;
        self.agent_roster
            .as_ref()?
            .members
            .iter()
            .any(|member| member.agent_member_id == decision.agent_member_id && !member.left_out)
            .then_some(&decision.agent_member_id)
    }

    /// A launch started before Issue #8526 consumed its plan without leaving a
    /// decision. Keep its member, so a host fault still returns to it.
    fn settle_decision_history(&mut self) {
        let members = self
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .collect::<Vec<_>>();
        let standing = self
            .terminal_queues
            .values()
            .flat_map(|queue| queue.entries.iter().map(|entry| entry.number))
            .chain(
                members
                    .iter()
                    .filter_map(|member| member.assignment.as_ref()?.issue_number),
            )
            .collect();
        let registered = members
            .iter()
            .map(|member| member.agent_member_id.clone())
            .collect();
        self.agent_issue_schedule.forget_old_decisions(&standing);
        self.agent_issue_schedule.note_gone_members(&registered);
    }

    fn keep_running_members_as_decisions(&mut self, host: &str) {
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
                        && self.agent_issue_schedule.decision(host, number).is_none())
                    .then(|| (number, member.agent_member_id.clone()))
                })
                .collect();
        for (issue_number, agent_member_id) in running {
            if self
                .agent_issue_schedule
                .decision(host, issue_number)
                .is_none()
            {
                self.agent_issue_schedule.decide(AgentAssignmentDecision {
                    host_id: host.into(),
                    agent_member_id,
                    issue_number,
                    decided_by: AgentAssignmentDecider::CarriedOver,
                    decided_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
                    member_gone_at: None,
                });
            }
        }
    }

    /// Name a candidate for each waiting Issue: the idle member that last
    /// worked on its SPEC, then the least planned member in roster order. The
    /// PM reads this and decides; nothing here is saved.
    fn recommend_members(
        &self,
        host: &str,
        waits: &mut [AgentAssignmentWait],
        specs: &BTreeMap<u64, u64>,
        historical: &BTreeMap<u64, String>,
        unavailable: &BTreeMap<String, String>,
    ) {
        let Some(roster) = &self.agent_roster else {
            return;
        };
        let members: Vec<_> = roster
            .members
            .iter()
            .filter(|member| {
                member.implementation_eligible()
                    && !unavailable.contains_key(&member.agent_member_id)
                    && member.assignment.as_ref().is_none_or(|assignment| {
                        assignment.host_id.is_empty() || assignment.host_id == host
                    })
            })
            .collect();
        let mut planned: BTreeMap<&str, usize> = BTreeMap::new();
        for entry in &self.agent_issue_schedule.reservations {
            *planned.entry(entry.agent_member_id.as_str()).or_default() += 1;
        }
        for wait in waits {
            let spec = specs.get(&wait.issue_number);
            let preferred = spec.and_then(|spec| historical.get(spec));
            let load = |member: &AgentMember| {
                planned
                    .get(member.agent_member_id.as_str())
                    .copied()
                    .unwrap_or(0)
            };
            let same_spec = members.iter().copied().find(|member| {
                member.assignment.is_none()
                    && match preferred {
                        Some(id) => id == &member.agent_member_id,
                        // Without a recorded owner, the member's own last SPEC counts.
                        None => {
                            spec.is_some()
                                && member.last_spec_number.as_ref() == spec
                                && member.last_owner_project_key.as_deref().is_none_or(|key| {
                                    self.agent_registry_project_key.as_deref() == Some(key)
                                })
                        }
                    }
            });
            let (member, reason) = match same_spec {
                Some(member) => (Some(member), AgentScheduleReason::SameSpecContinuation),
                None => (
                    members
                        .iter()
                        .copied()
                        .min_by_key(|member| (member.assignment.is_some(), load(member))),
                    AgentScheduleReason::QueueOrder,
                ),
            };
            if let Some(member) = member {
                wait.recommended_member_id = Some(member.agent_member_id.clone());
                wait.recommendation = Some(reason);
                *planned.entry(member.agent_member_id.as_str()).or_default() += 1;
            }
        }
    }
}

type ScheduleHistory = (BTreeMap<u64, u64>, BTreeMap<u64, String>);

fn context(root: &Path, numbers: &[u64], sessions: &Path) -> ScheduleHistory {
    gwt_core::repo_hash::with_repo_identity_memo(|_| {
        let specs: BTreeMap<_, _> = numbers
            .iter()
            .filter_map(|&number| {
                crate::issue_monitor_worker::cached_agent_member_spec_owner(root, number)
                    .map(|owner| (number, owner))
            })
            .collect();
        // Observe the Session ledger once for the queue, rather than once per SPEC.
        let historical = crate::agent_names::previous_spec_members(
            root,
            sessions,
            &specs.values().copied().collect(),
        );
        (specs, historical)
    })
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
fn check_member_runner(root: &Path, profile: &IssueMonitorLaunchProfile) -> Result<(), String> {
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

/// Probe the runners of the idle members `inspect` selects.
fn member_runner_health(
    prefs: &IssueMonitorPrefs,
    inspect: impl Fn(&str) -> bool,
    mut probe: impl FnMut(&IssueMonitorLaunchProfile) -> Result<(), String>,
) -> BTreeMap<String, String> {
    let mut failures = BTreeMap::new();
    let mut probes = BTreeMap::new();
    let Some(roster) = prefs.agent_roster.as_ref() else {
        return failures;
    };
    let pool = prefs.launch_profile_pool();
    let Ok(store) = crate::execution_environments::load() else {
        return failures;
    };
    for member in &roster.members {
        // An existing assignment (including one on another host) retains its
        // delivery authority; only a future local launch is inspected.
        if !member.implementation_eligible()
            || member.assignment.is_some()
            || !inspect(&member.agent_member_id)
        {
            continue;
        }
        let id = &member.agent_member_id;
        // Members of the same tool/runtime share this installed runner. Retry
        // a failed probe next snapshot, rather than once per member this pass.
        let mut check = |profile: &IssueMonitorLaunchProfile| {
            let key = format!("{}:{:?}", profile.agent_id, profile.runtime_target);
            probes.entry(key).or_insert_with(|| probe(profile)).clone()
        };
        let mut rejected = None;
        let profile = prefs.member_candidate_with_store(&store, &pool, member, |tool| {
            let candidate = prefs.member_candidate_on_environment(&pool, id, tool);
            match check(&candidate) {
                Ok(()) => true,
                Err(error) => {
                    rejected = Some(error);
                    false
                }
            }
        });
        // Issue #9052: a member with nowhere to start its model waits with
        // that reason instead of being planned and refused at launch.
        if profile.is_none() && rejected.is_none() {
            let models = prefs.member_unavailable_models(&store, member);
            if !models.is_empty() {
                failures.insert(
                    id.clone(),
                    format!("model_unavailable: {}", models.join("; ")),
                );
                continue;
            }
        }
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
    probe: impl FnMut(&IssueMonitorLaunchProfile) -> Result<(), String>,
) -> Result<AgentScheduleSnapshot, String> {
    let path = crate::issue_monitor_prefs_path_for_repo_path(root);
    let reading = matches!(action, AgentScheduleAction::Read);
    if reading {
        crate::agent_names::read_project_roster(root, sessions_dir)?;
    }
    let host = crate::process::current_hostname();
    let check_revisions = |prefs: &IssueMonitorPrefs, roster: u64, queue: &str, schedule: u64| {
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
    let (saved, _) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| match &action {
        AgentScheduleAction::Read => reconcile(prefs, &host),
        AgentScheduleAction::Assign {
            issue_number,
            member_id,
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
            prefs.assign_queued_issue(&host, *issue_number, member_id, decided_by)?;
            prefs
                .decide_work_settings(*issue_number, settings, decided_by)
                .map_err(io::Error::other)
        }
        AgentScheduleAction::Reassign {
            issue_number,
            source_member_id,
            target_member_id,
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
            let owned = prefs.agent_issue_schedule.reservations.iter().any(|entry| {
                entry.issue_number == *issue_number
                    && entry.host_id == host
                    && entry.agent_member_id == *source_member_id
            });
            if !owned
                && !prefs.scheduled_issue_in_flight(*issue_number)
                && !prefs.scheduled_issue_has_pending_claim(*issue_number)
            {
                return Err(io::Error::other("Expected source member does not own this queued Issue on this host; read issue.monitor.schedule.read and retry"));
            }
            prefs.assign_queued_issue(&host, *issue_number, target_member_id, decided_by)
        }
    })
    .map_err(|error| error.to_string())?;
    let readback = load_issue_monitor_prefs(&path).map_err(|error| error.to_string())?;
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
        // Runner probes and the Session ledger stay outside the prefs
        // transaction: they only inform the PM, and a slow one must not hold
        // the shared queue and roster lock.
        let unavailable = readback.member_unavailability(probe);
        for member in &mut canonical.members {
            member.unavailable_reason = unavailable.get(&member.agent_member_id).cloned();
        }
        if !canonical.unassigned.is_empty() {
            let numbers: Vec<_> = canonical
                .unassigned
                .iter()
                .map(|wait| wait.issue_number)
                .collect();
            let (specs, historical) = context(root, &numbers, sessions_dir);
            readback.recommend_members(
                &host,
                &mut canonical.unassigned,
                &specs,
                &historical,
                &unavailable,
            );
        }
    }
    Ok(canonical)
}

impl IssueMonitorPrefs {
    /// Idle members that could not start now, with the reason.
    fn member_unavailability(
        &self,
        probe: impl FnMut(&IssueMonitorLaunchProfile) -> Result<(), String>,
    ) -> BTreeMap<String, String> {
        let mut unavailable = member_runner_health(self, |_| true, probe);
        let pool = self.launch_profile_pool();
        let bound = self.environment_tools().is_none()
            && pool
                .first()
                .is_some_and(|profile| profile.agent_member_id.is_some());
        if !bound {
            return unavailable;
        }
        let store = crate::execution_environments::load().ok();
        for member in self
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter(|member| member.implementation_eligible() && member.assignment.is_none())
        {
            let id = &member.agent_member_id;
            if store
                .as_ref()
                .is_some_and(|store| store.agent_priority_ids(id).is_some())
            {
                continue;
            }
            if let Some(reason) = automatic_member_ineligibility(&pool, member) {
                unavailable.entry(id.clone()).or_insert(reason);
            }
        }
        unavailable
    }
}

fn selected_member_tool_exclusion(
    profiles: &[IssueMonitorLaunchProfile],
    member: Option<&AgentMember>,
    member_id: &str,
) -> Option<String> {
    profiles
        .first()
        .filter(|profile| profile.agent_member_id.is_some())?;
    let Some(member) = member else {
        return Some(format!("selected member {member_id} is absent"));
    };
    let Some(selected) = IssueMonitorPrefs::legacy_member_profile(profiles, member) else {
        return Some(format!("missing selected profile for member {member_id}"));
    };
    let expected = normalize_issue_monitor_provider(&selected.agent_id);
    let current = member
        .agent_id
        .as_deref()
        .and_then(normalize_issue_monitor_provider);
    if current != expected {
        return Some(format!(
            "provider mismatch: expected selected provider {}; current member provider {}",
            expected.as_deref().unwrap_or(&selected.agent_id),
            current.as_deref().unwrap_or("unknown")
        ));
    }
    None
}

impl IssueMonitorState {
    pub fn synchronize_agent_issue_schedule(&mut self, root: &Path) -> io::Result<()> {
        self.synchronize_agent_issue_schedule_with_probe(root, |profile| {
            check_member_runner(root, profile)
        })
    }

    fn synchronize_agent_issue_schedule_with_probe(
        &mut self,
        root: &Path,
        probe: impl FnMut(&IssueMonitorLaunchProfile) -> Result<(), String>,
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
        let assigned: BTreeSet<_> = prefs
            .agent_issue_schedule
            .reservations
            .iter()
            .filter(|entry| entry.host_id == host)
            .map(|entry| entry.agent_member_id.clone())
            .collect();
        // Only an assigned member can start, so only its runner is probed.
        self.agent_schedule_ineligible =
            member_runner_health(&prefs, |id| assigned.contains(id), probe);
        self.agent_issue_schedule = prefs.agent_issue_schedule;
        Ok(())
    }

    /// This host's queued Issues that wait for the PM's assignment, in order.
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

    /// Why this queued Issue has no member, or `None` when one is decided or
    /// the project has no registered members.
    pub fn assignment_wait(&self, number: u64) -> Option<AgentAssignmentWait> {
        let roster = self.agent_roster.as_ref()?;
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
            roster,
            &host,
            queued,
            self.autonomous_record(number)
                .and_then(|record| record.work_failure.as_ref()),
        )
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

    pub(super) fn rebase_agent_issue_schedule(&mut self, disk: &IssueMonitorPrefs) {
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
            matches!(&effect.payload, IssueMonitorEffectPayload::AcquireClaim { issue_number, .. }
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
        if self
            .agent_roster
            .as_ref()
            .is_some_and(|roster| roster.implementation_enabled_count() == 0)
        {
            return Some("No implementation members are available: registered Agents are configured or reserved as PM; add an implementation Agent in Agents".into());
        }
        let host = crate::process::current_hostname();
        if let Some(foreign) = self
            .agent_issue_schedule
            .reservations
            .iter()
            .find(|entry| entry.issue_number == number && entry.host_id != host)
        {
            return Some(format!("scheduled_on_other_host: expected host={}, current host={host}; read issue.monitor.queue.list for that terminal; use issue.monitor.queue.adopt with terminal to recover a retired host, then read issue.monitor.schedule.read", foreign.host_id));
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
                && !self.launch_auto
                && (intent.stage == AgentSwitchStage::Returned || exact_delivery)
                && member_available
                && !fixed_assignment
                && !reserved_elsewhere
                && !self.agent_has_other_pending_claim(number, member_id)
                && !self.agent_schedule_ineligible.contains_key(member_id)
                && !self
                    .shared_prefs(prefs)
                    .registered_launch_profiles_for_issue(number)
                    .is_empty();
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
                return Some(self.assignment_wait(number).map_or_else(
                    || "agent_plan_missing: the assignment is decided but not planned yet; wait for the next Monitor scan".into(),
                    |wait| wait.describe(),
                ))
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
        let uses_environment = self.environments_off.is_some()
            || !normalize_project_execution_environments(self.execution_environments.clone())
                .is_empty()
            || crate::execution_environments::load()
                .is_ok_and(|store| store.agent_priority_ids(id).is_some());
        let tool_matches = (!uses_environment
            && self
                .launch_profiles
                .first()
                .is_none_or(|profile| profile.agent_member_id.is_none()))
            || self
                .shared_prefs(prefs)
                .registered_launch_profiles_for_issue(number)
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
                return Some(format!("scheduled_member_unavailable: {reason}{own}; read issue.monitor.schedule.read and reassign to a matching selected member"));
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
                                && assignment.delivery_id.as_ref().is_some_and(|id| {
                                    self.pending_launch_deliveries.iter().any(|delivery| {
                                        delivery.issue_number == number
                                            && delivery.delivery_id == *id
                                            && delivery.agent_member_id.as_deref()
                                                == Some(member.agent_member_id.as_str())
                                    })
                                })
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
        let current = format!("{current}{own}");
        (!available).then(|| format!("scheduled_member_unavailable: expected local idle member {id}; current {current} (including pending claims/deliveries); it waits for that member unless the PM assigns another with issue.monitor.schedule.assign (read issue.monitor.schedule.read for revisions)"))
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
    /// A project upgraded with an automatic plan: 41 and 43 on the first
    /// member, 42 on the second. The plan carries over as decided.
    fn fixture() -> (
        tempfile::TempDir,
        gwt_core::test_support::ScopedGwtHome,
        std::path::PathBuf,
        std::path::PathBuf,
        AgentRoster,
    ) {
        let (temp, home, root, sessions, roster) = unassigned_fixture();
        let host = crate::process::current_hostname();
        crate::try_mutate_issue_monitor_prefs(
            &crate::issue_monitor_prefs_path_for_repo_path(&root),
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
    /// Two members and three queued Issues that nobody has assigned.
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
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            prefs.terminal_queues.insert(
                crate::process::current_hostname(),
                IssueMonitorTerminalQueue {
                    entries: [41, 42, 43]
                        .into_iter()
                        .map(|number| IssueMonitorTerminalQueueEntry {
                            number,
                            queued_at: "2026-10-25T00:00:00Z".into(),
                            queued_by: "test".into(),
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

    fn planned_member(prefs: &IssueMonitorPrefs, number: u64) -> Option<String> {
        prefs
            .agent_issue_schedule
            .reservations
            .iter()
            .find(|entry| entry.issue_number == number)
            .map(|entry| entry.agent_member_id.clone())
    }

    fn cold_monitor(root: &Path) -> IssueMonitorState {
        IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(root)).unwrap(),
        )
    }

    /// Issue #8526: idle members and a queue are not an assignment. Without
    /// the PM's decision nothing is planned, however often the scan runs.
    #[test]
    fn issue_8526_the_scheduler_never_chooses_a_member() {
        use crate::issue_monitor_worker::SPEC_OWNER_PROBES;
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        let mut monitor = cold_monitor(&root);
        for _ in 0..3 {
            monitor
                .synchronize_agent_issue_schedule_with_probe(&root, |_| {
                    panic!("no runner is probed for a member nobody assigned")
                })
                .unwrap();
        }
        assert!(monitor.prefs().agent_issue_schedule.reservations.is_empty());
        assert!(
            SPEC_OWNER_PROBES.take().is_empty(),
            "a scan reads no Session history to rank members"
        );
        for number in [41, 42, 43] {
            let reason = monitor.agent_schedule_launch_exclusion(number).unwrap();
            assert!(reason.starts_with(ASSIGNMENT_REQUIRED), "{reason}");
            assert!(reason.contains("2026-10-25T00:00:00Z"), "{reason}");
        }
        let waits = monitor.assignment_waits();
        assert_eq!(
            waits
                .iter()
                .map(|wait| (wait.issue_number, wait.cause))
                .collect::<Vec<_>>(),
            [41, 42, 43].map(|number| (number, AgentAssignmentWaitCause::Undecided))
        );

        // Reading shows the PM a candidate for each, and saves none of them.
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert_eq!(
            read.unassigned
                .iter()
                .map(|wait| (
                    wait.issue_number,
                    wait.recommended_member_id.clone().unwrap()
                ))
                .collect::<Vec<_>>(),
            vec![
                (41, roster.members[0].agent_member_id.clone()),
                (42, roster.members[1].agent_member_id.clone()),
                (43, roster.members[0].agent_member_id.clone()),
            ]
        );
        assert!(read.members.iter().all(|member| member.issues.is_empty()));
        assert!(cold_monitor(&root).scheduled_agent_member_id(41).is_none());
    }

    /// Issue #8526: a project needs one member. A member's kind is a label, so
    /// it neither refuses an assignment nor is shown as something to weigh. The
    /// PM sees only the speed.
    #[test]
    fn issue_8526_one_member_of_any_kind_can_take_every_issue() {
        use crate::agent_names::{AgentRosterAction, AgentTraits, PresetKind};
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        let member = roster.members[0].agent_member_id.clone();
        for action in [
            AgentRosterAction::Remove {
                member_id: roster.members[1].agent_member_id.clone(),
            },
            AgentRosterAction::SetTraits {
                member_id: member.clone(),
                traits: AgentTraits {
                    preset_kind: Some(PresetKind::Verification),
                    speed: Some(crate::agent_names::TraitSpeed::Fast),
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
        for number in [41, 42, 43] {
            let read =
                mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
            assert_eq!(read.members.len(), 1);
            let shown = serde_json::to_value(&read.members[0]).unwrap();
            assert_eq!(shown["speed"], "fast");
            assert!(shown.get("preset_kind").is_none());
            assert_eq!(
                read.unassigned[0].recommended_member_id.as_deref(),
                Some(member.as_str())
            );
            mutate_project_agent_schedule(&root, &sessions, assign_action(&read, number, &member))
                .unwrap();
        }
        let mut monitor = cold_monitor(&root);
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(monitor.assignment_waits().is_empty());
        assert_eq!(monitor.agent_schedule_launch_exclusion(41), None);
    }

    /// The PM decides what the work starts with together with its member. It
    /// belongs to the Issue, so it stays when another member takes over.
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
        assert_eq!(
            assign(&raised, "level_3").unwrap().schedule_revision,
            raised.schedule_revision,
            "the same value changes nothing"
        );
        let saved = load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
            .unwrap();
        assert_eq!(saved.issue_work_settings(42).level, Proficiency::Level3);
        assert_eq!(
            saved.issue_work_settings(42).reasoning,
            TraitReasoningLevel::Max
        );
        assert_eq!(
            planned_member(&saved, 42),
            Some(roster.members[1].agent_member_id.clone())
        );
        assert_eq!(saved.work_settings.len(), 1, "41 and 43 stay undecided");
    }

    #[test]
    fn issue_8526_an_assignment_is_carried_out_and_survives_a_launch() {
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        let member = &roster.members[1].agent_member_id;
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let action = assign_action(&read, 42, member);
        let assigned = mutate_project_agent_schedule(&root, &sessions, action.clone()).unwrap();
        assert_eq!(
            assigned.members[1].issues,
            vec![AgentScheduledIssue {
                issue_number: 42,
                reason: AgentScheduleReason::AssignedByYou
            }]
        );
        assert_eq!(
            assigned
                .unassigned
                .iter()
                .map(|wait| wait.issue_number)
                .collect::<Vec<_>>(),
            vec![41, 43]
        );
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let saved = fs::read(&path).unwrap();
        assert!(mutate_project_agent_schedule(&root, &sessions, action)
            .unwrap_err()
            .contains("Agent schedule changed"));
        assert!(mutate_project_agent_schedule(
            &root,
            &sessions,
            assign_action(&assigned, 77, member)
        )
        .unwrap_err()
        .contains("not queued"));
        assert!(mutate_project_agent_schedule(
            &root,
            &sessions,
            assign_action(&assigned, 41, "nobody")
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), saved, "a refusal writes nothing");

        let monitor = cold_monitor(&root);
        assert_eq!(monitor.agent_schedule_launch_exclusion(42), None);
        assert!(monitor.agent_schedule_launch_exclusion(41).is_some());

        // A host fault leaves the Issue queued: the decision still stands.
        let host = crate::process::current_hostname();
        let mut prefs = load_issue_monitor_prefs(&path).unwrap();
        prefs.agent_issue_schedule.consume(&host, 42).unwrap();
        assert_eq!(planned_member(&prefs, 42), None);
        super::reconcile(&mut prefs, &host).unwrap();
        assert_eq!(planned_member(&prefs, 42).as_ref(), Some(member));
        assert!(prefs.agent_issue_schedule.decisions.iter().any(|decision| {
            decision.issue_number == 42 && decision.decided_by == AgentAssignmentDecider::User
        }));
    }

    #[test]
    fn issue_8526_a_work_failure_returns_the_issue_to_the_pm() {
        let (_temp, _home, root, sessions, roster) = unassigned_fixture();
        let host = crate::process::current_hostname();
        let member = roster.members[0].agent_member_id.clone();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let fail = |failed_at: &str| {
            crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
                prefs.agent_issue_schedule.consume(&host, 41)?;
                let mut record = AutonomousIssueRecord::new(41);
                record.work_failure = Some(AutonomousWorkFailure {
                    failed_at: failed_at.into(),
                    message: "the review rejected the change".into(),
                });
                prefs.autonomous_records = vec![record];
                Ok(())
            })
            .unwrap();
        };
        let assign = || {
            let read =
                mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
            mutate_project_agent_schedule(&root, &sessions, assign_action(&read, 41, &member))
                .unwrap()
        };
        assign();
        fail("2999-01-01T00:00:00Z");
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let wait = &read.unassigned[0];
        assert_eq!(wait.issue_number, 41);
        assert_eq!(wait.cause, AgentAssignmentWaitCause::WorkFailed);
        assert_eq!(wait.previous_member_id.as_deref(), Some(member.as_str()));
        assert_eq!(wait.since, "2999-01-01T00:00:00Z");
        let reason = cold_monitor(&root)
            .agent_schedule_launch_exclusion(41)
            .unwrap();
        assert!(
            reason.contains("the review rejected the change"),
            "{reason}"
        );

        // The PM may send the same member back. The new decision is later than
        // the failure, so it stands.
        fail("2020-01-01T00:00:00Z");
        assign();
        assert_eq!(
            cold_monitor(&root).scheduled_agent_member_id(41),
            Some(member.as_str())
        );
    }

    /// The switch must not strand what already runs: plans and running members
    /// saved before decisions existed keep their member.
    #[test]
    fn issue_8526_an_upgraded_project_keeps_its_plans_and_running_members() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let host = crate::process::current_hostname();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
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
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            // The older version consumed the plan and kept no decision.
            prefs.agent_issue_schedule.decisions.clear();
            prefs
                .agent_issue_schedule
                .reservations
                .retain(|entry| entry.issue_number != 43);
            Ok(())
        })
        .unwrap();
        let mut prefs = load_issue_monitor_prefs(&path).unwrap();
        super::reconcile(&mut prefs, &host).unwrap();
        assert_eq!(
            planned_member(&prefs, 41).as_ref(),
            Some(&roster.members[0].agent_member_id)
        );
        assert_eq!(
            planned_member(&prefs, 42).as_ref(),
            Some(&roster.members[1].agent_member_id)
        );
        assert_eq!(
            planned_member(&prefs, 43),
            None,
            "a running Issue is not planned"
        );
        // Its host dies: the Issue returns to the member that had it.
        prefs.agent_roster.as_mut().unwrap().members[0].assignment = None;
        super::reconcile(&mut prefs, &host).unwrap();
        assert_eq!(
            planned_member(&prefs, 43).as_ref(),
            Some(&roster.members[0].agent_member_id)
        );
        assert!(prefs
            .agent_issue_schedule
            .decisions
            .iter()
            .all(|decision| decision.decided_by == AgentAssignmentDecider::CarriedOver));
    }

    #[test]
    fn issue_8526_a_removed_member_leaves_its_issue_for_the_pm() {
        let (_temp, _home, root, _sessions, roster) = fixture();
        let host = crate::process::current_hostname();
        let mut prefs =
            load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
                .unwrap();
        super::reconcile(&mut prefs, &host).unwrap();
        prefs.agent_roster.as_mut().unwrap().members.remove(1);
        super::reconcile(&mut prefs, &host).unwrap();
        assert_eq!(planned_member(&prefs, 42), None);
        let waits = prefs.assignment_waits(&host);
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0].cause, AgentAssignmentWaitCause::MemberGone);
        assert_eq!(
            waits[0].previous_member_id.as_ref(),
            Some(&roster.members[1].agent_member_id)
        );
        // The wait began when the member left, not when the Issue was queued,
        // and a later look does not start it over.
        let gone_at = "2026-12-24T00:00:00Z".to_string();
        let decision = prefs
            .agent_issue_schedule
            .decisions
            .iter_mut()
            .find(|decision| decision.issue_number == 42)
            .unwrap();
        assert!(decision.member_gone_at.is_some());
        decision.member_gone_at = Some(gone_at.clone());
        super::reconcile(&mut prefs, &host).unwrap();
        assert_eq!(prefs.assignment_waits(&host)[0].since, gone_at);
        prefs.agent_roster = Some(roster);
        super::reconcile(&mut prefs, &host).unwrap();
        assert!(prefs
            .agent_issue_schedule
            .decisions
            .iter()
            .all(|decision| decision.member_gone_at.is_none()));
    }

    /// Only the decisions nothing waits for are history. A queued Issue keeps
    /// its member however many decisions came after it.
    #[test]
    fn issue_8526_trimming_old_decisions_keeps_the_queued_ones() {
        let (_temp, _home, root, _sessions, roster) = fixture();
        let host = crate::process::current_hostname();
        let mut prefs =
            load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
                .unwrap();
        super::reconcile(&mut prefs, &host).unwrap();
        let standing = prefs.agent_issue_schedule.decisions.clone();
        assert_eq!(standing.len(), 3);
        for number in 1000..1000 + super::DECISION_RETENTION as u64 + 5 {
            prefs.agent_issue_schedule.decide(AgentAssignmentDecision {
                issue_number: number,
                ..standing[0].clone()
            });
        }
        super::reconcile(&mut prefs, &host).unwrap();
        let decisions = &prefs.agent_issue_schedule.decisions;
        assert_eq!(decisions.len(), super::DECISION_RETENTION + 3);
        assert_eq!(decisions[..3], standing);
        assert_eq!(decisions[3].issue_number, 1005, "the oldest go first");
        assert_eq!(
            planned_member(&prefs, 42),
            Some(roster.members[1].agent_member_id.clone())
        );
    }

    /// The PM is woken by the reason on the row, which the stored inbox does
    /// not carry.
    #[test]
    fn issue_8526_the_inbox_for_the_pm_names_the_waits() {
        let (_temp, _home, root, _sessions, roster) = unassigned_fixture();
        let host = crate::process::current_hostname();
        let mut prefs =
            load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
                .unwrap();
        prefs
            .assign_queued_issue(
                &host,
                41,
                &roster.members[0].agent_member_id,
                AgentAssignmentDecider::Pm,
            )
            .unwrap();
        let mut monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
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
        crate::try_mutate_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(root), |prefs| {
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
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let host = crate::process::current_hostname();
        let mut prefs = load_issue_monitor_prefs(&path).unwrap();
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
        let planned = prefs
            .agent_issue_schedule
            .reservations
            .iter()
            .find(|entry| entry.issue_number == 42)
            .expect("the local queued issue keeps an idle target");
        assert_eq!(planned.agent_member_id, roster.members[1].agent_member_id);
        assert_eq!(
            prefs.agent_roster.as_ref().unwrap().members[0],
            foreign_member
        );

        let mut busy_choice = prefs.clone();
        busy_choice.agent_issue_schedule.reservations[0].agent_member_id =
            foreign_member.agent_member_id;
        busy_choice.agent_issue_schedule.reservations[0].reason =
            AgentScheduleReason::AssignedByYou;
        let monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), busy_choice);
        assert!(
            monitor.agent_schedule_launch_exclusion(42).is_some(),
            "foreign ownership does not make a globally occupied member idle"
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
        super::reconcile(&mut prefs, &host).unwrap();
        assert!(prefs
            .agent_issue_schedule
            .reservations
            .iter()
            .all(|entry| entry.issue_number != 42));

        for member in &mut prefs.agent_roster.as_mut().unwrap().members {
            member.assignment = None;
            member.last_spec_number = None;
            member.last_owner_project_key = None;
        }
        prefs.agent_issue_schedule = AgentIssueSchedule::default();
        prefs.agent_roster.as_mut().unwrap().members[1].last_spec_number = Some(900);
        let recommend = |prefs: &IssueMonitorPrefs| {
            let mut waits = prefs.assignment_waits(&host);
            prefs.recommend_members(
                &host,
                &mut waits,
                &BTreeMap::from([(42, 900)]),
                &BTreeMap::new(),
                &BTreeMap::new(),
            );
            let wait = waits.remove(0);
            (wait.recommended_member_id.unwrap(), wait.recommendation)
        };
        for (project, member, reason, why) in [
            (
                "aaaaaaaaaaaaaaaa",
                0,
                AgentScheduleReason::QueueOrder,
                "another project's SPEC 900 does not name its former member",
            ),
            (
                "bbbbbbbbbbbbbbbb",
                1,
                AgentScheduleReason::SameSpecContinuation,
                "this project's SPEC continuation is recommended",
            ),
        ] {
            prefs.agent_roster.as_mut().unwrap().members[1].last_owner_project_key =
                Some(project.into());
            assert_eq!(
                recommend(&prefs),
                (roster.members[member].agent_member_id.clone(), Some(reason)),
                "{why}"
            );
        }
    }

    #[test]
    fn agent_switch_pin_fences_monitor_admission_and_target_reassignment() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let snapshot =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let member = &roster.members[0].agent_member_id;
        install_switch_pin(&root, member, AgentSwitchStage::StoppingCurrent, false);
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let prefs = load_issue_monitor_prefs(&path).unwrap();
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
        let owner = |prefs: &IssueMonitorPrefs, number| {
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
        assert_eq!(
            owner(&automatic, 41),
            *member,
            "the switch keeps its target"
        );
        assert_eq!(
            owner(&automatic, 43),
            *member,
            "a busy member's plan waits; only the PM moves it"
        );

        let monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs.clone());
        assert!(
            monitor.agent_schedule_launch_exclusion(43).is_some(),
            "the freed member is pinned against its other queued Issues"
        );
        assert!(
            monitor.agent_schedule_launch_exclusion(41).is_some(),
            "the selected target must wait for physical exit"
        );
        assert!(
            monitor.agent_schedule_launch_exclusion(42).is_none(),
            "another member is unaffected"
        );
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
            IssueMonitorState::with_prefs(IssueMonitorConfig::default(), launching.clone())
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
            IssueMonitorState::with_prefs(IssueMonitorConfig::default(), launching)
                .agent_schedule_launch_exclusion(41)
                .is_some(),
            "moving a reservation cannot bypass the pinned member"
        );
        install_switch_pin(&root, member, AgentSwitchStage::Unknown, true);
        let monitor = IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            load_issue_monitor_prefs(&path).unwrap(),
        );
        assert!(monitor.agent_schedule_launch_exclusion(41).is_some());
        assert!(monitor.agent_schedule_launch_exclusion(43).is_some());
        mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert_eq!(
            load_issue_monitor_prefs(&path)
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
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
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
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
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
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            prefs.agent_roster.as_mut().unwrap().members[0].assignment = None;
            Ok(())
        })
        .unwrap();
        for (stage, reservation) in [
            (AgentSwitchStage::Unknown, "saved-unknown"),
            (AgentSwitchStage::LaunchingNext, "saved-waiting"),
        ] {
            install_switch_pin(&root, member, stage, false);
            let monitor = IssueMonitorState::with_prefs(
                IssueMonitorConfig::default(),
                load_issue_monitor_prefs(&path).unwrap(),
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
            let saved = load_issue_monitor_prefs(&path).unwrap();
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
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            prefs.launching_issues.push(IssueMonitorLaunchingIssue {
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
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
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
            load_issue_monitor_prefs(&path)
                .unwrap()
                .agent_switch_intents
                .values()
                .next()
                .unwrap()
                .stage,
            AgentSwitchStage::Unknown
        );
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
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
        let saved = load_issue_monitor_prefs(&path).unwrap();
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
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let mut monitor = IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            load_issue_monitor_prefs(&path).unwrap(),
        );
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(monitor
            .agent_schedule_launch_exclusion(41)
            .unwrap()
            .starts_with("agent_plan_missing"));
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
        let snapshot =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert!(snapshot.members[0]
            .issues
            .iter()
            .any(|entry| entry.issue_number == 41));
        mutate_project_agent_schedule(
            &root,
            &sessions,
            move_action(&snapshot, 41, member, &roster.members[1].agent_member_id),
        )
        .expect("schedule.reassign must provide a canonical recovery path after cleanup");
    }

    /// Issue #7351 (#6526): a vanished window leaves a readable runtime sidecar
    /// whose PTY child has exited. The queued Issue must not stay
    /// `agent_plan_missing` forever, while a live child still fences reuse.
    #[test]
    fn issue_7351_vanished_session_with_exited_runtime_sidecar_recovers_the_plan() {
        const TEST: &str = "issue_monitor::schedule::tests::issue_7351_vanished_session_with_exited_runtime_sidecar_recovers_the_plan";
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
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let mut monitor = IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            load_issue_monitor_prefs(&path).unwrap(),
        );
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(
            monitor
                .agent_schedule_launch_exclusion(41)
                .is_some_and(|reason| reason.starts_with("agent_plan_missing")),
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
    fn issue_6749_idle_scheduled_member_uses_its_own_profile_after_reload_and_reassign() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            let members = &mut prefs.agent_roster.as_mut().unwrap().members;
            members[0].agent_id = Some("codex".into());
            members[1].agent_id = Some("claude".into());
            let mut profiles: Vec<IssueMonitorLaunchProfile> = members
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
        let snapshot =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let saved_profiles = load_issue_monitor_prefs(&path)
            .unwrap()
            .launch_profile_pool();
        mutate_project_agent_schedule(
            &root,
            &sessions,
            move_action(
                &snapshot,
                41,
                &roster.members[0].agent_member_id,
                &roster.members[1].agent_member_id,
            ),
        )
        .unwrap();

        // A cold GUI/daemon restores the saved queue and explicit member choice.
        let mut monitor = IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            load_issue_monitor_prefs(&path).unwrap(),
        );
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
        prefs.launch_auto = true;
        let automatic = prefs
            .select_auto_launch_profile(41, false, None, |pool| {
                select_launch_profile(pool, &BTreeMap::new(), None, now)
            })
            .expect("Auto tiers must use the explicitly selected member's tool");
        assert_eq!(automatic.profile.agent_id, "claude");
        assert_eq!(
            automatic.profile.agent_member_id,
            profiles[0].agent_member_id
        );
        prefs.launch_auto = false;
        prefs
            .provider_quota_holds
            .insert("claude".into(), "2026-11-05T00:00:00Z".into());
        let held = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs.clone());
        assert!(
            !held.retry_ready_for_saved_profile(41, now),
            "the reserved provider's hold still prevents claims"
        );
        prefs.provider_quota_holds.clear();
        prefs
            .agent_issue_schedule
            .reservations
            .iter_mut()
            .find(|entry| entry.issue_number == 41)
            .unwrap()
            .reason = AgentScheduleReason::QueueOrder;
        assert_eq!(
            prefs.registered_launch_profiles_for_issue(41),
            profiles,
            "Issue #7027: automatic reservations use the planned member's own tool"
        );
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
        monitor.record_candidate(IssueMonitorIssue {
            author_login: None,
            number: 41,
            title: "Queued work".into(),
            labels: Vec::new(),
            state: IssueMonitorIssueState::Open,
            body: None,
            url: None,
            readiness: IssueMonitorReadiness::NotApplicable,
            updated_at: Some(now.into()),
        });
        assert_eq!(monitor.next_launch_request(now).unwrap().issue_number, 41);

        let snapshot =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        mutate_project_agent_schedule(
            &root,
            &sessions,
            move_action(
                &snapshot,
                41,
                &roster.members[1].agent_member_id,
                &roster.members[0].agent_member_id,
            ),
        )
        .unwrap();
        let restored = IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            load_issue_monitor_prefs(&path).unwrap(),
        );
        assert_eq!(restored.agent_schedule_launch_exclusion(41), None);
        assert_eq!(
            restored.prefs().registered_launch_profiles_for_issue(41)[0].agent_id,
            "codex"
        );
    }

    #[test]
    fn agent_schedule_reassignment_preserves_static_tool_admission() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let roster = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Add {
                model: None,
                reasoning: None,
                pm_eligible: false,
                agent_id: Some("claude".into()),
                name: None,
            },
            Some(roster.revision),
        )
        .unwrap();
        let source = &roster.members[0].agent_member_id;
        let unselected = &roster.members[1].agent_member_id;
        let other_tool = &roster.members[2].agent_member_id;
        let profiles = [&roster.members[0], &roster.members[2]]
            .into_iter()
            .map(|member| {
                serde_json::from_value(serde_json::json!({
                    "agent_id": member.agent_id,
                    "agent_member_id": member.agent_member_id,
                }))
                .unwrap()
            })
            .collect();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            prefs.set_launch_profile_pool(profiles);
            Ok(())
        })
        .unwrap();
        mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        mutate_project_agent_schedule(&root, &sessions, assign_action(&read, 41, other_tool))
            .unwrap();
        crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "busy-future-target",
            Some(99),
            None,
            None,
            Some(source),
        )
        .unwrap();
        let legacy =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let mut monitor = IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            load_issue_monitor_prefs(&path).unwrap(),
        );
        // Canonical saves reject this fixed-tool mismatch. A stale in-memory
        // candidate must also remain unable to launch the selected member.
        monitor.launch_profiles[1].agent_id = "codex".into();
        assert!(monitor
            .agent_roster
            .as_ref()
            .unwrap()
            .members
            .iter()
            .any(|member| {
                &member.agent_member_id == source
                    && member
                        .assignment
                        .as_ref()
                        .is_some_and(|assignment| assignment.issue_number == Some(99))
            }));
        let reason = monitor.agent_schedule_launch_exclusion(41).unwrap();
        let before_noop = fs::read(&path).unwrap();
        assert_eq!(
            mutate_project_agent_schedule(
                &root,
                &sessions,
                move_action(&legacy, 41, other_tool, other_tool),
            )
            .unwrap(),
            legacy
        );
        assert_eq!(fs::read(&path).unwrap(), before_noop);
        let recovered = mutate_project_agent_schedule(
            &root,
            &sessions,
            move_action(&legacy, 41, other_tool, source),
        )
        .unwrap();
        let before = fs::read(&path).unwrap();
        let registry_before = fs::read(crate::agent_registry::path()).unwrap();
        let rejected = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            let mut profiles = prefs.launch_profile_pool();
            profiles[1].agent_id = "codex".into();
            prefs.set_launch_profile_pool(profiles);
            Ok(())
        });
        assert!(
            rejected.is_err()
                && rejected
                    .as_ref()
                    .err()
                    .is_some_and(|error| error.to_string().contains("saved launch settings"))
                && fs::read(&path).unwrap() == before
                && fs::read(crate::agent_registry::path()).unwrap() == registry_before
                && reason.contains("provider mismatch")
                && reason.contains("codex")
                && reason.contains("claude"),
            "save={rejected:?}; legacy exclusion={reason}"
        );
        let saved_profiles = load_issue_monitor_prefs(&path)
            .unwrap()
            .launch_profile_pool();
        let reassigned = mutate_project_agent_schedule(
            &root,
            &sessions,
            move_action(&recovered, 41, source, unselected),
        )
        .unwrap();
        assert!(reassigned.members[1]
            .issues
            .iter()
            .any(|entry| entry.issue_number == 41));
        let prefs = load_issue_monitor_prefs(&path).unwrap();
        let candidates = prefs.registered_launch_profiles_for_issue(41);
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            candidates[0].agent_member_id.as_deref(),
            Some(unselected.as_str())
        );
        assert_eq!(candidates[0].agent_id, "codex");
        assert_eq!(prefs.launch_profile_pool(), saved_profiles);
    }

    #[test]
    fn agent_schedule_reassignment_is_atomic_and_stale_observations_preserve_bytes() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        // Older projects saved a single profile without any member binding.
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            prefs.launch_profile =
                Some(serde_json::from_value(serde_json::json!({"agent_id": "codex"})).unwrap());
            Ok(())
        })
        .unwrap();
        let before =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert_eq!(
            before.project_key,
            gwt_core::paths::project_scope_hash(&root).to_string(),
            "canonical schedules identify their project before the UI can mutate them"
        );
        assert_eq!(
            before.members[0]
                .issues
                .iter()
                .map(|issue| issue.issue_number)
                .collect::<Vec<_>>(),
            vec![41, 43]
        );
        assert_eq!(before.members[1].issues[0].issue_number, 42);
        let action = move_action(
            &before,
            41,
            &roster.members[0].agent_member_id,
            &roster.members[1].agent_member_id,
        );
        let moved = mutate_project_agent_schedule(&root, &sessions, action.clone()).unwrap();
        assert_eq!(
            moved.members[1].issues[0].reason,
            AgentScheduleReason::AssignedByYou
        );
        let bytes = fs::read(&path).unwrap();
        let error = mutate_project_agent_schedule(&root, &sessions, action).unwrap_err();
        assert!(
            error.contains("expected roster=")
                && error.contains("current roster=")
                && error.contains("issue.monitor.schedule.read"),
            "{error}"
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        // A cold preferences load must retain operator attribution and both owners.
        let cold = IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            load_issue_monitor_prefs(&path).unwrap(),
        )
        .prefs();
        let candidates = cold.registered_launch_profiles_for_issue(41);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].agent_id, "codex");
        assert_eq!(
            candidates[0].agent_member_id.as_deref(),
            Some(roster.members[1].agent_member_id.as_str())
        );
        let mut legacy_state = serde_json::to_value(IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            cold.clone(),
        ))
        .unwrap();
        assert!(legacy_state.get("agent_schedule_source").is_none());
        legacy_state
            .as_object_mut()
            .unwrap()
            .remove("agent_issue_schedule");
        assert!(serde_json::from_value::<IssueMonitorState>(legacy_state).is_ok());
        let mut cold_snapshot = cold
            .agent_schedule_snapshot(&crate::process::current_hostname())
            .unwrap();
        cold_snapshot.project_key = gwt_core::paths::project_scope_hash(&root).to_string();
        assert_eq!(cold_snapshot, moved);
        let valid = move_action(
            &moved,
            41,
            &roster.members[1].agent_member_id,
            &roster.members[0].agent_member_id,
        );
        assert!(mutate_project_agent_schedule(&root, &sessions, valid).is_ok());
        let current =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let action = move_action(
            &current,
            41,
            &roster.members[0].agent_member_id,
            &roster.members[1].agent_member_id,
        );
        let task_home = gwt_core::test_support::gwt_home_override().expect("isolated user home");
        let outcomes = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                let _home = gwt_core::test_support::ScopedGwtHome::set(&task_home);
                mutate_project_agent_schedule(&root, &sessions, action.clone())
            });
            let second = scope.spawn(|| {
                let _home = gwt_core::test_support::ScopedGwtHome::set(&task_home);
                mutate_project_agent_schedule(&root, &sessions, action.clone())
            });
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_eq!(
            outcomes.iter().filter(|result| result.is_ok()).count(),
            1,
            "{outcomes:?}"
        );
        assert_eq!(outcomes.iter().filter(|result| result.is_err()).count(), 1);
    }
    #[test]
    fn issue_8526_a_busy_member_keeps_its_plans_and_nothing_is_transferred() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let host = crate::process::current_hostname();
        let mut prefs = load_issue_monitor_prefs(&path).unwrap();
        super::reconcile(&mut prefs, &host).unwrap();
        let planned = prefs.agent_issue_schedule.clone();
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
        prefs.agent_roster.as_mut().unwrap().members[0] = busy;
        super::reconcile(&mut prefs, &host).unwrap();
        assert_eq!(
            prefs.agent_issue_schedule, planned,
            "an idle second member does not take the first member's Issues"
        );
        let monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs.clone());
        assert!(monitor
            .agent_schedule_launch_exclusion(41)
            .is_some_and(|reason| reason.starts_with("scheduled_member_unavailable")));
        assert_eq!(monitor.agent_schedule_launch_exclusion(42), None);

        prefs
            .terminal_queues
            .get_mut(&host)
            .unwrap()
            .entries
            .retain(|entry| entry.number == 42);
        super::reconcile(&mut prefs, &host).unwrap();
        let snapshot = prefs.agent_schedule_snapshot(&host).unwrap();
        assert!(snapshot.members[0].busy);
        assert_eq!(snapshot.members[0].busy_issue_number, Some(99));
        assert_eq!(
            snapshot.members[0].empty_reason.as_deref(),
            Some("No queued issue")
        );
        assert_eq!(snapshot.members[1].issues.len(), 1);
    }
    #[test]
    fn agent_schedule_queue_revision_and_wrong_source_reject_without_a_write() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let snapshot =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let bad_source = move_action(
            &snapshot,
            41,
            &roster.members[1].agent_member_id,
            &roster.members[0].agent_member_id,
        );
        let original = fs::read(&path).unwrap();
        assert!(mutate_project_agent_schedule(&root, &sessions, bad_source)
            .unwrap_err()
            .contains("source member"));
        assert_eq!(fs::read(&path).unwrap(), original);
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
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
        let stale = move_action(
            &snapshot,
            41,
            &roster.members[0].agent_member_id,
            &roster.members[1].agent_member_id,
        );
        assert!(mutate_project_agent_schedule(&root, &sessions, stale)
            .unwrap_err()
            .contains("queue="));
        assert_eq!(fs::read(&path).unwrap(), changed);
    }
    #[test]
    fn agent_schedule_pending_claim_fences_reassignment_without_losing_its_member() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let snapshot =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            prefs
                .pending_effects
                .push(PendingIssueMonitorEffect::prepared(
                    "claim-41",
                    0,
                    IssueMonitorEffectPayload::AcquireClaim {
                        issue_number: 41,
                        claim_id: "claim-41".into(),
                        owner: "host/session".into(),
                        heartbeat_at: "2026-10-25T00:00:00Z".into(),
                        expires_at: "2026-10-25T01:00:00Z".into(),
                        launched_work_id: None,
                        bundle: Vec::new(),
                    },
                ));
            Ok(())
        })
        .unwrap();
        let before = fs::read(&path).unwrap();
        let result = mutate_project_agent_schedule(
            &root,
            &sessions,
            move_action(
                &snapshot,
                41,
                &roster.members[0].agent_member_id,
                &roster.members[1].agent_member_id,
            ),
        );
        assert!(
            result.is_err(),
            "a prepared claim has already selected its member"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert!(
            read.members[0]
                .issues
                .iter()
                .any(|issue| issue.issue_number == 41),
            "claim's member survives read/reconcile until delivery pins it"
        );
        let monitor = IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            load_issue_monitor_prefs(&path).unwrap(),
        );
        assert!(
            monitor.agent_schedule_launch_exclusion(41).is_none(),
            "the exact pending claim can finish"
        );
        assert!(
            monitor.agent_schedule_launch_exclusion(43).is_some(),
            "another Issue cannot use that member's pending claim slot"
        );
        assert!(
            monitor.agent_schedule_launch_exclusion(42).is_none(),
            "a different free member remains available"
        );

        crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "busy-42-member",
            Some(99),
            None,
            None,
            Some(&roster.members[1].agent_member_id),
        )
        .unwrap();
        let read =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert!(
            read.members[1]
                .issues
                .iter()
                .any(|issue| issue.issue_number == 42),
            "a member pinned by another pending claim is not an idle destination"
        );

        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            let key = prefs.pending_effects[0].attempt_key();
            assert!(prefs.mark_pending_effect_attempting(&key));
            Ok(())
        })
        .unwrap();
        mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let prefs = load_issue_monitor_prefs(&path).unwrap();
        assert_eq!(
            prefs.pending_effects[0].state,
            IssueMonitorEffectState::Attempting
        );
        let monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
        assert_eq!(
            monitor.scheduled_agent_member_id(41),
            Some(roster.members[0].agent_member_id.as_str()),
            "reconciliation must not retarget an attempting claim"
        );
        assert!(monitor.agent_schedule_launch_exclusion(41).is_none());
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
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let mut prefs = load_issue_monitor_prefs(&path).unwrap();
        let delivery: PendingIssueMonitorLaunchDelivery = serde_json::from_value(serde_json::json!({
            "agent_member_id":roster.members[0].agent_member_id, "delivery_id":"delivery-41", "issue_number":41,
            "branch_name":"work/issue-41", "linked_issue_kind":crate::LinkedIssueKind::Issue,
            "claim_id":"claim-41", "created_at":"2026-10-25T00:00:00Z", "materialized_window_id":"tab::pane"
        })).unwrap();
        prefs.pending_launch_deliveries.push(delivery.clone());
        let mut monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
        monitor.set_source_repository(Some(("fixture", "queue")));
        assert!(
            monitor.can_materialize_delivery(&delivery, Some("tab::pane")),
            "the exact installed delivery can be acknowledged"
        );
        assert!(
            monitor.agent_schedule_launch_exclusion(41).is_none(),
            "the exact current delivery remains usable"
        );
        assert!(
            monitor.agent_schedule_launch_exclusion(43).is_some(),
            "the assigned member cannot take a different Issue"
        );
    }

    #[test]
    fn agent_schedule_adopted_queue_releases_only_its_orphaned_foreign_reservations() {
        let (_temp, _home, root, sessions, _) = fixture();
        mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        let host = crate::process::current_hostname();
        let mut prefs =
            load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
                .unwrap();
        let queue = prefs.terminal_queues.remove(&host).unwrap();
        prefs.terminal_queues.insert("old-host".into(), queue);
        for entry in &mut prefs.agent_issue_schedule.reservations {
            entry.host_id = "old-host".into();
        }
        super::reconcile(&mut prefs, &host).unwrap();
        let mut monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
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
                .reservations
                .iter()
                .all(|entry| entry.host_id == host),
            "canonical queue adoption leaves no foreign reservation behind"
        );
        let restored = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), adopted);
        assert!(restored.agent_schedule_launch_exclusion(41).is_none());
    }
    /// Issue #7027: claude (busy, primary) + three idle codex members in the
    /// pool, an idle grok member outside it, and two Issues planned on claude.
    fn issue_7027_busy_plan() -> (
        tempfile::TempDir,
        gwt_core::test_support::ScopedGwtHome,
        AgentRoster,
        IssueMonitorPrefs,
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
            load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
                .unwrap();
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
        (temp, home, roster, prefs)
    }

    #[test]
    fn issue_8526_recommendations_prefer_history_then_the_least_loaded_idle_member() {
        use AgentScheduleReason::{QueueOrder, SameSpecContinuation};

        let (_temp, _home, roster, mut prefs) = issue_7027_busy_plan();
        let host = crate::process::current_hostname();
        prefs.agent_issue_schedule = AgentIssueSchedule::default();
        let id = |index: usize| roster.members[index].agent_member_id.clone();
        // An older participant still remembers this SPEC after someone else took over.
        let project = prefs.agent_registry_project_key.clone();
        let older = &mut prefs.agent_roster.as_mut().unwrap().members[3];
        older.last_spec_number = Some(900);
        older.last_owner_project_key = project;
        let specs = BTreeMap::from([(41, 900)]);
        for (history, unavailable, expected, reason) in [
            (Some(2), vec![], 2, SameSpecContinuation),
            (None, vec![], 3, SameSpecContinuation),
            // The last owner is busy, so the plan falls back to an idle member.
            (Some(0), vec![], 1, QueueOrder),
            (Some(0), vec![1], 2, QueueOrder),
        ] {
            let mut waits = prefs.assignment_waits(&host);
            prefs.recommend_members(
                &host,
                &mut waits,
                &specs,
                &history.map(|index| (900, id(index))).into_iter().collect(),
                &unavailable
                    .into_iter()
                    .map(|index| (id(index), "runner failed".to_string()))
                    .collect(),
            );
            assert_eq!(waits[0].recommended_member_id, Some(id(expected)));
            assert_eq!(waits[0].recommendation, Some(reason));
            assert_ne!(
                waits[1].recommended_member_id, waits[0].recommended_member_id,
                "each idle member is suggested once before any is suggested twice"
            );
        }
        assert!(prefs.agent_issue_schedule.reservations.is_empty());
    }

    #[test]
    fn issue_7027_assigned_codex_members_launch_with_their_own_profile() {
        let (_temp, _home, roster, mut prefs) = issue_7027_busy_plan();
        let host = crate::process::current_hostname();
        for (number, index) in [(41, 1), (42, 2)] {
            prefs
                .assign_queued_issue(
                    &host,
                    number,
                    &roster.members[index].agent_member_id,
                    AgentAssignmentDecider::Pm,
                )
                .unwrap();
        }
        super::reconcile(&mut prefs, &host).unwrap();
        let monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
        for (number, index) in [(41, 1), (42, 2)] {
            assert_eq!(
                monitor.scheduled_agent_member_id(number),
                Some(roster.members[index].agent_member_id.as_str())
            );
            assert_eq!(monitor.agent_schedule_launch_exclusion(number), None);
            let profiles = monitor.prefs().registered_launch_profiles_for_issue(number);
            assert_eq!(profiles.len(), 1);
            assert_eq!(profiles[0].agent_id, "codex");
        }
    }

    #[test]
    fn configured_environment_starts_an_assigned_member_without_a_saved_profile() {
        let (_temp, _home, root, _sessions, roster) = fixture();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let host = crate::process::current_hostname();
        let mut prefs = load_issue_monitor_prefs(&path).unwrap();
        let mut saved = IssueMonitorLaunchProfile::for_tool("codex");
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
        let monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
        assert_eq!(
            monitor.scheduled_agent_member_id(42),
            Some(omitted.as_str())
        );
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

    /// Issue #7027 AC-3: an Issue reassigned to an idle member outside the
    /// pool names that member's own reason, not only the other members'.
    #[test]
    fn issue_7027_reassigned_member_outside_pool_names_its_own_reason() {
        let (_temp, _home, roster, mut prefs) = issue_7027_busy_plan();
        let grok = roster.members[4].agent_member_id.clone();
        prefs.agent_issue_schedule.reservations[0].agent_member_id = grok.clone();
        let monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
        assert_eq!(monitor.scheduled_agent_member_id(41), Some(grok.as_str()));
        let reason = monitor.agent_schedule_launch_exclusion(41).unwrap();
        assert!(
            reason.contains(&format!(
                "scheduled member {grok} not eligible: not_in_launch_profiles"
            )),
            "{reason}"
        );
    }

    #[test]
    fn issue_7181_runner_health_uses_active_profile_path() {
        let (_temp, _home, root, _sessions, _roster) = fixture();
        let bin = root.join("profile-bin");
        fs::create_dir_all(&bin).unwrap();
        let runner = bin.join(if cfg!(windows) {
            "hermes.cmd"
        } else {
            "hermes"
        });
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
        let profile = serde_json::from_value(serde_json::json!({"agent_id":"hermes"})).unwrap();
        // test-hygiene: allow-production-probe-deadline Verify the scheduler probes the real fixture runner selected only by the active profile PATH.
        check_member_runner(&root, &profile).unwrap();
        assert!(root.join("profile-probe").is_file());
    }

    #[test]
    fn issue_7181_a_failed_runner_holds_its_assignments_until_a_probe_succeeds() {
        let (_temp, _home, root, _sessions, roster) = fixture();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            prefs.launch_profile = Some(IssueMonitorLaunchProfile::for_tool("codex"));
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
        assert_eq!(
            monitor.scheduled_agent_member_id(42),
            Some(roster.members[1].agent_member_id.as_str()),
            "a host fault does not change the PM's decision"
        );
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert_eq!(monitor.agent_schedule_launch_exclusion(42), None);
    }

    /// Issue #9052: a member whose tool lists no model of its proficiency is
    /// left out of the plan with that reason, and its runner is not probed.
    #[test]
    fn a_member_without_a_model_for_its_proficiency_is_not_planned() {
        let (temp, _home, roster, mut prefs) = issue_7027_busy_plan();
        let catalog = temp.path().join("models_cache.json");
        std::fs::write(
            &catalog,
            r#"{"models":[{"slug":"gpt-8-sol","visibility":"list"}]}"#,
        )
        .unwrap();
        let _catalog = crate::launch_wizard::codex_models::test_override::set(catalog);
        let waiting = roster.members[1].agent_member_id.clone();
        let member = &mut prefs.agent_roster.as_mut().unwrap().members[1];
        member.agent_id = Some("codex".into());
        member.traits.proficiency = Some(crate::agent_names::Proficiency::Level3);
        let mut pool = prefs.launch_profile_pool();
        pool[1].agent_id = "codex".into();
        prefs.set_launch_profile_pool(pool);
        let mut probed = Vec::new();
        let health = member_runner_health(
            &prefs,
            |_| true,
            |profile| {
                probed.push(profile.agent_member_id.clone());
                Ok(())
            },
        );
        assert_eq!(health.keys().collect::<Vec<_>>(), [&waiting]);
        assert!(
            health[&waiting].starts_with("model_unavailable: Codex lists no astra model"),
            "{health:?}"
        );
        assert!(!probed.contains(&Some(waiting)));
    }

    #[test]
    fn issue_7181_unhealthy_scheduled_member_cannot_launch() {
        let (_temp, _home, roster, mut prefs) = issue_7027_busy_plan();
        let unhealthy = roster.members[1].agent_member_id.clone();
        prefs.agent_issue_schedule.reservations[0].agent_member_id = unhealthy.clone();
        prefs.agent_issue_schedule.reservations[0].reason = AgentScheduleReason::AssignedByYou;
        let mut monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
        monitor.agent_schedule_ineligible.insert(
            unhealthy,
            "runner_health_check_failed: broken installed runner".into(),
        );
        let reason = monitor
            .agent_schedule_launch_exclusion(41)
            .expect("a manual reservation must not bypass an observed runner health failure");
        assert!(reason.contains("runner_health_check_failed"), "{reason}");

        monitor.agent_issue_schedule = AgentIssueSchedule::default();
        let reason = monitor.agent_schedule_launch_exclusion(41).unwrap();
        assert!(reason.starts_with(ASSIGNMENT_REQUIRED), "{reason}");
    }

    /// Issue #7171 AC-1/AC-3: one provider's quota hold only gates Issues
    /// planned for that provider's members; the queue is held only when every
    /// pooled member tool is held.
    #[test]
    fn issue_7171_head_provider_hold_does_not_hold_other_tool_members() {
        let (_temp, _home, roster, mut prefs) = issue_7027_busy_plan();
        let host = crate::process::current_hostname();
        for (number, index) in [(41, 1), (42, 2)] {
            prefs
                .assign_queued_issue(
                    &host,
                    number,
                    &roster.members[index].agent_member_id,
                    AgentAssignmentDecider::Pm,
                )
                .unwrap();
        }
        let mut monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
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
            Some(IssueMonitorStallReason::QuotaHold)
        );
    }
}
