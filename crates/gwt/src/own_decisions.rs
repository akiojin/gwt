//! What the agent of a task decided without asking (SPEC
//! gui/task-conversation-screen FR-086, git/pr-management FR-007).
//!
//! An agent that works by itself settles small, reversible choices and writes
//! each into a Board post as `PM default ruling (override available): …`.
//! Those posts are the record; nothing else is kept beside them but what the
//! pull request said, so that "none" is not taken for "not said".

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::Path,
    sync::LazyLock,
};

use gwt_core::{
    coordination::{AuthorKind, BoardEntry},
    timestamp::UtcTimestamp,
};
use regex::Regex;
use serde::{Deserialize, Serialize};

/// The section of a pull request that lists them.
pub const PR_HEADING: &str = "Decided without asking";
const NOT_SAID: &str = "The agent did not say whether it decided anything on its own.";
const NOT_LISTED: &str = "of its own in gwt and did not list them here.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnDecision {
    /// The post that holds it.
    pub entry_id: String,
    pub at: UtcTimestamp,
    /// The choice and its reason, as the agent wrote them.
    pub text: String,
}

/// What the section of the pull request says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    Listed,
    None,
    Unsaid,
}

/// What the screen of a task shows of them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnDecisions {
    pub items: Vec<OwnDecision>,
    /// Unset while no pull request of the task was opened since gwt asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<Said>,
}

/// The decisions a post states: the rest of each line after the marker, or the
/// next line where the marker stands alone.
fn stated(body: &str) -> Vec<&str> {
    static MARKER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"PM default ruling\s*(?:[(（][^)）\n]*[)）])?[*`\s]*[:：][*`\s]*")
            .expect("ruling marker")
    });
    MARKER
        .find_iter(body)
        .filter_map(|found| {
            let line = body[found.end()..].lines().next()?.trim();
            // The form itself, quoted from the guidance.
            (!line.is_empty() && !line.starts_with(['<', '…', '.'])).then_some(line)
        })
        .collect()
}

/// By task, the oldest first. A post belongs to the task its session works on;
/// one from a session without a task, to the first task it names.
fn by_task(
    entries: &[BoardEntry],
    task_of: impl Fn(&str) -> Option<u64>,
) -> BTreeMap<u64, Vec<OwnDecision>> {
    let mut found: BTreeMap<u64, Vec<OwnDecision>> = BTreeMap::new();
    let mut seen = HashSet::new();
    for entry in entries {
        if entry.author_kind != AuthorKind::Agent {
            continue;
        }
        let texts = stated(&entry.body);
        if texts.is_empty() {
            continue;
        }
        let named = || {
            let mut owners = entry.related_owners.iter();
            owners.find_map(|owner| owner.trim().trim_start_matches('#').parse().ok())
        };
        let session = entry.origin_session_id.as_deref();
        let Some(task) = session.and_then(&task_of).or_else(named) else {
            continue;
        };
        for text in texts {
            if seen.insert((task, text)) {
                found.entry(task).or_default().push(OwnDecision {
                    entry_id: entry.id.clone(),
                    at: entry.created_at,
                    text: text.to_string(),
                });
            }
        }
    }
    for decisions in found.values_mut() {
        decisions.sort_by_key(|decision| decision.at);
    }
    found
}

/// Reads who works on which task only when a post states a decision.
pub fn in_entries(entries: &[BoardEntry]) -> io::Result<BTreeMap<u64, Vec<OwnDecision>>> {
    if !entries.iter().any(|entry| !stated(&entry.body).is_empty()) {
        return Ok(BTreeMap::new());
    }
    let sessions =
        match gwt_agent::session_ledger::load_sessions_shared(&gwt_core::paths::gwt_sessions_dir())
        {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            sessions => sessions?,
        };
    let tasks: HashMap<&str, u64> = sessions
        .iter()
        .filter_map(|session| Some((session.id.as_str(), session.linked_issue_number?)))
        .collect();
    Ok(by_task(entries, |session| tasks.get(session).copied()))
}

/// Every decision on the project's Board, by task.
pub fn read(project_root: &Path) -> io::Result<BTreeMap<u64, Vec<OwnDecision>>> {
    let entries = crate::board_provider::load_entries_since(project_root, UtcTimestamp::MIN)
        .map_err(io::Error::other)?;
    in_entries(&entries)
}

/// What the text of a pull request says about them.
pub fn said_in(body: &str) -> Said {
    static COMMENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").expect("comment"));
    let body = COMMENT.replace_all(body, "");
    let heading = |line: &str| {
        let title = line.trim_start_matches('#');
        title.len() < line.len()
            && title
                .trim()
                .trim_end_matches(':')
                .eq_ignore_ascii_case(PR_HEADING)
    };
    let words = |line: &str| line.trim_start_matches(['-', '*', '+', ' ']).to_string();
    // An agent can add its section below the one that says it was missing.
    let mut inside = false;
    let lines: Vec<&str> = body
        .lines()
        .filter(|line| {
            // A line across the page sets the signature apart.
            let ends = line.starts_with('#') || line.trim() == "---";
            if ends {
                inside = heading(line);
            }
            inside && !ends
        })
        .map(str::trim)
        .filter(|line| {
            let words = words(line);
            // "{" opens the line of the template that nobody filled in.
            !words.is_empty()
                && words != NOT_SAID
                && !words.ends_with(NOT_LISTED)
                && !words.starts_with('{')
                && !words.starts_with("🤖 Generated with")
        })
        .collect();
    let nothing = |line: &str| {
        // Also with why: "None. Everything follows the spec."
        let line = words(line).to_lowercase();
        ["none", "n/a", "特になし", "なし", "ありません"]
            .iter()
            .filter_map(|word| line.strip_prefix(word))
            .any(|rest| {
                let after = rest.trim_start();
                after.is_empty()
                    || after.starts_with(['.', '。', ',', '、', ':', ';', '(', '（', '–', '—'])
                    || rest.starts_with(" - ")
            })
    };
    match lines.as_slice() {
        [] => Said::Unsaid,
        // The reason can go on over more lines, a list can not.
        [line, rest @ ..] if nothing(line) && !rest.iter().any(|line| words(line) != *line) => {
            Said::None
        }
        _ => Said::Listed,
    }
}

/// The text of a pull request with the section it lacks. A pull request can be
/// public and a Board post is not, so it only says that there is something:
/// the words are the agent's to choose.
pub fn with_section(body: &str, recorded: usize) -> String {
    if said_in(body) != Said::Unsaid || body.contains(NOT_SAID) || body.contains(NOT_LISTED) {
        return body.to_string();
    }
    let line = match recorded {
        0 => NOT_SAID.to_string(),
        1 => format!("The agent recorded 1 decision {NOT_LISTED}"),
        count => format!("The agent recorded {count} decisions {NOT_LISTED}"),
    };
    format!("{}\n\n## {PR_HEADING}\n\n{line}\n", body.trim_end())
}

#[cfg(test)]
mod tests {
    use gwt_core::coordination::BoardEntryKind;

    use super::*;

    fn post(id: &str, session: Option<&str>, owners: &[&str], body: &str) -> BoardEntry {
        let mut entry = BoardEntry::new(
            AuthorKind::Agent,
            "codex",
            BoardEntryKind::Decision,
            body,
            None,
            None,
            Vec::new(),
            owners.iter().map(|owner| owner.to_string()).collect(),
        );
        entry.id = id.to_string();
        entry.origin_session_id = session.map(str::to_string);
        entry
    }

    /// AC-065: each decision of a post, in every form agents write it.
    #[test]
    fn each_line_after_the_marker_is_one_decision() {
        let body = "Current state: tests are red.\n\
            PM default ruling (override available): keep the old name. Reason: scripts use it.\n\
            - **PM default ruling（override available）:** 並び順は新しい順にする\n\
            PM default ruling: no new setting\n\
            Next: green.\n\
            `PM default ruling (override available): <choice and rationale>`\n\
            The PM default ruling of #7 stands.";
        assert_eq!(
            stated(body),
            [
                "keep the old name. Reason: scripts use it.",
                "並び順は新しい順にする",
                "no new setting"
            ]
        );
        assert_eq!(
            stated("PM default ruling (override available):\n\nUse one file."),
            ["Use one file."]
        );
        assert!(stated("Decided: use one file.").is_empty());
    }

    #[test]
    fn a_decision_belongs_to_the_task_its_agent_works_on() {
        let rule = |text: &str| format!("PM default ruling (override available): {text}");
        let mut person = post("person", None, &["#7"], &rule("mine"));
        person.author_kind = AuthorKind::User;
        let entries = [
            post("own", Some("a"), &["#9"], &rule("one")),
            post("again", Some("a"), &[], &rule("one")),
            post("named", Some("pm"), &["SPEC-3431", "#7"], &rule("two")),
            post("other", Some("b"), &[], &rule("one")),
            post("nobody", None, &[], &rule("three")),
            post("plain", Some("a"), &[], "Tests are green."),
            person,
        ];
        let found = by_task(&entries, |session| match session {
            "a" => Some(7),
            "b" => Some(8),
            _ => None,
        });
        let texts = |task: u64| -> Vec<&str> {
            let of_task = found.get(&task).into_iter().flatten();
            of_task.map(|decision| decision.text.as_str()).collect()
        };
        assert_eq!(texts(7), ["one", "two"]);
        assert_eq!(texts(8), ["one"]);
        assert_eq!(found.len(), 2);
    }

    /// git/pr-management AC-011: none, listed and not said are three answers.
    #[test]
    fn a_pull_request_that_says_nothing_is_not_one_without_decisions() {
        let with = |section: &str| format!("## Summary\n\n- x\n\n{section}\n\n## Notes\n\n- y\n");
        for (section, said) in [
            (
                "## Decided without asking\n\n- Kept the name: scripts use it",
                Said::Listed,
            ),
            ("### decided without asking\n- None.", Said::None),
            ("## Decided without asking\n\nなし", Said::None),
            ("## Decided without asking", Said::Unsaid),
            (
                "## Decided without asking\n<!-- GUIDE: one\nline each -->\n- {what} — {why}",
                Said::Unsaid,
            ),
            ("Decided without asking: a lot", Said::Unsaid),
            ("", Said::Unsaid),
        ] {
            assert_eq!(said_in(&with(section)), said, "{section}");
        }
    }

    /// git/pr-management AC-011: the words of the Board stay out.
    #[test]
    fn a_missing_section_is_added_once_and_only_counts() {
        let said = "## Decided without asking\n\n- None";
        assert_eq!(with_section(said, 2), said);
        let two = with_section("Body\n", 2);
        assert_eq!(
            two,
            "Body\n\n## Decided without asking\n\nThe agent recorded 2 decisions of its own in gwt and did not list them here.\n"
        );
        let none = with_section("Body", 0);
        assert!(none.ends_with("did not say whether it decided anything on its own.\n"));
        for body in [two, none] {
            assert_eq!(with_section(&body, 1), body);
            assert_eq!(said_in(&body), Said::Unsaid);
        }
    }

    /// An answer with its reason is still "none", and a section added below the
    /// one gwt wrote is read.
    #[test]
    fn a_reason_and_a_second_section_are_understood() {
        let head = format!("## {PR_HEADING}\n\n");
        for nothing in [
            "None. All of it is in the Issue.",
            "- None (nothing was open)",
            "None - the Issue says it all",
            "None.\n\nThe Issue named every choice,\nso nothing was left.",
            "特になし",
            "なし。仕様のとおりです。",
        ] {
            assert_eq!(
                said_in(&format!("{head}{nothing}\n")),
                Said::None,
                "{nothing}"
            );
        }
        for listed in [
            "None of the old names were kept.",
            "None-breaking names stay.",
            "- None.\n- Keep the name. Reason: scripts use it.",
        ] {
            assert_eq!(
                said_in(&format!("{head}{listed}\n")),
                Said::Listed,
                "{listed}"
            );
        }
        for signature in ["🤖 Generated with a tool", "---\n_Written by a tool_"] {
            assert_eq!(said_in(&format!("{head}{signature}\n")), Said::Unsaid);
            assert_eq!(said_in(&format!("{head}None\n\n{signature}\n")), Said::None);
        }
        for recorded in [0, 2] {
            let body = with_section("## Summary\n\nx\n", recorded);
            let edited = format!("{body}\n{head}- Keep the name. Reason: scripts use it.\n");
            assert_eq!(said_in(&edited), Said::Listed);
        }
    }
}
