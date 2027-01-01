//! How work ended, per kind of work, level, model and tool (Issue #9052, the
//! launch-resolver specification FR-017).
//!
//! An agent is only a name, so a result belongs to what did the work. Each
//! start and each landing of an Issue adds one line to a small file beside the
//! project's Issues settings; nothing is read again until somebody asks.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{
    agent_names::{PresetKind, Proficiency},
    own_decisions::Said,
};

pub(crate) mod endings;
pub(crate) mod history;
pub mod levels;
pub mod merges;
pub mod scores;
pub mod timing;

/// What decided which tool work started on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChosenBy {
    /// The Project Manager or a person named it for the Issue.
    Named,
    /// It was drawn; see [`ToolChoice::chances`].
    Draw,
    /// No other tool could take the work.
    OnlyOne,
    /// A person started the work with it.
    Hand,
    /// Something a newer gwt wrote.
    #[serde(other)]
    Other,
}

/// Why work started on its tool (launch-resolver FR-037).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolChoice {
    pub by: ChosenBy,
    /// How likely each tool in the draw was, in percent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub chances: BTreeMap<String, u32>,
    /// Why whoever named it did so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    /// gwt added the Issue. One that somebody made on GitHub has no such line.
    Created,
    Started {
        tool: String,
        /// Unset when the tool chose its own model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<PresetKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<Proficiency>,
        /// The Project Manager or a person returned the work before it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sent_back: bool,
        /// Tools at their usage limit then. Work that leaves one of them did
        /// not fail.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        limited: Vec<String>,
        /// When the Issue was put in the queue it started from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        queued_at: Option<String>,
        /// Unset for work that started before gwt drew its tools.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chosen: Option<ToolChoice>,
    },
    PrOpened,
    Landed {
        /// How long its tool itself worked on it, without what it waited for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worked_secs: Option<u64>,
    },
    /// An independent review of the work started.
    ReviewStarted {
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    /// That review said whether the work is right.
    ReviewEnded {
        reviewed_sha: String,
        passed: bool,
    },
    /// This Issue corrects what another one brought in (launch-resolver
    /// FR-037).
    Corrects {
        finished: u64,
    },
    /// Every gate of a merge without a person stood open.
    GatesPassed {
        pr_number: u64,
        reviewed_sha: String,
        checks: Vec<String>,
        attempts: u32,
    },
    /// GitHub merged a pull request that had passed the gates.
    Merged {
        pr_number: u64,
        merged_sha: String,
    },
    /// gwt saw the pull request of its own work merged; see [`endings`].
    MergeSeen {
        pr_number: u64,
        /// When GitHub merged it; unset where the scan did not read that.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        merged_at: Option<String>,
        /// As in [`Event::Landed`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worked_secs: Option<u64>,
    },
    /// The person was told that the task ended, or ended it.
    EndTold,
    /// What its pull request says that the agent decided without asking.
    OwnDecisions {
        said: Said,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Line {
    issue_number: u64,
    at: String,
    #[serde(flatten)]
    event: Event,
}

/// The results of one kind, level, model and tool: what the Project Manager
/// reads to choose the level the next Issue starts at. Always read a rate
/// together with `done`: a few Issues say little.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkResultRow {
    pub tool: String,
    pub model: Option<String>,
    pub kind: Option<PresetKind>,
    pub level: Option<Proficiency>,
    /// Issues whose work started here, before any of them was raised.
    pub started: u32,
    /// Issues that landed.
    pub done: u32,
    /// Those that landed without being returned or started over.
    pub first_try: u32,
    /// How often its work was returned.
    pub sent_back: u32,
    /// How often its work went on at a higher level. That level has its own
    /// row, where the Issue then lands.
    pub raised: u32,
    /// Issues that have used every attempt and not landed.
    pub gave_up: u32,
    /// From the Issue's first start to its landing, the median.
    pub median_minutes: Option<u64>,
}

const FILE: &str = "work-results.jsonl";

fn path(project_root: &Path) -> PathBuf {
    crate::scheduler_prefs_path_for_repo_path(project_root).with_file_name(FILE)
}

fn append(project_root: &Path, issue_number: u64, event: Event) -> io::Result<()> {
    let path = path(project_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut line = serde_json::to_string(&Line {
        issue_number,
        at: gwt_core::timestamp::UtcTimestamp::now().to_rfc3339(),
        event,
    })
    .map_err(io::Error::other)?;
    line.push('\n');
    // One write keeps lines of two processes apart.
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

/// What a session that starts work on an Issue runs as.
pub(crate) struct WorkStart<'a> {
    pub tool: &'a str,
    pub model: Option<&'a str>,
    pub kind: Option<PresetKind>,
    pub level: Option<Proficiency>,
    pub sent_back: bool,
    pub limited: Vec<String>,
    pub queued_at: Option<String>,
    pub chosen: Option<ToolChoice>,
}

pub(crate) fn record_start(
    project_root: &Path,
    issue_number: u64,
    start: WorkStart<'_>,
) -> io::Result<()> {
    let event = Event::Started {
        tool: start.tool.to_string(),
        model: start.model.map(str::to_string),
        kind: start.kind,
        level: start.level,
        sent_back: start.sent_back,
        limited: start.limited,
        queued_at: start.queued_at,
        chosen: start.chosen,
    };
    append(project_root, issue_number, event)
}

/// The time an Issue came to be and the time of its pull request are for the
/// numbers alone, so what they belong to goes on without them.
pub fn record_created(project_root: &Path, issue_number: u64) {
    if let Err(error) = append(project_root, issue_number, Event::Created) {
        tracing::warn!(%error, issue_number, "when this task was added could not be recorded");
    }
}

pub(crate) fn record_pr_opened(project_root: &Path, issue_number: u64) {
    if let Err(error) = append(project_root, issue_number, Event::PrOpened) {
        tracing::warn!(%error, issue_number, "when this pull request was opened could not be recorded");
    }
}

pub(crate) fn record_own_decisions(project_root: &Path, issue_number: u64, said: Said) {
    if let Err(error) = append(project_root, issue_number, Event::OwnDecisions { said }) {
        tracing::warn!(%error, issue_number, "what the agent decided by itself could not be recorded");
    }
}

/// What the last pull request of the work on this Issue said of the decisions
/// its agent made without asking.
pub fn own_decisions_said(project_root: &Path, issue_number: u64) -> io::Result<Option<Said>> {
    let own = read(project_root)?
        .into_iter()
        .rev()
        .filter(|line| line.issue_number == issue_number);
    Ok(own.into_iter().find_map(|line| match line.event {
        Event::OwnDecisions { said } => Some(said),
        _ => None,
    }))
}

pub(crate) fn record_landing(project_root: &Path, issue_number: u64) -> io::Result<()> {
    let worked_secs = scores::worked_secs(project_root, issue_number);
    append(project_root, issue_number, Event::Landed { worked_secs })
}

fn read(project_root: &Path) -> io::Result<Vec<Line>> {
    read_file(&path(project_root))
}

fn read_file(path: &Path) -> io::Result<Vec<Line>> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    // A line cut short by a crash, or written by a newer gwt, is one result
    // less and not a reason to show none.
    Ok(content
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

/// The tool that last started work on this Issue, which a review of that work
/// stays away from (launch-resolver FR-022).
pub fn last_tool(project_root: &Path, issue_number: u64) -> Option<String> {
    read(project_root)
        .ok()?
        .into_iter()
        .rev()
        .filter(|line| line.issue_number == issue_number)
        .find_map(|line| match line.event {
            // Work on the key of another company is that company's, also after
            // the key was turned off.
            Event::Started { tool, model, .. } => Some(
                crate::execution_environments::companies::tool_that_worked(&tool, model.as_deref()),
            ),
            _ => None,
        })
}

/// The tool that work on an Issue started with last, over all its starts in a
/// row there. A start that says nothing about who chose was one by hand.
pub(crate) struct LastStarts {
    pub tool: String,
    /// When the last of them was.
    pub at: String,
    /// Whether a person started one of them. gwt starts such work again on the
    /// same tool, which does not make it gwt's own choice.
    pub by_hand: bool,
    /// The tools of the starts before, the latest first.
    pub before: Vec<String>,
}

pub(crate) fn last_starts(project_root: &Path, issue_number: u64) -> Option<LastStarts> {
    let lines = read(project_root).unwrap_or_default();
    let mut starts = lines.into_iter().rev().filter_map(|line| match line.event {
        Event::Started { tool, chosen, .. } if line.issue_number == issue_number => {
            let by_hand = chosen.is_none_or(|chosen| chosen.by == ChosenBy::Hand);
            Some((tool, line.at, by_hand))
        }
        _ => None,
    });
    let (tool, at, by_hand) = starts.next()?;
    let before: Vec<_> = starts.collect();
    let by_hand = by_hand
        || (before.iter())
            .take_while(|(before, _, _)| *before == tool)
            .any(|(_, _, by_hand)| *by_hand);
    let before = before.into_iter().map(|(before, _, _)| before).collect();
    Some(LastStarts {
        tool,
        at,
        by_hand,
        before,
    })
}

/// One Issue whose work landed, as its last landing recorded it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FinishedTask {
    pub issue_number: u64,
    /// Unset when the project's Issue cache does not have it.
    pub title: Option<String>,
    /// What worked on it when it landed.
    pub tool: String,
    pub model: Option<String>,
    pub landed_at: String,
    /// From its first start to this landing.
    pub minutes: Option<u64>,
    /// The pull request that brought the work in, where gwt saw it merged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<u64>,
    /// How many things its agent decided without asking.
    #[serde(skip_serializing_if = "is_zero")]
    pub own_decisions: usize,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// What the Tasks screen shows of finished work, read from the file once.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FinishedWork {
    pub rows: Vec<WorkResultRow>,
    /// How each tool does, and how likely the draw takes it now.
    pub tools: Vec<scores::ToolStanding>,
    /// The latest first, at most [`FINISHED_LIMIT`].
    pub finished: Vec<FinishedTask>,
    /// What the person calls each local model among the tools of the two lists.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub names: BTreeMap<String, String>,
}

pub const FINISHED_LIMIT: usize = 200;

pub fn finished_work(project_root: &Path) -> io::Result<FinishedWork> {
    let cache = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
    let mut finished = finished(&read(project_root)?, &closed_in(&cache));
    finished.truncate(FINISHED_LIMIT);
    // Without the Board the list still says what finished.
    let decided = if finished.is_empty() {
        Default::default()
    } else {
        crate::own_decisions::read(project_root).unwrap_or_else(|error| {
            tracing::warn!(%error, "what the agents decided by themselves could not be read");
            Default::default()
        })
    };
    for task in &mut finished {
        task.own_decisions = decided.get(&task.issue_number).map_or(0, Vec::len);
        task.title = crate::issue_cache::load_issue_title_from_cache(&cache, task.issue_number);
    }
    let rows = summarize(project_root)?;
    let tools = (rows.iter().map(|row| &row.tool)).chain(finished.iter().map(|task| &task.tool));
    let names = tools
        .filter(|tool| crate::execution_environments::local_models::is_local_model(tool))
        .map(|tool| (tool.clone(), crate::execution_environments::tool_name(tool)))
        .collect();
    Ok(FinishedWork {
        names,
        rows,
        // An unreadable list of accounts hides no finished work.
        tools: tool_standings(project_root).unwrap_or_else(|error| {
            tracing::warn!(%error, "how each tool does could not be read");
            Vec::new()
        }),
        finished,
    })
}

/// How each tool of the project does, and how likely the draw takes it now.
pub fn tool_standings(project_root: &Path) -> io::Result<Vec<scores::ToolStanding>> {
    let prefs =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project_root))?;
    let store = crate::execution_environments::load_for_work()?;
    Ok(prefs.tool_standings(&store, &scores::scores(project_root)?))
}

/// How many tasks landed since `start`. A time ahead of the clock is not one:
/// the clock was set back since.
pub fn finished_since(
    project_root: &Path,
    start: gwt_core::timestamp::UtcTimestamp,
) -> io::Result<usize> {
    let now = gwt_core::timestamp::UtcTimestamp::now();
    let cache = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
    let tasks = finished(&read(project_root)?, &closed_in(&cache));
    Ok(tasks
        .iter()
        .filter_map(|task| gwt_core::timestamp::UtcTimestamp::parse_rfc3339(&task.landed_at))
        .filter(|landed| (start..=now).contains(landed))
        .count())
}

/// Whether the last read of GitHub saw the Issue closed.
fn closed_in(cache: &Path) -> impl Fn(u64) -> bool + '_ {
    move |number| crate::issue_cache::issue_is_open_in_cache(cache, number) == Some(false)
}

/// An agent says that its task landed, or its pull request was merged and
/// somebody else, mostly the Project Manager, closed the Issue.
fn finished(lines: &[Line], closed: &dyn Fn(u64) -> bool) -> Vec<FinishedTask> {
    let mut merged: BTreeMap<u64, (&str, u64)> = BTreeMap::new();
    let mut running: BTreeMap<u64, (&str, Option<&str>, &str)> = BTreeMap::new();
    let mut landed: Vec<FinishedTask> = Vec::new();
    for line in lines {
        match &line.event {
            Event::Started { tool, model, .. } => {
                let since = running
                    .get(&line.issue_number)
                    .map_or(line.at.as_str(), |(_, _, since)| since);
                running.insert(line.issue_number, (tool, model.as_deref(), since));
                merged.remove(&line.issue_number);
            }
            Event::Merged { pr_number, .. } => {
                merged.insert(line.issue_number, (&line.at, *pr_number));
            }
            Event::Created
            | Event::PrOpened
            | Event::ReviewStarted { .. }
            | Event::ReviewEnded { .. }
            | Event::Corrects { .. }
            | Event::GatesPassed { .. }
            | Event::MergeSeen { .. }
            | Event::EndTold
            | Event::OwnDecisions { .. } => {}
            Event::Landed { .. } => {
                // A landing with no recorded start is older than this file.
                let Some((tool, model, since)) = running.remove(&line.issue_number) else {
                    continue;
                };
                landed.retain(|task| task.issue_number != line.issue_number);
                landed.push(FinishedTask {
                    issue_number: line.issue_number,
                    title: None,
                    tool: tool.to_string(),
                    model: model.map(str::to_string),
                    landed_at: line.at.clone(),
                    minutes: minutes(since, &line.at),
                    pr_number: merged.get(&line.issue_number).map(|(_, pr)| *pr),
                    own_decisions: 0,
                });
            }
        }
    }
    for (issue_number, (at, pr_number)) in merged {
        // Only what is still open in these records is looked up.
        if !running.contains_key(&issue_number) || !closed(issue_number) {
            continue;
        }
        if let Some((tool, model, since)) = running.remove(&issue_number) {
            landed.retain(|task| task.issue_number != issue_number);
            landed.push(FinishedTask {
                issue_number,
                title: None,
                tool: tool.to_string(),
                model: model.map(str::to_string),
                landed_at: at.to_string(),
                minutes: minutes(since, at),
                pr_number: Some(pr_number),
                own_decisions: 0,
            });
        }
    }
    // Work that started again is not finished.
    landed.retain(|task| !running.contains_key(&task.issue_number));
    landed.reverse();
    landed.sort_by_key(|task| {
        std::cmp::Reverse(gwt_core::timestamp::UtcTimestamp::parse_rfc3339(
            &task.landed_at,
        ))
    });
    landed
}

/// The results of every kind, level, model and tool that has worked on this project,
/// however few there are.
pub fn summarize(project_root: &Path) -> io::Result<Vec<WorkResultRow>> {
    let lines = read(project_root)?;
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let gave_up = issues_given_up(project_root)?;
    Ok(rows(&lines, &gave_up))
}

/// The Issues whose work used every attempt.
fn issues_given_up(project_root: &Path) -> io::Result<Vec<u64>> {
    let prefs =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project_root))?;
    Ok(prefs.out_of_attempts())
}

#[derive(Default)]
struct Tally {
    started: u32,
    done: u32,
    first_try: u32,
    sent_back: u32,
    raised: u32,
    gave_up: u32,
    minutes: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Worker {
    tool: String,
    model: Option<String>,
    kind: Option<PresetKind>,
    level: Option<Proficiency>,
}

/// One Issue's work since it last landed.
struct Run {
    worker: Worker,
    since: String,
    clean: bool,
    landed: bool,
}

fn minutes(since: &str, until: &str) -> Option<u64> {
    let parse = gwt_core::timestamp::UtcTimestamp::parse_rfc3339;
    let elapsed = parse(until)?.signed_duration_since(parse(since)?);
    u64::try_from(elapsed.whole_seconds()).ok().map(|s| s / 60)
}

fn rows(lines: &[Line], gave_up: &[u64]) -> Vec<WorkResultRow> {
    let mut tallies: Vec<(Worker, Tally)> = Vec::new();
    let mut tally = |worker: &Worker, change: &dyn Fn(&mut Tally)| {
        let index = tallies
            .iter()
            .position(|(known, _)| known == worker)
            .unwrap_or_else(|| {
                tallies.push((worker.clone(), Tally::default()));
                tallies.len() - 1
            });
        change(&mut tallies[index].1);
    };
    let mut runs: BTreeMap<u64, Run> = BTreeMap::new();
    for line in lines {
        match &line.event {
            Event::Started {
                tool,
                model,
                kind,
                level,
                sent_back,
                limited,
                ..
            } => {
                // Another company's work is not counted for Claude Code.
                let tool = &crate::execution_environments::companies::tool_that_worked(
                    tool,
                    model.as_deref(),
                );
                let worker = Worker {
                    tool: tool.clone(),
                    model: model.clone(),
                    kind: *kind,
                    level: *level,
                };
                let before = runs.remove(&line.issue_number);
                // Work that starts again after it landed was returned too.
                let returned = *sent_back || before.as_ref().is_some_and(|run| run.landed);
                let goes_on = before.as_ref().is_some_and(|run| !run.landed);
                tally(&worker, &|tally| tally.started += u32::from(!goes_on));
                if let Some(run) = &before {
                    let raised = goes_on && run.worker.level < worker.level;
                    tally(&run.worker, &|tally| {
                        tally.sent_back += u32::from(returned);
                        tally.raised += u32::from(raised);
                    });
                }
                let (since, clean) = match before {
                    None => (line.at.clone(), !sent_back),
                    Some(run) => {
                        let left_a_limit =
                            run.worker.tool != *tool && limited.contains(&run.worker.tool);
                        (run.since, run.clean && !returned && left_a_limit)
                    }
                };
                runs.insert(
                    line.issue_number,
                    Run {
                        worker,
                        since,
                        clean,
                        landed: false,
                    },
                );
            }
            Event::Created
            | Event::PrOpened
            | Event::ReviewStarted { .. }
            | Event::ReviewEnded { .. }
            | Event::Corrects { .. }
            | Event::GatesPassed { .. }
            | Event::Merged { .. }
            | Event::MergeSeen { .. }
            | Event::EndTold
            | Event::OwnDecisions { .. } => {}
            Event::Landed { .. } => {
                // A landing with no recorded start is older than this file.
                let Some(run) = runs.get_mut(&line.issue_number).filter(|run| !run.landed) else {
                    continue;
                };
                run.landed = true;
                let elapsed = minutes(&run.since, &line.at);
                let clean = run.clean;
                tally(&run.worker, &|tally| {
                    tally.done += 1;
                    tally.first_try += u32::from(clean);
                    tally.minutes.extend(elapsed);
                });
            }
        }
    }
    for (issue_number, run) in &runs {
        if !run.landed && gave_up.contains(issue_number) {
            tally(&run.worker, &|tally| tally.gave_up += 1);
        }
    }
    tallies
        .into_iter()
        .map(|(worker, mut tally)| {
            tally.minutes.sort_unstable();
            WorkResultRow {
                tool: worker.tool,
                model: worker.model,
                kind: worker.kind,
                level: worker.level,
                started: tally.started,
                done: tally.done,
                first_try: tally.first_try,
                sent_back: tally.sent_back,
                raised: tally.raised,
                gave_up: tally.gave_up,
                median_minutes: tally.minutes.get(tally.minutes.len() / 2).copied(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: u32) -> String {
        format!("2026-12-24T01:{minute:02}:00Z")
    }

    fn started(issue_number: u64, minute: u32, tool: &str) -> Line {
        Line {
            issue_number,
            at: at(minute),
            event: Event::Started {
                tool: tool.into(),
                model: (tool == "claude").then(|| "opus".into()),
                kind: Some(PresetKind::Implementation),
                level: Some(Proficiency::Level2),
                sent_back: false,
                limited: Vec::new(),
                queued_at: None,
                chosen: None,
            },
        }
    }

    fn with(mut line: Line, returned: bool, at_limit: &[&str]) -> Line {
        if let Event::Started {
            sent_back, limited, ..
        } = &mut line.event
        {
            *sent_back = returned;
            *limited = at_limit.iter().map(|tool| tool.to_string()).collect();
        }
        line
    }

    fn landed(issue_number: u64, minute: u32) -> Line {
        Line {
            issue_number,
            at: at(minute),
            event: Event::Landed { worked_secs: None },
        }
    }

    fn row(rows: &[WorkResultRow], tool: &str) -> (u32, u32, u32, u32, Option<u64>) {
        let row = rows.iter().find(|row| row.tool == tool).unwrap();
        (
            row.done,
            row.first_try,
            row.sent_back,
            row.gave_up,
            row.median_minutes,
        )
    }

    #[test]
    fn work_that_went_on_with_another_company_counts_for_it_alone() {
        let mut by_glm = with(started(1, 5, "claude"), false, &["claude"]);
        if let Event::Started { model, .. } = &mut by_glm.event {
            *model = Some("glm-5.4".into());
        }
        let rows = rows(&[started(1, 0, "claude"), by_glm, landed(1, 9)], &[]);
        assert_eq!(row(&rows, "company-zai"), (1, 1, 0, 0, Some(9)));
        assert_eq!(row(&rows, "claude").0, 0);
    }

    /// launch-resolver AC-015: a result belongs to the tool, model and kind,
    /// and what returned or restarted the work is not a first try.
    #[test]
    fn results_are_counted_for_the_tool_model_and_kind_that_did_the_work() {
        let lines = [
            // Straight through.
            started(1, 0, "claude"),
            landed(1, 10),
            // The same landing reported twice is one.
            landed(1, 11),
            // Returned by the Project Manager, then done.
            started(2, 0, "claude"),
            with(started(2, 20, "claude"), true, &[]),
            landed(2, 30),
            // A usage limit is nobody's failure: whoever finished it, did it
            // at the first try.
            started(3, 0, "claude"),
            with(started(3, 5, "codex"), false, &["claude"]),
            landed(3, 8),
            // Started again after it had landed.
            started(4, 0, "codex"),
            landed(4, 4),
            started(4, 20, "claude"),
            // Stopped by itself, started over, and out of attempts.
            started(5, 0, "codex"),
            started(5, 9, "codex"),
            // Landed before this file existed.
            landed(6, 1),
        ];
        let rows = rows(&lines, &[5, 1]);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].model.as_deref(), Some("opus"));
        assert_eq!(rows[1].model, None, "the tool chose its own");
        assert_eq!(row(&rows, "claude"), (2, 1, 1, 0, Some(30)));
        assert_eq!(row(&rows, "codex"), (2, 2, 1, 1, Some(8)));
    }

    /// launch-resolver FR-017: an Issue raised after it was returned shows at
    /// both the level it started on and the one it landed on.
    #[test]
    fn an_issue_that_was_raised_shows_at_both_levels() {
        let at_level = |mut line: Line, wanted: Proficiency| {
            if let Event::Started { level, .. } = &mut line.event {
                *level = Some(wanted);
            }
            line
        };
        let lines = [
            at_level(started(1, 0, "claude"), Proficiency::Level1),
            at_level(
                with(started(1, 5, "claude"), true, &[]),
                Proficiency::Level2,
            ),
            landed(1, 9),
            at_level(started(2, 0, "claude"), Proficiency::Level2),
            landed(2, 3),
        ];
        let rows = rows(&lines, &[]);
        let counts: Vec<_> = rows
            .iter()
            .map(|row| {
                let level = row.level.unwrap() as usize + 1;
                let first = (row.started, row.first_try, row.sent_back, row.raised);
                (level, first, row.done)
            })
            .collect();
        assert_eq!(counts, [(1, (1, 0, 1, 1), 0), (2, (1, 1, 0, 0), 2)]);
    }

    #[test]
    fn a_finished_task_is_listed_once_with_what_worked_on_it_when_it_landed() {
        let lines = [
            landed(9, 0),
            started(1, 1, "claude"),
            started(2, 2, "claude"),
            started(1, 5, "codex"),
            landed(1, 11),
            landed(2, 12),
            landed(2, 13),
            started(3, 14, "codex"),
            landed(3, 20),
            started(3, 21, "codex"),
            started(1, 30, "claude"),
            landed(1, 34),
        ];
        let open = |_| false;
        let seen: Vec<_> = finished(&lines, &open)
            .into_iter()
            .map(|task| (task.issue_number, task.tool, task.model, task.minutes))
            .collect();
        assert_eq!(
            seen,
            [
                (1, "claude".into(), Some("opus".into()), Some(4)),
                (2, "claude".into(), Some("opus".into()), Some(10)),
            ],
            "the latest first; work that started again is not finished"
        );
        assert_eq!(finished(&lines[..5], &open)[0].minutes, Some(10));
    }

    #[test]
    fn a_merged_task_that_somebody_else_closed_is_finished_too() {
        let merged = |issue_number, minute| Line {
            issue_number,
            at: at(minute),
            event: Event::Merged {
                pr_number: 90 + issue_number,
                merged_sha: "abc".into(),
            },
        };
        let lines = [
            started(1, 1, "claude"),
            started(2, 2, "claude"),
            merged(1, 9),
            merged(2, 10),
            started(3, 11, "codex"),
            merged(3, 12),
            started(3, 13, "codex"),
        ];
        let seen: Vec<_> = finished(&lines, &|number| number != 2)
            .into_iter()
            .map(|task| (task.issue_number, task.minutes, task.pr_number))
            .collect();
        assert_eq!(
            seen,
            [(1, Some(8), Some(91))],
            "an open task goes on after its merge"
        );
    }

    #[test]
    fn a_project_without_results_reads_as_none_and_a_torn_line_hides_no_other() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(summarize(&root).unwrap(), []);
        assert!(!path(&root).exists(), "reading creates nothing");

        let kind = Some(PresetKind::Design);
        let start = WorkStart {
            tool: "claude",
            model: Some("fable"),
            kind,
            level: Some(Proficiency::Level3),
            sent_back: false,
            limited: Vec::new(),
            queued_at: None,
            chosen: None,
        };
        record_start(&root, 7, start).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(path(&root))
            .unwrap();
        file.write_all(b"{\"issue_number\":8,\n").unwrap();
        drop(file);
        record_landing(&root, 7).unwrap();
        assert_eq!(
            summarize(&root).unwrap(),
            [WorkResultRow {
                tool: "claude".into(),
                model: Some("fable".into()),
                kind,
                level: Some(Proficiency::Level3),
                started: 1,
                done: 1,
                first_try: 1,
                sent_back: 0,
                raised: 0,
                gave_up: 0,
                median_minutes: Some(0),
            }]
        );
    }
}
