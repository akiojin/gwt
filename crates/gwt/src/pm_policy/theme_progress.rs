//! How far the goals, links and milestones that name a theme have come (Issue
//! #9155, pm-agent FR-218).
//!
//! A record holds only the number of its theme. Which Issues belong to it is
//! read from the theme each time, and how each Issue stands from GitHub, the
//! acceptance records and Issues. Nothing here is saved, and nothing here
//! starts, orders or completes work.

use std::collections::{BTreeMap, BTreeSet};

use gwt_core::timestamp::parse_utc_date;
use gwt_github::{client::ThemeSubIssue, IssueClient, IssueState};
use serde::Serialize;
use time::Date;

use crate::{
    pm_planning::{PlanningKind, PmPlanningState},
    MonitorInboxState, SchedulerAgentStatus,
};

/// How an Issue stands on GitHub, as far as gwt could read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueStanding {
    Open,
    Closed,
    /// Closed as not planned or as a duplicate: given up, not completed.
    Cancelled,
}

impl IssueStanding {
    fn of(issue: &ThemeSubIssue) -> Self {
        match issue.state {
            IssueState::Open => Self::Open,
            IssueState::Closed if issue.cancelled => Self::Cancelled,
            IssueState::Closed => Self::Closed,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ThemeMembers {
    title: String,
    issues: BTreeMap<u64, IssueStanding>,
    /// Issues of the theme that this project cannot follow: those of another
    /// repository, and those beyond what one reading lists.
    not_followed: u64,
}

/// The themes that the plan names, as GitHub has them now.
#[derive(Debug, Clone, Default)]
pub struct PlanThemes {
    themes: BTreeMap<u64, ThemeMembers>,
    /// Why no theme could be read.
    failure: Option<String>,
}

impl PlanThemes {
    /// Ask GitHub, but only when a record names a theme.
    pub fn read(state: &PmPlanningState, client: &dyn IssueClient) -> Self {
        let named: BTreeSet<u64> = state
            .goals
            .iter()
            .map(|goal| goal.theme)
            .chain(state.roadmap_items.iter().map(|item| item.theme))
            .chain(state.milestones.iter().map(|milestone| milestone.theme))
            .flatten()
            .collect();
        if named.is_empty() {
            return Self::default();
        }
        let listing = match client.list_themes() {
            Ok(listing) => listing,
            Err(error) => {
                return Self {
                    failure: Some(format!("GitHub could not be read: {error}")),
                    ..Self::default()
                }
            }
        };
        let themes = listing
            .themes
            .into_iter()
            .chain(listing.ended)
            .filter(|theme| named.contains(&theme.number.0))
            .map(|theme| {
                let issues: BTreeMap<_, _> = theme
                    .sub_issues
                    .iter()
                    .filter(|issue| issue.in_repository)
                    .map(|issue| (issue.number.0, IssueStanding::of(issue)))
                    .collect();
                let members = ThemeMembers {
                    title: theme.title,
                    not_followed: theme.sub_issues_total.saturating_sub(issues.len() as u64),
                    issues,
                };
                (theme.number.0, members)
            })
            .collect();
        Self {
            themes,
            failure: None,
        }
    }

    /// The plan with the Issues of its themes added to the links and the
    /// milestones that name them, after the ones saved there.
    pub fn members_added(&self, state: &PmPlanningState) -> PmPlanningState {
        let mut state = state.clone();
        let add = |issues: &mut Vec<u64>, theme: Option<u64>| {
            for issue in theme
                .and_then(|theme| self.themes.get(&theme))
                .into_iter()
                .flat_map(|members| members.issues.keys())
            {
                if !issues.contains(issue) {
                    issues.push(*issue);
                }
            }
        };
        for item in &mut state.roadmap_items {
            add(&mut item.issues, item.theme);
        }
        for milestone in &mut state.milestones {
            add(&mut milestone.issues, milestone.theme);
        }
        state
    }

    /// Whether `issue` is one of the Issues of `theme`.
    pub(super) fn holds(&self, theme: Option<u64>, issue: u64) -> bool {
        theme
            .and_then(|theme| self.themes.get(&theme))
            .is_some_and(|members| members.issues.contains_key(&issue))
    }

    pub(super) fn standing(&self, issue: u64) -> Option<IssueStanding> {
        self.themes
            .values()
            .find_map(|members| members.issues.get(&issue).copied())
    }
}

/// How many Issues of one record stand where.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IssueCounts {
    /// Closed as completed, with every criterion accepted by the Project
    /// Manager.
    pub accepted: usize,
    /// Closed as completed, but this computer has no such acceptance.
    pub closed_without_acceptance: usize,
    /// Given up. Neither completed nor remaining.
    pub cancelled: usize,
    /// Merged, and waiting to be confirmed.
    pub awaiting_confirmation: usize,
    pub in_progress: usize,
    /// Open, and nobody is at work on it.
    pub not_at_work: usize,
    /// How it stands could not be read.
    pub unread: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Schedule {
    /// The target date has passed and at least one Issue remains.
    Late,
    NotLate,
    Unknown,
}

/// One theme of a record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NamedTheme {
    pub number: u64,
    /// `None` when it could not be read.
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordProgress {
    pub kind: PlanningKind,
    pub id: String,
    pub themes: Vec<NamedTheme>,
    pub counts: IssueCounts,
    /// The open Issues.
    pub remaining: Vec<u64>,
    /// Only a milestone has a target date to compare.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule: Option<Schedule>,
    /// What could not be read or compared.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

/// What the rows are made of besides the themes.
pub struct Facts<'a> {
    pub monitor: Option<&'a SchedulerAgentStatus>,
    /// How an Issue outside every named theme stands.
    pub standing: &'a dyn Fn(u64) -> Option<IssueStanding>,
    /// Whether the Project Manager's acceptance completed this Issue.
    pub accepted: &'a dyn Fn(u64) -> bool,
    pub today: Date,
}

/// A row for each milestone, and for each goal and link that has a theme.
/// `state` is what [`PlanThemes::members_added`] returned.
pub fn theme_progress(
    state: &PmPlanningState,
    themes: &PlanThemes,
    facts: &Facts<'_>,
) -> Vec<RecordProgress> {
    let mut rows = Vec::new();
    for goal in &state.goals {
        let links = state
            .roadmap_items
            .iter()
            .filter(|item| !goal.id.is_empty() && item.goal_id.as_ref() == Some(&goal.id));
        let mut issues = BTreeSet::new();
        let mut named: BTreeSet<_> = goal.theme.into_iter().collect();
        for link in links {
            issues.extend(link.issues.iter().copied());
            named.extend(link.theme);
        }
        if let Some(members) = goal.theme.and_then(|theme| themes.themes.get(&theme)) {
            issues.extend(members.issues.keys().copied());
        }
        if !named.is_empty() {
            rows.push(row(
                PlanningKind::Goal,
                &goal.id,
                named,
                issues,
                themes,
                facts,
            ));
        }
    }
    for item in &state.roadmap_items {
        if let Some(theme) = item.theme {
            rows.push(row(
                PlanningKind::Link,
                &item.id,
                BTreeSet::from([theme]),
                item.issues.iter().copied().collect(),
                themes,
                facts,
            ));
        }
    }
    for milestone in &state.milestones {
        let mut issues: BTreeSet<_> = milestone.issues.iter().copied().collect();
        let mut named: BTreeSet<_> = milestone.theme.into_iter().collect();
        for link in &state.roadmap_items {
            if !milestone.id.is_empty() && link.milestone_id.as_ref() == Some(&milestone.id) {
                issues.extend(link.issues.iter().copied());
                named.extend(link.theme);
            }
        }
        let mut row = row(
            PlanningKind::Milestone,
            &milestone.id,
            named,
            issues,
            themes,
            facts,
        );
        row.compare(milestone.target_date.as_deref(), facts.today);
        rows.push(row);
    }
    rows
}

fn row(
    kind: PlanningKind,
    id: &str,
    named: BTreeSet<u64>,
    issues: BTreeSet<u64>,
    themes: &PlanThemes,
    facts: &Facts<'_>,
) -> RecordProgress {
    let mut reasons = Vec::new();
    let mut not_followed = 0;
    let named = named
        .into_iter()
        .map(|number| {
            let members = themes.themes.get(&number);
            match members {
                Some(members) => not_followed += members.not_followed,
                None if themes.failure.is_none() => reasons.push(format!(
                    "Issue #{number} is not among the themes of this project"
                )),
                None => {}
            }
            NamedTheme {
                number,
                title: members.map(|members| members.title.clone()),
            }
        })
        .collect::<Vec<_>>();
    if !named.is_empty() {
        reasons.extend(themes.failure.clone());
    }
    if not_followed > 0 {
        reasons.push(format!(
            "{not_followed} Issues of its themes are in another repository or beyond what one reading lists"
        ));
    }
    if issues.is_empty() && reasons.is_empty() {
        reasons.push("no Issue belongs to it".into());
    }
    let mut counts = IssueCounts::default();
    let mut remaining = Vec::new();
    for issue in issues {
        let standing = themes.standing(issue).or_else(|| (facts.standing)(issue));
        let count = match standing {
            Some(IssueStanding::Open) => {
                remaining.push(issue);
                match inbox_state(issue, facts.monitor) {
                    Some(
                        MonitorInboxState::AwaitingMeasurement
                        | MonitorInboxState::AwaitingVerification
                        | MonitorInboxState::Merged,
                    ) => &mut counts.awaiting_confirmation,
                    Some(MonitorInboxState::Launching | MonitorInboxState::Launched) => {
                        &mut counts.in_progress
                    }
                    _ => &mut counts.not_at_work,
                }
            }
            Some(IssueStanding::Cancelled) => &mut counts.cancelled,
            Some(IssueStanding::Closed) if (facts.accepted)(issue) => &mut counts.accepted,
            Some(IssueStanding::Closed) => &mut counts.closed_without_acceptance,
            None => &mut counts.unread,
        };
        *count += 1;
    }
    if counts.unread > 0 {
        reasons.push(format!("{} Issues could not be read", counts.unread));
    }
    RecordProgress {
        kind,
        id: id.to_string(),
        themes: named,
        counts,
        remaining,
        schedule: None,
        reasons,
    }
}

fn inbox_state(issue: u64, monitor: Option<&SchedulerAgentStatus>) -> Option<MonitorInboxState> {
    monitor?
        .inbox
        .iter()
        .find(|row| row.issue_number == issue)
        .map(|row| row.state)
}

impl RecordProgress {
    /// One open Issue after the target date is late, whatever else could not
    /// be read. That nothing is late needs every Issue.
    fn compare(&mut self, target: Option<&str>, today: Date) {
        let target = target.and_then(parse_utc_date);
        self.schedule = Some(match target {
            None => {
                self.reasons
                    .push("the milestone has no target date as YYYY-MM-DD".into());
                Schedule::Unknown
            }
            Some(target) if today <= target => Schedule::NotLate,
            Some(_) if !self.remaining.is_empty() => Schedule::Late,
            Some(_) if self.reasons.is_empty() => Schedule::NotLate,
            Some(_) => Schedule::Unknown,
        });
    }
}

#[cfg(test)]
pub(super) mod tests {
    use gwt_github::{
        client::{fake::FakeIssueClient, ThemeIssue},
        IssueNumber,
    };

    use super::*;

    pub(in crate::pm_policy) fn sub_issue(
        number: u64,
        state: IssueState,
        cancelled: bool,
    ) -> ThemeSubIssue {
        ThemeSubIssue {
            number: IssueNumber(number),
            title: format!("Issue {number}"),
            state,
            cancelled,
            closed_at: None,
            url: String::new(),
            in_repository: true,
        }
    }

    pub(in crate::pm_policy) fn client(sub_issues: Vec<ThemeSubIssue>) -> FakeIssueClient {
        let client = FakeIssueClient::new();
        client.seed_themes(vec![ThemeIssue {
            number: IssueNumber(7),
            title: "Refresh".into(),
            body: String::new(),
            url: String::new(),
            sub_issues_total: sub_issues.len() as u64,
            sub_issues_completed: 0,
            sub_issues,
        }]);
        client
    }

    fn plan(value: serde_json::Value) -> PmPlanningState {
        serde_json::from_value(value).unwrap()
    }

    fn progress(state: &PmPlanningState, themes: &PlanThemes, today: &str) -> Vec<RecordProgress> {
        theme_progress(
            &themes.members_added(state),
            themes,
            &Facts {
                monitor: None,
                standing: &|issue| (issue == 50).then_some(IssueStanding::Open),
                accepted: &|issue| issue == 9,
                today: parse_utc_date(today).unwrap(),
            },
        )
    }

    /// Issue #9155 AC-1 and AC-2.
    #[test]
    fn an_issue_put_under_the_theme_belongs_to_the_record_that_names_it() {
        let state = plan(serde_json::json!({
            "schema_version": 1,
            "goals": [{"id": "g", "theme": 7}, {"id": "without"}],
            "roadmap_items": [{
                "id": "l", "goal_id": "g", "milestone_id": "m", "theme": 7, "issues": [50, 8]
            }],
            "milestones": [{"id": "m", "target_date": "2027-01-10"}],
        }));
        let mut issues = vec![
            sub_issue(8, IssueState::Open, false),
            sub_issue(9, IssueState::Closed, false),
            sub_issue(10, IssueState::Closed, false),
            sub_issue(11, IssueState::Closed, true),
        ];
        let themes = PlanThemes::read(&state, &client(issues.clone()));
        assert_eq!(
            themes.members_added(&state).roadmap_items[0].issues,
            [50, 8, 9, 10, 11]
        );
        let rows = progress(&state, &themes, "2027-01-10");
        let milestone = rows.last().unwrap();
        assert_eq!(milestone.kind, PlanningKind::Milestone);
        assert_eq!(milestone.remaining, [8, 50]);
        assert_eq!(
            milestone.counts,
            IssueCounts {
                accepted: 1,
                closed_without_acceptance: 1,
                cancelled: 1,
                not_at_work: 2,
                ..IssueCounts::default()
            }
        );
        assert_eq!(milestone.schedule, Some(Schedule::NotLate));
        assert_eq!(rows.len(), 3, "a goal without a theme has no row");
        assert_eq!(rows[0].remaining, [8, 50], "a goal counts its links too");

        issues.push(sub_issue(12, IssueState::Open, false));
        let themes = PlanThemes::read(&state, &client(issues));
        let rows = progress(&state, &themes, "2027-01-11");
        assert_eq!(rows[2].remaining, [8, 12, 50]);
        assert_eq!(rows[2].schedule, Some(Schedule::Late));
    }

    /// Issue #9155 AC-3 and AC-4.
    #[test]
    fn lateness_is_said_only_when_the_facts_show_it() {
        let state = |target: Option<&str>| {
            plan(serde_json::json!({
                "schema_version": 1,
                "milestones": [{"id": "m", "theme": 7, "target_date": target}],
            }))
        };
        let past = state(Some("2027-01-10"));
        let schedule = |state: &PmPlanningState, themes: &PlanThemes| {
            let row = progress(state, themes, "2027-02-01").remove(0);
            (row.schedule.unwrap(), row.reasons.len())
        };
        let done = client(vec![sub_issue(9, IssueState::Closed, false)]);
        assert_eq!(
            schedule(&past, &PlanThemes::read(&past, &done)),
            (Schedule::NotLate, 0)
        );
        let open = client(vec![sub_issue(8, IssueState::Open, false)]);
        let undated = state(None);
        assert_eq!(
            schedule(&undated, &PlanThemes::read(&undated, &open)),
            (Schedule::Unknown, 1)
        );
        let unreadable = PlanThemes {
            failure: Some("GitHub could not be read: offline".into()),
            ..PlanThemes::default()
        };
        let row = progress(&past, &unreadable, "2027-02-01").remove(0);
        assert_eq!(row.schedule, Some(Schedule::Unknown));
        assert_eq!(row.reasons, ["GitHub could not be read: offline"]);
        let gone = PlanThemes::read(&past, &FakeIssueClient::new());
        assert_eq!(schedule(&past, &gone), (Schedule::Unknown, 1));

        // A plan from before themes asks GitHub nothing and stays as it was.
        let older = plan(serde_json::json!({
            "schema_version": 1,
            "milestones": [{"id": "m", "issues": [50, 51]}],
        }));
        let untouched = client(Vec::new());
        let themes = PlanThemes::read(&older, &untouched);
        assert!(untouched.call_log().is_empty());
        assert_eq!(themes.members_added(&older), older);
        let row = progress(&older, &themes, "2027-02-01").remove(0);
        assert_eq!((row.counts.not_at_work, row.counts.unread), (1, 1));
        assert!(!serde_json::to_string(&older).unwrap().contains("theme"));
    }
}
