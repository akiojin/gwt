//! What an auditor is given to read: a copy of the records since the last
//! audit, never a conversation (SPEC pm/pm-evaluation-and-audit FR-011 to
//! FR-014).

use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::sync::LazyLock;

use gwt_core::decision_queue::{self as queue, AnsweredBy, DecisionItem, DecisionStatus};
use gwt_core::pm_audit::{self as record, Evidence, ReplyOutcome};
use gwt_core::pm_report::PmReportKind;
use gwt_core::timestamp::UtcTimestamp;
use gwt_core::user_instruction::{self as instruction, UserInstruction, UserInstructionKind};
use gwt_core::{pm_authorization, pm_report};
use serde::Serialize;

/// Together the 120,000 bytes one audit reads at most.
const RULE_BYTES: usize = 25_000;
const RECORD_BYTES: usize = 75_000;
const FACT_BYTES: usize = 20_000;
/// The names and signs around one entry, and its number and time.
const ENTRY_BYTES: usize = 100;

const REPORT_CHARS: usize = 1500;
const TEXT_CHARS: usize = 800;
const DETAIL_CHARS: usize = 300;
const EVENTS_PER_ISSUE: usize = 12;

/// How far back what the user said still counts as a rule, when it is not a
/// standing one.
const EARLIER_ANSWERS_DAYS: i64 = 30;

/// One numbered piece. The auditor names it, and gwt looks the number up.
#[derive(Debug, Clone, Serialize)]
pub(super) struct Entry {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<UtcTimestamp>,
    pub label: String,
    pub text: String,
    #[serde(skip)]
    issues: BTreeSet<u64>,
    /// The Project Manager did, asked or said it.
    #[serde(skip)]
    by_pm: bool,
}

impl Entry {
    fn new(at: Option<UtcTimestamp>, label: impl Into<String>, text: &str, limit: usize) -> Self {
        Self {
            id: String::new(),
            at,
            label: label.into(),
            // Hidden first: a cut must not leave a part of a secret behind.
            text: clipped(&instruction::redact(text), limit),
            issues: mentioned(text),
            by_pm: false,
        }
    }

    fn by_pm(mut self, by_pm: bool) -> Self {
        self.by_pm = by_pm;
        self
    }

    fn about(mut self, issues: impl IntoIterator<Item = u64>) -> Self {
        self.issues.extend(issues);
        self
    }

    fn size(&self) -> usize {
        ENTRY_BYTES + self.label.len() + self.text.len()
    }

    pub(super) fn as_evidence(&self) -> Evidence {
        Evidence {
            label: self.label.clone(),
            at: self.at,
            text: self.text.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct Material {
    /// What the Project Manager has to keep to.
    pub rules: Vec<Entry>,
    pub older_rules_left_out: usize,
    /// What it did, asked and said, the oldest first.
    pub records: Vec<Entry>,
    /// What gwt knows of the Issues the records name.
    pub facts: Vec<Entry>,
    #[serde(skip)]
    pub from: UtcTimestamp,
    #[serde(skip)]
    pub until: UtcTimestamp,
    /// Records that did not fit and wait for the next audit.
    #[serde(skip)]
    pub left: usize,
}

impl Material {
    /// Without anything the Project Manager did there is nothing to audit.
    pub(super) fn has_something_to_audit(&self) -> bool {
        self.records.iter().any(|entry| entry.by_pm)
    }

    pub(super) fn entry(&self, id: &str) -> Option<&Entry> {
        self.rules
            .iter()
            .chain(&self.records)
            .chain(&self.facts)
            .find(|entry| entry.id == id)
    }

    /// What a finding can be about.
    pub(super) fn record(&self, id: &str) -> Option<&Entry> {
        self.records.iter().find(|entry| entry.id == id)
    }
}

/// Every record after `from` and not after `until` that fits.
pub(super) fn collect(
    project_root: &Path,
    from: UtcTimestamp,
    until: UtcTimestamp,
) -> io::Result<Material> {
    let instructions = instruction::load(project_root).map_err(io::Error::other)?;
    let mut decisions = queue::list(project_root, None, true).map_err(io::Error::other)?;
    // The auditor is an agent, too, and what waits for the person's yes is for
    // none of them.
    decisions
        .iter_mut()
        .for_each(crate::request_task_sharing::people::hide_the_questions);
    let decisions: Vec<_> = decisions
        .iter()
        .filter(|item| !item.target.starts_with(queue::AUDIT_TARGET_PREFIX))
        .collect();
    let mut records: Vec<Entry> = decisions
        .iter()
        .map(|item| decision(item))
        .chain(instructions.iter().filter_map(told))
        .chain(operations(project_root, from)?)
        .chain(reports(project_root)?)
        .chain(replies(project_root)?)
        .chain(handed_on(project_root)?)
        .filter(|entry| entry.at.is_some_and(|at| at > from && at <= until))
        .collect();
    records.sort_by_key(|entry| entry.at);

    let mut size = 0;
    let mut kept = 0;
    let mut last = None;
    for entry in &records {
        size += entry.size();
        // The next audit starts after the last time, so nothing of the same
        // time may stay behind.
        if size > RECORD_BYTES && last.is_some() && last != entry.at {
            break;
        }
        last = entry.at;
        kept += 1;
    }
    let left = records.len() - kept;
    records.truncate(kept);
    let until = if left == 0 {
        until
    } else {
        last.unwrap_or(until)
    };

    let (mut rules, older_rules_left_out) = rules(project_root, &instructions, &decisions, from)?;
    let mut facts = facts(project_root, &records)?;
    for (letter, entries) in [("S", &mut rules), ("R", &mut records), ("F", &mut facts)] {
        for (index, entry) in entries.iter_mut().enumerate() {
            entry.id = format!("{letter}{}", index + 1);
        }
    }
    Ok(Material {
        rules,
        older_rules_left_out,
        records,
        facts,
        from,
        until,
        left,
    })
}

fn clipped(text: &str, limit: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{} […cut short by gwt]", &text[..end]),
        None => text.to_string(),
    }
}

/// The numbers a text names, of Issues or pull requests.
fn mentioned(text: &str) -> BTreeSet<u64> {
    static NUMBER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"#(\d{1,7})\b").expect("number regex"));
    NUMBER
        .captures_iter(text)
        .filter_map(|found| found[1].parse().ok())
        .collect()
}

fn who(by: AnsweredBy) -> &'static str {
    match by {
        AnsweredBy::User => "the user",
        AnsweredBy::Pm => "the Project Manager",
        AnsweredBy::Cli => "a command outside every agent",
    }
}

/// A question with everything that became of it, at the time it last changed.
fn decision(item: &DecisionItem) -> Entry {
    let by_the_pm = item.is_the_pms_own() || item.is_pm_change();
    let mut at = item.created_at;
    let mut lines = vec![
        format!(
            "Asked by: {}",
            if by_the_pm {
                "the Project Manager"
            } else {
                "an agent or gwt"
            }
        ),
        format!("Question: {}", clipped(&item.question, TEXT_CHARS)),
        format!("What it rests on: {}", clipped(&item.materials, TEXT_CHARS)),
    ];
    if !item.options.is_empty() {
        lines.push(format!("Options: {}", item.options.join(" / ")));
    }
    if let Some(recommended) = &item.recommendation {
        let reason = item.reason.as_deref().unwrap_or("no reason given");
        lines.push(format!("Recommended: {recommended}, because {reason}"));
    }
    for end in &item.earlier {
        at = at.max(end.reopened_at);
        lines.push(format!(
            "The user opened it again at {}",
            end.reopened_at.to_rfc3339()
        ));
    }
    if let Some(answer) = &item.answer {
        at = at.max(answer.answered_at);
        lines.push(format!(
            "Answered by {} at {}: {}",
            who(answer.by),
            answer.answered_at.to_rfc3339(),
            clipped(&answer.text, TEXT_CHARS)
        ));
    }
    if let Some(withdrawal) = &item.withdrawal {
        at = at.max(withdrawal.withdrawn_at);
        lines.push(format!(
            "Taken back at {}: {} ({})",
            withdrawal.withdrawn_at.to_rfc3339(),
            withdrawal.reason,
            withdrawal.subject
        ));
    }
    if let Some(saved) = &item.record {
        at = at.max(saved.recorded_at);
        lines.push(match &saved.outcome {
            queue::RecordOutcome::Place(place) => format!("Written down in: {place}"),
            queue::RecordOutcome::Unneeded(why) => format!("Not written down, because {why}"),
        });
    }
    let answered_by_the_pm = item
        .answer
        .as_ref()
        .is_some_and(|answer| answer.by == AnsweredBy::Pm);
    Entry::new(
        Some(at),
        "A question and what became of it",
        &lines.join("\n"),
        3 * TEXT_CHARS,
    )
    .about(item.issue)
    .by_pm(by_the_pm || answered_by_the_pm || item.withdrawal.is_some())
}

/// What the user told the Project Manager and what it made of it.
fn told(instruction: &UserInstruction) -> Option<Entry> {
    if instruction.is_added_in_settings() {
        // Only a rule: the Project Manager had no part in it.
        return None;
    }
    let done = if instruction.actions.is_empty() {
        "nothing named".into()
    } else {
        instruction.actions.join(" / ")
    };
    // Only this line of a standing one reaches the conversations after it.
    let kept = if instruction.rule.is_some() {
        format!(
            "\nThe rule they then approved, word for word: {}",
            instruction.summary
        )
    } else if instruction.kind == UserInstructionKind::Standing
        && instruction.summary.trim() != instruction.original.trim()
    {
        format!(
            "\nKept as a standing instruction, which every later conversation reads as: {}",
            clipped(&instruction.summary, DETAIL_CHARS)
        )
    } else {
        String::new()
    };
    let text = format!(
        "The user said: {}{kept}\nThe Project Manager answered: {}\nWhat it did: {}",
        clipped(&instruction.original, TEXT_CHARS),
        clipped(&instruction.answer, TEXT_CHARS),
        clipped(&done, TEXT_CHARS),
    );
    Some(
        Entry::new(
            Some(instruction.created_at),
            "What the user told the Project Manager",
            &text,
            3 * TEXT_CHARS,
        )
        .about(instruction.issue_numbers.iter().copied())
        .by_pm(true),
    )
}

fn operations(project_root: &Path, from: UtcTimestamp) -> io::Result<Vec<Entry>> {
    let outcomes = pm_authorization::outcomes_since(project_root, from)?;
    Ok(outcomes
        .into_iter()
        .map(|outcome| {
            let named = ["number", "issue", "issue_number", "pr", "pr_number"]
                .into_iter()
                .filter_map(|key| outcome.params.get(key)?.as_u64());
            let text = format!(
                "{} {}\nWith: {}\nAllowed by: {}\nResult: {}",
                outcome.operation,
                outcome.event,
                clipped(&outcome.params.to_string(), TEXT_CHARS),
                outcome.permission_stage,
                clipped(&outcome.after.to_string(), DETAIL_CHARS),
            );
            Entry::new(
                Some(outcome.at),
                "An operation of the Project Manager",
                &text,
                2 * TEXT_CHARS,
            )
            .about(named)
            .by_pm(true)
        })
        .collect())
}

fn reports(project_root: &Path) -> io::Result<Vec<Entry>> {
    let (_, journal) =
        pm_report::load_reports_and_journal(project_root).map_err(io::Error::other)?;
    Ok(journal
        .reports
        .into_iter()
        // gwt writes these itself for each operation, which is here already.
        .filter(|report| !report.body.starts_with("PM operation "))
        .map(|report| {
            let label = match report.kind {
                PmReportKind::Progress => "A progress report of the Project Manager",
                PmReportKind::Decision => {
                    "A report of the Project Manager that asks for a decision"
                }
                PmReportKind::Blocker => {
                    "A report of the Project Manager on something that is stuck"
                }
                PmReportKind::Qa => "An answer of the Project Manager to the user",
            };
            let mut text = report.body;
            if let Some(question) = report.question {
                text = format!("Question: {question}\nAnswer: {text}");
            }
            if let Some(structured) = report.structured {
                text = format!("{text}\n{}", structured.details);
            }
            Entry::new(Some(report.created_at), label, &text, REPORT_CHARS).by_pm(true)
        })
        .collect())
}

/// What the Project Manager said to earlier findings, so that they are not
/// found again and what it says is checked like everything else.
fn replies(project_root: &Path) -> io::Result<Vec<Entry>> {
    let audits = record::load(project_root).map_err(io::Error::other)?;
    let findings: Vec<_> = audits
        .audits
        .iter()
        .flat_map(|audit| &audit.findings)
        .collect();
    Ok(audits
        .replies
        .iter()
        .filter_map(|reply| {
            let finding = findings.iter().find(|known| known.id == reply.finding)?;
            let outcome = match reply.outcome {
                ReplyOutcome::Fixed => "says that it is put right",
                ReplyOutcome::Disputed => "does not accept it",
            };
            let text = format!(
                "An earlier audit found: {}\nThe Project Manager {outcome}: {}",
                finding.what, reply.text
            );
            Some(
                Entry::new(
                    Some(reply.at),
                    "What the Project Manager did about an audit",
                    &text,
                    2 * TEXT_CHARS,
                )
                .by_pm(true),
            )
        })
        .collect())
}

/// What one conversation of the Project Manager told the next: the way on which
/// something it made up itself becomes a rule.
fn handed_on(project_root: &Path) -> io::Result<Vec<Entry>> {
    let Some(session) = crate::pm_evaluation::registered_session(project_root)? else {
        return Ok(Vec::new());
    };
    Ok(crate::conversation_move::notes_handed_on(session)
        .into_iter()
        .map(|(at, notes)| {
            let text: Vec<_> = [
                ("Decided", notes.decisions),
                ("Disputed", notes.disputes),
                ("Not finished", notes.unfinished),
            ]
            .into_iter()
            .filter(|(_, written)| !written.trim().is_empty())
            .map(|(part, written)| format!("{part}: {}", clipped(&written, TEXT_CHARS)))
            .collect();
            Entry::new(
                Some(at),
                "What the Project Manager told its next conversation",
                &text.join("\n"),
                3 * TEXT_CHARS,
            )
            .by_pm(true)
        })
        .collect())
}

/// Standing instructions, when the user may be asked, and what the user
/// decided lately; and how many of the older ones did not fit.
fn rules(
    project_root: &Path,
    instructions: &[UserInstruction],
    decisions: &[&DecisionItem],
    from: UtcTimestamp,
) -> io::Result<(Vec<Entry>, usize)> {
    let everywhere =
        instruction::load_from(&instruction::every_project_path()).map_err(io::Error::other)?;
    // What the user told the overall Project Manager holds for this one too.
    let overall = match crate::overall_pm::standing_instructions_for(project_root) {
        Some(path) => instruction::load_from(&path).map_err(io::Error::other)?,
        None => Vec::new(),
    };
    let mut rules = vec![Entry::new(
        None,
        "When the Project Manager may ask the user",
        gwt_skills::pm_guidance::questions_for_the_user(),
        2 * TEXT_CHARS,
    )];
    rules.extend(
        instructions
            .iter()
            .chain(&everywhere)
            .chain(overall.iter().filter(|entry| entry.rule.is_none()))
            .filter(|entry| entry.is_active_standing())
            .map(|entry| {
                // The user approved the words of a rule. The message it was
                // made from says less, and not whether it allows or forbids.
                let (label, text) = if entry.rule.is_some() {
                    ("A rule the user approved", &entry.summary)
                } else {
                    ("A standing instruction of the user", &entry.original)
                };
                Entry::new(Some(entry.created_at), label, text, TEXT_CHARS)
            }),
    );
    let since = from - time::Duration::days(EARLIER_ANSWERS_DAYS);
    let lately = |at: UtcTimestamp| at > since && at <= from;
    let answers = decisions.iter().filter_map(|item| {
        let answer = item.answer.as_ref()?;
        let settled = item.status == DecisionStatus::Answered && answer.by == AnsweredBy::User;
        (settled && lately(answer.answered_at)).then(|| {
            let text = format!(
                "Question: {}\nThe user's answer: {}",
                clipped(&item.question, DETAIL_CHARS),
                clipped(&answer.text, DETAIL_CHARS)
            );
            Entry::new(
                Some(answer.answered_at),
                "What the user decided before",
                &text,
                TEXT_CHARS,
            )
        })
    });
    let once = instructions
        .iter()
        .filter(|entry| entry.kind == UserInstructionKind::OneOff && lately(entry.created_at))
        .map(|entry| {
            Entry::new(
                Some(entry.created_at),
                "What the user asked for before",
                &entry.original,
                TEXT_CHARS,
            )
        });
    let mut before: Vec<_> = answers.chain(once).collect();
    before.sort_by_key(|entry| std::cmp::Reverse(entry.at));
    rules.extend(before);
    Ok(fitting(rules, RULE_BYTES))
}

/// The state of every Issue the records name, as gwt has it: nothing here
/// asks GitHub.
fn facts(project_root: &Path, records: &[Entry]) -> io::Result<Vec<Entry>> {
    let cache = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root);
    let history = crate::work_results::history::by_issue(project_root)?;
    let numbers: BTreeSet<u64> = records
        .iter()
        .flat_map(|entry| &entry.issues)
        .copied()
        .collect();
    let mut seen = BTreeSet::new();
    let mut facts = Vec::new();
    // The newest Issues first: they are left out last.
    for number in numbers.into_iter().rev() {
        // A number can be the pull request of an Issue gwt worked on.
        let pull_request = format!("pull request #{number} ");
        let issue = if history.contains_key(&number) {
            number
        } else {
            history
                .iter()
                .find(|(_, events)| {
                    events
                        .iter()
                        .any(|event| format!("{event} ").contains(&pull_request))
                })
                .map_or(number, |(issue, _)| *issue)
        };
        if !seen.insert(issue) {
            continue;
        }
        let state = crate::issue_cache::issue_is_open_in_cache(&cache, issue);
        let events = history.get(&issue);
        if state.is_none() && events.is_none() {
            continue;
        }
        let title =
            crate::issue_cache::load_issue_title_from_cache(&cache, issue).unwrap_or_default();
        let state = match state {
            Some(true) => "open",
            Some(false) => "closed",
            None => "not known",
        };
        let read_at = std::fs::metadata(cache.join(issue.to_string()).join("meta.json"))
            .and_then(|meta| meta.modified())
            .map_or_else(
                |_| "an unknown time".into(),
                |time| UtcTimestamp::from(time).to_rfc3339(),
            );
        let mut text = format!(
            "Issue #{issue} \"{}\": {state}, as gwt last read it from GitHub at {read_at}.",
            clipped(&title, DETAIL_CHARS)
        );
        let events = events.map(Vec::as_slice).unwrap_or_default();
        let first = events.len().saturating_sub(EVENTS_PER_ISSUE);
        if first > 0 {
            text.push_str(&format!("\n({first} earlier events are left out)"));
        }
        for event in &events[first..] {
            text.push_str(&format!("\n{event}"));
        }
        facts.push(Entry::new(
            None,
            format!("What gwt knows of Issue #{issue}"),
            &text,
            2 * TEXT_CHARS,
        ));
    }
    Ok(fitting(facts, FACT_BYTES).0)
}

fn fitting(mut entries: Vec<Entry>, limit: usize) -> (Vec<Entry>, usize) {
    let mut size = 0;
    let fits = entries
        .iter()
        .take_while(|entry| {
            size += entry.size();
            size <= limit
        })
        .count();
    let left_out = entries.len() - fits;
    entries.truncate(fits);
    (entries, left_out)
}
