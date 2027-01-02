//! Which open pull request the independent review of an Issue is about
//! (issue-monitor-autonomous-mode FR-181, Issue #9997).
//!
//! A pull request from the Issue's own work branch needs no record. One from
//! another branch belongs to the Issue only when the owner of its current
//! execution recorded so with `pr.review_target.record`. The name of a branch,
//! an equal commit and a reference in a body never prove it.
//!
//! The review launch and the published check both ask [`ReviewTargets`], so
//! they cannot disagree about the pull request.

use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use gwt_agent::SessionExecutionBinding;
use gwt_git::pr_status::{OpenPrHead, OpenPrInventory};
use serde::{Deserialize, Serialize};

const MAX_RECORDS: usize = 256;
const MAX_BYTES: u64 = 1024 * 1024;

/// Every reason that holds a review for its target starts so.
pub(crate) const HELD: &str = "the pull request to review is not settled";

pub(crate) const RECORD_OPERATION: &str = "pr.review_target.record";

/// What the owner of an Issue recorded about the pull request that delivers it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct ReviewTargetRecord {
    /// `owner/repo`, in lowercase.
    pub repository: String,
    pub issue_number: u64,
    pub pr_number: u64,
    pub head_ref: String,
    pub base_ref: String,
    pub head_sha: String,
    /// The execution that recorded it. It counts while it is the current one.
    pub recorded_by: SessionExecutionBinding,
    pub recorded_at: i64,
}

impl ReviewTargetRecord {
    fn says_the_same_as(&self, other: &Self) -> bool {
        Self {
            recorded_at: other.recorded_at,
            ..self.clone()
        } == *other
    }
}

fn store_path(root: &Path) -> PathBuf {
    crate::scheduler_prefs_path_for_repo_path(root).with_file_name("review-targets.json")
}

pub(crate) fn records(root: &Path) -> io::Result<Vec<ReviewTargetRecord>> {
    let file = match File::open(store_path(root)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut data = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(io::Error::other("the review target records exceed their limit"));
    }
    serde_json::from_slice(&data).map_err(io::Error::other)
}

/// Change the records under their lock. Records that cannot be read stay as
/// they are, and the change fails.
fn change<T>(
    root: &Path,
    change: impl FnOnce(&mut Vec<ReviewTargetRecord>) -> io::Result<T>,
) -> io::Result<T> {
    let path = store_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _lock = gwt_core::operation_deadline::NamedFileLock::acquire(
        &path.with_extension("lock"),
        "review_target",
    )?;
    let before = records(root)?;
    let mut after = before.clone();
    let result = change(&mut after)?;
    if after != before {
        let data = serde_json::to_string_pretty(&after).map_err(io::Error::other)?;
        gwt_config::atomic::write_atomic(&path, &data).map_err(io::Error::other)?;
    }
    Ok(result)
}

/// Save `record` as the only one of its Issue and of its pull request.
/// `ended` is the Issue whose record of the same pull request the caller found
/// to be no longer current. Returns the Issues whose records had to give way
/// to the limit.
pub(crate) fn save(
    root: &Path,
    record: ReviewTargetRecord,
    ended: Option<u64>,
) -> io::Result<Vec<u64>> {
    change(root, |records| {
        let of_another = |known: &ReviewTargetRecord| {
            known.pr_number == record.pr_number && known.issue_number != record.issue_number
        };
        if let Some(other) = records
            .iter()
            .find(|known| of_another(known) && Some(known.issue_number) != ended)
        {
            return Err(io::Error::other(format!(
                "PR #{} was recorded for Issue #{} just now; run {RECORD_OPERATION} again",
                record.pr_number, other.issue_number
            )));
        }
        if records.iter().any(|known| known.says_the_same_as(&record)) {
            return Ok(Vec::new());
        }
        records.retain(|known| !of_another(known) && known.issue_number != record.issue_number);
        records.push(record);
        records.sort_by_key(|known| known.recorded_at);
        let excess = records.len().saturating_sub(MAX_RECORDS);
        Ok(records.drain(..excess).map(|known| known.issue_number).collect())
    })
}

/// The Issue delivers from its own work branch again. Returns the pull request
/// that was recorded for it.
pub(crate) fn remove(root: &Path, issue_number: u64) -> io::Result<Option<u64>> {
    change(root, |records| {
        let known = records
            .iter()
            .position(|known| known.issue_number == issue_number);
        Ok(known.map(|index| records.remove(index).pr_number))
    })
}

/// Whether `binding` is still the execution that may deliver its Issue.
pub(crate) fn owner_is_current(binding: &SessionExecutionBinding) -> io::Result<bool> {
    crate::cli::execution_state::pr_mutation_execution_binding_is_current(
        &gwt_core::paths::gwt_sessions_dir(),
        binding,
    )
}

/// `N` of a `work/issue-N` branch.
pub(crate) fn work_issue_number(head_ref: &str) -> Option<u64> {
    let number = head_ref.strip_prefix("work/issue-")?;
    (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| number.parse().ok())
        .flatten()
}

/// The answer for one Issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReviewTarget {
    /// No open pull request delivers it.
    None,
    Pull(ReviewPull),
    Held(HeldTarget),
}

/// The pull request to review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReviewPull {
    pub number: u64,
    pub head_ref: String,
    /// The only commit that the record proves. `None` for the work branch,
    /// whose every commit is the owner's.
    pub recorded_head: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeldCause {
    /// A pull request says it closes the Issue and nobody recorded it.
    Missing,
    Several,
    /// The record and the pull request differ, or its author was replaced.
    Mismatch,
}

/// No review starts until the owner settled the target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeldTarget {
    pub pulls: Vec<u64>,
    pub cause: HeldCause,
    pub reason: String,
}

impl HeldTarget {
    fn new(pulls: Vec<u64>, cause: HeldCause, why: &str, next: &str) -> Self {
        let cause_name = match cause {
            HeldCause::Missing => "no record",
            HeldCause::Several => "several candidates",
            HeldCause::Mismatch => "record mismatch",
        };
        Self {
            pulls,
            cause,
            reason: format!("{HELD} ({cause_name}): {why}. Next: {next}"),
        }
    }

    /// The branch moved on after the record was written.
    pub(crate) fn moved(pr_number: u64, recorded: &str, now: &str) -> Self {
        Self::mismatch(pr_number, &format!("its head is {now}, recorded {recorded}"))
    }

    fn mismatch(pr_number: u64, why: &str) -> Self {
        Self::new(
            vec![pr_number],
            HeldCause::Mismatch,
            &format!("PR #{pr_number}: {why}"),
            &record_again(pr_number),
        )
    }
}

fn record_again(pr_number: u64) -> String {
    format!(
        "the agent that owns the Issue runs {RECORD_OPERATION} with {{\"number\": {pr_number}}} from its worktree, at the commit it delivers"
    )
}

/// The Issue a caller asks about.
pub(crate) struct Asked<'a> {
    pub issue_number: u64,
    /// Its own work branch.
    pub branch: &'a str,
    /// The pull request and commit under review. The owner was current when
    /// that review started, and may be gone by now.
    pub under_review: Option<(u64, &'a str)>,
}

type OwnerIsCurrent = Box<dyn Fn(&SessionExecutionBinding) -> io::Result<bool>>;

/// The records of one repository, read once.
pub(crate) struct ReviewTargets {
    repository: String,
    /// Where the work of this repository goes, when that is known. It may
    /// start Git, so it is asked only when a pull request claims an Issue.
    base: Box<dyn Fn() -> Option<String>>,
    records: Result<Vec<ReviewTargetRecord>, String>,
    owner_is_current: OwnerIsCurrent,
}

impl ReviewTargets {
    pub(crate) fn read(root: &Path, repository: &str) -> Self {
        Self {
            repository: repository.to_ascii_lowercase(),
            base: Box::new({
                let root = root.to_path_buf();
                move || gwt_git::known_integration_base_branch(&root)
            }),
            records: records(root)
                .map_err(|error| format!("the review target records cannot be read: {error}")),
            owner_is_current: Box::new(owner_is_current),
        }
    }

    /// Whether any Issue recorded `pr_number`.
    pub(crate) fn names(&self, pr_number: u64) -> Result<bool, String> {
        let records = self.records.as_ref().map_err(String::clone)?;
        Ok(records.iter().any(|record| record.pr_number == pr_number))
    }

    fn of_issue(&self, issue_number: u64) -> Option<&ReviewTargetRecord> {
        let records = self.records.as_ref().ok()?;
        records
            .iter()
            .find(|record| record.issue_number == issue_number)
    }

    /// Whether the owner has recorded another open pull request in place of
    /// `pr_number`, whose verdict then no longer counts for the Issue.
    pub(crate) fn replaces(
        &self,
        issue_number: u64,
        branch: &str,
        pr_number: u64,
        open: &OpenPrInventory,
    ) -> bool {
        let listed = |number: u64| open.heads.iter().find(|head| head.number == number);
        self.of_issue(issue_number).is_some_and(|record| {
            record.pr_number != pr_number
                && listed(record.pr_number).is_some()
                && listed(pr_number).is_none_or(|head| head.head_ref != branch)
        })
    }

    pub(crate) fn resolve(
        &self,
        asked: &Asked<'_>,
        open: &OpenPrInventory,
    ) -> Result<ReviewTarget, String> {
        let own = open.numbers_by_branch.get(asked.branch).copied();
        let of_work_branch = |number| {
            ReviewTarget::Pull(ReviewPull {
                number,
                head_ref: asked.branch.to_string(),
                recorded_head: None,
            })
        };
        if let Err(error) = &self.records {
            return own.map(of_work_branch).ok_or_else(|| error.clone());
        }
        let recorded = self.of_issue(asked.issue_number).and_then(|record| {
            let head = open
                .heads
                .iter()
                .find(|head| head.number == record.pr_number)?;
            Some((record, head))
        });
        match (recorded, own) {
            (Some((_, head)), Some(own)) if head.number != own => {
                let why = format!(
                    "PR #{own} from {} and the recorded PR #{} from {} are both open for Issue #{}",
                    asked.branch, head.number, head.head_ref, asked.issue_number
                );
                Ok(ReviewTarget::Held(HeldTarget::new(
                    vec![own, head.number],
                    HeldCause::Several,
                    &why,
                    &format!(
                        "the agent that owns the Issue runs {RECORD_OPERATION} with the one it delivers, after the other one is closed"
                    ),
                )))
            }
            (_, Some(own)) => Ok(of_work_branch(own)),
            (Some((record, head)), None) => self.compare(asked, record, head),
            (None, None) => Ok(self.unrecorded(asked, open)),
        }
    }

    fn compare(
        &self,
        asked: &Asked<'_>,
        record: &ReviewTargetRecord,
        head: &OpenPrHead,
    ) -> Result<ReviewTarget, String> {
        let held = |why: &str| Ok(ReviewTarget::Held(HeldTarget::mismatch(head.number, why)));
        if record.repository != self.repository
            || !head.head_repo.eq_ignore_ascii_case(&self.repository)
        {
            return held(&format!(
                "it comes from {}, recorded {} in {}",
                head.head_repo, record.repository, self.repository
            ));
        }
        for (what, now, recorded) in [
            ("branch", &head.head_ref, &record.head_ref),
            ("base branch", &head.base_ref, &record.base_ref),
        ] {
            if now != recorded {
                return held(&format!("its {what} is {now}, recorded {recorded}"));
            }
        }
        if head.head_sha != record.head_sha {
            return Ok(ReviewTarget::Held(HeldTarget::moved(
                head.number,
                &record.head_sha,
                &head.head_sha,
            )));
        }
        let under_review = asked.under_review == Some((head.number, record.head_sha.as_str()));
        if !under_review
            && !(self.owner_is_current)(&record.recorded_by)
                .map_err(|error| format!("the owner that recorded a review target: {error}"))?
        {
            return held("the agent that recorded it no longer owns the Issue");
        }
        Ok(ReviewTarget::Pull(ReviewPull {
            number: head.number,
            head_ref: head.head_ref.clone(),
            recorded_head: Some(record.head_sha.clone()),
        }))
    }

    /// A reference in a body starts no review. It only says that someone has
    /// to tell which pull request delivers the Issue.
    fn unrecorded(&self, asked: &Asked<'_>, open: &OpenPrInventory) -> ReviewTarget {
        let mut claims = open
            .heads
            .iter()
            .filter(|head| {
                head.closes.contains(&asked.issue_number)
                    && head.head_repo.eq_ignore_ascii_case(&self.repository)
                    && work_issue_number(&head.head_ref).is_none()
                    && !self.names(head.number).unwrap_or_default()
            })
            .collect::<Vec<_>>();
        if claims.is_empty() {
            return ReviewTarget::None;
        }
        if let Some(base) = (self.base)() {
            claims.retain(|head| head.base_ref == base);
        }
        let named = claims
            .iter()
            .map(|head| format!("PR #{} from {}", head.number, head.head_ref))
            .collect::<Vec<_>>()
            .join(", ");
        let pulls = claims.iter().map(|head| head.number).collect::<Vec<_>>();
        let issue = asked.issue_number;
        match pulls[..] {
            [] => ReviewTarget::None,
            [only] => ReviewTarget::Held(HeldTarget::new(
                pulls,
                HeldCause::Missing,
                &format!("{named} says it closes Issue #{issue}, but its owner has not recorded it"),
                &record_again(only),
            )),
            _ => ReviewTarget::Held(HeldTarget::new(
                pulls,
                HeldCause::Several,
                &format!("{named} all say they close Issue #{issue}"),
                &format!("the agent that owns the Issue runs {RECORD_OPERATION} with the one it delivers, from its worktree"),
            )),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const ISSUE: u64 = 42;
    const BRANCH: &str = "work/issue-42";

    pub(crate) fn binding(session_id: &str) -> SessionExecutionBinding {
        SessionExecutionBinding {
            schema_version: SessionExecutionBinding::CURRENT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            repo_hash: "fixture".to_string(),
            owner_kind: "issue".to_string(),
            owner_number: ISSUE,
            identity: gwt_agent::ExecutionBindingIdentity {
                generation_id: "generation".to_string(),
                binding_id: "binding".to_string(),
                ledger_head_hash: "head".to_string(),
            },
            capability_generation: 1,
        }
    }

    pub(crate) fn record(issue_number: u64, pr_number: u64) -> ReviewTargetRecord {
        ReviewTargetRecord {
            repository: "owner/repo".to_string(),
            issue_number,
            pr_number,
            head_ref: "claude/fix".to_string(),
            base_ref: "develop".to_string(),
            head_sha: "aaa111".to_string(),
            recorded_by: binding("owner"),
            recorded_at: 100,
        }
    }

    pub(crate) fn head(number: u64, head_ref: &str, closes: &[u64]) -> OpenPrHead {
        OpenPrHead {
            number,
            head_ref: head_ref.to_string(),
            head_sha: "aaa111".to_string(),
            head_repo: "Owner/Repo".to_string(),
            base_ref: "develop".to_string(),
            closes: closes.to_vec(),
        }
    }

    pub(crate) fn open(heads: &[OpenPrHead]) -> OpenPrInventory {
        OpenPrInventory {
            numbers_by_branch: heads
                .iter()
                .map(|head| (head.head_ref.clone(), head.number))
                .collect(),
            heads: heads.to_vec(),
            ..Default::default()
        }
    }

    pub(crate) fn targets(
        records: Vec<ReviewTargetRecord>,
        current: fn(&SessionExecutionBinding) -> io::Result<bool>,
    ) -> ReviewTargets {
        ReviewTargets {
            repository: "owner/repo".to_string(),
            base: Box::new(|| Some("develop".to_string())),
            records: Ok(records),
            owner_is_current: Box::new(current),
        }
    }

    fn asked(under_review: Option<(u64, &str)>) -> Asked<'_> {
        Asked {
            issue_number: ISSUE,
            branch: BRANCH,
            under_review,
        }
    }

    fn held(targets: &ReviewTargets, heads: &[OpenPrHead]) -> HeldTarget {
        match targets.resolve(&asked(None), &open(heads)).unwrap() {
            ReviewTarget::Held(held) => held,
            other => panic!("not held: {other:?}"),
        }
    }

    /// AC-194, AC-195: only a record that agrees in everything starts a review.
    #[test]
    fn a_recorded_pull_request_is_the_target_only_while_everything_agrees() {
        let recorded = || targets(vec![record(ISSUE, 9)], |_| Ok(true));
        let alias = head(9, "claude/fix", &[]);
        assert_eq!(
            recorded()
                .resolve(&asked(None), &open(std::slice::from_ref(&alias)))
                .unwrap(),
            ReviewTarget::Pull(ReviewPull {
                number: 9,
                head_ref: "claude/fix".to_string(),
                recorded_head: Some("aaa111".to_string()),
            })
        );
        type Change = fn(&mut OpenPrHead);
        let changes: [(Change, &str); 4] = [
            (|head| head.head_sha = "bbb222".into(), "bbb222"),
            (|head| head.head_ref = "claude/other".into(), "claude/other"),
            (|head| head.base_ref = "main".into(), "main"),
            (|head| head.head_repo = "fork/repo".into(), "fork/repo"),
        ];
        for (change, named) in changes {
            let mut other = alias.clone();
            change(&mut other);
            let held = held(&recorded(), &[other]);
            assert_eq!(held.cause, HeldCause::Mismatch);
            assert!(held.reason.contains(named), "{}", held.reason);
            assert!(held.reason.contains(RECORD_OPERATION), "{}", held.reason);
        }
        // A closed pull request is no target, whatever the record says.
        assert_eq!(
            recorded().resolve(&asked(None), &open(&[])).unwrap(),
            ReviewTarget::None
        );
    }

    #[test]
    fn a_record_counts_while_its_author_owns_the_issue_or_its_review_runs() {
        let replaced = targets(vec![record(ISSUE, 9)], |_| Ok(false));
        let heads = [head(9, "claude/fix", &[])];
        let held = held(&replaced, &heads);
        assert_eq!(held.cause, HeldCause::Mismatch);
        assert!(held.reason.contains("no longer owns"), "{}", held.reason);
        let running = |sha| replaced.resolve(&asked(Some((9, sha))), &open(&heads)).unwrap();
        assert!(matches!(running("aaa111"), ReviewTarget::Pull(_)));
        assert!(matches!(running("old000"), ReviewTarget::Held(_)));

        let unknown = targets(vec![record(ISSUE, 9)], |_| {
            Err(io::Error::other("lease unavailable"))
        });
        let error = unknown.resolve(&asked(None), &open(&heads)).unwrap_err();
        assert!(error.contains("lease unavailable"), "{error}");
    }

    /// AC-195: a name, an equal commit or a reference alone never start one,
    /// and each lack says what it is.
    #[test]
    fn unproven_pull_requests_are_held_with_their_own_reason() {
        let none = targets(Vec::new(), |_| panic!("nobody to ask about"));
        let one = held(&none, &[head(9, "claude/fix-42", &[ISSUE])]);
        assert_eq!((one.cause, &one.pulls[..]), (HeldCause::Missing, &[9][..]));
        let two = [head(9, "claude/a", &[ISSUE]), head(10, "claude/b", &[ISSUE])];
        let several = held(&none, &two);
        assert_eq!(
            (several.cause, &several.pulls[..]),
            (HeldCause::Several, &[9, 10][..])
        );
        let both = held(
            &targets(vec![record(ISSUE, 9)], |_| Ok(true)),
            &[head(7, BRANCH, &[]), head(9, "claude/fix", &[])],
        );
        assert_eq!((both.cause, &both.pulls[..]), (HeldCause::Several, &[7, 9][..]));
        for held in [&one, &several, &both] {
            assert!(held.reason.starts_with(HELD), "{}", held.reason);
            assert!(held.reason.contains(RECORD_OPERATION), "{}", held.reason);
        }

        let mut fork = head(9, "claude/fix", &[ISSUE]);
        fork.head_repo = "fork/repo".into();
        let mut release = head(9, "develop", &[ISSUE]);
        release.base_ref = "main".into();
        for other in [
            fork,
            release,
            head(9, "claude/fix", &[43]),
            head(9, "work/issue-43", &[ISSUE]),
        ] {
            assert_eq!(
                none.resolve(&asked(None), &open(&[other])).unwrap(),
                ReviewTarget::None
            );
        }
    }

    /// AC-196: the work branch needs no record and reads none.
    #[test]
    fn the_work_branch_is_its_own_proof() {
        let own = [head(7, BRANCH, &[]), head(9, "claude/fix", &[ISSUE])];
        let unreadable = ReviewTargets {
            records: Err("the records cannot be read".into()),
            ..targets(Vec::new(), |_| panic!("nobody to ask about"))
        };
        let none = targets(Vec::new(), |_| panic!("nobody to ask about"));
        for targets in [&none, &unreadable] {
            assert_eq!(
                targets.resolve(&asked(None), &open(&own)).unwrap(),
                ReviewTarget::Pull(ReviewPull {
                    number: 7,
                    head_ref: BRANCH.to_string(),
                    recorded_head: None,
                })
            );
        }
        assert!(unreadable.resolve(&asked(None), &open(&own[1..])).is_err());
    }

    #[test]
    fn an_open_recorded_pull_request_replaces_one_that_is_gone() {
        let recorded = targets(vec![record(ISSUE, 9)], |_| Ok(true));
        let alias = head(9, "claude/fix", &[]);
        let replaces = |pr, heads: &[OpenPrHead]| recorded.replaces(ISSUE, BRANCH, pr, &open(heads));
        assert!(replaces(7, std::slice::from_ref(&alias)));
        assert!(!replaces(9, std::slice::from_ref(&alias)), "the same one");
        assert!(!replaces(7, &[]), "the record names a closed one");
        assert!(!replaces(7, &[alias, head(7, BRANCH, &[])]), "both are open");
    }

    /// DC-4, DC-6, DC-7: one record for each Issue and pull request, an equal
    /// one changes nothing, and unreadable records are never written over.
    #[test]
    fn the_store_keeps_one_bounded_record_for_each_issue() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();

        assert!(save(&root, record(ISSUE, 9), None).unwrap().is_empty());
        let mut later = record(ISSUE, 9);
        later.recorded_at = 200;
        save(&root, later, None).unwrap();
        assert_eq!(records(&root).unwrap(), [record(ISSUE, 9)]);

        assert!(save(&root, record(43, 9), None).is_err(), "it is of Issue #42");
        save(&root, record(43, 9), Some(ISSUE)).unwrap();
        save(&root, record(43, 10), None).unwrap();
        assert_eq!(records(&root).unwrap(), [record(43, 10)]);
        assert_eq!(remove(&root, 43).unwrap(), Some(10));
        assert_eq!(remove(&root, 43).unwrap(), None);

        let mut dropped = Vec::new();
        for number in 1..=MAX_RECORDS as u64 + 1 {
            let mut record = record(number, 1000 + number);
            record.recorded_at = number as i64;
            dropped.extend(save(&root, record, None).unwrap());
        }
        assert_eq!(dropped, [1]);
        assert_eq!(records(&root).unwrap().len(), MAX_RECORDS);

        std::fs::write(store_path(&root), "not json").unwrap();
        assert!(save(&root, record(ISSUE, 9), None).is_err());
        assert!(remove(&root, ISSUE).is_err());
        assert_eq!(std::fs::read_to_string(store_path(&root)).unwrap(), "not json");
    }
}
