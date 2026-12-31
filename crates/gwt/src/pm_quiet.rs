//! Why the PM of a project is woken at a scheduled tick.
//!
//! While the overall PM is in use, gwt compares what the PM could act on, and
//! nothing new means no turn (common-pm-per-terminal FR-026). Open work that
//! stays the same for a while is a reason of its own (pm-agent FR-206), and so
//! is planned work whose day has come (pm-agent FR-061).

use std::{collections::BTreeSet, io, path::Path};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

use crate::{
    decision_premises::Premises, AutonomousPhase, MonitorInboxState, SchedulerAgentStatus,
    SchedulerInboxItem, SchedulerState,
};

/// How long open work may stay the same before its PM looks at it. Each look
/// that changes nothing doubles the wait, up to [`STILL_MAX_SECS`].
pub const STILL_SECS: i64 = 30 * 60;
pub const STILL_MAX_SECS: i64 = 2 * 60 * 60;

/// How many due plans one wake names, and how much of each name.
const DUE_NAMES: usize = 3;
const DUE_NAME_CHARS: usize = 40;

/// What one scheduled tick knows about a project. The default is a PM that is
/// woken at every interval, with nothing due.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tick {
    /// Read only while the overall PM is in use.
    observation: Option<Observation>,
    /// Name and run time of the planned work whose day has come.
    due: Vec<(String, String)>,
}

/// What a PM could act on now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    snapshot: String,
    /// Work that should be moving. An Issue that waits for the user, or that
    /// is done, is not.
    open_work: bool,
}

/// What the PM was last woken for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    woken_at: Option<String>,
    /// Looks since the last change.
    #[serde(default)]
    still_looks: u32,
    /// The runs of planned work the PM was told of.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    told: BTreeSet<String>,
    /// The ones the last wake told it of.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    telling: BTreeSet<String>,
}

/// Why the PM is woken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// One round of supervision: the interval has passed, or something changed.
    Round,
    Still,
    /// Planned work whose day has come, by name.
    Due(Vec<String>),
}

impl Reason {
    pub fn instruction(&self) -> String {
        match self {
            Self::Round => crate::pm_registry::PM_PERIODIC_WAKE_INSTRUCTION.into(),
            Self::Still => crate::pm_registry::PM_STILL_WAKE_INSTRUCTION.into(),
            Self::Due(names) => format!(
                "{}{}{}",
                crate::pm_registry::PM_DUE_WAKE_PREFIX,
                names.join(", "),
                crate::pm_registry::PM_DUE_WAKE_SUFFIX
            ),
        }
    }
}

fn path(project_root: &Path) -> std::path::PathBuf {
    gwt_core::paths::gwt_project_dir_for_repo_path(project_root).join("project-state/pm-quiet.json")
}

/// SPEC #4093 FR-008 (Issue #3879): what a PM cycle can act on, reduced to a
/// fingerprint. Two cycles with the same fingerprint saw the same launches,
/// escalations, holds, queue, and inbox states, so the second learned nothing.
pub fn snapshot_fingerprint(status: &SchedulerAgentStatus) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("queue={}", status.queue.len()));
    lines.push(format!("active={:?}", status.active_launches));
    lines.push(format!("needs_human={:?}", status.needs_human));
    for wait in &status.assignment_waits {
        lines.push(format!("assign={}@{}", wait.issue_number, wait.since));
    }
    for hold in &status.provider_quota_holds {
        lines.push(format!("hold={}@{}", hold.provider, hold.reset_at));
    }
    for row in &status.inbox {
        lines.push(format!(
            "inbox={}:{:?}:{}:{}",
            row.issue_number,
            row.state,
            row.error_message.is_some(),
            row.launched_window_id.as_deref().unwrap_or("")
        ));
    }
    crate::pm_registry::pm_delivery_prompt_sha256(&lines.join("\n"))
}

/// `inbox` holds the project's Issues as the last scan saw them.
/// `standing_work` names the open questions of agents and the open concerns
/// that wait for the PM, `premises` what became of the questions that wait for the user.
fn observe(
    project_root: &Path,
    monitor: &SchedulerState,
    inbox: &[SchedulerInboxItem],
    premises: &Premises,
    standing_work: BTreeSet<String>,
) -> Observation {
    // As it is saved, so that what only one process holds is no change.
    let prefs = monitor.prefs();
    // The review of a change can end right after the PM looked, and the change
    // then waits for it. Nothing else about its Issue changes.
    let passed: BTreeSet<_> = prefs
        .autonomous_records
        .iter()
        .filter(|record| record.phase == AutonomousPhase::Delivering)
        .map(|record| (record.issue_number, record.reviewed_sha.clone()))
        .collect();
    let status = SchedulerState::with_prefs(Default::default(), prefs).agent_status();
    let mut lines = vec![
        format!("{passed:?}"),
        snapshot_fingerprint(&status),
        // A second one is news although the first still waits.
        format!(
            "{standing_work:?}:{}:{premises:?}",
            status.update_drain.is_some()
        ),
    ];
    // The inbox leaves out an open Issue that nobody queued. It is the PM's to
    // decide about, so a new one is news and an old one is open work.
    let mut unqueued = open_issues(project_root);
    for row in inbox {
        unqueued.remove(&row.issue.number);
    }
    let mut open_work = !standing_work.is_empty() || !unqueued.is_empty();
    lines.push(format!("{unqueued:?}"));
    let mut rows: Vec<&SchedulerInboxItem> = inbox.iter().collect();
    rows.sort_by_key(|row| row.issue.number);
    for row in rows {
        open_work |= !matches!(
            row.state,
            MonitorInboxState::NeedsHuman | MonitorInboxState::Merged | MonitorInboxState::Released
        );
        let reason = row.exclusion_reason.as_deref().unwrap_or_default();
        lines.push(format!(
            "{}:{:?}:{}:{}:{}:{}:{}",
            row.issue.number,
            row.state,
            row.error_message.is_some(),
            row.stuck.is_some(),
            row.launched_window_id.as_deref().unwrap_or_default(),
            reason.split_once(':').map_or(reason, |(kind, _)| kind),
            // managed-hooks-v2 FR-065: each change is news of its own.
            row.criteria_change
                .as_ref()
                .map_or("", |change| change.revision.as_str())
        ));
    }
    Observation {
        snapshot: crate::pm_registry::pm_delivery_prompt_sha256(&lines.join("\n")),
        open_work,
    }
}

/// The open Issues, as gwt read them last. Asks no network.
fn open_issues(project_root: &Path) -> BTreeSet<u64> {
    let root = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
    match gwt_github::Cache::new(root).list_summaries() {
        Ok(rows) => rows
            .iter()
            .filter(|row| row.state == gwt_github::IssueState::Open)
            .map(|row| row.number)
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "the open Issues could not be read for the PM's tick");
            BTreeSet::new()
        }
    }
}

fn due_work(project_root: &Path, now: &str) -> Vec<(String, String)> {
    let path = crate::pm_planning::planning_state_path_for_repo(project_root);
    let plan = match crate::pm_planning::load_planning_state(&path) {
        Ok(plan) => plan,
        Err(error) => {
            tracing::warn!(%error, "the plan could not be read for work that is due");
            return Vec::new();
        }
    };
    let Ok(now) = UtcTimestamp::parse_from_rfc3339(now) else {
        return Vec::new();
    };
    plan.recurring_items
        .into_iter()
        .filter_map(|item| {
            let run = item.next_run?;
            let due = UtcTimestamp::parse_from_rfc3339(&run).is_ok_and(|run| run <= now);
            due.then_some((item.id, run))
        })
        .collect()
}

impl Tick {
    /// Reads several stores, so call it off the GUI thread. `cached` is the
    /// inbox the project's daemon published last: a monitor read from disk
    /// holds none.
    pub fn read(
        project_root: &Path,
        monitor: &SchedulerState,
        cached: Option<Vec<SchedulerInboxItem>>,
        premises: &Premises,
        now: &str,
        standing_work: impl FnOnce() -> BTreeSet<String>,
    ) -> Self {
        let observe = || {
            let inbox = match cached {
                Some(cached) if monitor.inbox.is_empty() => cached,
                _ => monitor.inbox_view_at(now),
            };
            observe(project_root, monitor, &inbox, premises, standing_work())
        };
        Self {
            observation: crate::overall_pm::enabled().then(observe),
            due: due_work(project_root, now),
        }
    }

    /// Why the PM has to look now, or `None` when it need not be woken.
    pub fn reason(&self, project_root: &Path, now: &str) -> Option<Reason> {
        if crate::overall_pm::is_home(project_root) {
            // It has no Issues of its own to look at.
            return None;
        }
        if self.observation.is_none() && self.due.is_empty() {
            return Some(Reason::Round);
        }
        let seen = load(project_root);
        let names: Vec<String> = self
            .due
            .iter()
            .filter(|due| !seen.told.contains(&run_key(due)))
            .take(DUE_NAMES)
            .map(|(name, _)| {
                name.chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .take(DUE_NAME_CHARS)
                    .collect()
            })
            .collect();
        if !names.is_empty() {
            return Some(Reason::Due(names));
        }
        match &self.observation {
            Some(observation) => reason(&seen, observation, now),
            None => Some(Reason::Round),
        }
    }

    /// The PM is being woken for `reason`.
    pub fn woken(&self, project_root: &Path, reason: &Reason, now: &str) -> io::Result<()> {
        if self.observation.is_none() && self.due.is_empty() {
            return Ok(());
        }
        let before = load(project_root);
        let runs: BTreeSet<String> = self.due.iter().map(run_key).collect();
        let mut seen = Seen {
            // A run that got another date is forgotten.
            told: before.told.intersection(&runs).cloned().collect(),
            telling: BTreeSet::new(),
            ..before
        };
        match (reason, &self.observation) {
            (Reason::Due(_), _) => {
                seen.telling = self
                    .due
                    .iter()
                    .map(run_key)
                    .filter(|run| !seen.told.contains(run))
                    .take(DUE_NAMES)
                    .collect();
                seen.told.extend(seen.telling.iter().cloned());
            }
            (reason, Some(observation)) => {
                seen.still_looks = match reason {
                    Reason::Still => seen.still_looks.saturating_add(1),
                    _ => 0,
                };
                seen.snapshot = Some(observation.snapshot.clone());
                seen.woken_at = Some(now.to_string());
            }
            (_, None) => {}
        }
        save(project_root, &seen)
    }
}

/// One planned run: another date is another run.
fn run_key((name, run): &(String, String)) -> String {
    format!("{name}@{run}")
}

fn load(project_root: &Path) -> Seen {
    // Unreadable means that nothing was seen: one look too many, none too few.
    std::fs::read(path(project_root))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save(project_root: &Path, seen: &Seen) -> io::Result<()> {
    let bytes = serde_json::to_vec(seen).map_err(io::Error::other)?;
    let path = path(project_root);
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    gwt_core::atomic_file::write_atomic(&path, &bytes)
}

fn reason(seen: &Seen, observation: &Observation, now: &str) -> Option<Reason> {
    if seen.snapshot.as_deref() != Some(&observation.snapshot) {
        return Some(Reason::Round);
    }
    if !observation.open_work {
        return None;
    }
    let wait = (STILL_SECS << seen.still_looks.min(8)).min(STILL_MAX_SECS);
    let since = seen
        .woken_at
        .as_deref()
        .and_then(|at| UtcTimestamp::parse_from_rfc3339(at).ok());
    let now = UtcTimestamp::parse_from_rfc3339(now).ok()?;
    since
        .is_none_or(|since| now.whole_seconds_since(since) >= wait)
        .then_some(Reason::Still)
}

/// The wake never reached the PM, so it still has to look.
pub fn missed(project_root: &Path) {
    if !path(project_root).exists() {
        return;
    }
    let mut seen = load(project_root);
    for run in std::mem::take(&mut seen.telling) {
        seen.told.remove(&run);
    }
    seen.snapshot = None;
    if let Err(error) = save(project_root, &seen) {
        tracing::warn!(%error, "a missed PM wake could not be recorded");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;

    fn tick(snapshot: &str, open_work: bool, due: &[(&str, &str)]) -> Tick {
        Tick {
            observation: Some(Observation {
                snapshot: snapshot.into(),
                open_work,
            }),
            due: due
                .iter()
                .map(|(name, run)| (name.to_string(), run.to_string()))
                .collect(),
        }
    }

    fn look(root: &Path, tick: &Tick, now: &str) -> Option<Reason> {
        let reason = tick.reason(root, now);
        if let Some(reason) = &reason {
            tick.woken(root, reason, now).unwrap();
        }
        reason
    }

    /// AC-020, with the clock moved on.
    #[test]
    fn a_pm_looks_once_at_a_change_and_ever_more_rarely_at_open_work_that_stays() {
        let root = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(root.path().join("home"));
        let looks = |snapshot, open_work, times: &[&str]| -> Vec<Option<Reason>> {
            times
                .iter()
                .map(|time| {
                    let now = format!("2026-12-26T{time}:00Z");
                    look(root.path(), &tick(snapshot, open_work, &[]), &now)
                })
                .collect()
        };
        assert_eq!(
            looks(
                "a",
                true,
                &["00:00", "00:01", "00:29", "00:30", "01:29", "01:30"]
            ),
            [
                Some(Reason::Round),
                None,
                None,
                Some(Reason::Still),
                None,
                Some(Reason::Still)
            ]
        );
        assert_eq!(
            looks("a", true, &["03:29", "03:30", "05:29", "05:30"]),
            [None, Some(Reason::Still), None, Some(Reason::Still)]
        );
        assert_eq!(
            looks("b", true, &["05:31", "05:32", "06:01"]),
            [Some(Reason::Round), None, Some(Reason::Still)]
        );
        assert_eq!(
            looks("c", false, &["06:02", "06:32", "23:00"]),
            [Some(Reason::Round), None, None]
        );
    }

    /// AC-020: a change that passed its review waits for the PM to merge it.
    #[test]
    fn a_review_that_passed_is_news_and_each_commit_is_news_once() {
        let root = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(root.path().join("home"));
        let seen = |phase: &str, sha: &str| {
            let record = serde_json::json!({
                "issue_number": 2, "phase": phase, "reviewed_sha": sha
            });
            let monitor = SchedulerState::with_prefs(
                Default::default(),
                crate::SchedulerPrefs {
                    autonomous_records: vec![serde_json::from_value(record).unwrap()],
                    ..Default::default()
                },
            );
            observe(
                root.path(),
                &monitor,
                &[],
                &Default::default(),
                Default::default(),
            )
            .snapshot
        };
        let reviewing = seen("reviewing", "a");
        assert_eq!(seen("implementing", "a"), reviewing);
        let passed = seen("delivering", "a");
        assert_ne!(passed, reviewing);
        assert_eq!(seen("delivering", "a"), passed);
        assert_ne!(seen("delivering", "b"), passed);
    }

    #[test]
    fn a_missed_wake_and_an_unreadable_record_are_looked_at_again() {
        let root = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(root.path().join("home"));
        let root = root.path();
        let now = "2026-12-26T00:00:00Z";
        let quiet = tick("a", false, &[]);
        assert_eq!(look(root, &quiet, now), Some(Reason::Round));
        assert_eq!(quiet.reason(root, now), None);
        missed(root);
        assert_eq!(quiet.reason(root, now), Some(Reason::Round));
        std::fs::write(path(root), b"bad").unwrap();
        assert_eq!(quiet.reason(root, now), Some(Reason::Round));
    }

    #[test]
    fn planned_work_is_named_once_for_each_date() {
        let root = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(root.path().join("home"));
        let root = root.path();
        let now = "2026-12-26T00:00:00Z";
        let quiet = tick("a", false, &[]);
        look(root, &quiet, now);

        let runs = ["1", "2", "3", "4"].map(|name| (name, "2026-12-25T00:00:00Z"));
        let due = tick("a", false, &runs);
        let first = look(root, &due, now).unwrap();
        assert_eq!(first, Reason::Due(vec!["1".into(), "2".into(), "3".into()]));
        assert!(first.instruction().contains("1, 2, 3"));
        assert_eq!(look(root, &due, now), Some(Reason::Due(vec!["4".into()])));
        assert_eq!(look(root, &due, now), None);
        missed(root);
        assert_eq!(look(root, &due, now), Some(Reason::Due(vec!["4".into()])));

        let later = tick("a", false, &[("1", "2026-12-26T00:00:00Z")]);
        look(root, &later, now);
        assert_eq!(load(root).told.len(), 1, "earlier dates are forgotten");

        // With the overall PM off, the interval goes on as before.
        let off = Tick {
            observation: None,
            ..later
        };
        assert_eq!(look(root, &off, now), Some(Reason::Round));
        assert_eq!(Tick::default().reason(root, now), Some(Reason::Round));
    }

    #[test]
    fn work_is_due_once_its_saved_time_has_come() {
        let root = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(root.path().join("home"));
        let plan = crate::pm_planning::planning_state_path_for_repo(root.path());
        std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
        let recurring_items = [
            ("past", Some("2026-12-26T08:59:00+09:00")),
            ("now", Some("2026-12-26T09:00:00+09:00")),
            ("later", Some("2026-12-26T00:01:00Z")),
            ("unreadable", Some("Friday")),
            ("none", None),
        ]
        .map(|(id, next_run)| crate::pm_planning::RecurringItem {
            id: id.into(),
            next_run: next_run.map(Into::into),
            ..Default::default()
        })
        .to_vec();
        let saved = crate::pm_planning::PmPlanningState {
            recurring_items,
            ..Default::default()
        };
        std::fs::write(&plan, serde_json::to_vec(&saved).unwrap()).unwrap();
        let due = due_work(root.path(), "2026-12-26T00:00:00Z");
        let names: Vec<_> = due.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["past", "now"]);
    }
}
