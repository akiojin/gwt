//! Standing instructions on the settings screens (settings-and-profiles
//! FR-040): what the PMs always follow, added and withdrawn by the person.

use std::path::{Path, PathBuf};

use gwt_core::{timestamp::UtcTimestamp, user_instruction as store};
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
    Add { scope: StandingScope, text: String },
    Withdraw { scope: StandingScope, id: String },
}

impl StandingRequest {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Add { .. } => "add",
            Self::Withdraw { .. } => "withdraw",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StandingInstruction {
    pub id: String,
    pub text: String,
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
            text: record.summary,
            added_at: record.created_at,
        })
        .collect();
    items.reverse();
    StandingList {
        scope,
        items,
        unreadable,
    }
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
        StandingRequest::Withdraw { scope, id } => {
            store::withdraw_standing(&path(*scope)?, id).map_err(refusal)
        }
    }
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
