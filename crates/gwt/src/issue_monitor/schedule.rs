//! Persistent member plans over the canonical terminal queue (Issue #4777).
pub(super) mod history;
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentIssueSchedule {
    pub revision: u64,
    pub reservations: Vec<AgentIssueReservation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentScheduleAction {
    Read,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentScheduleSnapshot {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_key: String,
    pub roster_revision: u64,
    pub queue_revision: String,
    pub schedule_revision: u64,
    pub members: Vec<AgentMemberSchedule>,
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
        let before = self.reservations.len();
        self.reservations
            .retain(|entry| entry.host_id != host || entry.issue_number != number);
        if before != self.reservations.len() {
            self.advance()?;
        }
        Ok(())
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
                }
            })
            .collect();
        Ok(AgentScheduleSnapshot {
            project_key: String::new(),
            roster_revision: roster.revision,
            queue_revision: self.agent_schedule_queue_revision(),
            schedule_revision: self.agent_issue_schedule.revision,
            members,
        })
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

/// Build preferences only; reservations never acquire claims or authorize launches.
/// Returns the idle local members that could not be planned, with reasons.
fn reconcile_with_health(
    prefs: &mut IssueMonitorPrefs,
    specs: &BTreeMap<u64, u64>,
    historical: &BTreeMap<u64, String>,
    host: &str,
    runner_health: &BTreeMap<String, String>,
) -> io::Result<BTreeMap<String, String>> {
    reconcile_with_history(prefs, host, runner_health, |_| HistoryBatch {
        data: (specs.clone(), historical.clone()),
        ..Default::default()
    })
}

type ScheduleHistory = (BTreeMap<u64, u64>, BTreeMap<u64, String>);

#[derive(Default, Clone, PartialEq)]
struct HistoryBatch {
    data: ScheduleHistory,
    pending: BTreeSet<u64>,
}

fn reconcile_with_history(
    prefs: &mut IssueMonitorPrefs,
    host: &str,
    runner_health: &BTreeMap<String, String>,
    history: impl FnOnce(&[u64]) -> HistoryBatch,
) -> io::Result<BTreeMap<String, String>> {
    let Some(roster) = prefs.agent_roster.as_ref() else {
        return Ok(BTreeMap::new());
    };
    prefs
        .agent_issue_schedule
        .validate()
        .map_err(io::Error::other)?;
    let queue = prefs
        .terminal_queues
        .get(host)
        .map(|queue| {
            prefs
                .urgent_queue
                .projection(queue, &prefs.priority_order, prefs.priority_launch_now)
                .entries
        })
        .unwrap_or_default();
    let pool = prefs.launch_profile_pool();
    let bound = prefs.environment_tools().is_none()
        && pool
            .first()
            .is_some_and(|profile| profile.agent_member_id.is_some());
    let store = crate::execution_environments::load().ok();
    let mut ineligible = BTreeMap::new();
    let mut members = Vec::new();
    for member in roster.members.iter().filter(|member| {
        member.implementation_eligible()
            && member.assignment.as_ref().is_none_or(|assignment| {
                assignment.host_id.is_empty() || assignment.host_id == host
            })
    }) {
        match runner_health
            .get(&member.agent_member_id)
            .cloned()
            .or_else(|| {
                (bound
                    && store.as_ref().is_none_or(|store| {
                        store.agent_priority_ids(&member.agent_member_id).is_none()
                    }))
                .then(|| automatic_member_ineligibility(&pool, member))
                .flatten()
            }) {
            Some(reason) if member.assignment.is_none() => {
                ineligible.insert(member.agent_member_id.clone(), reason);
            }
            Some(_) => {}
            None => members.push(member),
        }
    }
    let before = prefs.agent_issue_schedule.reservations.clone();
    let mut reservations = before
        .iter()
        .filter(|entry| {
            (entry.host_id != host
                && prefs
                    .terminal_queues
                    .get(&entry.host_id)
                    .is_some_and(|queue| {
                        queue
                            .entries
                            .iter()
                            .any(|queued| queued.number == entry.issue_number)
                    }))
                || (entry.host_id == host
                    && queue
                        .iter()
                        .any(|queued| queued.number == entry.issue_number)
                    && !prefs.scheduled_issue_in_flight(entry.issue_number)
                    && (prefs.scheduled_issue_has_pending_claim(entry.issue_number)
                        || entry.reason == AgentScheduleReason::AssignedByYou
                        || prefs.agent_switch_intents.values().any(|intent| {
                            intent.has_admission_pin()
                                && intent.request.target_issue_number == Some(entry.issue_number)
                                && intent.request.member_id == entry.agent_member_id
                                && intent.source.assignment.host_id == host
                        })
                        || members
                            .iter()
                            .any(|member| member.agent_member_id == entry.agent_member_id)))
        })
        .cloned()
        .collect::<Vec<_>>();
    // Resolve history only for automatic assignments that survived the same
    // reservation, claim and switch checks used to build this plan.
    let mut unassigned = Vec::new();
    for entry in queue {
        if prefs.scheduled_issue_in_flight(entry.number)
            || prefs.scheduled_issue_has_pending_claim(entry.number)
            || reservations.iter().any(|r| r.issue_number == entry.number)
        {
            continue;
        }
        let pin = prefs.agent_switch_intents.values().find(|intent| {
            intent.has_admission_pin()
                && intent.request.target_issue_number == Some(entry.number)
                && intent.source.assignment.host_id == host
        });
        unassigned.push((entry.number, pin));
    }
    let needed = unassigned
        .iter()
        .filter_map(|(number, pin)| pin.is_none().then_some(*number))
        .collect::<Vec<_>>();
    let HistoryBatch {
        data: (specs, historical),
        pending,
    } = if needed.is_empty() {
        HistoryBatch::default()
    } else {
        history(&needed)
    };
    let mut deferred = false;
    for (number, pin) in unassigned {
        if let Some(pin) = pin {
            reservations.push(AgentIssueReservation {
                host_id: host.into(),
                agent_member_id: pin.request.member_id.clone(),
                issue_number: number,
                reason: AgentScheduleReason::QueueOrder,
            });
            continue;
        }
        deferred |= pending.contains(&number);
        if deferred {
            continue;
        }
        let spec = specs.get(&number);
        let preferred = spec.and_then(|spec| historical.get(spec));
        let same_spec = members
            .iter()
            .copied()
            .find(|member| {
                member.assignment.is_none()
                    && spec.is_some()
                    && preferred.is_some_and(|id| id == &member.agent_member_id)
            })
            .or_else(|| {
                // A busy previous owner does not make an older participant the successor.
                if preferred.is_some() {
                    return None;
                }
                members.iter().copied().find(|member| {
                    member.assignment.is_none()
                        && spec.is_some()
                        && member.last_spec_number.as_ref() == spec
                        && member.last_owner_project_key.as_deref().is_none_or(|key| {
                            prefs.agent_registry_project_key.as_deref() == Some(key)
                        })
                })
            });
        let load = |member: &AgentMember| {
            reservations
                .iter()
                .filter(|entry| entry.agent_member_id == member.agent_member_id)
                .count()
        };
        let minimum = members.iter().map(|member| load(member)).min().unwrap_or(0);
        let same_spec = same_spec.filter(|member| load(member) == minimum);
        let member = same_spec.or_else(|| {
            members
                .iter()
                .copied()
                .min_by_key(|member| (load(member), member.assignment.is_some()))
        });
        if let Some(member) = member {
            // Transfers compare the load *after* every initial assignment.
            // Never persist a provisional busy owner or an early transfer.
            if !pending.is_empty()
                && (member.assignment.is_some()
                    || prefs
                        .agent_switch_admission_exclusion(
                            Some(number),
                            &member.agent_member_id,
                            false,
                            host,
                        )
                        .is_some())
            {
                deferred = true;
                continue;
            }
            reservations.push(AgentIssueReservation {
                host_id: host.into(),
                agent_member_id: member.agent_member_id.clone(),
                issue_number: number,
                reason: if same_spec.is_some() {
                    AgentScheduleReason::SameSpecContinuation
                } else {
                    AgentScheduleReason::QueueOrder
                },
            });
        }
    }
    // Automatic plans are preferences until claiming starts. A busy member
    // must not strand them while another member can admit the work now.
    let switch_exclusion = |number, member: &str| {
        prefs.agent_switch_admission_exclusion(Some(number), member, false, host)
    };
    for index in 0..reservations.len() {
        if !pending.is_empty() {
            break;
        }
        let entry = &reservations[index];
        if entry.host_id != host
            || entry.reason == AgentScheduleReason::AssignedByYou
            || prefs.scheduled_issue_has_pending_claim(entry.issue_number)
            || prefs.agent_switch_intents.values().any(|intent| {
                intent.request.target_issue_number == Some(entry.issue_number)
                    && intent.request.member_id == entry.agent_member_id
                    && intent.source.assignment.host_id == host
                    && !matches!(
                        intent.stage,
                        AgentSwitchStage::Completed
                            | AgentSwitchStage::Cancelled
                            | AgentSwitchStage::Failed
                    )
            })
            || !members.iter().any(|member| {
                member.agent_member_id == entry.agent_member_id
                    && (member.assignment.is_some()
                        || switch_exclusion(entry.issue_number, &member.agent_member_id).is_some())
            })
        {
            continue;
        }
        let idle = members
            .iter()
            .copied()
            .filter(|member| {
                member.assignment.is_none()
                    && switch_exclusion(entry.issue_number, &member.agent_member_id).is_none()
                    && !prefs.pending_launch_deliveries.iter().any(|delivery| {
                        delivery.agent_member_id.as_deref() == Some(&member.agent_member_id)
                    })
                    && !reservations.iter().any(|reservation| {
                        reservation.agent_member_id == member.agent_member_id
                            && prefs.scheduled_issue_has_pending_claim(reservation.issue_number)
                    })
            })
            .min_by_key(|member| {
                reservations
                    .iter()
                    .filter(|entry| entry.agent_member_id == member.agent_member_id)
                    .count()
            });
        if let Some(member) = idle {
            reservations[index]
                .agent_member_id
                .clone_from(&member.agent_member_id);
            reservations[index].reason = AgentScheduleReason::QueueOrder;
        }
    }
    // Preserve the canonical queue order within each member's plan.
    let local_order: Vec<_> = prefs
        .terminal_queues
        .get(host)
        .map(|queue| {
            prefs
                .urgent_queue
                .projection(queue, &prefs.priority_order, prefs.priority_launch_now)
                .entries
                .into_iter()
                .map(|entry| entry.number)
                .collect()
        })
        .unwrap_or_default();
    reservations.sort_by_key(|entry| {
        (
            entry.host_id.clone(),
            if entry.host_id == host {
                local_order
                    .iter()
                    .position(|number| *number == entry.issue_number)
                    .unwrap_or(usize::MAX)
            } else {
                before
                    .iter()
                    .position(|old| old == entry)
                    .unwrap_or(usize::MAX)
            },
        )
    });
    if reservations != before {
        prefs.agent_issue_schedule.reservations = reservations;
        prefs.agent_issue_schedule.advance()?;
    }
    Ok(ineligible)
}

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

fn member_runner_health(
    prefs: &IssueMonitorPrefs,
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
        // delivery authority; only future local automatic work is inspected.
        if !member.implementation_eligible() || member.assignment.is_some() {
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
    if matches!(action, AgentScheduleAction::Read) {
        crate::agent_names::read_project_roster(root, sessions_dir)?;
    }
    let host = crate::process::current_hostname();
    let (specs, historical, runner_health) = if matches!(action, AgentScheduleAction::Read) {
        let observed = load_issue_monitor_prefs(&path).map_err(|error| error.to_string())?;
        let numbers = observed
            .terminal_queues
            .values()
            .flat_map(|queue| queue.entries.iter().map(|e| e.number))
            .collect::<Vec<_>>();
        let (specs, historical) = context(root, &numbers, sessions_dir);
        (specs, historical, member_runner_health(&observed, probe))
    } else {
        (BTreeMap::new(), BTreeMap::new(), BTreeMap::new())
    };
    let (saved, _) = crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
        if let AgentScheduleAction::Reassign {issue_number, source_member_id, target_member_id, expected_roster_revision, expected_queue_revision, expected_schedule_revision} = &action {
            let snapshot = prefs.agent_schedule_snapshot(&host)?;
            if snapshot.roster_revision != *expected_roster_revision || snapshot.queue_revision != *expected_queue_revision || snapshot.schedule_revision != *expected_schedule_revision {
                return Err(io::Error::other(format!("Agent schedule changed: expected roster={expected_roster_revision}, queue={expected_queue_revision}, schedule={expected_schedule_revision}; current roster={}, queue={}, schedule={}; read issue.monitor.schedule.read and retry",snapshot.roster_revision,snapshot.queue_revision,snapshot.schedule_revision)));
            }
            if prefs.agent_switch_intents.values().any(|intent| intent.has_admission_pin() && intent.request.target_issue_number == Some(*issue_number)) {
                return Err(io::Error::other("Switch target is pinned to its selected member; wait for the switch or resume its saved source work"));
            }
            if prefs.scheduled_issue_in_flight(*issue_number) || prefs.scheduled_issue_has_pending_claim(*issue_number) {return Err(io::Error::other("Issue already claiming, launching or running; read issue.monitor.schedule.read and retry"));}
            let target = prefs.agent_roster.as_ref().and_then(|roster| roster.members.iter().find(|member| member.agent_member_id == *target_member_id)).ok_or_else(|| io::Error::other("Target Agent member is absent; read issue.monitor.schedule.read and retry"))?;
            if !target.implementation_eligible() || target.assignment.as_ref().is_some_and(|assignment| !assignment.host_id.is_empty() && assignment.host_id != host) {
                return Err(io::Error::other("Target Agent must be eligible for implementation and belong to this host; read issue.monitor.schedule.read and choose a local member"));
            }
            let override_set = crate::execution_environments::load().is_ok_and(|store| store.agent_priority_ids(target_member_id).is_some());
            let tool_exclusion = if source_member_id != target_member_id && prefs.environment_tools().is_none() && !override_set {
                selected_member_tool_exclusion(&prefs.launch_profile_pool(), Some(target), target_member_id)
            } else {
                None
            };
            let queued = prefs.terminal_queues.get(&host).is_some_and(|queue| queue.entries.iter().any(|entry| entry.number == *issue_number));
            let reservation = prefs.agent_issue_schedule.reservations.iter_mut().find(|entry| entry.issue_number == *issue_number && entry.host_id == host && entry.agent_member_id == *source_member_id).filter(|_| queued).ok_or_else(|| io::Error::other("Expected source member does not own this queued Issue on this host; read issue.monitor.schedule.read and retry"))?;
            if source_member_id != target_member_id {
                if let Some(reason) = tool_exclusion {
                    return Err(io::Error::other(format!("Target Agent {target_member_id}: {reason}; read issue.monitor.schedule.read and choose a matching selected member")));
                }
                reservation.agent_member_id.clone_from(target_member_id);
                reservation.reason = AgentScheduleReason::AssignedByYou;
                prefs.agent_issue_schedule.advance()?;
            }
        } else {
            reconcile_with_health(prefs, &specs, &historical, &host, &runner_health)?;
        }
        Ok(())
    }).map_err(|error| error.to_string())?;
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
    Ok(canonical)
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
        let runner_health = member_runner_health(&prefs, probe);
        self.agent_history_source = None;
        let reader = history::lookup(root);
        let mut requested = false;
        self.agent_schedule_ineligible =
            reconcile_with_history(&mut prefs, &host, &runner_health, |needed| {
                requested = true;
                if let Some(reader) = &reader {
                    let (batch, revision) = reader.request(needed);
                    self.agent_history_source = revision.map(|r| (root.to_path_buf(), r));
                    batch
                } else {
                    // GUI-only synchronization has no resident daemon reader.
                    HistoryBatch {
                        data: context(root, needed, &sessions),
                        ..Default::default()
                    }
                }
            })?;
        if !requested {
            if let Some(reader) = reader {
                reader.idle();
            }
        }
        self.agent_issue_schedule = prefs.agent_issue_schedule;
        Ok(())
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

    pub(crate) fn schedule_history_publication(&self) -> Option<history::Publication> {
        self.agent_history_source
            .as_ref()
            .map(|(root, revision)| history::Publication::new(root, *revision))
    }

    pub(crate) fn schedule_history_current(&self) -> bool {
        self.agent_history_source
            .as_ref()
            .is_none_or(|(root, revision)| {
                history::lookup(root).is_some_and(|reader| reader.current(*revision))
            })
    }

    pub(super) fn rebase_agent_issue_schedule(&mut self, disk: &IssueMonitorPrefs) {
        // A scan may propose automatic plans. Retain them only while all their
        // inputs still match; a concurrent operator move always wins on disk.
        let current = self.prefs();
        let keep = self.schedule_history_current()
            && self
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
            None => return Some(format!("agent_plan_missing: expected a local member reservation, current plan is absent; read issue.monitor.schedule.read or wait for the next Monitor scan; member exclusions: {:?}", self.agent_schedule_ineligible)),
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
        let uses_environment =
            !normalize_project_execution_environments(self.execution_environments.clone())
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
        let excluded = self
            .agent_schedule_ineligible
            .iter()
            .filter(|(member, _)| member.as_str() != id)
            .map(|(member, reason)| format!("{member}={reason}"))
            .collect::<Vec<_>>();
        let excluded = if excluded.is_empty() {
            String::new()
        } else {
            format!(
                "; idle members not eligible for automatic plans: {}",
                excluded.join(", ")
            )
        };
        (!available).then(|| format!("scheduled_member_unavailable: expected local idle member {id}; current {current} (including pending claims/deliveries){excluded}; move it with issue.monitor.schedule.reassign (read issue.monitor.schedule.read for revisions) or wait for that member"))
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
    fn reconcile(
        prefs: &mut IssueMonitorPrefs,
        specs: &BTreeMap<u64, u64>,
        historical: &BTreeMap<u64, String>,
        host: &str,
    ) -> io::Result<BTreeMap<String, String>> {
        reconcile_with_health(prefs, specs, historical, host, &BTreeMap::new())
    }
    fn fixture() -> (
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
    #[test]
    fn issue_8651_reserved_queue_skips_historical_issue_stamps() {
        use crate::issue_monitor_worker::SPEC_OWNER_PROBES;
        use gwt_github::{Cache, IssueNumber, IssueSnapshot, IssueState, UpdatedAt};
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let root = temp.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        let sessions = gwt_core::paths::gwt_sessions_dir();
        for args in [
            vec!["init"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/fixture/schedule.git",
            ],
        ] {
            assert!(gwt_core::process::hidden_command("git")
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        }
        let roster = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Resize { size: 2 },
            None,
        )
        .unwrap();
        let cache = Cache::new(crate::issue_cache::issue_cache_root_for_repo_path(&root).unwrap());
        for number in [41, 42, 43, 901, 902] {
            cache
                .write_snapshot(&IssueSnapshot {
                    number: IssueNumber(number),
                    author_login: None,
                    title: format!("Issue {number}"),
                    body: "## Related SPECs\n\n#3671\n".into(),
                    labels: vec!["bug".into()],
                    state: IssueState::Open,
                    updated_at: UpdatedAt::new("t1"),
                    comments: vec![],
                })
                .unwrap();
        }
        for number in [901, 902] {
            let mut session = gwt_agent::Session::new(
                &root,
                format!("work/issue-{number}"),
                gwt_agent::AgentId::Codex,
            );
            session.linked_issue_number = Some(number);
            session.agent_member_id = Some(roster.members[0].agent_member_id.clone());
            session.save(&sessions).unwrap();
        }
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let mut monitor = IssueMonitorState::with_prefs(
            IssueMonitorConfig::default(),
            load_issue_monitor_prefs(&path).unwrap(),
        );
        monitor.terminal_queue_push(&[41, 42, 43], "owner", "2026-12-18T00:00:00Z");
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        let before = monitor.prefs().agent_issue_schedule;
        assert_eq!(before.reservations.len(), 3);
        assert!(SPEC_OWNER_PROBES.take().contains(&901));
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert_eq!(before, monitor.prefs().agent_issue_schedule);
        assert_eq!(SPEC_OWNER_PROBES.take(), Vec::<u64>::new());
        monitor
            .agent_issue_schedule
            .reservations
            .retain(|r| r.issue_number != 41);
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        let probes = SPEC_OWNER_PROBES.take();
        assert!(probes.contains(&41) && probes.contains(&902));
        assert!(!probes.contains(&42) && !probes.contains(&43));
        // Both daemon paths share this synchronization entrypoint. A cold
        // background reader may not fall back to a synchronous history walk.
        let reader = history::Reader::install(&root);
        monitor
            .agent_issue_schedule
            .reservations
            .retain(|r| r.issue_number != 41);
        let disk = monitor.prefs();
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(monitor.scheduled_agent_member_id(41).is_none());
        assert!(monitor.scheduled_agent_member_id(42).is_some());
        assert!(SPEC_OWNER_PROBES.take().is_empty());
        let mut index = history::Index::default();
        assert!(index.refresh(&reader, &root).unwrap().0);
        monitor
            .synchronize_agent_issue_schedule_with_probe(&root, |_| Ok(()))
            .unwrap();
        assert!(monitor.scheduled_agent_member_id(41).is_some());
        assert!(monitor.schedule_history_current());
        reader.invalidate(Some(41), false);
        assert!(!monitor.schedule_history_current());
        monitor.rebase_agent_issue_schedule(&disk);
        assert!(monitor.scheduled_agent_member_id(41).is_none());
    }

    #[test]
    fn issue_8651_unresolved_tail_cannot_reverse_a_busy_member_transfer() {
        let (_temp, _home, root, sessions, _) = fixture();
        let roster = crate::agent_names::mutate_project_roster(
            &root,
            &sessions,
            crate::agent_names::AgentRosterAction::Resize { size: 3 },
            None,
        )
        .unwrap();
        let host = crate::process::current_hostname();
        let ids: Vec<_> = roster
            .members
            .iter()
            .map(|m| m.agent_member_id.clone())
            .collect();
        let busy = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "busy",
            Some(99),
            None,
            None,
            Some(&ids[2]),
        )
        .unwrap();
        let mut initial =
            load_issue_monitor_prefs(&crate::issue_monitor_prefs_path_for_repo_path(&root))
                .unwrap();
        initial.agent_roster.as_mut().unwrap().members[2] = busy;
        let entries = &mut initial.terminal_queues.get_mut(&host).unwrap().entries;
        let mut fourth = entries[0].clone();
        fourth.number = 44;
        entries.push(fourth);
        let specs = BTreeMap::from([(44, 900)]);
        let history = BTreeMap::from([(900, ids[0].clone())]);
        let mut complete = initial.clone();
        reconcile(&mut complete, &specs, &history, &host).unwrap();
        let assignment = |p: &IssueMonitorPrefs| {
            p.agent_issue_schedule
                .reservations
                .iter()
                .map(|r| ids.iter().position(|id| id == &r.agent_member_id).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(assignment(&complete), [0, 1, 1, 0]);
        assert_eq!(
            complete.agent_issue_schedule.reservations[3].reason,
            AgentScheduleReason::SameSpecContinuation
        );
        let mut reversed = initial.clone();
        reconcile_with_history(&mut reversed, &host, &BTreeMap::new(), |_| HistoryBatch {
            pending: BTreeSet::from([41]),
            data: (specs.clone(), history.clone()),
        })
        .unwrap();
        assert!(reversed.agent_issue_schedule.reservations.is_empty());
        reconcile(&mut reversed, &specs, &history, &host).unwrap();
        assert_eq!(
            reversed.agent_issue_schedule.reservations,
            complete.agent_issue_schedule.reservations
        );
        let mut partial = initial;
        // Q4 has not been observed yet. The partial result cannot determine Q3's transfer.
        reconcile_with_history(&mut partial, &host, &BTreeMap::new(), |_| HistoryBatch {
            pending: BTreeSet::from([44]),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(assignment(&partial), [0, 1]);
        let mut restored = serde_json::from_slice(&serde_json::to_vec(&partial).unwrap()).unwrap();
        reconcile(&mut restored, &specs, &history, &host).unwrap();
        assert_eq!(
            restored.agent_issue_schedule.reservations,
            complete.agent_issue_schedule.reservations
        );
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
        reconcile(&mut prefs, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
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
        reconcile(&mut prefs, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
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
        prefs.agent_issue_schedule.reservations.clear();
        prefs.agent_roster.as_mut().unwrap().members[1].last_spec_number = Some(900);
        prefs.agent_roster.as_mut().unwrap().members[1].last_owner_project_key =
            Some("aaaaaaaaaaaaaaaa".into());
        reconcile(
            &mut prefs,
            &BTreeMap::from([(42, 900)]),
            &BTreeMap::new(),
            &host,
        )
        .unwrap();
        let planned = &prefs.agent_issue_schedule.reservations[0];
        assert_eq!(
            planned.agent_member_id, roster.members[0].agent_member_id,
            "another project's SPEC 900 does not prefer its former member for local SPEC 900"
        );
        assert_eq!(planned.reason, AgentScheduleReason::QueueOrder);
        prefs.agent_issue_schedule.reservations.clear();
        prefs.agent_roster.as_mut().unwrap().members[1].last_owner_project_key =
            Some("bbbbbbbbbbbbbbbb".into());
        reconcile(
            &mut prefs,
            &BTreeMap::from([(42, 900)]),
            &BTreeMap::new(),
            &host,
        )
        .unwrap();
        assert_eq!(
            prefs.agent_issue_schedule.reservations[0].agent_member_id,
            roster.members[1].agent_member_id,
            "a genuine local same-SPEC continuation remains preferred"
        );
        assert_eq!(
            prefs.agent_issue_schedule.reservations[0].reason,
            AgentScheduleReason::SameSpecContinuation
        );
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
        let mut assignment = automatic.agent_switch_intents[&operation]
            .source
            .assignment
            .clone();
        automatic.agent_roster.as_mut().unwrap().members[0].assignment = Some(assignment.clone());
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
        reconcile(&mut automatic, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
        let selected_target_kept = owner(&automatic, 41) == *member;
        let unrelated_moved = owner(&automatic, 43) == roster.members[1].agent_member_id;

        automatic
            .agent_switch_intents
            .get_mut(&operation)
            .unwrap()
            .stage = AgentSwitchStage::Unknown;
        automatic.agent_roster.as_mut().unwrap().members[0].assignment = None;
        automatic
            .agent_issue_schedule
            .reservations
            .iter_mut()
            .find(|entry| entry.issue_number == 43)
            .unwrap()
            .agent_member_id = member.clone();
        reconcile(&mut automatic, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
        let pinned_plan_moved = owner(&automatic, 43) == roster.members[1].agent_member_id;
        assignment.issue_number = Some(100);
        assignment.session_id = None;
        automatic.agent_roster.as_mut().unwrap().members[1].assignment = Some(assignment);
        reconcile(&mut automatic, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
        let pinned_destination_skipped = owner(&automatic, 42) == roster.members[1].agent_member_id;
        assert!(selected_target_kept && unrelated_moved && pinned_plan_moved && pinned_destination_skipped,
            "selected target kept={selected_target_kept}, ordinary busy plan moved={unrelated_moved}, unrelated pinned plan moved={pinned_plan_moved}, pinned destination skipped={pinned_destination_skipped}");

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
            select_launch_profile(&profiles, &BTreeMap::new(), &[], None, now).selected,
            Some(0)
        );
        let mut prefs = monitor.prefs();
        prefs.launch_auto = true;
        let automatic = prefs
            .select_auto_launch_profile(41, false, None, |pool| {
                select_launch_profile(pool, &BTreeMap::new(), &[], None, now)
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
        // Retain an explicit saved plan while checking a stale launch projection.
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            let entry = prefs
                .agent_issue_schedule
                .reservations
                .iter_mut()
                .find(|entry| entry.issue_number == 41)
                .unwrap();
            entry.agent_member_id.clone_from(other_tool);
            entry.reason = AgentScheduleReason::AssignedByYou;
            prefs.agent_issue_schedule.advance()
        })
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
                    .is_some_and(|error| error.to_string().contains("fixed tool"))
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
    fn agent_schedule_same_spec_busy_retention_removal_and_short_queue() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        let host = crate::process::current_hostname();
        let mut stored = serde_json::to_value(load_issue_monitor_prefs(&path).unwrap()).unwrap();
        stored["max_active_agents"] = 1.into();
        stored["agent_roster"]["members"][1]["enabled"] = false.into();
        let mut prefs =
            finish_issue_monitor_prefs_load(&path, serde_json::from_value(stored).unwrap())
                .unwrap();
        assert_eq!(prefs.max_active_agents, roster.members.len());
        prefs.agent_roster.as_mut().unwrap().members[1].last_spec_number = Some(41);
        reconcile(
            &mut prefs,
            &BTreeMap::from([(41, 41)]),
            &BTreeMap::new(),
            &host,
        )
        .unwrap();
        let reservation = prefs
            .agent_issue_schedule
            .reservations
            .iter()
            .find(|entry| entry.issue_number == 41)
            .unwrap();
        assert_eq!(
            reservation.agent_member_id,
            roster.members[1].agent_member_id
        );
        assert_eq!(
            reservation.reason,
            AgentScheduleReason::SameSpecContinuation
        );
        let busy = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "busy",
            Some(99),
            None,
            None,
            Some(&roster.members[1].agent_member_id),
        )
        .unwrap();
        prefs.agent_roster.as_mut().unwrap().members[1] = busy;
        let mut manual = prefs.clone();
        manual
            .agent_issue_schedule
            .reservations
            .iter_mut()
            .find(|entry| entry.issue_number == 41)
            .unwrap()
            .reason = AgentScheduleReason::AssignedByYou;
        reconcile(&mut manual, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
        let manual = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), manual);
        assert_eq!(
            manual.scheduled_agent_member_id(41),
            Some(roster.members[1].agent_member_id.as_str()),
            "an explicit member choice keeps its busy reservation"
        );
        assert!(manual.agent_schedule_launch_exclusion(41).is_some());

        let revision = prefs.agent_issue_schedule.revision;
        reconcile(&mut prefs, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
        let monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs.clone());
        assert!(monitor.agent_schedule_launch_exclusion(41).is_none());
        assert_eq!(
            monitor.scheduled_agent_member_id(41),
            Some(roster.members[0].agent_member_id.as_str()),
            "an automatic reservation uses the idle member even with more future work"
        );
        assert_eq!(prefs.agent_issue_schedule.revision, revision + 1);
        assert_eq!(
            prefs
                .agent_issue_schedule
                .reservations
                .iter()
                .map(|entry| (entry.issue_number, entry.reason))
                .collect::<Vec<_>>(),
            [41, 42, 43].map(|number| (number, AgentScheduleReason::QueueOrder))
        );
        let planned = prefs.agent_issue_schedule.clone();
        prefs = serde_json::from_value(serde_json::to_value(&prefs).unwrap()).unwrap();
        reconcile(&mut prefs, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
        assert_eq!(prefs.agent_issue_schedule, planned);

        let busy = crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "busy-other",
            Some(100),
            None,
            None,
            Some(&roster.members[0].agent_member_id),
        )
        .unwrap();
        let mut all_busy = prefs.clone();
        all_busy.agent_roster.as_mut().unwrap().members[0] = busy;
        reconcile(&mut all_busy, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
        assert_eq!(all_busy.agent_issue_schedule, planned);
        prefs
            .terminal_queues
            .get_mut(&host)
            .unwrap()
            .entries
            .retain(|entry| entry.number == 42);
        reconcile(&mut prefs, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
        let snapshot = prefs.agent_schedule_snapshot(&host).unwrap();
        assert_eq!(snapshot.members[0].issues.len(), 1);
        assert_eq!(
            snapshot.members[1].empty_reason.as_deref(),
            Some("No queued issue")
        );
        assert!(prefs
            .agent_issue_schedule
            .reservations
            .iter()
            .all(|entry| entry.issue_number == 42
                && entry.agent_member_id == roster.members[0].agent_member_id));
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
        reconcile(&mut prefs, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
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
        reconcile(&mut adopted, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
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
    fn agent_schedule_explicit_choice_precedes_history_then_roster_order() {
        use AgentScheduleReason::{AssignedByYou, QueueOrder, SameSpecContinuation};

        let (_temp, _home, roster, mut base) = issue_7027_busy_plan();
        let host = crate::process::current_hostname();
        base.terminal_queues
            .get_mut(&host)
            .unwrap()
            .entries
            .retain(|entry| entry.number == 41);
        base.agent_issue_schedule.reservations.clear();
        let busy = &roster.members[0].agent_member_id;
        let first_idle = &roster.members[1].agent_member_id;
        let previous = &roster.members[2].agent_member_id;
        let chosen = &roster.members[3].agent_member_id;
        let specs = BTreeMap::from([(41, 900)]);
        // An older participant still remembers this SPEC after someone else took over.
        let older = &mut base.agent_roster.as_mut().unwrap().members[3];
        older.last_spec_number = Some(900);
        older.last_owner_project_key = base.agent_registry_project_key.clone();

        for (explicit, history, expected, reason, waits) in [
            (Some(chosen), previous, chosen, AssignedByYou, false),
            (Some(busy), previous, busy, AssignedByYou, true),
            (None, previous, previous, SameSpecContinuation, false),
            (None, busy, first_idle, QueueOrder, false),
        ] {
            let mut prefs = base.clone();
            if let Some(id) = explicit {
                prefs
                    .agent_issue_schedule
                    .reservations
                    .push(AgentIssueReservation {
                        host_id: host.clone(),
                        agent_member_id: id.clone(),
                        issue_number: 41,
                        reason: AssignedByYou,
                    });
            }
            reconcile(
                &mut prefs,
                &specs,
                &BTreeMap::from([(900, history.clone())]),
                &host,
            )
            .unwrap();
            let planned = &prefs.agent_issue_schedule.reservations[0];
            assert_eq!(
                (&planned.agent_member_id, planned.reason),
                (expected, reason)
            );
            let monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
            assert_eq!(monitor.agent_schedule_launch_exclusion(41).is_some(), waits);
        }
    }

    #[test]
    fn issue_7027_busy_claude_plan_moves_to_idle_pooled_codex_members() {
        let (_temp, _home, roster, mut prefs) = issue_7027_busy_plan();
        let host = crate::process::current_hostname();
        let ineligible = reconcile(&mut prefs, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
        assert_eq!(
            ineligible,
            BTreeMap::from([(
                roster.members[4].agent_member_id.clone(),
                "not_in_launch_profiles".to_string()
            )])
        );
        let monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
        let codex: Vec<_> = roster.members[1..4]
            .iter()
            .map(|member| member.agent_member_id.as_str())
            .collect();
        let planned: Vec<_> = [41, 42]
            .map(|number| monitor.scheduled_agent_member_id(number).unwrap())
            .to_vec();
        assert!(planned.iter().all(|id| codex.contains(id)), "{planned:?}");
        assert_ne!(planned[0], planned[1], "each idle member takes one Issue");
        for number in [41, 42] {
            assert_eq!(monitor.agent_schedule_launch_exclusion(number), None);
            let profiles = monitor.prefs().registered_launch_profiles_for_issue(number);
            assert_eq!(profiles.len(), 1);
            assert_eq!(profiles[0].agent_id, "codex");
        }
    }

    #[test]
    fn configured_environment_schedules_idle_members_without_saved_profiles() {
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
        let health = member_runner_health(&prefs, |profile| {
            assert_eq!(profile.agent_id, "claude");
            Err("runner check failed".into())
        });
        assert!(health.contains_key(omitted));
        reconcile_with_health(
            &mut prefs,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &host,
            &health,
        )
        .unwrap();
        assert!(prefs.agent_issue_schedule.reservations.is_empty());

        reconcile(&mut prefs, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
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
    fn issue_7027_ineligible_idle_members_are_named_in_the_exclusion() {
        let (_temp, _home, roster, mut prefs) = issue_7027_busy_plan();
        let host = crate::process::current_hostname();
        // The codex members now run grok, which their pooled profiles do not.
        for member in &mut prefs.agent_roster.as_mut().unwrap().members[1..4] {
            member.agent_id = Some("grok".into());
        }
        let ineligible = reconcile(&mut prefs, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
        let mut monitor = IssueMonitorState::with_prefs(IssueMonitorConfig::default(), prefs);
        monitor.agent_schedule_ineligible = ineligible;
        let busy = roster.members[0].agent_member_id.as_str();
        assert_eq!(monitor.scheduled_agent_member_id(41), Some(busy));
        let reason = monitor.agent_schedule_launch_exclusion(41).unwrap();
        assert!(
            reason.starts_with("scheduled_member_unavailable:"),
            "{reason}"
        );
        for member in &roster.members[1..4] {
            let named = format!(
                "{}=tool_mismatch(profile codex, member grok)",
                member.agent_member_id
            );
            assert!(reason.contains(&named), "{reason}");
        }
        let grok = format!(
            "{}=not_in_launch_profiles",
            roster.members[4].agent_member_id
        );
        assert!(reason.contains(&grok), "{reason}");
        assert!(
            reason.contains("issue.monitor.schedule.reassign"),
            "{reason}"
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
    fn issue_7181_new_work_and_retry_skip_failed_runner_until_probe_succeeds() {
        let (_temp, _home, roster, mut prefs) = issue_7027_busy_plan();
        let host = crate::process::current_hostname();
        let unhealthy = roster.members[1].agent_member_id.clone();
        let other_unhealthy = roster.members[2].agent_member_id.clone();
        let mut pool = prefs.launch_profile_pool();
        for index in [1, 2] {
            prefs.agent_roster.as_mut().unwrap().members[index].agent_id = Some("hermes".into());
            pool[index].agent_id = "hermes".into();
        }
        prefs.set_launch_profile_pool(pool);
        let mut hermes_probes = 0;
        let health = member_runner_health(&prefs, |profile| {
            if profile.agent_id == "hermes" {
                hermes_probes += 1;
                Err("installed runner failed its health check".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(health.len(), 2);
        assert_eq!(hermes_probes, 1);
        assert_eq!(health.get(&unhealthy), health.get(&other_unhealthy));
        let excluded = reconcile_with_health(
            &mut prefs,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &host,
            &health,
        )
        .unwrap();
        assert_eq!(excluded.get(&unhealthy), health.get(&unhealthy));
        assert!(prefs
            .agent_issue_schedule
            .reservations
            .iter()
            .all(|entry| !health.contains_key(&entry.agent_member_id)));

        // Launch consumes the PM's healthy reservation. Its unrelated startup
        // failure leaves the Issue queued, so retry must choose a fresh member.
        prefs.agent_issue_schedule.reservations[0].reason = AgentScheduleReason::AssignedByYou;
        prefs.agent_issue_schedule.consume(&host, 41).unwrap();
        reconcile_with_health(
            &mut prefs,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &host,
            &health,
        )
        .unwrap();
        assert!(prefs
            .agent_issue_schedule
            .reservations
            .iter()
            .all(|entry| !health.contains_key(&entry.agent_member_id)));

        // A successful recheck, rather than elapsed time, makes it eligible.
        let healthy = member_runner_health(&prefs, |_| Ok(()));
        assert!(healthy.is_empty());
        prefs.agent_issue_schedule.reservations.clear();
        reconcile_with_health(
            &mut prefs,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &host,
            &healthy,
        )
        .unwrap();
        assert!(prefs
            .agent_issue_schedule
            .reservations
            .iter()
            .any(|entry| entry.agent_member_id == unhealthy));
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
        let health = member_runner_health(&prefs, |profile| {
            probed.push(profile.agent_member_id.clone());
            Ok(())
        });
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

        monitor.agent_issue_schedule.reservations.clear();
        let reason = monitor.agent_schedule_launch_exclusion(41).unwrap();
        assert!(reason.starts_with("agent_plan_missing:"), "{reason}");
        assert!(reason.contains("runner_health_check_failed"), "{reason}");
    }

    /// Issue #7171 AC-1/AC-3: one provider's quota hold only gates Issues
    /// planned for that provider's members; the queue is held only when every
    /// pooled member tool is held.
    #[test]
    fn issue_7171_head_provider_hold_does_not_hold_other_tool_members() {
        let (_temp, _home, _roster, mut prefs) = issue_7027_busy_plan();
        let host = crate::process::current_hostname();
        reconcile(&mut prefs, &BTreeMap::new(), &BTreeMap::new(), &host).unwrap();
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

    #[test]
    fn agent_schedule_new_plan_uses_idle_member_when_future_load_is_equal() {
        let (_temp, _home, root, sessions, roster) = fixture();
        let path = crate::issue_monitor_prefs_path_for_repo_path(&root);
        crate::try_mutate_issue_monitor_prefs(&path, |prefs| {
            prefs
                .terminal_queues
                .get_mut(&crate::process::current_hostname())
                .unwrap()
                .entries
                .retain(|entry| entry.number == 41);
            Ok(())
        })
        .unwrap();
        crate::agent_names::reserve_project_member(
            &root,
            &sessions,
            "busy-first",
            Some(99),
            None,
            None,
            Some(&roster.members[0].agent_member_id),
        )
        .unwrap();
        let planned =
            mutate_project_agent_schedule(&root, &sessions, AgentScheduleAction::Read).unwrap();
        assert!(planned.members[0].issues.is_empty(), "a new plan must not wait on the busy first member while an equally loaded member is idle");
        assert_eq!(
            planned.members[1].issues,
            vec![AgentScheduledIssue {
                issue_number: 41,
                reason: AgentScheduleReason::QueueOrder
            }]
        );
    }
}
