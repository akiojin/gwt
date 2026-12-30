//! Whether the level chosen for a task was enough (SPEC
//! pm/pm-evaluation-and-audit FR-002). One that was too high leaves no trace,
//! so nothing here says so.

use std::io;
use std::path::Path;

use gwt_core::timestamp::UtcTimestamp;
use serde::Serialize;

use super::{Event, Line};
use crate::agent_names::Proficiency;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LevelFit {
    /// Tasks that landed in the time looked at.
    pub landed: usize,
    /// Of those, the ones that landed at the level they started at.
    pub at_first_level: usize,
    pub raised: usize,
    /// Of those, the ones whose work was returned at least once.
    pub sent_back: usize,
    /// Tasks started in that time that used every attempt and did not land.
    pub gave_up: usize,
}

pub fn level_fit(
    project_root: &Path,
    since: UtcTimestamp,
    until: UtcTimestamp,
) -> io::Result<LevelFit> {
    let lines = super::read(project_root)?;
    if lines.is_empty() {
        return Ok(LevelFit::default());
    }
    let cache = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
    let landed: Vec<(u64, String)> = super::finished(&lines, &super::closed_in(&cache))
        .into_iter()
        .map(|task| (task.issue_number, task.landed_at))
        .collect();
    Ok(fit(
        &lines,
        &landed,
        &super::issues_given_up(project_root)?,
        since,
        until,
    ))
}

/// Every start of the work that ended at `end`, or that still goes on.
fn starts<'a>(
    lines: &'a [Line],
    issue_number: u64,
    end: Option<&str>,
) -> Vec<(&'a str, Option<Proficiency>, bool, bool)> {
    let mut starts = Vec::new();
    for line in lines
        .iter()
        .filter(|line| line.issue_number == issue_number)
    {
        match &line.event {
            Event::Started {
                level,
                sent_back,
                boosted,
                ..
            } => starts.push((line.at.as_str(), *level, *sent_back, *boosted)),
            Event::Landed { .. } if Some(line.at.as_str()) == end => break,
            Event::Landed { .. } => starts.clear(),
            _ => {}
        }
    }
    starts
}

fn fit(
    lines: &[Line],
    landed: &[(u64, String)],
    gave_up: &[u64],
    since: UtcTimestamp,
    until: UtcTimestamp,
) -> LevelFit {
    let inside =
        |at: &str| UtcTimestamp::parse_rfc3339(at).is_some_and(|at| (since..=until).contains(&at));
    let mut fit = LevelFit::default();
    for (issue_number, at) in landed.iter().filter(|(_, at)| inside(at)) {
        let starts = starts(lines, *issue_number, Some(at));
        let (Some(first), Some(last)) = (starts.first(), starts.last()) else {
            continue;
        };
        // A boost started it higher than its level says.
        if starts.iter().any(|(.., boosted)| *boosted) {
            continue;
        }
        fit.landed += 1;
        let raised = first.1 < last.1;
        fit.raised += usize::from(raised);
        fit.at_first_level += usize::from(!raised);
        // The first start says it when the work before it was returned.
        fit.sent_back += usize::from(starts.iter().any(|(_, _, sent_back, _)| *sent_back));
    }
    fit.gave_up = gave_up
        .iter()
        .filter(|issue| !landed.iter().any(|(landed, _)| landed == *issue))
        .filter(|issue| {
            let starts = starts(lines, **issue, None);
            starts.last().is_some_and(|(at, ..)| inside(at))
        })
        .count();
    fit
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: u32) -> String {
        format!("2026-12-{day:02}T01:00:00Z")
    }

    fn started(issue_number: u64, day: u32, level: Proficiency, sent_back: bool) -> Line {
        Line {
            issue_number,
            at: at(day),
            event: Event::Started {
                tool: "codex".into(),
                model: None,
                kind: None,
                level: Some(level),
                sent_back,
                boosted: false,
                limited: Vec::new(),
                queued_at: None,
                chosen: None,
            },
        }
    }

    fn landing(issue_number: u64, day: u32) -> Line {
        Line {
            issue_number,
            at: at(day),
            event: Event::Landed { worked_secs: None },
        }
    }

    /// AC-001: raised, returned and given up are told apart, and only what
    /// ended in the time looked at counts.
    #[test]
    fn a_level_was_enough_when_the_task_landed_at_it() {
        use Proficiency::{Level1, Level2, Level3};
        let lines = [
            // Long ago.
            started(1, 1, Level1, false),
            landing(1, 2),
            started(2, 20, Level2, false),
            landing(2, 21),
            // Returned, then raised. It had landed once before.
            started(3, 1, Level3, false),
            landing(3, 2),
            started(3, 20, Level1, false),
            started(3, 21, Level2, true),
            landing(3, 22),
            // Returned and done at the same level.
            started(4, 20, Level2, false),
            started(4, 21, Level2, true),
            landing(4, 22),
            // Out of attempts.
            started(5, 22, Level2, false),
            // Still at work.
            started(6, 22, Level2, false),
        ];
        let landed = [(1, at(2)), (2, at(21)), (3, at(22)), (4, at(22))];
        let day = |day| UtcTimestamp::parse_rfc3339(&at(day)).unwrap();
        assert_eq!(
            fit(&lines, &landed, &[5, 2], day(17), day(24)),
            LevelFit {
                landed: 3,
                at_first_level: 2,
                raised: 1,
                sent_back: 2,
                gave_up: 1,
            }
        );
        assert_eq!(
            fit(&lines, &landed, &[], day(3), day(4)),
            LevelFit::default()
        );
    }
}
