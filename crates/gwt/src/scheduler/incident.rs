//! Something of the project is broken for the people who use it, and new
//! starts wait until it is over (pm-agent FR-221).
//!
//! The PM opens and closes it. It is apart from the switches of the project:
//! closing one never turns on what a person or the PM turned off, and nothing
//! closes it by itself.
use super::*;

/// Ended ones kept, so that the follow-up of each can still be found.
const KEPT: usize = 20;
const LINE_LIMIT: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentSeverity {
    /// It cannot be used, or data, keys or access may be at risk.
    Critical,
    /// An important part does not work.
    Major,
    /// Written down and followed; tasks go on starting.
    Minor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectIncident {
    pub severity: IncidentSeverity,
    /// What is broken, in one sentence.
    pub what: String,
    /// Who brings it back.
    pub owner: String,
    /// What has to be true before it is over.
    pub ends_when: String,
    /// When it is looked at again. Nothing starts by itself then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_at: Option<String>,
    /// The Issues that repair it. They start as usual.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fix_issues: Vec<u64>,
    #[serde(default)]
    pub opened_at: String,
}

/// What keeps it from happening again: an Issue, or why none is needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentFollowUp {
    Issue(u64),
    NotNeeded(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedIncident {
    #[serde(flatten)]
    pub incident: ProjectIncident,
    pub closed_at: String,
    /// How it was brought back.
    pub outcome: String,
    pub follow_up: IncidentFollowUp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectIncidents {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<ProjectIncident>,
    /// The latest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<ClosedIncident>,
}

/// What the PM asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncidentAction {
    Read,
    /// Opens one, or changes the one that is open.
    Open(ProjectIncident),
    Close {
        outcome: String,
        follow_up: IncidentFollowUp,
    },
}

/// One line without control characters, short enough for the task screen.
fn line(name: &str, value: &str) -> Result<String, String> {
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(format!("`{name}` needs a sentence"));
    }
    if value.chars().count() > LINE_LIMIT {
        return Err(format!("`{name}` is longer than {LINE_LIMIT} characters"));
    }
    Ok(value)
}

impl ProjectIncident {
    /// Why a queued task waits, for the screen.
    pub(super) fn start_wait_sentence(&self) -> String {
        let sentence = |text: &str| format!("{}.", text.trim_end_matches(['.', '。']));
        format!(
            "Something is broken: {} New tasks wait. It is over when {} Brought back by {}",
            sentence(&self.what),
            sentence(&self.ends_when),
            sentence(&self.owner)
        )
    }

    pub(super) fn holds(&self, issue_number: u64) -> bool {
        self.severity != IncidentSeverity::Minor && !self.fix_issues.contains(&issue_number)
    }
}

impl ProjectIncidents {
    pub fn is_empty(&self) -> bool {
        self.open.is_none() && self.closed.is_empty()
    }

    /// Refuses an incomplete request and leaves everything as it was.
    pub fn apply(&mut self, action: IncidentAction, now: &str) -> Result<(), String> {
        match action {
            IncidentAction::Read => {}
            IncidentAction::Open(mut asked) => {
                asked.what = line("what", &asked.what)?;
                asked.owner = line("owner", &asked.owner)?;
                asked.ends_when = line("ends_when", &asked.ends_when)?;
                if let Some(check_at) = &asked.check_at {
                    let later = parse_rfc3339_utc(check_at)
                        .zip(parse_rfc3339_utc(now))
                        .is_some_and(|(at, now)| at > now);
                    if !later {
                        return Err("`check_at` must be a later time, as in RFC 3339".into());
                    }
                }
                if asked.fix_issues.contains(&0) {
                    return Err("`fix_issues` needs Issue numbers".into());
                }
                asked.fix_issues.sort_unstable();
                asked.fix_issues.dedup();
                asked.opened_at = self
                    .open
                    .as_ref()
                    .map_or_else(|| now.to_string(), |open| open.opened_at.clone());
                self.open = Some(asked);
            }
            IncidentAction::Close { outcome, follow_up } => {
                let outcome = line("outcome", &outcome)?;
                let follow_up = match follow_up {
                    IncidentFollowUp::NotNeeded(why) => {
                        IncidentFollowUp::NotNeeded(line("no_follow_up", &why)?)
                    }
                    IncidentFollowUp::Issue(0) => {
                        return Err("`follow_up_issue` needs an Issue number".into())
                    }
                    issue => issue,
                };
                let incident = self.open.take().ok_or("No incident is open")?;
                self.closed.insert(
                    0,
                    ClosedIncident {
                        incident,
                        closed_at: now.to_string(),
                        outcome,
                        follow_up,
                    },
                );
                self.closed.truncate(KEPT);
            }
        }
        Ok(())
    }
}

/// Read, open, change or close the project's incident. The running scheduler
/// takes it from the saved settings.
pub fn change_project_incident(
    project_root: &Path,
    action: IncidentAction,
) -> io::Result<ProjectIncidents> {
    let path = scheduler_prefs_path_for_repo_path(project_root);
    if action == IncidentAction::Read {
        return Ok(load_scheduler_prefs(&path)?.incidents);
    }
    let now = gwt_core::timestamp::UtcTimestamp::now().to_rfc3339_seconds();
    try_mutate_scheduler_prefs(&path, |prefs| {
        prefs
            .incidents
            .apply(action, &now)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    })
    .map(|(prefs, ())| prefs.incidents)
}

impl SchedulerState {
    /// The incident that keeps a new start of this Issue waiting. A start that
    /// is already under way goes on, and so does a task that had started: its
    /// retry, its move to another tool and the answer it waited for.
    pub(super) fn incident_holding(&self, issue_number: u64) -> Option<&ProjectIncident> {
        self.incidents.open.as_ref().filter(|incident| {
            incident.holds(issue_number)
                && !self.active_launches.contains(&issue_number)
                && !self.had_started(issue_number)
        })
    }

    /// A launch was confirmed since the task last began anew.
    fn had_started(&self, issue_number: u64) -> bool {
        self.autonomous_record(issue_number)
            .is_some_and(|record| record.had_started)
    }

    pub(super) fn incident_exclusion(&self, issue_number: u64) -> Option<String> {
        self.incident_holding(issue_number).map(|incident| {
            format!(
                "incident_open: {} New starts wait until scheduler.incident.close; an Issue \
                 that repairs it starts once it is in `fix_issues` of scheduler.incident.open",
                incident.what
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-27T00:00:00Z";
    const LATER: &str = "2026-12-27T03:00:00Z";

    fn broken(severity: IncidentSeverity, fix_issues: &[u64]) -> IncidentAction {
        IncidentAction::Open(ProjectIncident {
            severity,
            what: "Nobody can sign in.".into(),
            owner: "Agent of #7".into(),
            ends_when: "a new sign-in works".into(),
            check_at: Some(LATER.into()),
            fix_issues: fix_issues.to_vec(),
            opened_at: String::new(),
        })
    }

    fn close(follow_up: IncidentFollowUp) -> IncidentAction {
        IncidentAction::Close {
            outcome: "The old key was put back.".into(),
            follow_up,
        }
    }

    #[test]
    fn one_opens_changes_and_closes_with_what_comes_after_it() {
        let mut incidents = ProjectIncidents::default();
        assert!(incidents.is_empty());
        assert!(incidents
            .apply(close(IncidentFollowUp::Issue(9)), NOW)
            .is_err());
        incidents
            .apply(broken(IncidentSeverity::Critical, &[8, 7, 8]), NOW)
            .unwrap();
        assert_eq!(incidents.open.as_ref().unwrap().fix_issues, [7, 8]);
        incidents
            .apply(
                broken(IncidentSeverity::Major, &[7]),
                "2026-12-27T01:00:00Z",
            )
            .unwrap();
        let open = incidents.open.clone().unwrap();
        assert_eq!(
            (open.severity, &*open.opened_at),
            (IncidentSeverity::Major, NOW)
        );
        incidents
            .apply(close(IncidentFollowUp::Issue(9)), LATER)
            .unwrap();
        assert!(incidents.open.is_none());
        assert_eq!(incidents.closed[0].incident, open);
        assert_eq!(incidents.closed[0].follow_up, IncidentFollowUp::Issue(9));
        let saved = serde_json::to_string(&incidents).unwrap();
        assert_eq!(
            serde_json::from_str::<ProjectIncidents>(&saved).unwrap(),
            incidents
        );
    }

    #[test]
    fn an_incomplete_request_changes_nothing() {
        let mut incidents = ProjectIncidents::default();
        incidents
            .apply(broken(IncidentSeverity::Major, &[]), NOW)
            .unwrap();
        let before = incidents.clone();
        let change = |edit: fn(&mut ProjectIncident)| {
            let IncidentAction::Open(mut asked) = broken(IncidentSeverity::Major, &[]) else {
                unreachable!()
            };
            edit(&mut asked);
            IncidentAction::Open(asked)
        };
        for refused in [
            change(|asked| asked.what = "  ".into()),
            change(|asked| asked.owner.clear()),
            change(|asked| asked.ends_when = "x".repeat(301)),
            change(|asked| asked.check_at = Some("soon".into())),
            change(|asked| asked.check_at = Some("2026-12-26T00:00:00Z".into())),
            change(|asked| asked.fix_issues = vec![0]),
            close(IncidentFollowUp::NotNeeded(" ".into())),
            close(IncidentFollowUp::Issue(0)),
        ] {
            assert!(
                incidents.apply(refused.clone(), NOW).is_err(),
                "{refused:?}"
            );
            assert_eq!(incidents, before);
        }
    }

    fn waiting_project(numbers: &[u64]) -> SchedulerState {
        let mut monitor = SchedulerState::with_prefs(
            SchedulerConfig::default(),
            SchedulerPrefs {
                enabled: true,
                autonomous_mode: true,
                max_active_agents: 3,
                max_active_agents_mode: SchedulerMaxActiveMode::Manual,
                launch_profiles: vec![serde_json::from_value(
                    serde_json::json!({"agent_id": "codex"}),
                )
                .unwrap()],
                ..SchedulerPrefs::default()
            },
        );
        monitor.set_source_repository(Some(("example", "project")));
        monitor.set_gui_connected(true);
        monitor.terminal_queue_push(numbers, "pm", NOW);
        let issues = numbers
            .iter()
            .map(|number| SchedulerIssue {
                author_login: None,
                number: *number,
                title: format!("Issue {number}"),
                labels: Vec::new(),
                state: SchedulerIssueState::Open,
                body: Some("## Acceptance Criteria\n- [ ] AC-1: works\n".into()),
                url: None,
                readiness: SchedulerReadiness::NotApplicable,
                updated_at: Some(NOW.into()),
            })
            .collect::<Vec<_>>();
        scan_scheduler_candidates(&mut monitor, &issues, NOW);
        monitor
    }

    fn startable(monitor: &SchedulerState) -> Vec<u64> {
        monitor.claim_probe_plan(3).1
    }

    /// AC-145: queued tasks wait and say why, the repair starts, and the task
    /// that already runs goes on. Nothing reads as a fault of the scheduler.
    #[test]
    fn new_starts_wait_while_the_repair_and_running_tasks_go_on() {
        let mut monitor = waiting_project(&[41, 42]);
        assert_eq!(startable(&monitor), [41, 42]);
        monitor
            .incidents
            .apply(broken(IncidentSeverity::Critical, &[42]), NOW)
            .unwrap();
        assert_eq!(startable(&monitor), [42]);
        assert!(!monitor.has_capacity_for_monitor_spawn(41, false));
        assert!(
            monitor.has_capacity_for_monitor_spawn(41, true),
            "a review goes on"
        );
        assert!(monitor.has_capacity_for_monitor_spawn(42, false));
        assert!(monitor
            .monitor_spawn_hold_reason(41, false)
            .unwrap()
            .starts_with("incident_open: "));
        assert_eq!(monitor.monitor_spawn_hold_reason(42, false), None);
        let waits = monitor.start_waits_at(41, NOW);
        assert_eq!(waits.len(), 1, "{waits:?}");
        assert_eq!(waits[0].code, IssueStartWaitCode::Incident);
        assert_eq!(
            waits[0].message,
            "Something is broken: Nobody can sign in. New tasks wait. It is over when a new \
             sign-in works. Brought back by Agent of #7."
        );
        assert_eq!(waits[0].until, None, "nothing starts by itself at check_at");
        assert!(monitor.start_waits_at(42, NOW).is_empty());

        monitor
            .incidents
            .apply(broken(IncidentSeverity::Critical, &[]), NOW)
            .unwrap();
        assert_eq!(
            monitor.agent_status_at(NOW).stall_reason,
            Some(SchedulerStallReason::Incident)
        );
        assert_eq!(monitor.launch_stall_at(NOW), None);
        assert_eq!(monitor.runnable_backlog_len(NOW), 0);
        assert_eq!(
            monitor.status_view().incident.unwrap().check_at.as_deref(),
            Some(LATER)
        );
        monitor.active_launches.push(41);
        assert_eq!(monitor.incident_exclusion(41), None);
        monitor.active_launches.clear();

        monitor
            .incidents
            .apply(broken(IncidentSeverity::Minor, &[]), NOW)
            .unwrap();
        assert_eq!(startable(&monitor), [41, 42]);
    }

    /// AC-145: a task that had started goes on when its launch ends before the
    /// work does, or when its question is answered.
    #[test]
    fn a_task_that_had_started_goes_on_after_its_launch_ends() {
        let mut monitor = waiting_project(&[41, 42]);
        monitor.complete_active_launch(41, "tab::agent-41");
        monitor
            .incidents
            .apply(broken(IncidentSeverity::Critical, &[]), NOW)
            .unwrap();
        assert_eq!(
            monitor.requeue_window_at("tab::agent-41", LATER),
            Some(41),
            "its window closed before the work was complete"
        );
        assert!(!monitor.active_launches.contains(&41));
        assert_eq!(monitor.incident_exclusion(41), None);
        assert!(monitor.has_capacity_for_monitor_spawn(41, false));
        assert!(monitor.incident_exclusion(42).is_some(), "a new start");
        assert_eq!(startable(&monitor), [41]);
    }

    /// AC-145: with unattended work on, a scan prepares every task it could
    /// start next. That is not a start, also after gwt was opened again.
    #[test]
    fn a_prepared_task_that_never_started_waits_for_the_incident() {
        let mut monitor = waiting_project(&[41, 42]);
        monitor.set_autonomous_mode(true);
        let protection = gwt_git::branch_protection::BranchProtectionStatus::Verified {
            required_checks: vec!["ci".into()],
        };
        for issue in monitor
            .inbox
            .iter()
            .map(|item| item.issue.clone())
            .collect::<Vec<_>>()
        {
            assert_eq!(
                monitor.prepare_autonomous_candidate(&issue, &protection, NOW),
                EligibilityDecision::Eligible
            );
        }
        monitor.complete_active_launch(41, "tab::agent-41");
        monitor
            .incidents
            .apply(broken(IncidentSeverity::Critical, &[]), NOW)
            .unwrap();
        monitor.requeue_window_at("tab::agent-41", LATER);
        let reopened = SchedulerState::with_prefs(SchedulerConfig::default(), monitor.prefs());
        for monitor in [&monitor, &reopened] {
            let waiting = monitor.autonomous_record(42).unwrap();
            assert!(waiting.last_heartbeat.is_some(), "a scan stamps it");
            assert!(monitor.incident_exclusion(42).is_some(), "it never started");
            assert_eq!(monitor.incident_exclusion(41), None, "it had started");
        }
        assert_eq!(startable(&monitor), [41]);
    }

    /// FR-221: an additional launch that nobody could take names the incident.
    #[test]
    fn a_lapsed_additional_launch_names_the_incident_that_held_it() {
        let mut prefs = SchedulerPrefs::default();
        let instruction = LaunchInstruction {
            issue_number: 41,
            agent_member_id: None,
            reservation_id: Some("add-one"),
        };
        prefs.record_launch_reservation(&instruction, true, NOW);
        prefs.name_incident_of_lapsed_launches(41, LATER);
        assert_eq!(
            prefs.launch_reservations[0].failure, None,
            "no incident held it"
        );
        prefs
            .incidents
            .apply(broken(IncidentSeverity::Major, &[]), NOW)
            .unwrap();
        prefs.name_incident_of_lapsed_launches(41, "2026-12-27T00:09:00Z");
        assert_eq!(prefs.launch_reservations[0].failure, None, "it still waits");
        prefs.name_incident_of_lapsed_launches(41, LATER);
        assert_eq!(
            prefs.launch_reservations[0].failure_reason(),
            "an open incident kept this launch waiting for 10 minutes: Nobody can sign in. \
             Send it again after scheduler.incident.close"
        );
    }

    /// A start that GitHub has not confirmed yet is given back, not carried out.
    #[test]
    fn a_claim_that_arrives_after_the_incident_opened_starts_nothing() {
        let mut monitor = waiting_project(&[41]);
        assert_eq!(
            monitor.prepare_claim_effects_with_probe("host", NOW, 3, |_| false),
            1
        );
        assert_eq!(monitor.pending_claim_issue_numbers().len(), 1);
        let payload = monitor.pending_effects[0].payload.clone();
        assert!(!monitor.claim_effect_is_blocked_by_admission(&payload, Some(NOW)));
        monitor
            .incidents
            .apply(broken(IncidentSeverity::Major, &[]), NOW)
            .unwrap();
        assert!(monitor.claim_effect_is_blocked_by_admission(&payload, Some(NOW)));
    }

    /// Closing never turns on what somebody turned off, and the running
    /// scheduler takes the end from the saved settings.
    #[test]
    fn the_end_reaches_the_scheduler_and_leaves_the_switches_alone() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        stop_project_for_person(&root).unwrap();
        let before = load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&root)).unwrap();
        let later = (gwt_core::timestamp::UtcTimestamp::now() + time::Duration::hours(1))
            .to_rfc3339_seconds();
        let IncidentAction::Open(mut asked) = broken(IncidentSeverity::Major, &[]) else {
            unreachable!()
        };
        asked.check_at = Some(later);
        let opened = change_project_incident(&root, IncidentAction::Open(asked)).unwrap();
        assert_eq!(
            change_project_incident(&root, IncidentAction::Read).unwrap(),
            opened
        );
        let mut monitor = waiting_project(&[41]);
        let mut disk = load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&root)).unwrap();
        disk.terminal_queues = monitor.prefs().terminal_queues;
        monitor.refresh_disk_owned_prefs(&disk);
        assert!(monitor.incident_holding(41).is_some());
        assert_eq!(monitor.prefs().incidents, opened);

        let closed = change_project_incident(
            &root,
            close(IncidentFollowUp::NotNeeded("A one-off.".into())),
        )
        .unwrap();
        assert!(closed.open.is_none() && closed.closed.len() == 1);
        let after = load_scheduler_prefs(&scheduler_prefs_path_for_repo_path(&root)).unwrap();
        assert_eq!(after.incidents, closed);
        assert!(!after.enabled);
        assert_eq!(after.person_stops, before.person_stops);
        assert!(change_project_incident(&root, close(IncidentFollowUp::Issue(9))).is_err());
        monitor.refresh_disk_owned_prefs(&after);
        assert!(monitor.incident_holding(41).is_none());
    }
}
