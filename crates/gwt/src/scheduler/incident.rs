//! Something of the project is broken for the people who use it, and new
//! starts wait until it is over (pm-agent FR-055).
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
    fn holds(&self, issue_number: u64) -> bool {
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

impl SchedulerState {
    /// The incident that keeps a new start of this Issue waiting. A start that
    /// is already under way goes on.
    pub(super) fn incident_holding(&self, issue_number: u64) -> Option<&ProjectIncident> {
        self.incidents.open.as_ref().filter(|incident| {
            incident.holds(issue_number) && !self.active_launches.contains(&issue_number)
        })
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
            .apply(broken(IncidentSeverity::Major, &[7]), "2026-12-27T01:00:00Z")
            .unwrap();
        let open = incidents.open.clone().unwrap();
        assert_eq!((open.severity, &*open.opened_at), (IncidentSeverity::Major, NOW));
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
            close(IncidentFollowUp::NotNeeded(" ".into())),
        ] {
            assert!(incidents.apply(refused.clone(), NOW).is_err(), "{refused:?}");
            assert_eq!(incidents, before);
        }
    }
}
