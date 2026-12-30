//! How long tasks take, and where the time goes (Issue #9161, the pm-agent
//! specification FR-058). Computed from the recorded times each time somebody
//! asks, and never saved.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::Serialize;

use super::{minutes, Event, Line};

/// The median of the tasks that got as far as the end of this span. With few
/// tasks it says little, so `count` is always read with it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Span {
    pub count: usize,
    /// Tasks that reached the end but have no usable time for its beginning.
    pub excluded: usize,
    /// `None` without a single task, never 0.
    pub median_minutes: Option<u64>,
}

/// How many of the landed tasks needed another start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Retries {
    pub count: usize,
    pub retried: usize,
    /// `None` without a single task, never 0.
    pub retried_percent: Option<usize>,
}

/// The recorded times of one task. A time that nobody recorded stays unset.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TaskTimes {
    pub issue_number: u64,
    /// Known only for a task that gwt added.
    pub created_at: Option<String>,
    pub queued_at: Option<String>,
    pub started_at: Option<String>,
    pub pr_opened_at: Option<String>,
    pub landed_at: Option<String>,
    pub certified_at: Option<String>,
    /// Starts after the first one. Leaving a tool at its usage limit is none.
    pub retries: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TaskTiming {
    pub created_to_certified: Span,
    pub started_to_landed: Span,
    pub queue_wait: Span,
    pub retries: Retries,
    /// The tasks that something happened to last, the latest first, at most
    /// [`LATEST_LIMIT`].
    pub latest: Vec<TaskTimes>,
}

pub const LATEST_LIMIT: usize = 20;

pub fn task_timing(project_root: &Path) -> io::Result<TaskTiming> {
    let mut tasks = task_times(&super::read(project_root)?);
    for task in &mut tasks {
        // One unreadable certification is one time less, not no answer.
        let certified = crate::scheduler_settlement::load_certification(
            project_root,
            task.issue_number,
        )
        .inspect_err(|error| {
            tracing::warn!(%error, issue = task.issue_number, "a certification could not be read");
        })
        .ok()
        .flatten()
        .filter(|saved| !saved.criteria.is_empty() && saved.criteria.iter().all(|one| one.met))
        .map(|saved| saved.certified_at);
        // A certification from before the work started again is not its end.
        task.certified_at = certified.filter(|at| {
            task.started_at
                .as_deref()
                .is_none_or(|started| minutes(started, at).is_some())
        });
    }
    Ok(measure(tasks))
}

fn task_times(lines: &[Line]) -> Vec<TaskTimes> {
    struct Seen {
        times: TaskTimes,
        tool: String,
        last_line: usize,
    }
    let mut tasks: BTreeMap<u64, Seen> = BTreeMap::new();
    for (index, line) in lines.iter().enumerate() {
        if matches!(
            line.event,
            Event::ReviewStarted { .. }
                | Event::ReviewEnded { .. }
                | Event::Corrects { .. }
                | Event::GatesPassed { .. }
                | Event::Merged { .. }
        ) {
            continue;
        }
        let task = tasks.entry(line.issue_number).or_insert_with(|| Seen {
            times: TaskTimes {
                issue_number: line.issue_number,
                ..TaskTimes::default()
            },
            tool: String::new(),
            last_line: index,
        });
        task.last_line = index;
        let times = &mut task.times;
        let at = || Some(line.at.clone());
        match &line.event {
            Event::Created => {
                times.created_at.get_or_insert_with(|| line.at.clone());
            }
            Event::Started {
                tool,
                sent_back,
                limited,
                queued_at,
                ..
            } => {
                let again = times.landed_at.take().is_some();
                if again {
                    // Work that starts again after it landed is timed anew.
                    times.started_at = None;
                    times.pr_opened_at = None;
                }
                let left_a_limit = task.tool != *tool && limited.contains(&task.tool);
                let goes_on = times.started_at.is_some() && !left_a_limit;
                times.retries += u32::from(again || *sent_back || goes_on);
                if times.started_at.is_none() {
                    times.started_at = at();
                    times.queued_at.clone_from(queued_at);
                }
                task.tool.clone_from(tool);
            }
            Event::PrOpened => {
                times.pr_opened_at.get_or_insert_with(|| line.at.clone());
            }
            Event::Landed { .. } => {
                times.landed_at.get_or_insert_with(|| line.at.clone());
            }
            Event::ReviewStarted { .. }
            | Event::ReviewEnded { .. }
            | Event::Corrects { .. }
            | Event::GatesPassed { .. }
            | Event::Merged { .. }
            | Event::MergeSeen { .. }
            | Event::EndTold
            | Event::OwnDecisions { .. } => {}
        }
    }
    let mut tasks: Vec<Seen> = tasks.into_values().collect();
    tasks.sort_by_key(|task| std::cmp::Reverse(task.last_line));
    tasks.into_iter().map(|task| task.times).collect()
}

fn measure(mut tasks: Vec<TaskTimes>) -> TaskTiming {
    fn span<'a>(times: impl Iterator<Item = (&'a Option<String>, &'a Option<String>)>) -> Span {
        let mut elapsed = Vec::new();
        let mut excluded = 0;
        for (since, until) in times {
            let Some(until) = until else {
                continue;
            };
            match since.as_deref().and_then(|since| minutes(since, until)) {
                Some(minutes) => elapsed.push(minutes),
                None => excluded += 1,
            }
        }
        elapsed.sort_unstable();
        Span {
            count: elapsed.len(),
            excluded,
            median_minutes: elapsed.get(elapsed.len() / 2).copied(),
        }
    }
    let landed: Vec<&TaskTimes> = tasks
        .iter()
        .filter(|task| task.landed_at.is_some() && task.started_at.is_some())
        .collect();
    let retried = landed.iter().filter(|task| task.retries > 0).count();
    let retries = Retries {
        count: landed.len(),
        retried,
        retried_percent: (retried * 100).checked_div(landed.len()),
    };
    TaskTiming {
        created_to_certified: span(tasks.iter().map(|t| (&t.created_at, &t.certified_at))),
        started_to_landed: span(tasks.iter().map(|t| (&t.started_at, &t.landed_at))),
        queue_wait: span(tasks.iter().map(|t| (&t.queued_at, &t.started_at))),
        retries,
        latest: {
            tasks.truncate(LATEST_LIMIT);
            tasks
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler_settlement::{save_certification, CertifiedCriterion, IssueCertification};

    fn at(minute: u32) -> String {
        format!("2026-12-24T01:{minute:02}:00Z")
    }

    fn line(issue_number: u64, minute: u32, event: Event) -> Line {
        Line {
            issue_number,
            at: at(minute),
            event,
        }
    }

    fn started(tool: &str, queued: Option<u32>) -> Event {
        Event::Started {
            tool: tool.into(),
            model: None,
            kind: None,
            level: None,
            sent_back: false,
            boosted: false,
            limited: Vec::new(),
            queued_at: queued.map(at),
            chosen: None,
        }
    }

    fn write(root: &Path, lines: &[Line]) {
        let path = super::super::path(root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text: String = lines
            .iter()
            .map(|line| serde_json::to_string(line).unwrap() + "\n")
            .collect();
        std::fs::write(path, text).unwrap();
    }

    fn certify(root: &Path, issue_number: u64, minute: u32, met: bool) {
        let certification = IssueCertification {
            issue_number,
            certified_by: "pm".into(),
            certified_at: at(minute),
            criteria: vec![CertifiedCriterion {
                id: "AC-1".into(),
                text: "it works".into(),
                met,
                evidence: "seen".into(),
                owner_approval: None,
                measured_by: None,
                delivery: None,
                handed_to: None,
            }],
            settled: false,
            completed: None,
        };
        save_certification(root, &certification).unwrap();
    }

    fn span(count: usize, excluded: usize, median_minutes: Option<u64>) -> Span {
        Span {
            count,
            excluded,
            median_minutes,
        }
    }

    /// Issue #9161 AC-1 to AC-4.
    #[test]
    fn the_medians_come_from_the_recorded_times_and_a_missing_time_is_counted_out() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();

        let nothing = task_timing(&root).unwrap();
        assert_eq!(nothing, TaskTiming::default());
        assert_eq!(nothing.queue_wait.median_minutes, None, "never 0");
        assert_eq!(nothing.retries.retried_percent, None);

        write(
            &root,
            &[
                line(1, 0, Event::Created),
                line(1, 10, started("claude", Some(4))),
                line(1, 15, Event::PrOpened),
                line(1, 18, Event::PrOpened),
                line(1, 20, Event::Landed { worked_secs: None }),
                // Not added by gwt, and queued before queue times were kept.
                line(2, 11, started("claude", None)),
                line(2, 14, started("claude", Some(12))),
                line(2, 31, Event::Landed { worked_secs: None }),
                // Still at work.
                line(3, 1, Event::Created),
                line(3, 12, started("codex", Some(2))),
                line(4, 2, Event::Created),
                line(4, 13, started("codex", Some(9))),
                line(4, 43, Event::Landed { worked_secs: None }),
                // Landed before starts were kept.
                line(5, 44, Event::Landed { worked_secs: None }),
            ],
        );
        certify(&root, 1, 25, true);
        certify(&root, 2, 40, true);
        certify(&root, 4, 50, false);

        let timing = task_timing(&root).unwrap();
        assert_eq!(timing.created_to_certified, span(1, 1, Some(25)));
        assert_eq!(timing.started_to_landed, span(3, 1, Some(20)));
        assert_eq!(timing.queue_wait, span(3, 1, Some(6)));
        assert_eq!(
            timing.retries,
            Retries {
                count: 3,
                retried: 1,
                retried_percent: Some(33),
            }
        );
        let numbers: Vec<u64> = timing.latest.iter().map(|task| task.issue_number).collect();
        assert_eq!(numbers, [5, 4, 3, 2, 1], "the latest first");
        assert_eq!(timing.latest[4].pr_opened_at, Some(at(15)));
        assert_eq!(timing.latest[4].certified_at, Some(at(25)));
        assert_eq!(task_timing(&root).unwrap(), timing, "the same every time");
        assert!(
            !crate::scheduler_prefs_path_for_repo_path(&root).exists(),
            "asking saves nothing"
        );
    }

    #[test]
    fn work_that_starts_again_is_timed_anew_and_a_usage_limit_is_no_retry() {
        let limited = Event::Started {
            tool: "codex".into(),
            model: None,
            kind: None,
            level: None,
            sent_back: false,
            boosted: false,
            limited: vec!["claude".into()],
            queued_at: Some(at(1)),
            chosen: None,
        };
        let mut lines = vec![
            line(1, 2, started("claude", Some(1))),
            line(1, 5, limited),
            line(1, 9, Event::Landed { worked_secs: None }),
        ];
        let first = task_times(&lines);
        assert_eq!(first[0].retries, 0);
        assert_eq!(first[0].started_at, Some(at(2)));

        lines.push(line(1, 20, started("claude", Some(15))));
        let again = task_times(&lines);
        assert_eq!(again[0].retries, 1);
        assert_eq!(again[0].landed_at, None);
        assert_eq!(again[0].started_at, Some(at(20)));
        assert_eq!(again[0].queued_at, Some(at(15)));
        assert_eq!(measure(again).started_to_landed, span(0, 0, None));
    }
}
