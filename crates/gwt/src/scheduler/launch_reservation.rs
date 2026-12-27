//! Durable reservations for explicit launch instructions (Issue #8950).
//!
//! The multi-agent-discussion-mode specification, FR-051 / FR-052: one
//! reservation opens at most one live Session, and a nominated instruction
//! starts that member or nobody. The ledger lives in the project prefs, so the
//! caller's admission, the GUI's launch claim and the owner's Session binding
//! are serialized by the same lock as the Agent roster.
//!
//! A reservation stores facts only. Whether its Session is still alive is read
//! from the roster and the Session record each time, because a restored Session
//! continues under the same reservation.

use super::*;
use crate::agent_names::AgentMemberAssignment;
use std::path::Path;

/// Settled reservations kept to answer late replays.
const SETTLED_RETENTION: usize = 256;
/// A claimed launch that never reached the roster within this window failed
/// between the GUI and the project owner.
const CLAIM_TTL_SECS: i64 = 600;
/// An additional launch nobody took within this window ends, so it neither
/// keeps its nominated member nor starts long after the PM asked for it.
const START_TTL_SECS: i64 = 600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchReservation {
    pub reservation_id: String,
    pub issue_number: u64,
    /// The only member this instruction may start, when the PM named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_member_id: Option<String>,
    /// Adds a Session next to a running one. Otherwise the queue launches it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alongside: bool,
    pub requested_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<LaunchReservationClaim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The member that opened the Session, nominated or not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_member_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

/// The one process allowed to materialize the reservation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchReservationClaim {
    pub host_id: String,
    pub host_pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_started_at: Option<u64>,
    pub claimed_at: String,
}

impl LaunchReservationClaim {
    fn is_in_progress(&self, now: &str) -> bool {
        let fresh = parse_rfc3339_utc(&self.claimed_at)
            .zip(parse_rfc3339_utc(now))
            .is_none_or(|(claimed, now)| (now - claimed).whole_seconds() < CLAIM_TTL_SECS);
        fresh
            && (self.host_id != crate::process::current_hostname()
                || (crate::process::is_host_process_alive(self.host_pid)
                    && self.host_started_at.is_none_or(|started| {
                        crate::process::host_process_start_time(self.host_pid)
                            .is_none_or(|current| current == started)
                    })))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchReservationStatus {
    /// Accepted; no process has started it yet.
    Requested,
    /// A process is opening the Session.
    Processing,
    Running,
    /// The Session is not running, but its window is kept for restore.
    Restorable,
    Ended,
    Failed,
}

impl LaunchReservationStatus {
    pub(crate) fn is_settled(self) -> bool {
        matches!(self, Self::Ended | Self::Failed)
    }
}

/// The caller's `issue.monitor.launch_now` instruction.
#[derive(Debug, Clone, Default)]
pub(crate) struct LaunchInstruction<'a> {
    pub issue_number: u64,
    pub reservation_id: Option<&'a str>,
    pub agent_member_id: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LaunchDecision {
    Existing(LaunchReservation, LaunchReservationStatus),
    New {
        alongside: bool,
    },
    Refused {
        reason: &'static str,
        detail: String,
    },
}

/// Physical facts read before the prefs lock. They only cover Sessions and
/// assignments seen then; anything newer counts as live.
#[derive(Debug, Default)]
pub(crate) struct LaunchReservationFacts {
    sessions: BTreeMap<String, LaunchReservationStatus>,
    idle_assignments: Vec<AgentMemberAssignment>,
}

impl LaunchReservationFacts {
    pub(crate) fn observe(
        root: &Path,
        sessions_dir: &Path,
        prefs: &SchedulerPrefs,
        instruction: &LaunchInstruction<'_>,
    ) -> Self {
        let mut facts = Self::default();
        for reservation in &prefs.launch_reservations {
            if reservation.issue_number != instruction.issue_number
                && Some(reservation.reservation_id.as_str()) != instruction.reservation_id
            {
                continue;
            }
            let Some(session_id) = &reservation.session_id else {
                continue;
            };
            let assignment = prefs
                .assignments()
                .map(|(_, assignment)| assignment)
                .find(|assignment| assignment.session_id.as_ref() == Some(session_id));
            let status = if assignment.is_some_and(|assignment| {
                crate::agent_names::assignment_is_busy(root, assignment, sessions_dir)
            }) {
                LaunchReservationStatus::Running
            } else if assignment.is_some_and(|assignment| {
                crate::agent_names::assignment_awaits_restore(assignment, sessions_dir)
            }) || gwt_agent::Session::load(
                &sessions_dir.join(format!("{session_id}.toml")),
            )
            .is_ok_and(|session| session.restore_window_on_startup)
            {
                LaunchReservationStatus::Restorable
            } else {
                LaunchReservationStatus::Ended
            };
            facts.sessions.insert(session_id.clone(), status);
        }
        for (member, assignment) in prefs.assignments() {
            if (Some(member) == instruction.agent_member_id
                || assignment.issue_number == Some(instruction.issue_number))
                && !crate::agent_names::assignment_is_busy(root, assignment, sessions_dir)
                // A seat that waits for its restore takes no other Issue.
                && (assignment.issue_number == Some(instruction.issue_number)
                    || !crate::agent_names::assignment_awaits_restore(assignment, sessions_dir))
            {
                facts.idle_assignments.push(assignment.clone());
            }
        }
        facts
    }
}

impl SchedulerPrefs {
    fn assignments(&self) -> impl Iterator<Item = (&str, &AgentMemberAssignment)> {
        self.agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .filter_map(|member| {
                Some((member.agent_member_id.as_str(), member.assignment.as_ref()?))
            })
    }

    pub(crate) fn launch_reservation_status(
        &self,
        reservation: &LaunchReservation,
        facts: &LaunchReservationFacts,
        now: &str,
    ) -> LaunchReservationStatus {
        if let Some(session_id) = &reservation.session_id {
            return facts
                .sessions
                .get(session_id)
                .copied()
                .unwrap_or(LaunchReservationStatus::Running);
        }
        if reservation.failure.is_some() {
            return LaunchReservationStatus::Failed;
        }
        let Some(claim) = &reservation.claim else {
            return if reservation.has_lapsed(now) {
                LaunchReservationStatus::Failed
            } else {
                LaunchReservationStatus::Requested
            };
        };
        let reserved = self.assignments().any(|(_, assignment)| {
            assignment.delivery_id.as_ref() == Some(&reservation.reservation_id)
        });
        if reserved || claim.is_in_progress(now) {
            LaunchReservationStatus::Processing
        } else {
            LaunchReservationStatus::Failed
        }
    }

    /// Decide one instruction without changing anything.
    pub(crate) fn decide_launch(
        &self,
        instruction: &LaunchInstruction<'_>,
        observed_running: bool,
        facts: &LaunchReservationFacts,
        now: &str,
    ) -> LaunchDecision {
        let status = |reservation: &LaunchReservation| {
            self.launch_reservation_status(reservation, facts, now)
        };
        if let Some(id) = instruction.reservation_id {
            if let Some(known) = self
                .launch_reservations
                .iter()
                .find(|reservation| reservation.reservation_id == id)
            {
                let same_member = instruction.agent_member_id.is_none()
                    || known.agent_member_id.as_deref() == instruction.agent_member_id;
                if known.issue_number != instruction.issue_number || !same_member {
                    return LaunchDecision::Refused {
                        reason: "reservation_mismatch",
                        detail: format!(
                            "reservation {id} belongs to Issue #{} and member {}; pass a new reservation_id",
                            known.issue_number,
                            known.agent_member_id.as_deref().unwrap_or("(any)"),
                        ),
                    };
                }
                return LaunchDecision::Existing(known.clone(), status(known));
            }
        } else if let Some((known, status)) = self
            .launch_reservations
            .iter()
            .rev()
            .filter(|reservation| {
                reservation.issue_number == instruction.issue_number
                    && reservation.agent_member_id.as_deref() == instruction.agent_member_id
            })
            .map(|reservation| (reservation, status(reservation)))
            .find(|(_, status)| !status.is_settled())
        {
            // The same instruction without an id cannot be told from a replay
            // while its launch is open, so it never adds another Session.
            return LaunchDecision::Existing(known.clone(), status);
        }
        let running = self.issue_is_running(instruction.issue_number, observed_running, facts);
        if let Some(member) = instruction.agent_member_id {
            if !running {
                return LaunchDecision::Refused {
                    reason: "issue_not_running",
                    detail: format!(
                        "Issue #{} is not running; queue it with issue.monitor.queue.push",
                        instruction.issue_number
                    ),
                };
            }
            if let Some(detail) = self.nominee_unavailable(instruction.issue_number, member, facts)
            {
                return LaunchDecision::Refused {
                    reason: "nominated_member_unavailable",
                    detail,
                };
            }
        }
        LaunchDecision::New { alongside: running }
    }

    fn issue_is_running(
        &self,
        issue_number: u64,
        observed_running: bool,
        facts: &LaunchReservationFacts,
    ) -> bool {
        observed_running
            || self.assignments().any(|(_, assignment)| {
                assignment.issue_number == Some(issue_number)
                    && self.owns_assignment(assignment)
                    && assignment.role == crate::agent_names::AgentAssignmentRole::Implementation
                    && assignment.session_id.is_some()
                    && !facts.idle_assignments.contains(assignment)
            })
    }

    /// End the queue instructions of a running Issue that no queue launch
    /// answered. A launch by hand carries no delivery and binds none of them,
    /// so they would answer every later instruction without adding anybody. An
    /// open delivery is that queue launch and still binds its instruction.
    pub(crate) fn end_overtaken_queue_launches(
        &mut self,
        issue_number: u64,
        observed_running: bool,
        facts: &LaunchReservationFacts,
    ) {
        if !self.issue_is_running(issue_number, observed_running, facts)
            || self
                .pending_launch_deliveries
                .iter()
                .any(|delivery| delivery.issue_number == issue_number)
            || self.assignments().any(|(_, assignment)| {
                assignment.issue_number == Some(issue_number)
                    && assignment.session_id.is_none()
                    && assignment.delivery_id.is_some()
            })
        {
            return;
        }
        for reservation in self.launch_reservations.iter_mut().filter(|reservation| {
            reservation.issue_number == issue_number
                && !reservation.alongside
                && reservation.is_unclaimed()
        }) {
            reservation.failure = Some(format!(
                "another launch already started Issue #{issue_number}; \
                 pass a new reservation_id to add a member"
            ));
        }
    }

    /// An additional launch that an incident kept waiting until nobody could
    /// take it any more says so. Sending it again would only end the same way.
    pub(crate) fn name_incident_of_lapsed_launches(&mut self, issue_number: u64, now: &str) {
        let Some(what) = self
            .incidents
            .open
            .as_ref()
            .filter(|incident| incident.holds(issue_number))
            // It holds no task that had started, so the cause is another one.
            .filter(|_| {
                !self
                    .autonomous_records
                    .iter()
                    .any(|record| record.issue_number == issue_number && record.had_started)
            })
            .map(|incident| incident.what.clone())
        else {
            return;
        };
        for reservation in self.launch_reservations.iter_mut().filter(|reservation| {
            reservation.issue_number == issue_number && reservation.has_lapsed(now)
        }) {
            reservation.failure = Some(format!(
                "an open incident kept this launch waiting for 10 minutes: {what} \
                 Send it again after scheduler.incident.close"
            ));
        }
    }

    fn owns_assignment(&self, assignment: &AgentMemberAssignment) -> bool {
        assignment.project_key.as_deref().is_none_or(|key| {
            self.agent_registry_project_key
                .as_deref()
                .is_none_or(|own| own == key)
        })
    }

    /// Why the named member cannot start now. Nobody replaces it (FR-051).
    fn nominee_unavailable(
        &self,
        issue_number: u64,
        member_id: &str,
        facts: &LaunchReservationFacts,
    ) -> Option<String> {
        let Some(member) = self
            .agent_roster
            .iter()
            .flat_map(|roster| &roster.members)
            .find(|member| member.agent_member_id == member_id)
        else {
            return Some(format!("member {member_id} is not registered"));
        };
        if !member.implementation_eligible() {
            return Some(format!(
                "member {member_id} does not take implementation work"
            ));
        }
        if let Some(assignment) = member
            .assignment
            .as_ref()
            .filter(|assignment| !facts.idle_assignments.contains(assignment))
        {
            return Some(match assignment.issue_number {
                Some(number) => format!("member {member_id} is working on Issue #{number}"),
                None => format!("member {member_id} is in use"),
            });
        }
        if self
            .pending_launch_deliveries
            .iter()
            .any(|delivery| delivery.agent_member_id.as_deref() == Some(member_id))
            || self.member_nominated_elsewhere(member_id, None)
        {
            return Some(format!("member {member_id} is already starting other work"));
        }
        if let Some(reason) = self.agent_switch_admission_exclusion_except(
            Some(issue_number),
            member_id,
            false,
            &crate::process::current_hostname(),
            None,
        ) {
            return Some(reason);
        }
        self.member_launch_candidate(member_id, Some(issue_number))
            .is_none()
            .then(|| format!("member {member_id} has no usable launch profile"))
    }

    pub(crate) fn record_launch_reservation(
        &mut self,
        instruction: &LaunchInstruction<'_>,
        alongside: bool,
        now: &str,
    ) -> LaunchReservation {
        let assigned = self
            .assignments()
            .filter_map(|(_, assignment)| assignment.session_id.clone())
            .collect();
        record_launch_reservation(
            &mut self.launch_reservations,
            &assigned,
            instruction,
            alongside,
            now,
        )
    }

    /// The member an explicit additional launch of this Issue must start:
    /// `Some(None)` leaves the choice open, `None` means nothing is waiting.
    /// `reservation_id` is absent in the request of a host that predates it.
    pub fn next_alongside_nominee(
        &self,
        issue_number: u64,
        reservation_id: Option<&str>,
    ) -> Option<Option<&str>> {
        let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
        self.launch_reservations
            .iter()
            .find(|reservation| reservation.awaits(issue_number, reservation_id, &now))
            .map(|reservation| reservation.agent_member_id.as_deref())
    }

    /// Bind the Session an assignment just opened. An explicit additional
    /// launch names its reservation as the assignment's delivery; a queue
    /// delivery satisfies the un-nominated instruction that asked for it; a
    /// restored Session continues its predecessor's reservation.
    pub(crate) fn bind_launch_reservation(
        &mut self,
        member_id: &str,
        assignment: &AgentMemberAssignment,
        restored_from: Option<&str>,
    ) {
        let Some(session_id) = &assignment.session_id else {
            return;
        };
        let explicit = self.launch_reservations.iter().any(|reservation| {
            Some(&reservation.reservation_id) == assignment.delivery_id.as_ref()
        });
        for reservation in &mut self.launch_reservations {
            let restored =
                restored_from.is_some() && reservation.session_id.as_deref() == restored_from;
            let opened = if explicit {
                Some(&reservation.reservation_id) == assignment.delivery_id.as_ref()
            } else {
                assignment.delivery_id.is_some()
                    && Some(reservation.issue_number) == assignment.issue_number
                    && reservation.agent_member_id.is_none()
                    && reservation.is_unclaimed()
            };
            if restored || opened {
                reservation.session_id = Some(session_id.clone());
                reservation.opened_member_id = Some(member_id.to_string());
                reservation.failure = None;
            }
        }
    }

    /// The launch returned its member before any Session was bound.
    pub(crate) fn fail_released_launch_reservation(&mut self, assignment: &AgentMemberAssignment) {
        if assignment.session_id.is_some() {
            return;
        }
        if let Some(id) = &assignment.delivery_id {
            self.fail_launch_reservation(id, "the launch failed before its Session opened");
        }
    }

    /// Another member took over the Issue while this seat waited for its
    /// restore, so its instruction no longer stands for a Session.
    pub(crate) fn end_overtaken_launch_reservation(&mut self, seat: &AgentMemberAssignment) {
        for reservation in self.launch_reservations.iter_mut().filter(|reservation| {
            reservation.session_id.is_some() && reservation.session_id == seat.session_id
        }) {
            reservation.session_id = None;
            reservation.failure = Some(format!(
                "another member took over Issue #{} while this seat waited for its restore",
                reservation.issue_number
            ));
        }
    }

    fn fail_launch_reservation(&mut self, id: &str, reason: &str) {
        if let Some(reservation) = self.launch_reservations.iter_mut().find(|reservation| {
            reservation.reservation_id == id
                && reservation.session_id.is_none()
                && reservation.failure.is_none()
        }) {
            reservation.failure = Some(reason.to_string());
        }
    }

    /// A pending nominated launch keeps its member out of other work.
    pub(crate) fn member_nominated_elsewhere(
        &self,
        member_id: &str,
        reservation_id: Option<&str>,
    ) -> bool {
        nominated_member_is_pending(&self.launch_reservations, member_id, reservation_id)
    }

    pub(crate) fn is_alongside_reservation(&self, id: &str) -> bool {
        self.launch_reservations
            .iter()
            .any(|reservation| reservation.reservation_id == id && reservation.alongside)
    }
}

impl LaunchReservation {
    fn is_unclaimed(&self) -> bool {
        self.claim.is_none() && self.session_id.is_none() && self.failure.is_none()
    }

    fn awaits_alongside_claim(&self, now: &str) -> bool {
        self.alongside && self.is_unclaimed() && !self.has_lapsed(now)
    }

    /// Whether this is the waiting additional launch a request names.
    fn awaits(&self, issue_number: u64, reservation_id: Option<&str>, now: &str) -> bool {
        self.issue_number == issue_number
            && reservation_id.is_none_or(|id| self.reservation_id == id)
            && self.awaits_alongside_claim(now)
    }

    /// Nobody took this additional launch in time. A queue instruction waits
    /// with its queue entry instead and never lapses by itself.
    fn has_lapsed(&self, now: &str) -> bool {
        self.alongside
            && self.is_unclaimed()
            && parse_rfc3339_utc(&self.requested_at)
                .zip(parse_rfc3339_utc(now))
                .is_some_and(|(requested, now)| (now - requested).whole_seconds() >= START_TTL_SECS)
    }

    /// Why a reservation whose status is `Failed` opened no Session.
    pub(crate) fn failure_reason(&self) -> &str {
        match (&self.failure, &self.claim) {
            (Some(failure), _) => failure,
            (None, Some(_)) => "the launch host stopped before the Session opened",
            (None, None) => "nothing started this launch within 10 minutes; send it again",
        }
    }
}

fn record_launch_reservation(
    reservations: &mut Vec<LaunchReservation>,
    assigned_sessions: &BTreeSet<String>,
    instruction: &LaunchInstruction<'_>,
    alongside: bool,
    now: &str,
) -> LaunchReservation {
    let reservation = LaunchReservation {
        reservation_id: instruction
            .reservation_id
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_string),
        issue_number: instruction.issue_number,
        agent_member_id: instruction.agent_member_id.map(str::to_string),
        alongside,
        requested_at: now.to_string(),
        claim: None,
        session_id: None,
        opened_member_id: None,
        failure: None,
    };
    let is_settled = |entry: &LaunchReservation| {
        entry.failure.is_some()
            || entry.has_lapsed(now)
            || entry
                .session_id
                .as_ref()
                .is_some_and(|session| !assigned_sessions.contains(session))
    };
    while reservations
        .iter()
        .filter(|entry| is_settled(entry))
        .count()
        >= SETTLED_RETENTION
    {
        let oldest = reservations
            .iter()
            .position(is_settled)
            .expect("counted settled reservation");
        reservations.remove(oldest);
    }
    reservations.push(reservation.clone());
    reservation
}

fn nominated_member_is_pending(
    reservations: &[LaunchReservation],
    member_id: &str,
    except: Option<&str>,
) -> bool {
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    reservations.iter().any(|reservation| {
        reservation.agent_member_id.as_deref() == Some(member_id)
            && Some(reservation.reservation_id.as_str()) != except
            && reservation.session_id.is_none()
            && reservation.failure.is_none()
            && !reservation.has_lapsed(&now)
            && reservation
                .claim
                .as_ref()
                .is_none_or(|claim| claim.is_in_progress(&now))
    })
}

impl SchedulerState {
    /// Handle a launch_now control. The caller recorded its reservation before
    /// sending the control, so an Issue already in the ledger only needs its
    /// waiting launch offered again. A control without one is a pre-ledger
    /// caller's instruction.
    pub(crate) fn request_explicit_issue_launch(&mut self, number: u64, now: &str) {
        self.offered_launch_reservations.retain(|id| {
            !self
                .launch_reservations
                .iter()
                .any(|entry| entry.issue_number == number && &entry.reservation_id == id)
        });
        let known = self
            .launch_reservations
            .iter()
            .any(|reservation| reservation.issue_number == number);
        if !known && self.has_monitor_pane_for_issue(number) {
            let instruction = LaunchInstruction {
                issue_number: number,
                ..Default::default()
            };
            record_launch_reservation(
                &mut self.launch_reservations,
                &BTreeSet::new(),
                &instruction,
                true,
                now,
            );
        }
    }

    /// Offer each waiting additional launch to the GUI once per process and
    /// instruction. The durable claim, not this offer, admits the launch.
    pub(super) fn offer_launch_reservations(&mut self, now: &str) {
        if !self.config.enabled
            || !self.gui_connected
            || self.launch_auth_required
            || self.launch_admission_is_held_at(now)
        {
            return;
        }
        let waiting = self
            .launch_reservations
            .iter()
            .filter(|reservation| {
                reservation.awaits_alongside_claim(now)
                    && !self
                        .offered_launch_reservations
                        .contains(&reservation.reservation_id)
            })
            .map(|reservation| {
                (
                    reservation.reservation_id.clone(),
                    reservation.issue_number,
                    reservation.agent_member_id.is_some(),
                )
            })
            .collect::<Vec<_>>();
        for (id, number, nominated) in waiting {
            // Without a running pane an un-nominated instruction is ordinary
            // queue work. A nominated one may only start its own member.
            if !(nominated || self.has_monitor_pane_for_issue(number))
                || self.pending_launch_delivery_id(number).is_some()
                || self
                    .pending_launches
                    .iter()
                    .any(|launch| launch.issue_number == number && launch.reservation_id.is_none())
                || self.launch_source_exclusion(number).is_some()
                || self.incident_holding(number).is_some()
                || self.launch_dependency_exclusion(number).is_some()
            {
                continue;
            }
            let kind = self
                .inbox_item(number)
                .map_or(LinkedIssueKind::Issue, |item| {
                    scheduler_linked_issue_kind(&item.issue)
                });
            self.pending_launches.push_back(SchedulerLaunchRequest {
                issue_number: number,
                branch_name: knowledge_launch_target_branch_name(kind, number),
                linked_issue_kind: kind,
                delivery_id: None,
                launch_session_strategy: SchedulerLaunchSessionStrategy::ExplicitAlongside,
                reservation_id: Some(id.clone()),
            });
            self.offered_launch_reservations.insert(id);
        }
    }

    /// The queue must not start someone else on an Issue whose nominated
    /// member is starting or still works on it.
    pub(super) fn nominated_launch_holds_issue(&self, number: u64) -> bool {
        self.launch_reservations.iter().any(|reservation| {
            reservation.issue_number == number
                && reservation
                    .agent_member_id
                    .as_deref()
                    .is_some_and(|member| {
                        nominated_member_is_pending(std::slice::from_ref(reservation), member, None)
                            || reservation.session_id.is_some()
                                && self
                                    .agent_roster
                                    .iter()
                                    .flat_map(|roster| &roster.members)
                                    .filter_map(|member| member.assignment.as_ref())
                                    .any(|assignment| {
                                        assignment.session_id == reservation.session_id
                                    })
                    })
        })
    }

    pub(super) fn member_nominated_for_other_issue(&self, member_id: &str, number: u64) -> bool {
        self.launch_reservations.iter().any(|reservation| {
            reservation.issue_number != number
                && nominated_member_is_pending(std::slice::from_ref(reservation), member_id, None)
        })
    }
}

/// Take the right to open the waiting additional Session a request names with
/// the selected member. `None` means every reservation was already taken, so
/// the caller must not launch.
pub fn claim_alongside_launch(
    root: &Path,
    issue_number: u64,
    reservation_id: Option<&str>,
    selected_member_id: Option<&str>,
) -> Result<Option<String>, String> {
    let path = scheduler_prefs_path_for_repo_path(root);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    try_mutate_scheduler_prefs(&path, |prefs| {
        let Some(reservation) = prefs.launch_reservations.iter_mut().find(|reservation| {
            reservation.awaits(issue_number, reservation_id, &now)
                && (reservation.agent_member_id.is_none()
                    || reservation.agent_member_id.as_deref() == selected_member_id)
        }) else {
            return Ok(None);
        };
        let pid = std::process::id();
        reservation.claim = Some(LaunchReservationClaim {
            host_id: crate::process::current_hostname(),
            host_pid: pid,
            host_started_at: crate::process::host_process_start_time(pid),
            claimed_at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        });
        Ok(Some(reservation.reservation_id.clone()))
    })
    .map(|(_, claimed)| claimed)
    .map_err(|error| error.to_string())
}

/// Keep why a claimed launch did not open, so a replay answers with it.
pub fn fail_launch_reservation(root: &Path, id: &str, reason: &str) -> Result<(), String> {
    let path = scheduler_prefs_path_for_repo_path(root);
    try_mutate_scheduler_prefs(&path, |prefs| {
        prefs.fail_launch_reservation(id, reason);
        Ok(())
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// Preparation failed before anything was claimed: settle the reservation it
/// was preparing instead of leaving it to retry with another member.
pub fn fail_waiting_alongside_launch(
    root: &Path,
    issue_number: u64,
    reservation_id: Option<&str>,
    reason: &str,
) -> Result<(), String> {
    let path = scheduler_prefs_path_for_repo_path(root);
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339();
    try_mutate_scheduler_prefs(&path, |prefs| {
        if let Some(reservation) = prefs
            .launch_reservations
            .iter_mut()
            .find(|reservation| reservation.awaits(issue_number, reservation_id, &now))
        {
            reservation.failure = Some(reason.to_string());
        }
        Ok(())
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}
