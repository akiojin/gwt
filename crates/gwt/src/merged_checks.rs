//! What a task still waits for after its change was merged
//! (issue-completion-settlement FR-031 to FR-033).
//!
//! The Monitor holds a delivered Issue back until its acceptance criteria are
//! certified. Read here is which criteria those are, and who has to look.

use std::{io, path::Path};

use serde::Serialize;

use crate::{
    scheduler::{MonitorInboxState, SchedulerInboxItem, SchedulerIssueState},
    scheduler_gate::{classify_acceptance_criteria, criterion_checker, CriterionChecker},
    scheduler_settlement::{load_certification, outstanding_criteria},
};

/// One delivered task that is held open until its checks are done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergedTaskView {
    pub issue_number: u64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<u64>,
    pub checks: Vec<MergedCheckView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergedCheckView {
    pub id: String,
    /// The criterion without the tags that say who checks it.
    pub text: String,
    pub by: CriterionChecker,
    /// Who was asked to look, in the words of the one who asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verifier: Option<String>,
    pub done: bool,
    /// What the Project Manager wrote when it last judged this criterion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

/// Whether this row is delivered and only waits to be checked.
pub fn awaits_checks(item: &SchedulerInboxItem) -> bool {
    item.issue.state == SchedulerIssueState::Open
        && matches!(
            item.state,
            MonitorInboxState::AwaitingMeasurement | MonitorInboxState::AwaitingVerification
        )
}

/// How many of the open checks of a delivered task only the person makes.
///
/// The boxes of the Issue say it, without a read from disk. A specification's
/// boxes stay open after its criteria are certified, so it is not counted.
pub fn own_checks(item: &SchedulerInboxItem) -> usize {
    if !awaits_checks(item) || item.issue.is_spec() {
        return 0;
    }
    let criteria = classify_acceptance_criteria(item.issue.body.as_deref().unwrap_or(""));
    let own = |id: &&String| {
        criteria
            .criterion_texts
            .iter()
            .any(|(known, text)| known == *id && criterion_checker(text) == CriterionChecker::User)
    };
    criteria.unchecked.iter().filter(own).count()
}

pub(crate) fn is_none(count: &usize) -> bool {
    *count == 0
}

/// The checks each of `items` waits for. Ordinary criteria are left out once
/// they are certified: they say what was built, not what is left to look at.
pub fn merged_checks(
    project_root: &Path,
    items: &[SchedulerInboxItem],
) -> io::Result<Vec<MergedTaskView>> {
    let waiting: Vec<_> = items.iter().filter(|item| awaits_checks(item)).collect();
    if waiting.is_empty() {
        return Ok(Vec::new());
    }
    let prefs =
        crate::load_scheduler_prefs(&crate::scheduler_prefs_path_for_repo_path(project_root))?;
    waiting
        .into_iter()
        .map(|item| {
            let issue = &item.issue;
            let settlement = prefs
                .merged_issue_settlements
                .iter()
                .find(|settlement| settlement.issue_number == issue.number);
            let criteria = classify_acceptance_criteria(issue.body.as_deref().unwrap_or(""));
            let outstanding =
                outstanding_criteria(project_root, issue.number, &criteria, issue.is_spec());
            let judged = load_certification(project_root, issue.number)?
                .map(|certification| certification.criteria)
                .unwrap_or_default();
            let mut checks = criteria
                .criterion_texts
                .iter()
                .map(|(id, text)| MergedCheckView {
                    id: id.clone(),
                    text: words(text),
                    by: criterion_checker(text),
                    verifier: settlement
                        .and_then(|settlement| settlement.verification_declaration.as_ref())
                        .and_then(|declared| {
                            declared
                                .criteria
                                .iter()
                                .find(|check| check.id == *id && check.text == *text)
                        })
                        .map(|check| check.verifier.clone()),
                    done: !outstanding.contains(id),
                    evidence: judged
                        .iter()
                        .find(|check| check.id == *id && check.text == *text)
                        .map(|check| check.evidence.trim().to_owned())
                        .filter(|evidence| !evidence.is_empty()),
                })
                .filter(|check| !check.done || check.by != CriterionChecker::ProjectManager)
                .collect::<Vec<_>>();
            // An unnumbered item beside numbered ones is known by its text.
            checks.extend(
                outstanding
                    .iter()
                    .filter(|id| {
                        !criteria
                            .criterion_texts
                            .iter()
                            .any(|(known, _)| known == *id)
                    })
                    .map(|text| MergedCheckView {
                        id: text.clone(),
                        text: words(text),
                        by: criterion_checker(text),
                        verifier: None,
                        done: false,
                        evidence: None,
                    }),
            );
            Ok(MergedTaskView {
                issue_number: issue.number,
                title: issue.title.clone(),
                pr_number: settlement
                    .map(|settlement| settlement.pr_number)
                    .filter(|number| *number != 0),
                checks,
            })
        })
        .collect()
}

fn words(text: &str) -> String {
    crate::scheduler_gate::criterion_words(text)
}

/// The longest note a report carries to the Project Manager.
const MAX_NOTE_BYTES: usize = 16 * 1024;

/// What the user's answer to one check says to the Project Manager, or why it
/// cannot be sent. Only a check the user makes takes an answer, and only for
/// the criterion as the screen showed it.
///
/// The criterion is named, never quoted: the message goes out as the user's
/// own words, and an Issue can be written by anyone.
pub fn report(
    items: &[SchedulerInboxItem],
    issue_number: u64,
    criterion_id: &str,
    text: &str,
    works: bool,
    note: &str,
) -> Result<String, String> {
    let item = items
        .iter()
        .find(|item| item.issue.number == issue_number && awaits_checks(item))
        .ok_or("This task no longer waits for a check.")?;
    let criteria = classify_acceptance_criteria(item.issue.body.as_deref().unwrap_or(""));
    // An unnumbered item beside numbered ones is known by its text, as in the
    // list the screen shows.
    let numbered = |wanted: &str| {
        let found = criteria.criterion_texts.iter().find(|(id, _)| id == wanted);
        found.map(|(_, now)| now)
    };
    let unnumbered: Vec<_> = criteria
        .unchecked
        .iter()
        .filter(|item| numbered(item).is_none())
        .collect();
    let now = numbered(criterion_id).or_else(|| {
        unnumbered
            .iter()
            .copied()
            .find(|item| *item == criterion_id)
    });
    if !now
        .is_some_and(|now| criterion_checker(now) == CriterionChecker::User && words(now) == text)
    {
        return Err("This check changed. Read it again, then answer.".into());
    }
    let note = note.trim();
    if note.len() > MAX_NOTE_BYTES || note.contains('\0') {
        return Err("This text is too long. Put it in a file and name the file.".into());
    }
    let checked = match unnumbered.iter().position(|item| *item == criterion_id) {
        None => {
            format!("I checked {criterion_id} of Issue #{issue_number} after the merge")
        }
        Some(at) => format!(
            "I made the check without a number (open one {} from the top) of Issue \
             #{issue_number} after the merge",
            at + 1
        ),
    };
    let said = match (works, note.is_empty()) {
        (true, true) => format!("{checked}, and it works. Please certify it."),
        (true, false) => format!("{checked}, and it works. Please certify it.\n\n{note}"),
        (false, true) => return Err("Write what does not work.".into()),
        (false, false) => format!(
            "{checked}, and it does not work. Please keep the Issue open and add a task for the fix.\n\n{note}"
        ),
    };
    // As the page sends the person's words: without the Enter they stay in the
    // PM's input box.
    Ok(format!("{said}\r"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler_settlement::{save_certification, CertifiedCriterion, IssueCertification};

    fn item(number: u64, state: MonitorInboxState, body: &str) -> SchedulerInboxItem {
        serde_json::from_value(serde_json::json!({
            "issue": {"number": number, "title": format!("Task {number}"), "labels": [],
                "state": "open", "body": body},
            "state": state,
        }))
        .unwrap()
    }

    const BODY: &str = "## Acceptance Criteria\n\
        - [x] AC-1: saves\n\
        - [ ] AC-2: The list reads well (visual)\n\
        - [ ] AC-3: [host-verification] opens on Windows\n\
        - [ ] AC-4: uses less CPU (measurement)\n\
        - [x] AC-5: closes\n";

    /// FR-034: only the person's own open checks, and only after the merge.
    #[test]
    fn only_the_persons_open_checks_of_a_delivered_task_are_counted() {
        let body = format!("{BODY}- [ ] AC-6: feels right (owner)\n- [x] AC-7: fits (visual)\n");
        let mut task = item(7, MonitorInboxState::AwaitingVerification, &body);
        assert_eq!(own_checks(&task), 2);
        task.state = MonitorInboxState::Launched;
        assert_eq!(own_checks(&task), 0);
        task.state = MonitorInboxState::AwaitingMeasurement;
        assert_eq!(own_checks(&task), 2);
        task.issue.state = SchedulerIssueState::Closed;
        assert_eq!(own_checks(&task), 0);
        let others = "## Acceptance Criteria\n- [ ] AC-1: opens (host-verification)\n";
        let others = item(8, MonitorInboxState::AwaitingVerification, others);
        assert_eq!(own_checks(&others), 0);
    }

    /// The list shows an unnumbered item beside numbered ones, so it takes an
    /// answer as well. Its text is not repeated to the PM.
    #[test]
    fn a_check_without_a_number_takes_an_answer_too() {
        let body = "## Acceptance Criteria\n- [x] AC-1: saves\n- [ ] The list reads well (visual)\n- [ ] opens (host-verification)\n";
        let tasks = [item(7, MonitorInboxState::AwaitingVerification, body)];
        let id = classify_acceptance_criteria(body)
            .unchecked
            .iter()
            .find(|id| id.contains("reads well"))
            .unwrap()
            .clone();
        let said = report(&tasks, 7, &id, "The list reads well", true, "").unwrap();
        assert!(
            said.contains("Issue #7") && !said.contains("reads well"),
            "{said}"
        );
        assert!(report(&tasks, 7, &id, "Something else", true, "").is_err());
        assert!(report(&tasks, 7, "opens (host-verification)", "opens", true, "").is_err());
    }

    #[test]
    fn a_delivered_task_lists_what_is_left_to_check_and_who_looks() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().unwrap();
        let merged_issue_settlements = vec![crate::MergedIssueSettlement {
            issue_number: 7,
            pr_number: 31,
            merge_sha: Some("aaa".into()),
            action: crate::MergedIssueSettlementAction::AwaitVerification {
                unmet: vec!["AC-2".into()],
            },
            settled_at: "2026-12-26T00:00:00Z".into(),
            verification_declaration: Some(crate::scheduler::SchedulerVerificationDeclaration {
                criteria: vec![crate::scheduler::SchedulerVerificationCriterion {
                    id: "AC-3".into(),
                    text: "[host-verification] opens on Windows".into(),
                    verifier: "the Windows machine".into(),
                }],
                declared_at: "2026-12-26T00:00:00Z".into(),
            }),
        }]
        .into();
        let prefs = crate::SchedulerPrefs {
            merged_issue_settlements,
            ..Default::default()
        };
        crate::save_scheduler_prefs(
            &crate::scheduler_prefs_path_for_repo_path(repo.path()),
            &prefs,
        )
        .unwrap();
        let judged = |id: &str, text: &str, met, evidence: &str| CertifiedCriterion {
            id: id.into(),
            text: text.into(),
            met,
            evidence: evidence.into(),
            owner_approval: None,
            measured_by: None,
            delivery: Some(crate::scheduler_settlement::ProvenDelivery {
                pr_number: 31,
                reviewed_sha: "aaa".into(),
            }),
            handed_to: None,
        };
        save_certification(
            repo.path(),
            &IssueCertification {
                issue_number: 7,
                certified_by: "pm".into(),
                certified_at: "2026-12-26T00:00:00Z".into(),
                criteria: vec![
                    judged("AC-1", "saves", true, "tests"),
                    judged("AC-4", "uses less CPU (measurement)", false, "Still 40%."),
                ],
                settled: false,
                completed: None,
            },
        )
        .unwrap();

        let tasks = merged_checks(
            repo.path(),
            &[
                item(7, MonitorInboxState::AwaitingVerification, BODY),
                item(8, MonitorInboxState::Queued, BODY),
            ],
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&tasks).unwrap(),
            serde_json::json!([{
                "issue_number": 7, "title": "Task 7", "pr_number": 31,
                "checks": [
                    {"id": "AC-2", "text": "The list reads well", "by": "user", "done": false},
                    {"id": "AC-3", "text": "opens on Windows", "by": "other_computer",
                        "verifier": "the Windows machine", "done": false},
                    {"id": "AC-4", "text": "uses less CPU", "by": "measurement", "done": false,
                        "evidence": "Still 40%."},
                    {"id": "AC-5", "text": "closes", "by": "project_manager", "done": false},
                ],
            }])
        );
        assert!(merged_checks(repo.path(), &[]).unwrap().is_empty());
    }

    #[test]
    fn only_the_users_own_check_is_answered_as_it_was_shown() {
        let items = [
            item(7, MonitorInboxState::AwaitingVerification, BODY),
            item(8, MonitorInboxState::Queued, BODY),
        ];
        let answer = |issue, id: &str, text: &str, works, note: &str| {
            report(&items, issue, id, text, works, note)
        };
        assert_eq!(
            answer(7, "AC-2", "The list reads well", true, " ").unwrap(),
            "I checked AC-2 of Issue #7 after the merge, and it works. Please certify it.\r",
            "it is sent, not only typed"
        );
        let failed = answer(7, "AC-2", "The list reads well", false, "Too small.\n").unwrap();
        assert!(failed.contains("does not work"), "{failed}");
        assert!(failed.ends_with("\n\nToo small.\r"), "{failed}");
        assert!(!failed.contains("reads well"), "{failed}");
        for (issue, id, text, works, note) in [
            (7, "AC-2", "The list reads well", false, " "),
            (7, "AC-2", "Something else", true, ""),
            (7, "AC-3", "opens on Windows", true, ""),
            (7, "AC-9", "", true, ""),
            (8, "AC-2", "The list reads well", true, ""),
        ] {
            assert!(
                answer(issue, id, text, works, note).is_err(),
                "{issue} {id}"
            );
        }
        let long = "a".repeat(MAX_NOTE_BYTES + 1);
        assert!(answer(7, "AC-2", "The list reads well", true, &long).is_err());
    }
}
