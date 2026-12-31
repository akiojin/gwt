//! How well each tool does work of each level, and how much more or less often
//! the draw takes it for that (launch-resolver FR-034, FR-035).
//!
//! Everything here is counted from the results file by this program. No agent
//! gives a mark, and the numbers that decide the weight stand together below.

use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, PoisonError},
    time::SystemTime,
};

use serde::Serialize;

use super::{append, path, read, read_file, Event, Line};
use crate::{
    agent_names::Proficiency,
    execution_environments::{
        companies::{tool_of, tool_of_session},
        local_models,
    },
};

/// With fewer pieces of finished work a tool is as likely as any other.
pub const ENOUGH_WORK: usize = 10;

/// Tools and models change, so only the latest work of a tool counts.
const LATEST_WORK: usize = 30;

/// Even the worst tool is tried now and then, and the best does not get it all.
const WEIGHTS: (f64, f64) = (0.25, 2.0);

/// Very short work does not hide poor work, nor the other way around.
const SPEEDS: (f64, f64) = (0.5, 2.0);

/// What one tool did on work of one level.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolScore {
    pub tool: String,
    pub level: Proficiency,
    /// The pieces of work that the numbers below are counted from.
    pub finished: usize,
    /// Those that nobody returned, before or after the merge.
    pub first_try: usize,
    /// How often a review, a person or the Project Manager returned its work.
    pub returned: usize,
    /// How often other work had to correct it after its merge.
    pub corrected: usize,
    /// Work that used every attempt.
    pub gave_up: usize,
    /// How long the tool itself worked, the median. Waiting is not in it.
    pub worked_minutes: Option<u64>,
    /// 1 for the average of the tools with enough work of the level, and more
    /// for better work.
    pub quality: f64,
    /// 1 for the usual time of the level, and more for a shorter one.
    pub speed: f64,
    /// How likely the draw takes it, next to 1 for a tool that is not known.
    pub weight: f64,
}

/// How one tool does on work of one level (launch-resolver FR-038).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolStanding {
    pub tool: String,
    pub name: String,
    pub level: Proficiency,
    pub model: String,
    /// How likely the draw takes it for the next work of this level, in
    /// percent. `None` while it takes no new work, as at its limit.
    pub chance: Option<u32>,
    /// The draw takes it only when no other tool has room: it runs on a key
    /// that was in use before gwt drew (tools-and-accounts FR-053).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last_resort: bool,
    /// `None` until it has finished something.
    pub score: Option<ToolScore>,
}

/// One piece of work as one tool did it.
#[derive(Debug, Clone, PartialEq)]
struct Work {
    tool: String,
    level: Option<Proficiency>,
    /// When this tool started on it.
    since: String,
    returned: usize,
    corrected: usize,
    worked_secs: Option<u64>,
    ended: Ended,
    /// The return that the next start brings is counted already.
    return_counted: bool,
    /// The commit that a review last returned.
    failed_sha: String,
    /// The line where it started again or ended last.
    line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    No,
    /// Its agent says that it is done.
    Landed,
    /// Its pull request was merged. The Issue can go on with the next one.
    Merged,
}

/// The work of every Issue: what is over, and what each Issue is at now.
#[derive(Debug, Default)]
struct Works {
    over: Vec<(u64, Work)>,
    now: BTreeMap<u64, Work>,
}

fn works(lines: &[Line]) -> Works {
    let mut works = Works::default();
    for (index, line) in lines.iter().enumerate() {
        let number = line.issue_number;
        match &line.event {
            Event::Started {
                tool,
                model,
                level,
                sent_back,
                ..
            } => {
                let tool = tool_of(tool, model.as_deref());
                let mut before = works.now.remove(&number);
                if let Some(work) = &mut before {
                    // Work that starts again after it landed was returned too.
                    let returned = *sent_back || work.ended == Ended::Landed;
                    if returned && !work.return_counted {
                        work.returned += 1;
                    }
                    if returned && work.tool == tool && work.level == *level {
                        work.return_counted = false;
                        work.ended = Ended::No;
                        work.line = index;
                    }
                }
                let goes_on = before.take_if(|work| {
                    work.ended == Ended::No && work.tool == tool && work.level == *level
                });
                // A tool that stopped at its limit did not fail: whoever
                // finishes the work, did it.
                works.over.extend(
                    before
                        .filter(|work| work.ended != Ended::No || work.returned > 0)
                        .map(|work| (number, work)),
                );
                let work = goes_on.unwrap_or_else(|| Work {
                    tool,
                    level: *level,
                    since: line.at.clone(),
                    returned: 0,
                    corrected: 0,
                    worked_secs: None,
                    ended: Ended::No,
                    return_counted: false,
                    failed_sha: String::new(),
                    line: index,
                });
                works.now.insert(number, work);
            }
            Event::Landed { worked_secs } => works.end(number, Ended::Landed, *worked_secs, index),
            Event::MergeSeen { worked_secs, .. } => {
                works.end(number, Ended::Merged, *worked_secs, index);
            }
            Event::Merged { .. } => works.end(number, Ended::Merged, None, index),
            Event::ReviewEnded {
                reviewed_sha,
                passed: false,
            } => {
                let work = works.now.get_mut(&number);
                // Two reviews of the same commit return it once.
                if let Some(work) = work.filter(|work| work.failed_sha != *reviewed_sha) {
                    work.returned += 1;
                    work.return_counted = true;
                    work.failed_sha.clone_from(reviewed_sha);
                }
            }
            Event::Corrects { finished } => {
                let over = &mut works.over;
                let last = over.iter_mut().rev().find(|(number, _)| number == finished);
                let now = works.now.get_mut(finished);
                let work = now
                    .filter(|work| work.ended != Ended::No)
                    .or(last.map(|(_, work)| work));
                if let Some(work) = work {
                    work.corrected += 1;
                }
            }
            Event::Created
            | Event::PrOpened
            | Event::ReviewStarted { .. }
            | Event::ReviewEnded { passed: true, .. }
            | Event::GatesPassed { .. }
            | Event::EndTold
            | Event::OwnDecisions { .. } => {}
        }
    }
    works
}

impl Works {
    fn end(&mut self, number: u64, ended: Ended, worked_secs: Option<u64>, line: usize) {
        let Some(work) = self.now.get_mut(&number) else {
            return;
        };
        work.worked_secs = worked_secs.or(work.worked_secs);
        if work.ended == Ended::No {
            work.line = line;
        }
        // An agent says that it is done before or after the merge of its last
        // pull request. After the merge the Issue may go on.
        work.ended = ended;
    }
}

/// The quality of one piece of work: 1, or less for each time it came back.
/// Work that used every attempt has none.
fn quality(work: &Work) -> f64 {
    1.0 / (1 + work.returned + work.corrected) as f64
}

fn mean(numbers: impl Iterator<Item = f64>) -> Option<f64> {
    let (count, sum) = numbers.fold((0_usize, 0.0), |(count, sum), one| (count + 1, sum + one));
    (count > 0).then(|| sum / count as f64)
}

fn median(mut seconds: Vec<u64>) -> Option<u64> {
    seconds.sort_unstable();
    seconds.get(seconds.len() / 2).copied()
}

fn score(lines: &[Line], gave_up: &[u64]) -> Vec<ToolScore> {
    struct Tally {
        works: Vec<Work>,
        gave_up: usize,
        quality: f64,
        worked: Vec<u64>,
    }
    let Works { mut over, now } = works(lines);
    let mut out_of_attempts = Vec::new();
    for (number, work) in now {
        if work.ended != Ended::No {
            over.push((number, work));
        } else if gave_up.contains(&number) {
            out_of_attempts.push(work);
        }
    }
    let mut by_level: BTreeMap<Proficiency, BTreeMap<String, Vec<(Work, bool)>>> = BTreeMap::new();
    let all = over
        .into_iter()
        .map(|(_, work)| (work, false))
        .chain(out_of_attempts.into_iter().map(|work| (work, true)));
    for (work, gave_up) in all {
        let Some(level) = work.level else {
            continue;
        };
        let tools = by_level.entry(level).or_default();
        tools
            .entry(work.tool.clone())
            .or_default()
            .push((work, gave_up));
    }
    let mut scores = Vec::new();
    for (level, tools) in by_level {
        let tallies: Vec<(String, Tally)> = tools
            .into_iter()
            .map(|(tool, mut works)| {
                works.sort_by_key(|(work, _)| std::cmp::Reverse(work.line));
                works.truncate(LATEST_WORK);
                let marks = works
                    .iter()
                    .map(|(work, gave_up)| if *gave_up { 0.0 } else { quality(work) });
                let tally = Tally {
                    quality: mean(marks).unwrap_or_default(),
                    gave_up: works.iter().filter(|(_, gave_up)| *gave_up).count(),
                    worked: works
                        .iter()
                        .filter(|(work, _)| work.ended != Ended::No)
                        .filter_map(|(work, _)| work.worked_secs)
                        .collect(),
                    works: works.into_iter().map(|(work, _)| work).collect(),
                };
                (tool, tally)
            })
            .collect();
        // The first pieces of work of a new tool say nothing yet, so they do
        // not move what the others are compared with.
        let known = || {
            let tallies = tallies.iter().map(|(_, tally)| tally);
            tallies.filter(|tally| tally.works.len() >= ENOUGH_WORK)
        };
        let usual_quality = mean(known().map(|tally| tally.quality));
        let usual_time = median(
            known()
                .flat_map(|tally| tally.worked.iter().copied())
                .collect(),
        );
        for (tool, tally) in tallies {
            let count = |of: &dyn Fn(&Work) -> usize| tally.works.iter().map(of).sum::<usize>();
            let quality = usual_quality
                .filter(|usual| *usual > 0.0)
                .map_or(1.0, |usual| tally.quality / usual);
            let worked = median(tally.worked);
            let speed = usual_time
                .zip(worked)
                .map_or(1.0, |(usual, own)| usual.max(1) as f64 / own.max(1) as f64)
                .clamp(SPEEDS.0, SPEEDS.1);
            let finished = tally.works.len();
            let weight = if finished < ENOUGH_WORK {
                1.0
            } else {
                ((quality + speed) / 2.0)
                    .powi(2)
                    .clamp(WEIGHTS.0, WEIGHTS.1)
            };
            scores.push(ToolScore {
                tool,
                level,
                finished,
                first_try: count(&|work| {
                    usize::from(work.ended != Ended::No && work.returned + work.corrected == 0)
                }),
                returned: count(&|work| work.returned),
                corrected: count(&|work| work.corrected),
                gave_up: tally.gave_up,
                worked_minutes: worked.map(|seconds| seconds / 60),
                quality,
                speed,
                weight,
            });
        }
    }
    scores
}

/// The scores as last counted, by results file.
type Counted = HashMap<PathBuf, (Stamp, Vec<ToolScore>)>;

#[derive(Debug, Clone, PartialEq)]
struct Stamp {
    changed: Option<SystemTime>,
    length: u64,
    gave_up: Vec<u64>,
}

/// The score of every tool and level that has finished work in this project.
/// `gave_up` names the Issues that have used every attempt.
///
/// The scheduler asks for these each time it looks for a tool, so the file is
/// read again only after it changed.
fn scores_in(path: PathBuf, gave_up: Vec<u64>) -> io::Result<Vec<ToolScore>> {
    static COUNTED: LazyLock<Mutex<Counted>> = LazyLock::new(Mutex::default);
    let file = match std::fs::metadata(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let stamp = Stamp {
        changed: file.modified().ok(),
        length: file.len(),
        gave_up,
    };
    let counted = || COUNTED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((known, scores)) = counted().get(&path) {
        if *known == stamp {
            return Ok(scores.clone());
        }
    }
    let scores = score(&read_file(&path)?, &stamp.gave_up);
    counted().insert(path, (stamp, scores.clone()));
    Ok(scores)
}

pub fn scores(project_root: &Path) -> io::Result<Vec<ToolScore>> {
    let prefs =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project_root))?;
    scores_in(path(project_root), prefs.out_of_attempts())
}

/// The scores of the project that `prefs` belongs to; none where it is not
/// known or its results cannot be read, and then every tool is as likely.
pub(crate) fn scores_for(prefs: &crate::SchedulerPrefs) -> Vec<ToolScore> {
    let key = prefs.agent_registry_project_key.as_deref();
    let Some(project) = key.and_then(|key| gwt_core::repo_hash::RepoHash::parse(key).ok()) else {
        return Vec::new();
    };
    let path = gwt_core::paths::gwt_project_dir(&project)
        .join("project-state")
        .join(super::FILE);
    scores_in(path, prefs.out_of_attempts()).unwrap_or_else(|error| {
        tracing::warn!(%error, "the results of earlier work could not be read");
        Vec::new()
    })
}

/// The weight of `tool` for work of `level`; 1 without enough results.
pub(crate) fn weight(scores: &[ToolScore], tool: &str, level: Proficiency) -> f64 {
    scores
        .iter()
        .find(|score| score.tool == tool && score.level == level)
        .map_or(1.0, |score| score.weight)
}

/// An independent review of the work ended.
pub(crate) fn record_review_end(
    project_root: &Path,
    issue_number: u64,
    reviewed_sha: &str,
    passed: bool,
) {
    let event = Event::ReviewEnded {
        reviewed_sha: reviewed_sha.to_string(),
        passed,
    };
    if let Err(error) = append(project_root, issue_number, event) {
        tracing::warn!(%error, issue_number, "how this review ended could not be recorded");
    }
}

/// The work on `issue_number` corrects what `finished` brought in. Saying it
/// again changes nothing.
pub(crate) fn record_correction(
    project_root: &Path,
    issue_number: u64,
    finished: u64,
) -> io::Result<()> {
    let said = read(project_root)?.iter().any(|line| {
        line.issue_number == issue_number
            && matches!(line.event, Event::Corrects { finished: known } if known == finished)
    });
    if said {
        return Ok(());
    }
    append(project_root, issue_number, Event::Corrects { finished })
}

/// How long the tool that works on `issue_number` now has worked on it, from
/// its own Sessions. `None` where none of them says.
pub(super) fn worked_secs(project_root: &Path, issue_number: u64) -> Option<u64> {
    let work = works(&read(project_root).ok()?).now.remove(&issue_number)?;
    let since = gwt_core::timestamp::UtcTimestamp::parse_rfc3339(&work.since)?;
    worked_in(
        &gwt_core::paths::gwt_sessions_dir(),
        project_root,
        issue_number,
        &work.tool,
        since,
    )
}

/// The tool that did the work, whatever became of its key.
fn worked_on(session: &gwt_agent::Session) -> String {
    if local_models::runs(session) {
        return tool_of_session(session);
    }
    tool_of(session.agent_id.command(), session.model.as_deref())
}

fn worked_in(
    sessions_dir: &Path,
    project_root: &Path,
    issue_number: u64,
    tool: &str,
    since: gwt_core::timestamp::UtcTimestamp,
) -> Option<u64> {
    let project = path(project_root);
    let since_time = SystemTime::from(since);
    let own = std::fs::read_dir(sessions_dir)
        .ok()?
        .flatten()
        // Most of the files are of work that ended long ago.
        .filter(|entry| {
            let changed = entry.metadata().and_then(|file| file.modified());
            changed.is_ok_and(|changed| changed >= since_time)
        })
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "toml"))
        .filter_map(|entry| gwt_agent::Session::load(&entry.path()).ok())
        .filter(|session| {
            session.linked_issue_number == Some(issue_number)
                && !session.review_dispatch
                && session.worked_ms > 0
                && worked_on(session) == tool
                && path(&session.worktree_path) == project
        })
        .map(|session| session.worked_ms);
    own.reduce(|one, other| one.saturating_add(other))
        .map(|worked| worked / 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVEL: Proficiency = Proficiency::Level2;

    /// A results file, one line a minute.
    #[derive(Default)]
    struct Told(Vec<Line>);

    impl Told {
        fn say(&mut self, issue_number: u64, event: Event) -> &mut Self {
            let minute = self.0.len();
            self.0.push(Line {
                issue_number,
                at: format!("2026-12-24T{:02}:{:02}:00Z", minute / 60, minute % 60),
                event,
            });
            self
        }

        fn start(&mut self, issue_number: u64, tool: &str, sent_back: bool) -> &mut Self {
            let event = Event::Started {
                tool: tool.into(),
                model: None,
                kind: None,
                level: Some(LEVEL),
                sent_back,
                limited: Vec::new(),
                queued_at: None,
                chosen: None,
            };
            self.say(issue_number, event)
        }

        fn land(&mut self, issue_number: u64, minutes: u64) -> &mut Self {
            let worked_secs = Some(minutes * 60);
            self.say(issue_number, Event::Landed { worked_secs })
        }

        fn merge(&mut self, issue_number: u64) -> &mut Self {
            let event = Event::MergeSeen {
                pr_number: issue_number + 1000,
                merged_at: None,
                worked_secs: None,
            };
            self.say(issue_number, event)
        }

        fn review(&mut self, issue_number: u64, sha: &str, passed: bool) -> &mut Self {
            let reviewed_sha = sha.into();
            let event = Event::ReviewEnded {
                reviewed_sha,
                passed,
            };
            self.say(issue_number, event)
        }

        /// `count` pieces of work of `tool`, each done at the first try.
        fn done(&mut self, first: u64, count: u64, tool: &str, minutes: u64) -> &mut Self {
            for number in first..first + count {
                self.start(number, tool, false).land(number, minutes);
            }
            self
        }

        fn scores(&self, gave_up: &[u64]) -> Vec<ToolScore> {
            score(&self.0, gave_up)
        }
    }

    fn of<'a>(scores: &'a [ToolScore], tool: &str) -> &'a ToolScore {
        scores.iter().find(|score| score.tool == tool).unwrap()
    }

    /// (finished, first try, returned, corrected, gave up)
    fn counts(score: &ToolScore) -> (usize, usize, usize, usize, usize) {
        (
            score.finished,
            score.first_try,
            score.returned,
            score.corrected,
            score.gave_up,
        )
    }

    /// AC-032: with few results every tool is as likely, and from the tenth on
    /// the faster one is more likely, within bounds.
    #[test]
    fn a_weight_moves_only_with_enough_work_and_stays_within_its_bounds() {
        let mut told = Told::default();
        told.done(1, 9, "claude", 10).done(100, 9, "codex", 30);
        assert!(told.scores(&[]).iter().all(|score| score.weight == 1.0));

        told.done(10, 1, "claude", 10).done(109, 1, "codex", 30);
        let scores = told.scores(&[]);
        let (fast, slow) = (of(&scores, "claude"), of(&scores, "codex"));
        assert_eq!(
            (fast.worked_minutes, slow.worked_minutes),
            (Some(10), Some(30))
        );
        assert!(fast.weight > slow.weight, "{scores:?}");
        assert_eq!(fast.weight, 2.0, "however fast");
        assert_eq!(weight(&scores, "claude", LEVEL), 2.0);
        assert_eq!(weight(&scores, "claude", Proficiency::Level1), 1.0);

        let mut told = Told::default();
        told.done(1, 10, "claude", 10);
        for number in 100..110 {
            told.start(number, "codex", false);
        }
        let gave_up: Vec<u64> = (100..110).collect();
        let scores = told.scores(&gave_up);
        let worst = of(&scores, "codex");
        assert_eq!(counts(worst), (10, 0, 0, 0, 10));
        assert_eq!((worst.quality, worst.weight), (0.0, 0.25));
    }

    /// AC-032: a tool that just began does not make the others more or less likely.
    #[test]
    fn the_first_work_of_a_tool_moves_no_other_one() {
        let mut project = Told::default();
        project
            .done(1, 10, "claude", 20)
            .done(11, 10, "grok", 20)
            .start(21, "codex", false)
            .done(22, 5, "codex", 200);
        for score in project.scores(&[21]) {
            assert_eq!(score.weight, 1.0, "{score:?}");
        }
        // It takes part once it has done enough, and then moves them.
        project.done(30, 5, "codex", 200);
        let scores = project.scores(&[21]);
        assert!(of(&scores, "claude").weight > 1.0);
        assert!(of(&scores, "codex").weight < 1.0);
    }

    /// AC-032: a review, a person or the Project Manager that returns the work
    /// lowers its quality, once for each time.
    #[test]
    fn work_that_came_back_is_of_lower_quality() {
        let mut told = Told::default();
        // A review returned one commit, twice looked at, and passed the next.
        told.start(1, "codex", false)
            .review(1, "a", false)
            .review(1, "a", false)
            .start(1, "codex", true)
            .review(1, "b", true)
            .land(1, 5);
        // A person returned it after it landed.
        told.start(2, "codex", false)
            .land(2, 5)
            .start(2, "codex", true)
            .land(2, 8);
        // Another tool finished what came back.
        told.start(3, "codex", false)
            .start(3, "claude", true)
            .land(3, 5);
        told.done(10, 7, "codex", 5).done(20, 9, "claude", 5);
        let scores = told.scores(&[]);
        assert_eq!(counts(of(&scores, "codex")), (10, 7, 3, 0, 0));
        assert_eq!(counts(of(&scores, "claude")), (10, 10, 0, 0, 0));
        assert!((of(&scores, "codex").quality - 0.85 / 0.925).abs() < 1e-9);
        assert!((of(&scores, "claude").quality - 1.0 / 0.925).abs() < 1e-9);
    }

    /// AC-032: a tool that stops at its limit did not fail, and neither did
    /// one whose Issue goes on with its next pull request.
    #[test]
    fn a_limit_and_the_next_pull_request_are_no_failure() {
        let mut told = Told::default();
        told.start(1, "claude", false)
            .start(1, "codex", false)
            .land(1, 5);
        told.start(2, "claude", false)
            .merge(2)
            .start(2, "claude", false)
            .merge(2)
            .land(2, 5);
        // Still at work.
        told.start(3, "grok", false);
        let scores = told.scores(&[]);
        assert_eq!(scores.len(), 2, "{scores:?}");
        assert_eq!(counts(of(&scores, "codex")), (1, 1, 0, 0, 0));
        assert_eq!(counts(of(&scores, "claude")), (2, 2, 0, 0, 0));
    }

    /// AC-032: other work that corrects it after its merge lowers its quality.
    #[test]
    fn a_correction_after_the_merge_counts_for_the_tool_that_made_the_work() {
        let mut told = Told::default();
        told.start(1, "claude", false).merge(1);
        told.start(2, "codex", false)
            .say(2, Event::Corrects { finished: 1 })
            .land(2, 5);
        // Nothing of this one is known.
        told.say(4, Event::Corrects { finished: 3 });
        let scores = told.scores(&[]);
        assert_eq!(counts(of(&scores, "claude")), (1, 0, 0, 1, 0));
        assert_eq!(counts(of(&scores, "codex")), (1, 1, 0, 0, 0));
    }

    /// Tools and models change, so old results make room for new ones.
    #[test]
    fn only_the_latest_work_counts() {
        let mut told = Told::default();
        for number in 1..=5 {
            told.start(number, "claude", false)
                .review(number, "a", false)
                .land(number, 5);
        }
        told.done(10, LATEST_WORK as u64, "claude", 5);
        let expected = (LATEST_WORK, LATEST_WORK, 0, 0, 0);
        assert_eq!(counts(of(&told.scores(&[]), "claude")), expected);
    }

    /// Lines of an earlier gwt are read as before and say nothing of speed.
    #[test]
    fn a_landing_without_the_time_of_its_tool_is_still_a_result() {
        let old = r#"{"issue_number":1,"at":"2026-12-24T01:00:00Z","event":"started","tool":"claude","level":"level_2"}
{"issue_number":1,"at":"2026-12-24T01:10:00Z","event":"landed"}"#;
        let lines: Vec<Line> = old
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let scores = score(&lines, &[]);
        assert_eq!(counts(&scores[0]), (1, 1, 0, 0, 0));
        assert_eq!((scores[0].worked_minutes, scores[0].speed), (None, 1.0));
    }

    /// The file is counted again after it changed, and the draw of the project
    /// sees the same numbers.
    #[test]
    fn the_scores_of_a_project_follow_its_file() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(scores(&root).unwrap(), []);
        let prefs = crate::SchedulerPrefs {
            agent_registry_project_key: Some(
                gwt_core::paths::project_scope_hash(&root).to_string(),
            ),
            ..Default::default()
        };
        for count in 1..=2 {
            let start = crate::work_results::WorkStart {
                tool: "claude",
                model: None,
                kind: None,
                level: Some(LEVEL),
                sent_back: false,
                limited: Vec::new(),
                queued_at: None,
                chosen: None,
            };
            crate::work_results::record_start(&root, count, start).unwrap();
            crate::work_results::record_landing(&root, count).unwrap();
            let scores = scores_for(&prefs);
            assert_eq!(scores[0].finished as u64, count);
            assert_eq!(super::scores(&root).unwrap(), scores);
        }
        record_correction(&root, 9, 1).unwrap();
        record_correction(&root, 9, 1).unwrap();
        assert_eq!(scores_for(&prefs)[0].corrected, 1);
    }

    /// Only the Sessions of this tool, Issue and project count, and no review.
    #[test]
    fn the_time_of_a_tool_is_added_up_from_its_sessions() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        let other = home.path().join("other");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let sessions = home.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let session = |at: &Path,
                       agent: gwt_agent::AgentId,
                       issue_number: u64,
                       review: bool,
                       minutes: u64| {
            let mut session = gwt_agent::Session::new(at, "work", agent);
            session.linked_issue_number = Some(issue_number);
            session.review_dispatch = review;
            session.worked_ms = minutes * 60_000;
            session.save(&sessions).unwrap();
        };
        use gwt_agent::AgentId::{ClaudeCode, Codex};
        session(&root, ClaudeCode, 7, false, 10);
        session(&root, ClaudeCode, 7, false, 5);
        session(&root, ClaudeCode, 7, true, 100);
        session(&root, ClaudeCode, 8, false, 100);
        session(&root, Codex, 7, false, 100);
        session(&other, ClaudeCode, 7, false, 100);
        let long_ago = gwt_core::timestamp::UtcTimestamp::parse_rfc3339("2026-01-01T00:00:00Z");
        let worked = |tool| worked_in(&sessions, &root, 7, tool, long_ago.unwrap());
        assert_eq!(worked("claude"), Some(15 * 60));
        assert_eq!(worked("grok"), None);
    }
}
