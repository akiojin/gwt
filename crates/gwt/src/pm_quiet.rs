//! Why the PM of a project is woken at a scheduled tick.
//!
//! gwt compares what the PM could act on. While the overall PM is in use,
//! nothing new means no turn (common-pm-per-terminal FR-026). Without it, the
//! PM looks less and less often until something is new. Open work that
//! stays the same for a while is a reason of its own (pm-agent FR-206), and so
//! is planned work whose day has come (pm-agent FR-061).

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

use gwt_core::timestamp::UtcTimestamp;
use serde::{Deserialize, Serialize};

use crate::{
    decision_premises::Premises, AutonomousIssueRecord, AutonomousPhase, MonitorInboxState,
    SchedulerAgentStatus, SchedulerInboxItem, SchedulerState,
};

/// How long open work may stay the same before its PM looks at it. Each look
/// that changes nothing doubles the wait, up to [`STILL_MAX_SECS`].
pub const STILL_SECS: i64 = 30 * 60;
pub const STILL_MAX_SECS: i64 = 2 * 60 * 60;

/// How long a request to the PM that it was told of is no news, also when it
/// went away and came back: any sign of life of the agent ends one. It counts
/// from when the request was last there, noted at most every hour.
const ASKED_SECS: i64 = 4 * 60 * 60;
const ASKED_NOTED_SECS: i64 = 60 * 60;

/// How many due plans one wake names, and how much of each name.
const DUE_NAMES: usize = 3;
const DUE_NAME_CHARS: usize = 40;

/// What one scheduled tick knows about a project. The default is a PM that is
/// woken at every interval, with nothing due.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tick {
    /// `None` only where nothing was read.
    observation: Option<Observation>,
    /// The seconds between two rounds of a PM that works without the overall
    /// one: nobody else looks at what gwt does not see, such as GitHub.
    looks_every: Option<i64>,
    /// Name and run time of the planned work whose day has come.
    due: Vec<(String, String)>,
}

/// What a PM could act on now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    snapshot: String,
    /// What gwt asks the PM to decide. Apart from the snapshot, because one
    /// that has gone needs no look.
    asked: BTreeSet<String>,
    /// Work that should be moving. An Issue that waits for the user, or that
    /// is done, is not.
    open_work: bool,
    /// The Issues whose agents rest for a reason that gwt knows. No news by
    /// itself: what follows from it changes the snapshot.
    rests: BTreeSet<u64>,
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
    /// The requests the PM was told of, with the time they were last there.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    asked: BTreeMap<String, String>,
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
    /// A round although nothing changed since the last one.
    Again,
    Still,
    /// Planned work whose day has come, by name.
    Due(Vec<String>),
}

impl Reason {
    pub fn instruction(&self) -> String {
        match self {
            Self::Round => crate::pm_registry::PM_PERIODIC_WAKE_INSTRUCTION.into(),
            Self::Again => crate::pm_registry::PM_AGAIN_WAKE_INSTRUCTION.into(),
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
    path_in(&gwt_core::paths::gwt_project_dir_for_repo_path(
        project_root,
    ))
}

fn path_in(project: &Path) -> std::path::PathBuf {
    project.join("project-state/pm-quiet.json")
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
    now: &str,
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
    let asked = prefs.autonomous_records.iter().filter_map(asked).collect();
    let rests = (prefs.autonomous_records.iter())
        .filter(|record| rests_for_a_reason(record, now))
        .map(|record| record.issue_number)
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
        asked,
        open_work,
        rests,
    }
}

/// Whether the agent of an Issue has nothing to do because something else comes
/// first: its review, its merge, a person, or what it or the Project Manager
/// said it waits for (pm-agent FR-224).
fn rests_for_a_reason(record: &AutonomousIssueRecord, now: &str) -> bool {
    !matches!(
        record.phase,
        AutonomousPhase::Idle | AutonomousPhase::Implementing
    ) || crate::scheduler::autonomous_wait_in_force(record, now)
}

/// Names what gwt asks the PM about one Issue. The same words about another
/// commit are another request. Words with a digit in them are not compared: a
/// count, a time, or the id an error gives each attempt.
fn asked(record: &AutonomousIssueRecord) -> Option<String> {
    let reason = &record.steering.as_ref()?.reason;
    // A review that could not run gives its commit up, and keeps it here.
    let tried = || Some(&record.review_attempts.as_ref()?.reviewed_sha);
    let commit = record.reviewed_sha.as_ref().or_else(tried);
    let of_a_word = |c: char| c.is_ascii_alphanumeric() || "-_:.".contains(c);
    let words: String = reason
        .split_inclusive(|c| !of_a_word(c))
        .filter(|word| !word.contains(|c: char| c.is_ascii_digit()))
        .collect();
    Some(crate::pm_registry::pm_delivery_prompt_sha256(&format!(
        "{}:{:?}:{:?}:{words}",
        record.issue_number, record.pr_number, commit
    )))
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
        let alone = !crate::overall_pm::enabled();
        let observe = || {
            let inbox = match cached {
                Some(cached) if monitor.inbox.is_empty() => cached,
                _ => monitor.inbox_view_at(now),
            };
            let mut standing_work = standing_work();
            if alone {
                // Nothing else wakes it for a message of another PM.
                standing_work.extend(messages(project_root));
            }
            observe(project_root, monitor, &inbox, premises, standing_work, now)
        };
        let is_home = crate::overall_pm::is_home(project_root);
        Self {
            observation: (!is_home).then(observe),
            looks_every: alone.then(|| interval(project_root)),
            due: due_work(project_root, now),
        }
    }

    /// Whether the agent of this Issue rests for a reason that gwt knows.
    /// Where nothing was read, nobody can say that it does not.
    pub fn rests_for_a_reason(&self, issue: u64) -> bool {
        (self.observation.as_ref()).is_none_or(|observation| observation.rests.contains(&issue))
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
            Some(observation) => {
                let reason = reason(&seen, observation, self.looks_every, now);
                if reason.is_none() {
                    still_asked(project_root, seen, observation, now);
                }
                reason
            }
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
                    Reason::Still | Reason::Again => seen.still_looks.saturating_add(1),
                    // Only a request is new: the work itself stayed the same.
                    _ if seen.snapshot.as_ref() == Some(&observation.snapshot) => seen.still_looks,
                    _ => 0,
                };
                seen.asked.retain(|_, told| is_known(told, now));
                let told = observation.asked.iter().cloned();
                seen.asked.extend(told.map(|asked| (asked, now.into())));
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
    load_from(&path(project_root))
}

fn load_from(path: &Path) -> Seen {
    // Unreadable means that nothing was seen: one look too many, none too few.
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save(project_root: &Path, seen: &Seen) -> io::Result<()> {
    save_to(&path(project_root), seen)
}

fn save_to(path: &Path, seen: &Seen) -> io::Result<()> {
    let bytes = serde_json::to_vec(seen).map_err(io::Error::other)?;
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    gwt_core::atomic_file::write_atomic(path, &bytes)
}

fn seconds_between(before: &str, now: &str) -> Option<i64> {
    let before = UtcTimestamp::parse_from_rfc3339(before).ok()?;
    let now = UtcTimestamp::parse_from_rfc3339(now).ok()?;
    Some(now.whole_seconds_since(before))
}

/// Also where the clock was set back a little since.
fn is_known(told: &str, now: &str) -> bool {
    seconds_between(told, now).is_some_and(|since| since.abs() < ASKED_SECS)
}

/// Note that the requests the PM was told of are there, so that one that comes
/// and goes between two looks stays known.
fn still_asked(project_root: &Path, mut seen: Seen, observation: &Observation, now: &str) {
    let mut is_old = false;
    for asked in &observation.asked {
        if let Some(told) = seen.asked.get_mut(asked) {
            if seconds_between(told, now).is_none_or(|since| since.abs() >= ASKED_NOTED_SECS) {
                *told = now.to_owned();
                is_old = true;
            }
        }
    }
    if is_old {
        if let Err(error) = save(project_root, &seen) {
            tracing::warn!(%error, "what the PM was asked could not be noted");
        }
    }
}

fn messages(project_root: &Path) -> Vec<String> {
    let project = gwt_core::paths::gwt_project_dir_for_repo_path(project_root);
    let messages = gwt_core::pm_peer::pending(&project).unwrap_or_default();
    let name = |message: gwt_core::pm_peer::PeerMessage| format!("message:{}", message.id);
    messages.into_iter().map(name).collect()
}

fn interval(project_root: &Path) -> i64 {
    let prefs = crate::pm_registry::pm_prefs_path_for_repo_path(project_root);
    crate::pm_registry::load_pm_prefs(&prefs)
        .map_or(crate::pm_registry::PM_LOOP_INTERVAL_DEFAULT_SECS, |prefs| {
            prefs.settings.loop_interval_secs_clamped()
        })
        .try_into()
        .unwrap_or(STILL_SECS)
}

/// How long the PM is left alone after `looks` that found nothing new.
fn wait(looks_every: Option<i64>, looks: u32) -> i64 {
    match looks_every {
        Some(interval) => (interval << looks.min(8)).min(STILL_SECS.max(interval)),
        None => (STILL_SECS << looks.min(8)).min(STILL_MAX_SECS),
    }
}

/// What `pm.status` says of a PM that gwt leaves alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Quiet {
    pub reason: &'static str,
    pub last_look_at: String,
    pub looks_without_a_change: u32,
    pub next_look_after_secs: i64,
}

/// `None` where the last look found something new, or there was none.
pub fn quiet(project_root: &Path) -> Option<Quiet> {
    let seen = load(project_root);
    seen.snapshot.as_ref().filter(|_| seen.still_looks > 0)?;
    let looks_every = (!crate::overall_pm::enabled()).then(|| interval(project_root));
    Some(Quiet {
        reason: "nothing_changed",
        last_look_at: seen.woken_at?,
        looks_without_a_change: seen.still_looks,
        next_look_after_secs: wait(looks_every, seen.still_looks),
    })
}

fn reason(
    seen: &Seen,
    observation: &Observation,
    looks_every: Option<i64>,
    now: &str,
) -> Option<Reason> {
    let new = |asked: &String| {
        !seen
            .asked
            .get(asked)
            .is_some_and(|told| is_known(told, now))
    };
    if seen.snapshot.as_deref() != Some(&observation.snapshot) || observation.asked.iter().any(new)
    {
        return Some(Reason::Round);
    }
    if !observation.open_work && looks_every.is_none() {
        return None;
    }
    let wait = wait(looks_every, seen.still_looks);
    let since = seen
        .woken_at
        .as_deref()
        .and_then(|at| UtcTimestamp::parse_from_rfc3339(at).ok());
    let now = UtcTimestamp::parse_from_rfc3339(now).ok()?;
    since
        .is_none_or(|since| now.whole_seconds_since(since) >= wait)
        .then_some(match looks_every {
            Some(_) => Reason::Again,
            None => Reason::Still,
        })
}

/// The wake never reached the PM, so it still has to look.
pub fn missed(project_root: &Path) {
    missed_at(&path(project_root));
}

/// The same, where the gwt folder of the project is known.
pub fn missed_in(project: &Path) {
    missed_at(&path_in(project));
}

fn missed_at(path: &Path) {
    if !path.exists() {
        return;
    }
    let mut seen = load_from(path);
    let due = std::mem::take(&mut seen.telling);
    for run in &due {
        seen.told.remove(run);
    }
    // What was asked at that wake was not heard either.
    if due.is_empty() {
        let woken_at = seen.woken_at.clone();
        seen.asked
            .retain(|_, told| Some(&*told) != woken_at.as_ref());
    }
    seen.snapshot = None;
    if let Err(error) = save_to(path, &seen) {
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
                asked: Default::default(),
                open_work,
                rests: Default::default(),
            }),
            looks_every: None,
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
                "2027-01-01T00:00:00Z",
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

    /// AC-020: what gwt asks the PM to decide is news once. An agent that goes
    /// on and stops again takes the request back and makes it anew.
    #[test]
    fn a_request_to_the_pm_is_news_once_and_adds_no_other_look() {
        let root = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(root.path().join("home"));
        let asks = |asked: &[(u64, &str, &str)]| {
            let records = asked.iter().map(|(issue, sha, reason)| {
                serde_json::from_value(serde_json::json!({
                    "issue_number": issue, "phase": "reviewing", "pr_number": 70,
                    "reviewed_sha": sha, "steering": (!reason.is_empty()).then(||
                        serde_json::json!({"reason": reason, "requested_at": "", "count": 1}))
                }))
                .unwrap()
            });
            let prefs = crate::SchedulerPrefs {
                autonomous_records: records.collect(),
                ..Default::default()
            };
            let monitor = SchedulerState::with_prefs(Default::default(), prefs);
            let none = Default::default();
            let mut observation = observe(
                root.path(),
                &monitor,
                &[],
                &none,
                Default::default(),
                "2027-01-01T00:00:00Z",
            );
            observation.open_work = true;
            Tick {
                looks_every: None,
                observation: Some(observation),
                due: vec![],
            }
        };
        let quiet = asks(&[(1, "a", ""), (2, "a", "")]);
        let first = asks(&[(1, "a", "Fixed 3 of 3 times"), (2, "a", "")]);
        let at = |minute: i64| {
            let start = UtcTimestamp::parse_from_rfc3339("2026-12-31T00:00:00Z").unwrap();
            (start + time::Duration::minutes(minute)).to_rfc3339()
        };
        // How often the PM looks in a day, asked every minute.
        let looks = |project: &str, tick: &dyn Fn(i64) -> Tick| {
            let project = root.path().join(project);
            (0..24 * 60)
                .filter(|minute| look(&project, &tick(*minute), &at(*minute)).is_some())
                .count()
        };
        let still = looks("still", &|_| quiet.clone());
        assert_eq!(looks("stands", &|_| first.clone()), still);
        // One that keeps coming and going is one news.
        for every in [1, 5, 10, 14, 21, 32, 40, 59] {
            let comes_and_goes = |minute| [&quiet, &first][(minute / every) as usize % 2].clone();
            let looks = looks(&format!("every {every}"), &comes_and_goes);
            assert_eq!(looks, still + 1, "every {every} minutes");
        }
        // gwt's reason can hold an error with another id each time.
        let refused = |minute: i64| {
            let id = format!("D4E{minute}:3F1A:{:X}", minute * 7919);
            let reason = format!(
                "CI retry readback unavailable: rate limit exceeded, request ID {id}, at 12:{:02}",
                minute % 60
            );
            asks(&[(1, "a", reason.as_str()), (2, "a", "")])
        };
        assert_eq!(looks("another id each time", &refused), still);

        let project = root.path().join("one");
        let mut minute = 0;
        let mut wakes = |tick: &Tick| {
            minute += 1;
            look(&project, tick, &at(minute)) == Some(Reason::Round)
        };
        assert!(wakes(&quiet));
        assert!(wakes(&first));
        assert!(!wakes(&quiet));
        assert!(!wakes(&asks(&[
            (1, "a", "Fixed 4 of 4 times"),
            (2, "a", "")
        ])));
        assert!(wakes(&asks(&[
            (1, "b", "Fixed 4 of 4 times"),
            (2, "a", "")
        ])));
        assert!(wakes(&asks(&[
            (1, "b", "No agent works on it"),
            (2, "a", "")
        ])));
        assert!(wakes(&asks(&[
            (1, "b", ""),
            (2, "a", "Fixed 3 of 3 times")
        ])));
        missed(&project);
        assert!(wakes(&asks(&[
            (1, "b", ""),
            (2, "a", "Fixed 3 of 3 times")
        ])));
        // Nor was the PM told of what is gone by the time it is woken again.
        missed(&project);
        assert!(wakes(&asks(&[(1, "b", ""), (2, "a", "")])));
        assert!(wakes(&asks(&[
            (1, "b", ""),
            (2, "a", "Fixed 3 of 3 times")
        ])));
        // A clock that is set back a little makes no news, and one that is set
        // back a day hides none.
        let known = asks(&[(1, "b", ""), (2, "a", "Fixed 3 of 3 times")]);
        assert_eq!(known.reason(&project, &at(0)), None);
        let yesterday = known.reason(&project, "2026-12-30T00:00:00Z");
        assert_eq!(yesterday, Some(Reason::Round));
        // Told again while it stands, it is remembered; gone for four hours, it is not.
        assert!(!load(&project).asked.is_empty());
        look(&project, &quiet, &at(5 * 60));
        assert!(load(&project).asked.is_empty());
        assert_eq!(look(&project, &first, &at(5 * 60 + 1)), Some(Reason::Round));
    }

    /// FR-026: a review that cannot run gives its commit up, and asks the PM.
    /// The same trouble with the next commit is another request.
    #[test]
    fn a_review_that_cannot_run_on_the_next_commit_is_another_request() {
        let root = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(root.path().join("home"));
        let given_up = |sha: &str| {
            let record = serde_json::from_value(serde_json::json!({
                "issue_number": 1, "phase": "reviewing", "pr_number": 70, "reviewed_sha": sha,
                "review_attempts": {"reviewed_sha": sha, "count": 2, "last_error": "",
                    "last_failed_at": "", "not_before": ""}
            }));
            let prefs = crate::SchedulerPrefs {
                autonomous_records: vec![record.unwrap()],
                ..Default::default()
            };
            let mut monitor = SchedulerState::with_prefs(Default::default(), prefs);
            monitor.record_review_failure(1, "it did not start", "2026-12-31T00:00:00Z");
            let none = Default::default();
            observe(
                root.path(),
                &monitor,
                &[],
                &none,
                Default::default(),
                "2027-01-01T00:00:00Z",
            )
            .asked
        };
        let first = given_up("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1");
        assert_eq!(first.len(), 1, "it asks");
        assert_eq!(given_up("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1"), first);
        assert_ne!(given_up("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb2"), first);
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

        assert_eq!(Tick::default().reason(root, now), Some(Reason::Round));
    }

    /// FR-026: a PM without the overall one looks on its own, and less often
    /// the longer nothing changes.
    #[test]
    fn a_pm_on_its_own_looks_less_often_while_nothing_changes() {
        let root = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(root.path().join("home"));
        let root = root.path();
        let start: UtcTimestamp = "2026-12-31T00:00:00Z".parse().unwrap();
        let mut looks = Vec::new();
        for minute in 0..12 * 60 {
            let now = (start + time::Duration::minutes(minute)).to_rfc3339_seconds();
            let on_its_own = Tick {
                looks_every: Some(60),
                // Something happens once.
                ..tick(if minute < 400 { "a" } else { "b" }, false, &[])
            };
            if let Some(reason) = look(root, &on_its_own, &now) {
                looks.push((minute, reason));
            }
        }
        let at = |among: std::ops::Range<i64>| -> Vec<i64> {
            let looks = looks.iter().map(|(minute, _)| *minute);
            looks.filter(|minute| among.contains(minute)).collect()
        };
        assert_eq!(at(0..100), [0, 1, 3, 7, 15, 31, 61, 91]);
        assert_eq!(at(400..440), [400, 401, 403, 407, 415, 431]);
        assert_eq!(looks.len(), 33, "and not 720");
        let news: Vec<i64> = looks
            .iter()
            .filter(|(_, reason)| *reason == Reason::Round)
            .map(|(minute, _)| *minute)
            .collect();
        assert_eq!(news, [0, 400]);
        let quiet = quiet(root).unwrap();
        assert_eq!(
            (quiet.reason, quiet.next_look_after_secs),
            ("nothing_changed", 30 * 60)
        );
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
