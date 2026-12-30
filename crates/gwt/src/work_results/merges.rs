//! What each merge without a person stood on (issue-monitor-autonomous-mode
//! FR-031 / AC-046).
//!
//! The scheduler forgets an Issue's gate as soon as its work is merged. Three
//! lines of the results file keep it: the start of the independent review,
//! the moment every gate stood open, and the merge itself.

use std::{collections::BTreeMap, io, path::Path};

use serde::Serialize;

use super::{append, read, Event, Line};
use crate::scheduler_gate::AutonomousGateInputs;

/// Who reviewed the work. The model is unset when the tool chose its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reviewer {
    pub tool: String,
    pub model: Option<String>,
}

/// The gates that stood open for the reviewed commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenGates {
    /// The acceptance criteria read as they did when the work started.
    pub acceptance: &'static str,
    /// Every check that the base branch requires.
    pub checks: Vec<String>,
    /// The verdict of the independent review.
    pub review: &'static str,
}

/// One pull request that passed every gate without a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergeRecord {
    pub issue_number: u64,
    pub pr_number: u64,
    pub gates: OpenGates,
    /// Unset for a review that started before gwt recorded reviewers.
    pub reviewer: Option<Reviewer>,
    pub reviewed_sha: String,
    /// How often the work had been tried by then.
    pub attempts: u32,
    pub passed_at: String,
    /// The head that GitHub merged. Unset while the merge has not been seen.
    pub merged_sha: Option<String>,
    pub merged_at: Option<String>,
}

pub(crate) fn record_review(
    project_root: &Path,
    issue_number: u64,
    tool: &str,
    model: Option<&str>,
) -> io::Result<()> {
    let event = Event::ReviewStarted {
        tool: tool.to_string(),
        model: model.map(str::to_string),
    };
    append(project_root, issue_number, event)
}

/// Every gate stood open for `inputs`. The record is for reading later, so the
/// merge goes on without it.
pub(crate) fn record_open_gates(
    project_root: &Path,
    issue_number: u64,
    pr_number: u64,
    inputs: &AutonomousGateInputs,
    attempts: u32,
) {
    use gwt_git::branch_protection::BranchProtectionStatus::Verified;
    let checks = match &inputs.branch_protection {
        Verified { required_checks } => required_checks.clone(),
        _ => Vec::new(),
    };
    let event = Event::GatesPassed {
        pr_number,
        reviewed_sha: inputs.reviewed_sha.clone(),
        checks,
        attempts,
    };
    if let Err(error) = append(project_root, issue_number, event) {
        tracing::warn!(%error, issue_number, pr_number, "the gates of this merge could not be recorded");
    }
}

pub(crate) fn record_merge(
    project_root: &Path,
    issue_number: u64,
    pr_number: u64,
    merged_sha: &str,
) {
    // A merge is read again while something still holds the Issue.
    let waits = |record: &MergeRecord| record.pr_number == pr_number && record.merged_at.is_none();
    if !merge_records(project_root, Some(issue_number))
        .is_ok_and(|records| records.iter().any(waits))
    {
        return;
    }
    let event = Event::Merged {
        pr_number,
        merged_sha: merged_sha.to_string(),
    };
    if let Err(error) = append(project_root, issue_number, event) {
        tracing::warn!(%error, issue_number, pr_number, "this merge could not be recorded");
    }
}

/// The records, the latest first; those of one Issue when `issue_number` is
/// given.
pub fn merge_records(
    project_root: &Path,
    issue_number: Option<u64>,
) -> io::Result<Vec<MergeRecord>> {
    let mut lines = read(project_root)?;
    lines.retain(|line| issue_number.is_none_or(|number| line.issue_number == number));
    Ok(records(&lines))
}

fn records(lines: &[Line]) -> Vec<MergeRecord> {
    let mut reviewers: BTreeMap<u64, Reviewer> = BTreeMap::new();
    let mut records: Vec<MergeRecord> = Vec::new();
    for line in lines {
        let issue_number = line.issue_number;
        match &line.event {
            Event::ReviewStarted { tool, model } => {
                let reviewer = Reviewer {
                    tool: tool.clone(),
                    model: model.clone(),
                };
                reviewers.insert(issue_number, reviewer);
            }
            Event::GatesPassed {
                pr_number,
                reviewed_sha,
                checks,
                attempts,
            } => {
                // A scan that ended before it was saved passes the gates again.
                records.retain(|record| {
                    record.issue_number != issue_number
                        || record.pr_number != *pr_number
                        || record.merged_sha.is_some()
                });
                records.push(MergeRecord {
                    issue_number,
                    pr_number: *pr_number,
                    gates: OpenGates {
                        acceptance: "unchanged",
                        checks: checks.clone(),
                        review: "pass",
                    },
                    reviewer: reviewers.get(&issue_number).cloned(),
                    reviewed_sha: reviewed_sha.clone(),
                    attempts: *attempts,
                    passed_at: line.at.clone(),
                    merged_sha: None,
                    merged_at: None,
                });
            }
            Event::Merged {
                pr_number,
                merged_sha,
            } => {
                let open = records.iter_mut().rev().find(|record| {
                    record.issue_number == issue_number
                        && record.pr_number == *pr_number
                        && record.merged_sha.is_none()
                });
                if let Some(record) = open {
                    record.merged_sha = Some(merged_sha.clone());
                    record.merged_at = Some(line.at.clone());
                }
            }
            Event::Created
            | Event::Started { .. }
            | Event::PrOpened
            | Event::Landed { .. }
            | Event::ReviewEnded { .. }
            | Event::Corrects { .. }
            | Event::MergeSeen { .. }
            | Event::EndTold
            | Event::OwnDecisions { .. } => {}
        }
    }
    records.reverse();
    records
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler_gate::CiOutcome;

    /// AC-046: a merge without a person leaves the gates, the reviewer, both
    /// commits, the attempts and the times, after the scheduler let go of it.
    #[test]
    fn a_merge_without_a_person_keeps_what_it_stood_on() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(merge_records(&root, None).unwrap(), []);

        let inputs = AutonomousGateInputs {
            branch_protection: gwt_git::branch_protection::BranchProtectionStatus::Verified {
                required_checks: vec!["Test".into()],
            },
            ci: CiOutcome::Success {
                passed_checks: vec!["Test".into()],
            },
            review: crate::scheduler_review::ReviewGateOutcome::Pass,
            acceptance_unchanged: true,
            reviewed_sha: "abc".into(),
            head_sha: "abc".into(),
            mergeability: gwt_git::pr_status::PrMergeability::Mergeable,
            changes_requested: false,
        };
        record_review(&root, 7, "claude", None).unwrap();
        record_review(&root, 7, "codex", Some("sol")).unwrap();
        // The second pass is the same one, read again after a restart.
        record_open_gates(&root, 7, 70, &inputs, 2);
        record_open_gates(&root, 7, 70, &inputs, 2);
        record_open_gates(&root, 8, 80, &inputs, 0);
        record_merge(&root, 7, 70, "abc");
        let once = read(&root).unwrap().len();
        record_merge(&root, 7, 70, "abc");
        assert_eq!(read(&root).unwrap().len(), once);

        let all = merge_records(&root, None).unwrap();
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[0].issue_number, 8);
        assert_eq!((&all[0].reviewer, &all[0].merged_sha), (&None, &None));
        let [record] = merge_records(&root, Some(7)).unwrap().try_into().unwrap();
        assert!(record.merged_at.is_some());
        assert_eq!(
            record,
            MergeRecord {
                issue_number: 7,
                pr_number: 70,
                gates: OpenGates {
                    acceptance: "unchanged",
                    checks: vec!["Test".into()],
                    review: "pass",
                },
                reviewer: Some(Reviewer {
                    tool: "codex".into(),
                    model: Some("sol".into()),
                }),
                reviewed_sha: "abc".into(),
                attempts: 2,
                passed_at: record.passed_at.clone(),
                merged_sha: Some("abc".into()),
                merged_at: record.merged_at.clone(),
            }
        );
        assert_eq!(super::super::summarize(&root).unwrap(), []);
    }
}
