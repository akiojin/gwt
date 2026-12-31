//! Which waiting questions lost what they asked about (scheduler FR-024).
//!
//! gwt only says so: whether the question still stands is the PM's to judge,
//! and only the PM takes it back (decision-queue FR-020, FR-025).

use std::{collections::BTreeSet, path::Path};

use gwt_core::{
    decision_queue::{self as queue, DecisionItem, GonePremise},
    timestamp::UtcTimestamp,
};

use crate::{MonitorInboxState, SchedulerInboxItem};

/// A waiting question whose Issue is over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoneQuestion {
    pub id: String,
    pub issue: u64,
    /// What happened, for the PM to check at the source.
    pub why: String,
}

/// What a wake tells the PM about the questions that wait for the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Premises {
    /// Issues that are over while a question about them still waits.
    pub gone_issues: BTreeSet<u64>,
    /// Questions that nobody answered for days, see [`DecisionItem::got_old`].
    pub old: BTreeSet<String>,
}

impl Premises {
    /// Reads the queue and the Issue cache, so it stays off the event loop.
    pub fn read(project_root: &Path, inbox: &[SchedulerInboxItem], now: UtcTimestamp) -> Self {
        let waiting = waiting(project_root);
        Self {
            old: waiting
                .iter()
                .filter_map(|item| item.got_old(now))
                .collect(),
            gone_issues: gone_of(project_root, inbox, waiting)
                .into_iter()
                .map(|question| question.issue)
                .collect(),
        }
    }

    pub fn signals(&self) -> impl Iterator<Item = String> + '_ {
        let gone = self
            .gone_issues
            .iter()
            .map(|issue| format!("question_gone:{issue}"));
        gone.chain(
            self.old
                .iter()
                .map(|question| format!("question_old:{question}")),
        )
    }
}

fn waiting(project_root: &Path) -> Vec<DecisionItem> {
    queue::list(project_root, None, false).unwrap_or_else(|error| {
        tracing::warn!(%error, "waiting questions could not be checked against their Issues");
        Vec::new()
    })
}

/// Every waiting question whose Issue is over.
///
/// Reads the queue and the Issue cache, so it stays off the event loop.
pub fn gone(project_root: &Path, inbox: &[SchedulerInboxItem]) -> Vec<GoneQuestion> {
    gone_of(project_root, inbox, waiting(project_root))
}

fn gone_of(
    project_root: &Path,
    inbox: &[SchedulerInboxItem],
    waiting: Vec<DecisionItem>,
) -> Vec<GoneQuestion> {
    let mut cache_root = None;
    waiting
        .into_iter()
        .filter_map(|item| {
            let issue = item.issue?;
            let cache_root = cache_root.get_or_insert_with(|| {
                crate::issue_cache::issue_cache_root_for_repo_path_or_detached(project_root)
            });
            let open = crate::issue_cache::issue_is_open_in_cache(cache_root, issue);
            let state = inbox
                .iter()
                .find(|row| row.issue.number == issue)
                .map(|row| row.state);
            let why = why(&item, issue, open, state)?;
            Some(GoneQuestion {
                id: item.id,
                issue,
                why,
            })
        })
        .collect()
}

fn why(
    item: &DecisionItem,
    issue: u64,
    open: Option<bool>,
    state: Option<MonitorInboxState>,
) -> Option<String> {
    let (premise, why) = match (open, state) {
        (Some(false), _) | (None, Some(MonitorInboxState::Released)) => (
            GonePremise::IssueClosed,
            format!("Issue #{issue} is closed"),
        ),
        (_, Some(MonitorInboxState::Merged)) => (
            GonePremise::PrMerged,
            format!("the pull request of Issue #{issue} was merged"),
        ),
        _ => return None,
    };
    // The user took this question up again although this had happened.
    let known = item.earlier.iter().any(|end| {
        end.withdrawal
            .as_ref()
            .is_some_and(|withdrawal| withdrawal.gone == premise)
    });
    (!known).then_some(why)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(repo: &Path, issue: u64) -> String {
        queue::register(
            repo,
            &queue::Registration {
                issue: Some(issue),
                kind: Some("scope".into()),
                target: Some(format!("export-{issue}")),
                question: Some("Should the export hold the notes?".into()),
                materials: Some("The notes are long.".into()),
                options: vec!["Yes".into(), "No".into()],
                recommendation: Some("Yes".into()),
                reason: Some("They were asked for.".into()),
                against: Some("They may be long.".into()),
                unknowns: Some("None".into()),
                session_id: Some("session-1".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .item
        .id
    }

    fn cache(repo: &Path, issue: u64, state: &str) {
        let entry = crate::issue_cache::issue_cache_root_for_repo_path_or_detached(repo)
            .join(issue.to_string());
        std::fs::create_dir_all(&entry).unwrap();
        std::fs::write(
            entry.join("meta.json"),
            format!(r#"{{"number":{issue},"state":"{state}"}}"#),
        )
        .unwrap();
    }

    /// decision-queue FR-036.
    #[test]
    fn a_question_that_got_old_is_named_beside_the_ones_whose_issue_is_over() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let (one, two) = (question(&repo, 41), question(&repo, 42));
        cache(&repo, 42, "closed");
        let now = UtcTimestamp::now();
        let today = Premises::read(&repo, &[], now);
        assert_eq!(today.signals().collect::<Vec<_>>(), ["question_gone:42"]);
        let later = UtcTimestamp::from_unix_seconds(now.timestamp() + 4 * 24 * 60 * 60).unwrap();
        let signals: BTreeSet<_> = Premises::read(&repo, &[], later).signals().collect();
        assert_eq!(
            signals,
            [
                "question_gone:42".to_string(),
                format!("question_old:{one}:1"),
                format!("question_old:{two}:1"),
            ]
            .into()
        );
    }

    #[test]
    fn a_question_is_named_once_its_issue_is_closed_and_not_before() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        question(&repo, 41);
        let closed = question(&repo, 42);
        question(&repo, 43);
        cache(&repo, 41, "open");
        cache(&repo, 42, "closed");

        assert_eq!(
            gone(&repo, &[]),
            [GoneQuestion {
                id: closed,
                issue: 42,
                why: "Issue #42 is closed".into(),
            }]
        );
        assert_eq!(
            queue::list(&repo, None, false).unwrap().len(),
            3,
            "gwt says it and takes nothing back"
        );
    }

    /// The user wants to decide it after all (decision-queue FR-029).
    #[test]
    fn a_question_the_user_took_up_again_is_not_named_for_the_same_thing() {
        let temp = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(temp.path().join("home"));
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let id = question(&repo, 42);
        cache(&repo, 42, "closed");
        queue::withdraw(
            &repo,
            &id,
            GonePremise::IssueClosed,
            "#42",
            "It is done.",
            queue::AnsweredBy::Pm,
        )
        .unwrap();
        queue::reopen(&repo, &id).unwrap();
        assert!(gone(&repo, &[]).is_empty());
    }

    #[test]
    fn a_merged_pull_request_counts_while_the_issue_is_still_open() {
        let item: DecisionItem = serde_json::from_value(serde_json::json!({
            "id": "d-1", "kind": "scope", "target": "t", "question": "q", "materials": "m",
            "status": "open", "created_at": "2026-12-26T00:00:00Z"
        }))
        .unwrap();
        let said = |open, state| why(&item, 7, open, state);
        assert_eq!(
            said(Some(true), Some(MonitorInboxState::Merged)).unwrap(),
            "the pull request of Issue #7 was merged"
        );
        assert_eq!(
            said(None, Some(MonitorInboxState::Released)).unwrap(),
            "Issue #7 is closed"
        );
        for state in [
            None,
            Some(MonitorInboxState::Launched),
            Some(MonitorInboxState::Released),
        ] {
            assert_eq!(said(Some(true), state), None);
        }
    }
}
