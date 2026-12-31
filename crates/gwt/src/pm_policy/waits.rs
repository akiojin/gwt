//! Why each queued Issue waits, since when, and for what it matters (Issue
//! #9157, pm-agent FR-219).
//!
//! The reasons are the scheduler's own (`start_waits`). The scan notes when
//! each one began in a file of its own, so a restart does not begin the wait
//! anew. The rest is computed when the PM asks. Nothing here orders, assigns
//! or starts work.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

use super::theme_progress::{IssueStanding, PlanThemes};
use crate::{
    pm_planning::PmPlanningState,
    scheduler::{IssueStartWait, IssueStartWaitCode},
    MonitorInboxState, SchedulerAgentStatus, SchedulerState,
};

/// When each reason of each waiting Issue began, as gwt first saw it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitTimes {
    #[serde(default)]
    issues: BTreeMap<u64, Vec<Begun>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Begun {
    code: IssueStartWaitCode,
    since: String,
}

impl WaitTimes {
    /// `project_state` is the folder of the project's records.
    fn path(project_state: &Path) -> PathBuf {
        project_state.join("start-waits.json")
    }

    pub fn load(project_state: &Path) -> io::Result<Self> {
        match std::fs::read(Self::path(project_state)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    /// A reason that still holds keeps its beginning, a new one begins now,
    /// and one that ended is forgotten.
    fn follow(&self, waiting: &[(u64, Vec<IssueStartWait>)], now: &str) -> Self {
        let issues = waiting
            .iter()
            .filter(|(_, waits)| !waits.is_empty())
            .map(|(issue, waits)| {
                let mut begun: Vec<Begun> = Vec::new();
                for wait in waits {
                    if begun.iter().all(|other| other.code != wait.code) {
                        begun.push(Begun {
                            code: wait.code,
                            since: self.since(*issue, wait.code).unwrap_or(now).to_string(),
                        });
                    }
                }
                (*issue, begun)
            })
            .collect();
        Self { issues }
    }

    fn since(&self, issue: u64, code: IssueStartWaitCode) -> Option<&str> {
        self.issues
            .get(&issue)?
            .iter()
            .find(|begun| begun.code == code)
            .map(|begun| begun.since.as_str())
    }
}

/// Called with the result of every completed scan. A failure costs the times,
/// never the scan.
pub(crate) fn note(project_root: &Path, monitor: &SchedulerState, now: UtcTimestamp) {
    let now = now.to_rfc3339_seconds();
    let project_state = crate::scheduler_prefs_path_for_repo_path(project_root).with_file_name("");
    let noted = WaitTimes::load(&project_state)
        .or_else(|error| {
            // Nothing reads an unreadable file again, so the times begin anew.
            tracing::warn!(%error, "the beginnings of the waits could not be read");
            Ok::<_, io::Error>(WaitTimes::default())
        })
        .and_then(|saved| {
            let next = saved.follow(&monitor.queued_start_waits(&now), &now);
            if next == saved {
                return Ok(());
            }
            std::fs::create_dir_all(&project_state)?;
            gwt_core::atomic_file::write_atomic(
                &WaitTimes::path(&project_state),
                &serde_json::to_vec(&next)?,
            )
        });
    if let Err(error) = noted {
        tracing::warn!(%error, "the beginnings of the waits could not be noted");
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitReason {
    pub code: IssueStartWaitCode,
    pub message: String,
    /// `None` until a scan has seen it.
    pub since: Option<String>,
    pub seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<u64>,
}

/// An Issue of a bundle that does not go along with the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BundleGap {
    pub issue_number: u64,
    /// `closed`, `worked_on_alone` or `in_another_bundle`.
    pub reason: &'static str,
}

/// A saved limit that the wait has gone past.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PassedLimit {
    pub policy: String,
    /// `sla_seconds` or `starvation_after_seconds`.
    pub limit: &'static str,
    pub seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingIssue {
    pub issue_number: u64,
    /// When it was queued, or else when its oldest reason began.
    pub since: Option<String>,
    pub seconds: Option<u64>,
    pub reasons: Vec<WaitReason>,
    pub goals: Vec<String>,
    pub milestones: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bundle_gaps: Vec<BundleGap>,
    /// Empty when the plan has no limit.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub passed_limits: Vec<PassedLimit>,
}

/// The queued Issues that something keeps from starting, the longest wait
/// first. `state` has the Issues of `themes` added. `standing` and `bundle`
/// read the saved Issues: how one stands, and which ones it says it starts
/// together with.
pub fn waiting_issues(
    state: &PmPlanningState,
    themes: &PlanThemes,
    monitor: &SchedulerAgentStatus,
    times: &WaitTimes,
    standing: &dyn Fn(u64) -> Option<IssueStanding>,
    bundle: &dyn Fn(u64) -> Vec<u64>,
    now: UtcTimestamp,
) -> Vec<WaitingIssue> {
    // GitHub was just asked about the Issues of the themes; the saved ones can
    // be older, or not there.
    let standing = |issue| themes.standing(issue).or_else(|| standing(issue));
    let passed = |since: &str| {
        let since = UtcTimestamp::parse_rfc3339(since)?;
        u64::try_from(now.whole_seconds_since(since)).ok()
    };
    let queued_at = |issue: u64| {
        let queue = &monitor.gui_status.as_ref()?.terminal_queue;
        let entry = queue.iter().find(|entry| entry.number == issue)?;
        Some(entry.queued_at.clone()).filter(|at| UtcTimestamp::parse_rfc3339(at).is_some())
    };
    let mut rows: Vec<_> = monitor
        .inbox
        .iter()
        .filter(|row| !row.start_waits.is_empty())
        .map(|row| {
            let issue = row.issue_number;
            let reasons: Vec<_> = row
                .start_waits
                .iter()
                .map(|wait| {
                    let since = times.since(issue, wait.code).map(str::to_string);
                    WaitReason {
                        code: wait.code,
                        message: wait.message.clone(),
                        seconds: since.as_deref().and_then(passed),
                        since,
                        until: wait.until.clone(),
                        blocked_by: wait.blocked_by.clone(),
                    }
                })
                .collect();
            let since = queued_at(issue).or_else(|| {
                let oldest = reasons.iter().max_by_key(|reason| reason.seconds)?;
                oldest.since.clone()
            });
            let seconds = since.as_deref().and_then(passed);
            let (goals, milestones) = concerned(state, themes, issue);
            WaitingIssue {
                issue_number: issue,
                passed_limits: seconds
                    .map(|seconds| passed_limits(state, seconds))
                    .unwrap_or_default(),
                since,
                seconds,
                reasons,
                goals,
                milestones,
                bundle_gaps: bundle_gaps(issue, &declared_bundle(row, bundle), monitor, &standing),
            }
        })
        .collect();
    rows.sort_by_key(|row| (std::cmp::Reverse(row.seconds), row.issue_number));
    rows
}

/// The Issues that the one in `row` says it starts together with. Once it is
/// not ready to start, the scheduler lists only those that would go along.
fn declared_bundle(
    row: &crate::scheduler::SchedulerInboxSummary,
    declared: &dyn Fn(u64) -> Vec<u64>,
) -> BTreeSet<u64> {
    let mut members: BTreeSet<_> = row
        .dependency
        .iter()
        .flat_map(|dependency| dependency.bundle_with.iter().copied())
        .collect();
    // What a member of another bundle says about its own has no effect.
    let is_member = row
        .start_waits
        .iter()
        .any(|wait| wait.code == IssueStartWaitCode::BundledWith && !wait.blocked_by.is_empty());
    if !is_member {
        members.extend(declared(row.issue_number));
    }
    members
}

/// The goals and milestones that `issue` belongs to, by their ids.
fn concerned(
    state: &PmPlanningState,
    themes: &PlanThemes,
    issue: u64,
) -> (Vec<String>, Vec<String>) {
    let mut goals: BTreeSet<_> = state
        .goals
        .iter()
        .filter(|goal| themes.holds(goal.theme, issue))
        .map(|goal| goal.id.clone())
        .collect();
    let mut milestones: BTreeSet<_> = state
        .milestones
        .iter()
        .filter(|milestone| milestone.issues.contains(&issue))
        .map(|milestone| milestone.id.clone())
        .collect();
    for link in state
        .roadmap_items
        .iter()
        .filter(|link| link.issues.contains(&issue))
    {
        goals.extend(link.goal_id.clone());
        milestones.extend(link.milestone_id.clone());
    }
    (
        goals.into_iter().collect(),
        milestones.into_iter().collect(),
    )
}

fn passed_limits(state: &PmPlanningState, waited: u64) -> Vec<PassedLimit> {
    state
        .policies
        .iter()
        .flat_map(|policy| {
            [
                ("sla_seconds", policy.sla_seconds),
                ("starvation_after_seconds", policy.starvation_after_seconds),
            ]
            .into_iter()
            .filter_map(|(limit, seconds)| {
                Some(PassedLimit {
                    policy: policy.id.clone(),
                    limit,
                    seconds: seconds.filter(|seconds| waited > *seconds)?,
                })
            })
        })
        .collect()
}

fn bundle_gaps(
    primary: u64,
    members: &BTreeSet<u64>,
    monitor: &SchedulerAgentStatus,
    standing: &dyn Fn(u64) -> Option<IssueStanding>,
) -> Vec<BundleGap> {
    members
        .iter()
        .filter_map(|&member| {
            let row = monitor.inbox.iter().find(|row| row.issue_number == member);
            let elsewhere = row
                .and_then(|row| row.dependency.as_ref()?.bundled_with)
                .is_some_and(|other| other != primary);
            let at_work = monitor.active_launches.contains(&member)
                || row.is_some_and(|row| {
                    matches!(
                        row.state,
                        MonitorInboxState::Launching | MonitorInboxState::Launched
                    )
                });
            let reason = if standing(member).is_some_and(|state| state != IssueStanding::Open) {
                "closed"
            } else if elsewhere {
                "in_another_bundle"
            } else if at_work {
                "worked_on_alone"
            } else {
                return None;
            };
            Some(BundleGap {
                issue_number: member,
                reason,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn at(text: &str) -> UtcTimestamp {
        UtcTimestamp::parse_rfc3339(text).unwrap()
    }

    fn wait(code: IssueStartWaitCode) -> IssueStartWait {
        serde_json::from_value(json!({"code": code, "message": "Waits."})).unwrap()
    }

    /// Issue #9157 AC-1: what is read back is what was noted.
    #[test]
    fn a_wait_keeps_its_beginning_until_it_ends() {
        use IssueStartWaitCode::{Dependency, SlotsFull};
        let noted = WaitTimes::default().follow(
            &[(9, vec![wait(Dependency), wait(Dependency)]), (5, vec![])],
            "2026-12-26T00:00:00Z",
        );
        let restarted: WaitTimes =
            serde_json::from_slice(&serde_json::to_vec(&noted).unwrap()).unwrap();
        let later = restarted.follow(
            &[(9, vec![wait(SlotsFull), wait(Dependency)])],
            "2026-12-26T01:00:00Z",
        );
        assert_eq!(later.since(9, Dependency), Some("2026-12-26T00:00:00Z"));
        assert_eq!(later.since(9, SlotsFull), Some("2026-12-26T01:00:00Z"));
        assert_eq!(later.since(5, Dependency), None);
        let ended = later.follow(&[(9, vec![wait(SlotsFull)])], "2026-12-26T02:00:00Z");
        let again = ended.follow(&[(9, vec![wait(Dependency)])], "2026-12-26T03:00:00Z");
        assert_eq!(again.since(9, Dependency), Some("2026-12-26T03:00:00Z"));
    }

    /// Issue #9157 AC-2 to AC-4.
    #[test]
    fn the_longest_wait_comes_first_with_its_goal_its_bundle_and_its_limit() {
        let mut state: PmPlanningState = serde_json::from_value(json!({
            "schema_version": 1,
            "roadmap_items": [{"id": "l", "goal_id": "g", "milestone_id": "m", "issues": [9]}],
            "milestones": [{"id": "direct", "issues": [9]}],
            "policies": [{"id": "p", "version": 1, "starvation_after_seconds": 3600}],
        }))
        .unwrap();
        let mut monitor = SchedulerState::new(Default::default()).agent_status();
        monitor.inbox = serde_json::from_value(json!([
            {"issue_number": 4, "state": "queued", "attempts": 0,
             "start_waits": [{"code": "slots_full", "message": "Waits."}]},
            {"issue_number": 9, "state": "queued", "attempts": 0,
             "start_waits": [{"code": "dependency", "message": "Waits.", "blocked_by": [4]}],
             "dependency": {"blocked_by": [], "cycle": false, "bundle_with": [10, 11, 12, 13]}},
            {"issue_number": 11, "state": "launched", "attempts": 0},
            {"issue_number": 12, "state": "bundled_with", "attempts": 0,
             "dependency": {"blocked_by": [], "cycle": false, "bundle_with": [], "bundled_with": 7}},
            {"issue_number": 13, "state": "bundled_with", "attempts": 0,
             "dependency": {"blocked_by": [], "cycle": false, "bundle_with": [], "bundled_with": 9}}
        ]))
        .unwrap();
        let times = WaitTimes::default().follow(
            &[(9, vec![wait(IssueStartWaitCode::Dependency)])],
            "2026-12-26T00:00:00Z",
        );
        let before = serde_json::to_value(&monitor).unwrap();
        let standing = |issue| {
            Some(if issue == 10 {
                IssueStanding::Closed
            } else {
                IssueStanding::Open
            })
        };
        let now = at("2026-12-26T02:00:00Z");
        let rows = waiting_issues(
            &state,
            &PlanThemes::default(),
            &monitor,
            &times,
            &standing,
            &|_| Vec::new(),
            now,
        );
        assert_eq!(rows.len(), 2, "only what waits has a row");
        let first = &rows[0];
        assert_eq!((first.issue_number, first.seconds), (9, Some(7_200)));
        assert_eq!(first.reasons[0].blocked_by, [4]);
        assert_eq!(first.goals, ["g"]);
        assert_eq!(first.milestones, ["direct", "m"]);
        assert_eq!(first.passed_limits.len(), 1);
        assert_eq!(first.passed_limits[0].limit, "starvation_after_seconds");
        let gaps: Vec<_> = first
            .bundle_gaps
            .iter()
            .map(|gap| (gap.issue_number, gap.reason))
            .collect();
        assert_eq!(
            gaps,
            [
                (10, "closed"),
                (11, "worked_on_alone"),
                (12, "in_another_bundle")
            ]
        );
        assert_eq!(rows[1].seconds, None, "no scan has seen it wait yet");
        assert_eq!(serde_json::to_value(&monitor).unwrap(), before);

        state.policies.clear();
        let rows = waiting_issues(
            &state,
            &PlanThemes::default(),
            &monitor,
            &times,
            &standing,
            &|_| Vec::new(),
            now,
        );
        assert!(rows.iter().all(|row| row.passed_limits.is_empty()));
    }

    /// pm-agent FR-219: a goal can name a theme without a link, a closed member
    /// can be missing from the saved Issues or still open there, and an Issue
    /// that is not ready still says which ones it starts with.
    #[test]
    fn the_themes_and_the_issue_itself_fill_what_the_scheduler_leaves_out() {
        use crate::pm_policy::theme_progress::tests::{client, sub_issue};
        use gwt_github::IssueState::{Closed, Open};
        let state: PmPlanningState = serde_json::from_value(json!({
            "schema_version": 1,
            "goals": [{"id": "g", "theme": 7}, {"id": "other"}],
        }))
        .unwrap();
        let themes = PlanThemes::read(
            &state,
            &client(vec![
                sub_issue(9, Open, false),
                sub_issue(10, Closed, false),
                sub_issue(11, Closed, true),
            ]),
        );
        let mut monitor = SchedulerState::new(Default::default()).agent_status();
        monitor.inbox = serde_json::from_value(json!([
            {"issue_number": 8, "state": "queued", "attempts": 0,
             "start_waits": [{"code": "bundled_with", "message": "Waits.", "blocked_by": [9]}]},
            {"issue_number": 9, "state": "not_ready", "attempts": 0,
             "start_waits": [{"code": "not_ready", "message": "Waits."}]},
        ]))
        .unwrap();
        let rows = waiting_issues(
            &themes.members_added(&state),
            &themes,
            &monitor,
            &WaitTimes::default(),
            &|issue| (issue == 10).then_some(IssueStanding::Open),
            &|issue| {
                if issue == 9 {
                    vec![10, 11, 12]
                } else {
                    vec![10]
                }
            },
            at("2026-12-26T02:00:00Z"),
        );
        assert_eq!(rows[1].goals, ["g"]);
        let gaps = |row: &WaitingIssue| -> Vec<_> {
            row.bundle_gaps
                .iter()
                .map(|gap| (gap.issue_number, gap.reason))
                .collect()
        };
        assert_eq!(gaps(&rows[1]), [(10, "closed"), (11, "closed")]);
        assert_eq!(gaps(&rows[0]), [], "it goes along with #9");
    }
}
