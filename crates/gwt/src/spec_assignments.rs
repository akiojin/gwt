//! Which Issue is responsible for which criterion of a spec, and how far it
//! has come (SPEC issue-completion-settlement FR-022 to FR-024, SPEC
//! spec-progress-view).
//!
//! An Issue takes criteria on with a line in its body:
//!
//! ```text
//! Spec: `specs/core/example.md` FR-001, FR-004 to FR-006 · `specs/gui/other.md` AC-002
//! ```
//!
//! The line is the only record. Nothing here writes to GitHub or to a spec:
//! progress is worked out from the cached Issues and the Project Manager's
//! saved certifications each time it is shown.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::LazyLock,
};

use gwt_github::{Cache, IssueSnapshot, IssueState, IssueSummary};
use regex::Regex;
use serde::Serialize;

use crate::{
    issue_monitor_settlement::{load_certification, IssueCertification},
    project_specs::{criteria_changed_for_issue, load_criteria, SpecCriteria},
};

/// The longest range one line may take on (`FR-001 to FR-200`).
const MAX_RANGE: u64 = 200;
/// How many criteria a refusal names before it counts the rest.
const NAMED_IN_REFUSAL: usize = 10;

/// `specs/<area>/<id>.md` → the criteria an Issue takes on there.
pub type SpecClaims = BTreeMap<String, BTreeSet<String>>;

/// The criteria an Issue body takes on. Only a line that starts with `Spec:`
/// (or `仕様:`) counts, so a spec that is merely mentioned claims nothing.
pub fn spec_claims(body: &str) -> SpecClaims {
    static LINE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*(?:[-*]\s+)?\**(?:[Ss]pecs?|仕様)\**\s*[:：]\**\s*(.+)$").unwrap()
    });
    static PART: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?P<path>specs/[A-Za-z0-9_-]+/[A-Za-z0-9._-]+?\.md)",
            r"|(?P<from>\b[A-Z]+(?:-[A-Za-z0-9]+)*-\d+[a-z]?)",
            r"(?:\s*(?:〜|～|~|–|\.\.\.?|to)\s*(?P<to>(?:[A-Z]+(?:-[A-Za-z0-9]+)*-)?\d+)\b)?",
        ))
        .unwrap()
    });
    let mut claims = SpecClaims::new();
    let mut fenced = false;
    for line in body.lines() {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        let Some(parts) = (!fenced).then(|| LINE.captures(line)).flatten() else {
            continue;
        };
        let mut path = None;
        for part in PART.captures_iter(&parts[1]) {
            if let Some(found) = part.name("path") {
                path = Some(found.as_str().to_string());
            } else if let Some(path) = &path {
                let to = part.name("to").map(|to| to.as_str());
                claims
                    .entry(path.clone())
                    .or_default()
                    .extend(criterion_range(&part["from"], to));
            }
        }
    }
    claims
}

/// `FR-004` with `FR-006` or `006` → `FR-004`, `FR-005`, `FR-006`. An end that
/// does not continue the start adds nothing.
fn criterion_range(from: &str, to: Option<&str>) -> Vec<String> {
    let numbered = |id: &str| -> Option<(String, String)> {
        let (prefix, digits) = id.rsplit_once('-').unwrap_or(("", id));
        digits
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| (prefix.to_string(), digits.to_string()))
    };
    let range = numbered(from).zip(to.and_then(numbered)).and_then(
        |((prefix, first), (end_prefix, last))| {
            let (start, end) = (first.parse::<u64>().ok()?, last.parse::<u64>().ok()?);
            let continues = (end_prefix.is_empty() || end_prefix == prefix)
                && (start..start.saturating_add(MAX_RANGE)).contains(&end);
            continues.then(|| {
                (start..=end)
                    .map(|number| format!("{prefix}-{number:0width$}", width = first.len()))
                    .collect()
            })
        },
    );
    range.unwrap_or_else(|| vec![from.to_string()])
}

/// How far one criterion has come.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CriterionProgress {
    pub state: CriterionState,
    /// The Issues that take the criterion on; more than one is a conflict.
    pub issues: Vec<CriterionIssue>,
    pub evidence: Option<CriterionEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CriterionState {
    /// The number names more than one criterion of the spec.
    Ambiguous,
    Unassigned,
    /// More than one Issue takes it on.
    Conflict,
    /// Its Issue is open and nothing was certified for it.
    Open,
    Met,
    NotMet,
    /// Its Issue is closed, and no certification says the criterion was met.
    ClosedWithoutEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CriterionIssue {
    pub number: u64,
    pub title: String,
    pub open: bool,
}

/// The Project Manager's latest judgment that covers the criterion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CriterionEvidence {
    /// `None` when the certification completed the whole Issue without naming
    /// this criterion.
    pub text: Option<String>,
    /// RFC 3339.
    pub certified_at: String,
}

/// The progress of every criterion of the spec at `path`, from the Issues this
/// device has cached.
pub fn spec_progress(
    project_root: &Path,
    cache: &Cache,
    path: &str,
    criteria: &SpecCriteria,
) -> BTreeMap<String, CriterionProgress> {
    let claimed = claims_on(cache, path);
    let mut certifications = BTreeMap::new();
    for issue in claimed.values().flatten() {
        certifications.entry(issue.number).or_insert_with(|| {
            load_certification(project_root, issue.number).unwrap_or_else(|error| {
                tracing::warn!(issue_number = issue.number, %error, "Issue certification is unreadable");
                None
            })
        });
    }
    criteria
        .iter()
        .map(|(id, texts)| {
            let issues = claimed.get(id).cloned().unwrap_or_default();
            let certification = match issues.as_slice() {
                [issue] => certifications.get(&issue.number).and_then(Option::as_ref),
                _ => None,
            };
            (
                id.clone(),
                criterion_progress(id, texts.len(), issues, certification),
            )
        })
        .collect()
}

fn claims_on(cache: &Cache, path: &str) -> BTreeMap<String, Vec<CriterionIssue>> {
    let summaries = cache.list_summaries().unwrap_or_else(|error| {
        tracing::warn!(%error, "cached Issues could not be listed");
        Default::default()
    });
    let mut claimed: BTreeMap<String, Vec<CriterionIssue>> = BTreeMap::new();
    for summary in summaries
        .iter()
        .filter(|summary| summary.body.contains(path))
    {
        for id in spec_claims(&summary.body).remove(path).unwrap_or_default() {
            claimed.entry(id).or_default().push(issue_of(summary));
        }
    }
    for issues in claimed.values_mut() {
        issues.sort_by_key(|issue| issue.number);
    }
    claimed
}

fn issue_of(summary: &IssueSummary) -> CriterionIssue {
    CriterionIssue {
        number: summary.number,
        title: summary.title.clone(),
        open: summary.state == IssueState::Open,
    }
}

fn criterion_progress(
    id: &str,
    texts: usize,
    issues: Vec<CriterionIssue>,
    certification: Option<&IssueCertification>,
) -> CriterionProgress {
    let (state, evidence) = match issues.as_slice() {
        _ if texts > 1 => (CriterionState::Ambiguous, None),
        [] => (CriterionState::Unassigned, None),
        [issue] => issue_progress(id, issue, certification),
        _ => (CriterionState::Conflict, None),
    };
    CriterionProgress {
        state,
        issues,
        evidence,
    }
}

fn issue_progress(
    id: &str,
    issue: &CriterionIssue,
    certification: Option<&IssueCertification>,
) -> (CriterionState, Option<CriterionEvidence>) {
    let unproven = if issue.open {
        CriterionState::Open
    } else {
        CriterionState::ClosedWithoutEvidence
    };
    let Some(certification) = certification else {
        return (unproven, None);
    };
    let evidence = |text| {
        Some(CriterionEvidence {
            text,
            certified_at: certification.certified_at.clone(),
        })
    };
    // An Issue's own criterion that names the spec's criterion is judged for it.
    let named: Vec<_> = certification
        .criteria
        .iter()
        .filter(|judged| names_criterion(&judged.text, id))
        .collect();
    if !named.is_empty() {
        let text = named
            .iter()
            .map(|judged| judged.evidence.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let state = if named.iter().all(|judged| judged.met) {
            CriterionState::Met
        } else {
            CriterionState::NotMet
        };
        return (state, evidence(Some(text)));
    }
    // Completing the Issue took every one of its criteria.
    if !issue.open && certification.settled && certification.criteria.iter().all(|one| one.met) {
        return (CriterionState::Met, evidence(None));
    }
    (unproven, None)
}

fn names_criterion(text: &str, id: &str) -> bool {
    text.match_indices(id).any(|(start, _)| {
        let part_of_id = |ch: char| ch.is_ascii_alphanumeric() || ch == '-';
        !text[..start].ends_with(part_of_id) && !text[start + id.len()..].starts_with(part_of_id)
    })
}

/// Refuse a body that takes on a number the spec uses for more than one
/// criterion (spec-management FR-012): nobody could tell which one is meant.
pub fn refuse_ambiguous_claims(project_root: &Path, body: &str) -> Result<(), String> {
    let claims = spec_claims(body);
    if claims.is_empty() {
        return Ok(());
    }
    // Without a readable spec there is no second meaning to find.
    let Ok(specs) = load_criteria(project_root, &claims.keys().cloned().collect()) else {
        return Ok(());
    };
    let ambiguous: Vec<String> = claims
        .iter()
        .filter_map(|(path, ids)| Some((path, ids, specs.get(path)?)))
        .flat_map(|(path, ids, criteria)| {
            ids.iter()
                .filter(|id| criteria.get(*id).is_some_and(|texts| texts.len() > 1))
                .map(move |id| format!("{path} {id}"))
        })
        .collect();
    if ambiguous.is_empty() {
        return Ok(());
    }
    Err(format!(
        "the spec uses the same number for more than one criterion, so the Issue would not say which one it takes on: {}. Give the criteria unique numbers in a spec pull request first.",
        named_list(&ambiguous)
    ))
}

/// What keeps a SPEC Issue from being handed over (spec-management FR-019):
/// every criterion added or reworded for it needs exactly one Issue.
pub fn handover_gaps(project_root: &Path, cache: &Cache, snapshot: &IssueSnapshot) -> Vec<String> {
    if !gwt_github::body::is_spec_body(&snapshot.body) {
        return Vec::new();
    }
    let changed = match criteria_changed_for_issue(project_root, snapshot.number.0) {
        Ok(changed) => changed,
        // A project without readable spec files has nothing to hand over.
        Err(error) => {
            tracing::warn!(
                issue_number = snapshot.number.0,
                error = error.message(),
                "specs were not read"
            );
            return Vec::new();
        }
    };
    let mut gaps = Vec::new();
    for (path, criteria) in changed {
        let claimed = claims_on(cache, &path);
        for (id, texts) in criteria {
            let issues = claimed.get(&id).map(Vec::as_slice).unwrap_or_default();
            let gap = match issues {
                _ if texts.len() > 1 => "the number is used twice".to_string(),
                [] => "no Issue".to_string(),
                [_] => continue,
                several => several
                    .iter()
                    .map(|issue| format!("#{}", issue.number))
                    .collect::<Vec<_>>()
                    .join(" and "),
            };
            gaps.push(format!("{path} {id} ({gap})"));
        }
    }
    gaps
}

/// The refusal for [`handover_gaps`].
pub fn handover_refusal(number: u64, gaps: &[String]) -> String {
    format!(
        "Issue #{number} cannot be completed: every criterion its specs gained or reworded needs exactly one Issue that takes it on, with a body line such as `Spec: specs/core/example.md FR-001`. Missing or doubled: {}.",
        named_list(gaps)
    )
}

fn named_list(items: &[String]) -> String {
    let named = items[..items.len().min(NAMED_IN_REFUSAL)].join(", ");
    match items.len().saturating_sub(NAMED_IN_REFUSAL) {
        0 => named,
        more => format!("{named}, and {more} more"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issue_monitor_settlement::CertifiedCriterion;

    fn claims(body: &str) -> Vec<(String, Vec<String>)> {
        spec_claims(body)
            .into_iter()
            .map(|(path, ids)| (path, ids.into_iter().collect()))
            .collect()
    }

    #[test]
    fn a_spec_line_takes_on_the_criteria_it_lists() {
        let expect = |path: &str, ids: &[&str]| {
            (
                path.to_string(),
                ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
            )
        };
        // The form the Project Manager already writes.
        assert_eq!(
            claims("- 仕様: `specs/monitor/agent-presets.md` FR-010・FR-011・FR-024、`specs/core/agent-registry.md` FR-031〜FR-034・FR-040"),
            [
                expect("specs/core/agent-registry.md", &["FR-031", "FR-032", "FR-033", "FR-034", "FR-040"]),
                expect("specs/monitor/agent-presets.md", &["FR-010", "FR-011", "FR-024"]),
            ]
        );
        assert_eq!(
            claims("**Spec:** specs/core/a.md (v3) FR-001 to 003, AC-H1-2, FR-014e"),
            [expect(
                "specs/core/a.md",
                &["AC-H1-2", "FR-001", "FR-002", "FR-003", "FR-014e"]
            )]
        );
        for unclaimed in [
            "See specs/core/a.md FR-001 for the background.",
            "Spec: the wording of FR-001",
            "```\nSpec: specs/core/a.md FR-001\n```",
            "Special: specs/core/a.md FR-001",
        ] {
            assert!(claims(unclaimed).is_empty(), "{unclaimed}");
        }
        // A range that runs away takes on its start only.
        assert_eq!(
            claims("Spec: specs/core/a.md FR-001〜FR-9999, FR-005〜AC-009"),
            [expect("specs/core/a.md", &["FR-001", "FR-005"])]
        );
    }

    fn issue(number: u64, open: bool) -> CriterionIssue {
        CriterionIssue {
            number,
            title: format!("Issue {number}"),
            open,
        }
    }

    fn certified(settled: bool, criteria: &[(&str, bool)]) -> IssueCertification {
        IssueCertification {
            issue_number: 5,
            certified_by: "pm".into(),
            certified_at: "2026-12-24T00:00:00Z".into(),
            criteria: criteria
                .iter()
                .enumerate()
                .map(|(index, (text, met))| CertifiedCriterion {
                    id: format!("AC-{index}"),
                    text: text.to_string(),
                    met: *met,
                    evidence: format!("evidence {index}"),
                    owner_approval: None,
                })
                .collect(),
            settled,
        }
    }

    #[test]
    fn a_criterion_is_met_only_by_a_certification_that_covers_it() {
        let state = |issues: Vec<CriterionIssue>, certification: Option<IssueCertification>| {
            let progress = criterion_progress("FR-001", 1, issues, certification.as_ref());
            (
                progress.state,
                progress.evidence.map(|evidence| evidence.text),
            )
        };
        use CriterionState::*;
        assert_eq!(state(vec![], None), (Unassigned, None));
        assert_eq!(
            state(vec![issue(5, true), issue(6, true)], None),
            (Conflict, None)
        );
        assert_eq!(state(vec![issue(5, true)], None), (Open, None));
        // Closed is not the same as met.
        assert_eq!(
            state(vec![issue(5, false)], None),
            (ClosedWithoutEvidence, None)
        );
        assert_eq!(
            state(
                vec![issue(5, true)],
                Some(certified(false, &[("does FR-001", true)]))
            ),
            (Met, Some(Some("evidence 0".into())))
        );
        assert_eq!(
            state(
                vec![issue(5, true)],
                Some(certified(false, &[("FR-001", true), ("(FR-001)", false)]))
            ),
            (NotMet, Some(Some("evidence 0\nevidence 1".into())))
        );
        // Another number is not this one, and part of an Issue proves nothing.
        let partly = certified(false, &[("FR-0012 and XFR-001", true)]);
        assert_eq!(state(vec![issue(5, true)], Some(partly)), (Open, None));
        let whole = certified(true, &[("works", true)]);
        assert_eq!(
            state(vec![issue(5, false)], Some(whole.clone())),
            (Met, Some(None))
        );
        assert_eq!(
            state(vec![issue(5, true)], Some(whole)),
            (Open, None),
            "reopened since"
        );
        assert_eq!(
            criterion_progress("FR-001", 2, vec![issue(5, true)], None).state,
            Ambiguous
        );
    }

    fn git(repo: &Path, args: &[&str]) {
        let output = gwt_core::process::hidden_command("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(repo)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn snapshot(number: u64, body: &str) -> IssueSnapshot {
        IssueSnapshot {
            number: gwt_github::IssueNumber(number),
            author_login: None,
            title: format!("Issue {number}"),
            body: body.to_string(),
            labels: Vec::new(),
            state: IssueState::Open,
            updated_at: gwt_github::client::UpdatedAt::new("2026-12-24T00:00:00Z"),
            comments: Vec::new(),
        }
    }

    #[test]
    fn a_spec_issue_waits_until_each_new_criterion_has_one_issue() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("specs/core")).unwrap();
        std::fs::write(
            repo.join("specs/core/alpha.md"),
            "---\nid: alpha\ntitle: Alpha\nversion: 1\nstatus: current\nissues: [9]\n---\n\n## 機能要件\n\n- **FR-001**: one\n- **FR-002**: two\n- **FR-003**: three\n- **FR-003**: again, another\n",
        )
        .unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "spec"]);
        let cache = Cache::new(temp.path().join("issues"));
        cache
            .write_snapshot(&snapshot(4, "Spec: specs/core/alpha.md FR-001, FR-002"))
            .unwrap();
        cache
            .write_snapshot(&snapshot(5, "- 仕様: `specs/core/alpha.md` FR-002"))
            .unwrap();

        let spec_issue = snapshot(9, "<!-- gwt-spec id=9 version=1 -->\n");
        assert!(gwt_github::body::is_spec_body(&spec_issue.body));
        assert_eq!(
            handover_gaps(&repo, &cache, &spec_issue),
            [
                "specs/core/alpha.md FR-002 (#4 and #5)",
                "specs/core/alpha.md FR-003 (the number is used twice)"
            ]
        );
        // An ordinary Issue completes by its own criteria.
        assert!(handover_gaps(&repo, &cache, &snapshot(9, "plain")).is_empty());

        assert!(refuse_ambiguous_claims(&repo, "Spec: specs/core/alpha.md FR-001").is_ok());
        let refusal =
            refuse_ambiguous_claims(&repo, "Spec: specs/core/alpha.md FR-001〜FR-003").unwrap_err();
        assert!(refusal.contains("specs/core/alpha.md FR-003"), "{refusal}");
        assert!(!refusal.contains("FR-001"), "{refusal}");
    }
}
