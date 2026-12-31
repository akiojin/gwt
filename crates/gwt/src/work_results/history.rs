//! What the record says happened to each task, in words for somebody who
//! checks a claim about it (SPEC pm/pm-evaluation-and-audit FR-011).

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use super::Event;

/// Every line of the record as a sentence with its time, the oldest first.
pub(crate) fn by_issue(project_root: &Path) -> io::Result<BTreeMap<u64, Vec<String>>> {
    let mut told: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    for line in super::read(project_root)? {
        if let Some(text) = text(&line.event) {
            let story = told.entry(line.issue_number).or_default();
            story.push(format!("{} {text}", line.at));
        }
    }
    Ok(told)
}

fn text(event: &Event) -> Option<String> {
    Some(match event {
        Event::Created => "gwt added the Issue".into(),
        Event::Started {
            tool,
            level,
            sent_back,
            ..
        } => {
            let again = if *sent_back { " after a return" } else { "" };
            let level = level.map_or_else(String::new, |level| {
                format!(" at level {}", level as usize + 1)
            });
            format!("work started{again} with {tool}{level}")
        }
        Event::PrOpened => "its pull request was opened".into(),
        Event::Landed { .. } => "the agent said that the work landed".into(),
        Event::ReviewStarted { .. } => "an independent review started".into(),
        Event::ReviewEnded { passed: true, .. } => "an independent review passed it".into(),
        Event::ReviewEnded { passed: false, .. } => "an independent review returned it".into(),
        Event::GatesPassed { pr_number, .. } => {
            format!("pull request #{pr_number} passed every gate")
        }
        Event::Merged { pr_number, .. } => format!("GitHub merged pull request #{pr_number}"),
        Event::MergeSeen {
            pr_number,
            merged_at,
            ..
        } => {
            let when = merged_at
                .as_ref()
                .map_or_else(String::new, |at| format!(" at {at}"));
            format!("gwt saw pull request #{pr_number} merged{when}")
        }
        Event::Corrects { .. } | Event::EndTold | Event::OwnDecisions { .. } => return None,
    })
}
