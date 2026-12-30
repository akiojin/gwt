//! Starting an agent by hand from one sheet (launch-wizard FR-192): what the
//! sheet can offer, and what a person asked for with one press.

use gwt_core::process_console::REDACTED;
use serde::{Deserialize, Serialize};

use crate::window_registry::names_no_work;

/// What a person starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartByHandTarget {
    /// The work of one task.
    Task,
    /// Work that belongs to no task.
    OneOff,
    /// A terminal without an agent.
    Terminal,
}

/// The whole sheet, sent once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartByHandAsk {
    pub target: StartByHandTarget,
    #[serde(default)]
    pub issue_number: Option<u64>,
    /// What the agent is asked to do. One-off work needs it.
    #[serde(default)]
    pub request: String,
    /// `None` leaves the choice to gwt.
    #[serde(default)]
    pub tool: Option<String>,
    /// An existing branch to go on with. `None` makes a new one.
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub docker: bool,
    /// The task was started from the queue ("Launch now"): the work is the
    /// queue's own, and how the start ends shows on the task.
    #[serde(default)]
    pub from_queue: bool,
}

impl StartByHandAsk {
    /// The queued task this starts.
    pub fn queued_issue(&self) -> Option<u64> {
        self.issue_number
            .filter(|_| self.from_queue && self.target == StartByHandTarget::Task)
    }

    /// Why this cannot start, before anything is looked up.
    pub fn refusal(&self) -> Option<&'static str> {
        match self.target {
            StartByHandTarget::Task if self.issue_number.is_none() => Some("Choose a task first."),
            StartByHandTarget::OneOff if self.request.trim().is_empty() => {
                Some("Write what the agent should do first.")
            }
            _ => None,
        }
    }
}

/// A short name for work that belongs to no task: the first line of what a
/// person asked for (launch-wizard FR-198). An agent cannot name it, because
/// gwt keeps no record of such work that an agent may write to.
pub(crate) fn work_name(request: &str) -> Option<String> {
    const LONGEST: usize = 60;
    // The name also goes to notices, phones and the Project Manager. Cut before
    // it is looked for, a secret would no longer look like one.
    let line = request
        .lines()
        .map(|line| gwt_core::user_instruction::redact(line).replace(REDACTED, "…"))
        .map(|line| {
            line.trim_start_matches(['#', '>', '-', '*', ' ', '\t'])
                .to_string()
        })
        .find(|line| line.contains(char::is_alphanumeric))?;
    let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let words = words.replace(char::is_control, "");
    // gwt says it inside sentences, such as "… is waiting for your input."
    let words = words.trim_end_matches(['.', '。', ',', '、', ':', '：']);
    if words.chars().count() <= LONGEST {
        // A window takes no such line as its name, so nobody holds one.
        return Some(words.to_string()).filter(|words| !names_no_work(words));
    }
    let start: String = words.chars().take(LONGEST - 1).collect();
    // Not in the middle of a word, where a space is near.
    let end = start.rfind(' ').filter(|at| at * 2 > start.len());
    let start = start[..end.unwrap_or(start.len())].trim_end();
    Some(format!("{start}…"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartByHandTool {
    /// `None` is gwt's own choice.
    pub tool: Option<String>,
    pub name: String,
    /// Why it cannot start now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// What a person should know before starting it, such as that gwt's
    /// safety hooks do not run in it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// What the sheet can offer now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StartByHandChoices {
    pub tools: Vec<StartByHandTool>,
    /// Branches of this computer an agent can go on with.
    pub local_branches: Vec<String>,
    /// Branches that are only on the remote.
    pub remote_branches: Vec<String>,
    /// The project says how to run in Docker.
    pub docker: bool,
    /// gwt itself would start this task in Docker.
    pub docker_first: bool,
}

/// The branches a launch can go on with: not the ones everything is merged
/// into, and none that an agent works on now.
pub fn branch_choices(
    entries: &[crate::branch_list::BranchListEntry],
    active: &std::collections::HashSet<String>,
) -> (Vec<String>, Vec<String>) {
    let mut local = entries
        .iter()
        .filter(|entry| entry.scope == crate::branch_list::BranchScope::Local)
        .filter(|entry| !gwt_git::is_protected_branch(&entry.name) && !active.contains(&entry.name))
        .collect::<Vec<_>>();
    local.sort_by(|a, b| b.last_commit_date.cmp(&a.last_commit_date));
    let local = local
        .into_iter()
        .map(|entry| entry.name.clone())
        .collect::<Vec<_>>();
    let remote = crate::branch_list::eligible_remote_start_work_branch_names(entries, active)
        .into_iter()
        .map(|name| name.strip_prefix("origin/").unwrap_or(&name).to_string())
        .filter(|name| !local.contains(name))
        .collect();
    (local, remote)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(target: StartByHandTarget) -> StartByHandAsk {
        StartByHandAsk {
            target,
            issue_number: None,
            request: " ".to_string(),
            tool: None,
            branch: None,
            docker: false,
            from_queue: false,
        }
    }

    #[test]
    fn one_off_work_is_named_after_the_first_line_of_the_request() {
        for (request, name) in [
            ("Look around.", Some("Look around")),
            ("...\n一覧を直して。", Some("一覧を直して")),
            ("Does it work?", Some("Does it work?")),
            (
                "Look at the updates\nand the logs",
                Some("Look at the updates"),
            ),
            ("\n\n ## 仕様を1つずつ  読む\n", Some("仕様を1つずつ 読む")),
            (
                "Read every specification in the repository and tell me which ones disagree",
                Some("Read every specification in the repository and tell me…"),
            ),
            (" \n##\n", None),
            ("Find out why the server is running", None),
            (
                "Sign in with password=hunter2 and look around",
                Some("Sign in with password=… and look around"),
            ),
            ("\u{1b}[31mLook around", Some("[31mLook around")),
        ] {
            assert_eq!(work_name(request).as_deref(), name);
        }
        let long = work_name(&"字".repeat(61)).unwrap();
        assert_eq!(long, format!("{}…", "字".repeat(59)));
        // The cut would leave the start of the key, which looks like nothing.
        let key = format!("ghp_{}", "S".repeat(36));
        for before in 1..70 {
            let name = work_name(&format!("{} {key} for this", "x".repeat(before))).unwrap();
            assert!(!name.contains('S'), "{name}");
        }
        assert_eq!(work_name(&key), None);
    }

    #[test]
    fn a_task_needs_its_number_and_one_off_work_its_words() {
        assert!(ask(StartByHandTarget::Task).refusal().is_some());
        assert!(ask(StartByHandTarget::OneOff).refusal().is_some());
        assert_eq!(ask(StartByHandTarget::Terminal).refusal(), None);
        let task = StartByHandAsk {
            issue_number: Some(7),
            ..ask(StartByHandTarget::Task)
        };
        assert_eq!(task.refusal(), None);
        let one_off = StartByHandAsk {
            request: "Look at the updates".to_string(),
            ..ask(StartByHandTarget::OneOff)
        };
        assert_eq!(one_off.refusal(), None);
    }
}
