//! Rules and standing instructions on the settings screens
//! (settings-and-profiles FR-040, pm-agent FR-3431-R9): what AI never does, asks
//! first or goes ahead with, and what the PMs always follow. The person adds,
//! changes and removes them here.

use std::path::{Path, PathBuf};

use gwt_core::{
    timestamp::UtcTimestamp,
    user_instruction as store,
    user_rule::{self, Rule, RuleKind},
};
use serde::{Deserialize, Serialize};

use crate::overall_pm;

/// Whose PM follows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StandingScope {
    /// Written in the settings, for the PM of every project.
    EveryProject,
    /// Said to the overall PM, which every project's PM follows as well.
    OverallPm,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum StandingRequest {
    Status,
    Add {
        scope: StandingScope,
        text: String,
    },
    AddRule {
        scope: StandingScope,
        text: String,
        rule: RuleKind,
    },
    ChangeRule {
        scope: StandingScope,
        id: String,
        text: String,
        rule: RuleKind,
        /// The operations gwt goes on holding back. It can only get fewer
        /// here; the PM proposes new ones on a card.
        #[serde(default)]
        stops: Vec<String>,
    },
    Withdraw {
        scope: StandingScope,
        id: String,
    },
    /// The record cannot be read. Keep it aside and begin an empty one.
    StartAnew {
        scope: StandingScope,
    },
}

impl StandingRequest {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Add { .. } => "add",
            Self::AddRule { .. } => "add_rule",
            Self::ChangeRule { .. } => "change_rule",
            Self::Withdraw { .. } => "withdraw",
            Self::StartAnew { .. } => "start_anew",
        }
    }
}

/// Something gwt holds back by itself because of a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeldAct {
    pub operation: String,
    pub words: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StandingInstruction {
    pub id: String,
    pub text: String,
    /// Absent for what the PMs just always follow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<RuleKind>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stops: Vec<HeldAct>,
    pub added_at: UtcTimestamp,
    /// Written on a settings screen and not said in a conversation.
    pub in_settings: bool,
    /// Issues that may start by themselves on its word.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StandingList {
    pub scope: StandingScope,
    /// The newest first.
    pub items: Vec<StandingInstruction>,
    /// The record could not be read, so how many there are is not known.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
    /// It cannot be read because its file is gone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
    /// Where that record is, as the person writes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The earlier record that could not be read and that the person started
    /// anew from. Its rules are not in use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub put_aside: Option<String>,
}

fn path_of(scope: StandingScope, project: Option<&Path>) -> Option<PathBuf> {
    match scope {
        StandingScope::EveryProject => Some(store::every_project_path()),
        // While the overall PM is off nobody follows what it was told.
        StandingScope::OverallPm => {
            overall_pm::enabled().then(overall_pm::standing_instructions_path)
        }
        StandingScope::Project => project.map(store::instructions_path),
    }
}

fn list(scope: StandingScope, path: &Path) -> StandingList {
    let records = store::load_from(path);
    let unreadable = records.is_err();
    if let Err(error) = &records {
        tracing::warn!(%error, ?scope, "the standing instructions could not be read");
    }
    let mut items: Vec<_> = records
        .unwrap_or_default()
        .into_iter()
        .filter(store::UserInstruction::is_active_standing)
        .map(|record| StandingInstruction {
            in_settings: record.is_added_in_settings(),
            issues: if record.authority.is_some() {
                record.issue_numbers
            } else {
                Vec::new()
            },
            id: record.id,
            rule: record.rule.as_ref().map(|rule| rule.kind),
            stops: record.rule.iter().flat_map(held_acts).collect(),
            text: record.rule.map_or(record.summary, |rule| rule.text),
            added_at: record.created_at,
        })
        .collect();
    items.reverse();
    StandingList {
        scope,
        items,
        unreadable,
        missing: unreadable && store::is_missing(path),
        file: unreadable.then(|| crate::home_path::shown(path)),
        put_aside: store::put_aside(path).map(|file| crate::home_path::shown(&file)),
    }
}

fn held_acts(rule: &Rule) -> Vec<HeldAct> {
    rule.stops
        .iter()
        .filter_map(|operation| {
            Some(HeldAct {
                operation: operation.clone(),
                words: user_rule::act_words(operation)?,
            })
        })
        .collect()
}

/// Every list that applies to `project`, or to this computer without one.
pub fn lists(project: Option<&Path>) -> Vec<StandingList> {
    [
        StandingScope::EveryProject,
        StandingScope::OverallPm,
        StandingScope::Project,
    ]
    .into_iter()
    .filter_map(|scope| Some(list(scope, &path_of(scope, project)?)))
    .collect()
}

/// Do what was asked. Only looking changes nothing.
pub fn apply(project: Option<&Path>, request: &StandingRequest) -> Result<(), String> {
    let path = |scope| path_of(scope, project).ok_or("Open a project first.".to_string());
    match request {
        StandingRequest::Status => Ok(()),
        StandingRequest::Add {
            scope: StandingScope::OverallPm,
            ..
        } => Err("Tell the overall PM on Home, or add it for every project.".into()),
        StandingRequest::Add { scope, text } => store::add_standing(&path(*scope)?, text)
            .map(drop)
            .map_err(refusal),
        StandingRequest::AddRule {
            scope: StandingScope::OverallPm,
            ..
        } => Err("Add the rule for every project.".into()),
        StandingRequest::AddRule { scope, text, rule } => {
            let path = path(*scope)?;
            Rule::new(*rule, text, &[])
                .and_then(|rule| user_rule::set_in_settings(&path, &rule, None))
                .map_err(refusal)
        }
        StandingRequest::ChangeRule {
            scope,
            id,
            text,
            rule,
            stops,
        } => change(&path(*scope)?, id, text, *rule, stops).map_err(refusal),
        StandingRequest::Withdraw { scope, id } => {
            store::withdraw_standing(&path(*scope)?, id).map_err(refusal)
        }
        StandingRequest::StartAnew { scope } => {
            store::start_anew(&path(*scope)?).map(drop).map_err(refusal)
        }
    }
}

fn change(
    path: &Path,
    id: &str,
    text: &str,
    kind: RuleKind,
    stops: &[String],
) -> gwt_core::Result<()> {
    let before = store::load_from(path)?
        .into_iter()
        .find(|entry| entry.id == id)
        .and_then(|entry| entry.rule)
        .ok_or_else(|| gwt_core::GwtError::Config("This rule is not in use any more.".into()))?
        .stops;
    let kept: Vec<String> = match kind {
        // Nothing is held back by a rule that lets go ahead.
        RuleKind::GoAhead => Vec::new(),
        _ => before
            .into_iter()
            .filter(|operation| stops.contains(operation))
            .collect(),
    };
    let rule = Rule::new(kind, text, &kept)?;
    user_rule::set_in_settings(path, &rule, Some(id))
}

fn refusal(error: gwt_core::GwtError) -> String {
    match error {
        // Written for the person.
        gwt_core::GwtError::Config(message) => message,
        error => {
            tracing::warn!(%error, "a standing instruction could not be saved");
            "Not saved: the record of standing instructions could not be read or written.".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_core::test_support::ScopedGwtHome;

    #[test]
    fn each_list_has_its_own_instructions_and_a_broken_one_says_so() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let project = home.path().join("repo");
        let add = |scope, text: &str| {
            apply(
                Some(&project),
                &StandingRequest::Add {
                    scope,
                    text: text.into(),
                },
            )
        };
        let texts = |project: Option<&Path>| -> Vec<(StandingScope, Vec<String>)> {
            let lists = lists(project).into_iter();
            lists
                .map(|list| {
                    let items = list.items.into_iter().map(|item| item.text);
                    (list.scope, items.collect())
                })
                .collect()
        };
        assert_eq!(texts(None), [(StandingScope::EveryProject, vec![])]);

        add(StandingScope::EveryProject, "Report in Japanese.").unwrap();
        add(StandingScope::Project, "Open one PR per task.").unwrap();
        add(StandingScope::Project, "Say why, too.").unwrap();
        assert_eq!(
            texts(Some(&project)),
            [
                (
                    StandingScope::EveryProject,
                    vec!["Report in Japanese.".to_string()]
                ),
                (
                    StandingScope::Project,
                    vec![
                        "Say why, too.".to_string(),
                        "Open one PR per task.".to_string()
                    ]
                ),
            ]
        );
        let first = lists(Some(&project)).remove(1).items.remove(0);
        assert!(first.in_settings && first.issues.is_empty());
        let withdraw = StandingRequest::Withdraw {
            scope: StandingScope::Project,
            id: first.id,
        };
        apply(Some(&project), &withdraw).unwrap();
        assert_eq!(texts(Some(&project))[1].1, ["Open one PR per task."]);
        assert_eq!(
            apply(Some(&project), &withdraw).unwrap_err(),
            "This instruction is not in use any more."
        );

        assert!(add(StandingScope::OverallPm, "x")
            .unwrap_err()
            .contains("Home"));
        assert!(apply(None, &withdraw).unwrap_err().contains("project"));

        let path = store::instructions_path(&project);
        std::fs::write(&path, b"broken").unwrap();
        assert!(lists(Some(&project))[1].unreadable);
        assert!(add(StandingScope::Project, "y")
            .unwrap_err()
            .starts_with("Not saved"));
        assert_eq!(std::fs::read(&path).unwrap(), b"broken");
    }

    /// AC-R9-5: the person adds, changes and removes a rule here, and gwt holds
    /// back no more than the rule on the card named.
    #[test]
    fn a_rule_is_added_changed_and_removed_in_the_settings() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        let project = home.path().join("repo");
        let ask = |request: StandingRequest| {
            apply(Some(&project), &request).map(|()| lists(Some(&project)).remove(1).items)
        };
        let scope = StandingScope::Project;
        let added = ask(StandingRequest::AddRule {
            scope,
            text: "Force push".into(),
            rule: RuleKind::Never,
        })
        .unwrap();
        assert_eq!(added[0].rule, Some(RuleKind::Never));
        assert_eq!(added[0].text, "Force push");
        assert!(added[0].in_settings && added[0].stops.is_empty());

        // One the PM proposed names what gwt holds back.
        let rule = Rule::new(
            RuleKind::Never,
            "Close or merge PRs",
            &["pr.close".into(), "pr.auto_merge.enable".into()],
        )
        .unwrap();
        let path = store::instructions_path(&project);
        user_rule::set_in_settings(&path, &rule, Some(&added[0].id)).unwrap();
        let shown = lists(Some(&project)).remove(1).items.remove(0);
        assert_eq!(shown.stops.len(), 2);
        assert_eq!(shown.stops[0].words, "close a pull request");
        let change = |id: &str, rule, stops: &[&str]| StandingRequest::ChangeRule {
            scope,
            id: id.into(),
            text: "Close PRs".into(),
            rule,
            stops: stops.iter().map(|stop| (*stop).into()).collect(),
        };
        let asks = ask(change(
            &shown.id,
            RuleKind::AskFirst,
            &["pr.close", "issue.close"],
        ))
        .unwrap();
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].stops.len(), 1, "a change adds nothing to hold");
        let ahead = ask(change(&asks[0].id, RuleKind::GoAhead, &["pr.close"])).unwrap();
        assert!(ahead[0].stops.is_empty());
        assert!(
            ask(change(&asks[0].id, RuleKind::Never, &[])).is_err(),
            "it is gone"
        );
        let none = ask(StandingRequest::Withdraw {
            scope,
            id: ahead[0].id.clone(),
        })
        .unwrap();
        assert!(none.is_empty());
        let too_long = StandingRequest::AddRule {
            scope,
            text: "x".repeat(user_rule::LONGEST_RULE + 1),
            rule: RuleKind::Never,
        };
        assert!(ask(too_long).unwrap_err().contains("300"));

        // A standing instruction is no rule, and is not made one.
        let said = ask(StandingRequest::Add {
            scope,
            text: "Report in Japanese.".into(),
        })
        .unwrap();
        assert_eq!(said[0].rule, None);
        assert!(ask(change(&said[0].id, RuleKind::GoAhead, &[])).is_err());

        // What cannot be read names its file, and the person starts anew.
        assert!(lists(Some(&project))[1].file.is_none());
        std::fs::write(&path, b"broken").unwrap();
        let shown = lists(Some(&project)).remove(1);
        assert!(!shown.missing && shown.file.unwrap().ends_with("user-instructions.json"));
        assert!(ask(StandingRequest::StartAnew { scope })
            .unwrap()
            .is_empty());
        let anew = lists(Some(&project)).remove(1);
        assert!(!anew.unreadable && anew.file.is_none());
        // What is not in use any more stays named, until its file is gone.
        assert!(anew
            .put_aside
            .unwrap()
            .contains("user-instructions.unreadable-"));
        std::fs::remove_file(store::put_aside(&path).unwrap()).unwrap();
        assert!(lists(Some(&project))[1].put_aside.is_none());
        // No agent and no PM gets at any of this.
        assert!(crate::host_operations::OWNER_ONLY
            .iter()
            .any(|(event, _)| *event == "StandingInstructions"));
        std::fs::write(&path, b"[]").unwrap();
        assert!(ask(StandingRequest::StartAnew { scope }).is_err());

        // Neither does a record of rules go missing unsaid.
        user_rule::set_in_settings(&path, &rule, None).unwrap();
        std::fs::remove_file(&path).unwrap();
        let shown = lists(Some(&project)).remove(1);
        assert!(shown.unreadable && shown.missing && shown.file.is_some());
        ask(StandingRequest::StartAnew { scope }).unwrap();
        let anew = lists(Some(&project)).remove(1);
        assert!(!anew.unreadable && anew.put_aside.is_none());
    }

    #[test]
    fn what_the_overall_pm_was_told_is_listed_while_it_is_on() {
        let home = tempfile::tempdir().unwrap();
        let _home = ScopedGwtHome::set(home.path());
        overall_pm::set_enabled(true).unwrap();
        let input = store::UserInstructionInput {
            original: "これからは日本語で報告して。#7 も始めて。".into(),
            summary: "日本語で報告する".into(),
            answer: "わかりました。".into(),
            actions: Vec::new(),
            issue_numbers: vec![7],
            kind: store::UserInstructionKind::Standing,
            supersedes: Vec::new(),
            authorizations: Vec::new(),
        };
        store::record_from_prompt(&overall_pm::home_root(), input, "session", "turn").unwrap();
        let told = lists(None).remove(1);
        assert_eq!(told.scope, StandingScope::OverallPm);
        assert_eq!(told.items[0].issues, [7]);
        assert!(!told.items[0].in_settings);
        overall_pm::set_enabled(false).unwrap();
        assert_eq!(lists(None).len(), 1);
    }
}
