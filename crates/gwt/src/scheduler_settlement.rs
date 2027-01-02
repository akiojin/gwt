//! Issue #3917 — settle a delivered Issue on GitHub after its work merged.
//!
//! Issues scan proposes one [`SchedulerEffectPayload::SettleMergedIssue`]
//! per merged delivery; the daemon executor runs [`settle_merged_issue`], which
//! posts the settlement comment (once, keyed by a marker) and, for
//! [`MergedIssueSettlementAction::Close`], closes the Issue with a verified
//! readback. `Closes #N` only fires on the default branch, so without this the
//! Issue stays open until a release PR merges.
//!
//! Issue #8528 — this module is also the only writer of an Issue's open or
//! closed state. A merge is an observation; an Issue with acceptance criteria
//! completes only when the Project Manager certified every one of them.
//!
//! [`SchedulerEffectPayload::SettleMergedIssue`]: crate::SchedulerEffectPayload::SettleMergedIssue

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gwt_github::client::{
    FetchResult, IssueClient, IssueCloseReason, IssueSnapshot, OwnerMutationError,
    OwnerMutationResult, OwnerRepositoryClient, RepositoryIdentity, ResolutionDeadline,
};
use gwt_github::{ApiError, IssueNumber, IssueState};

use crate::scheduler::MergedIssueSettlementAction;
use crate::scheduler_gate::AcceptanceCriteria;

pub(crate) mod finish_comment;

use finish_comment::{AfterMerge, FinishDelivery, FinishStep};

/// Marker prefix of every settlement comment. The full marker carries the PR
/// number and merge SHA so a retried effect can prove its comment landed.
pub const SETTLEMENT_MARKER_PREFIX: &str = "<!-- gwt-merged-issue-settlement v1";

/// Remove only the queue label from a freshly confirmed Closed Issue. A retry
/// with the label already absent performs no mutation; other labels survive.
pub fn remove_closed_queue_label<C: IssueClient + ?Sized>(
    client: &C,
    snapshot: &IssueSnapshot,
) -> OwnerMutationResult<bool> {
    if snapshot.state != IssueState::Closed {
        return Ok(false);
    }
    let Some(label) = snapshot
        .labels
        .iter()
        .find(|label| label.eq_ignore_ascii_case("gwt-queued"))
    else {
        return Ok(false);
    };
    client.remove_label_mutation(snapshot.number, label)?;
    Ok(true)
}

/// Issue #8528: the Project Manager's judgment of one acceptance criterion.
/// `text` binds it to the criterion as it read then, so a later edit of that
/// criterion needs a new judgment.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CertifiedCriterion {
    pub id: String,
    pub text: String,
    pub met: bool,
    pub evidence: String,
    /// The owner's own word on a criterion only the owner judges (FR-013).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_approval: Option<OwnerApproval>,
    /// Who measured a criterion that a measurement proves (FR-012). Records
    /// from before this was asked for do not say, and still count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_by: Option<String>,
    /// The delivery whose required CI and independent review both passed
    /// (FR-011). gwtd reads both itself; the PM cannot state them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<ProvenDelivery>,
    /// The one Issue that carries this criterion of a specification Issue on
    /// (FR-010, FR-014). It closes the specification, not the criterion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handed_to: Option<u64>,
}

impl CertifiedCriterion {
    /// Whether this judgment may complete its criterion.
    pub fn completes(&self) -> bool {
        use crate::scheduler_gate::{criterion_proof, CriterionProof};
        self.met
            && (self.handed_to.is_some()
                || match criterion_proof(&self.text) {
                    CriterionProof::Owner => self.owner_approval.is_some(),
                    CriterionProof::Measurement => true,
                    CriterionProof::ChecksAndReview => self.delivery.is_some(),
                })
    }
}

/// One PR head whose required CI and independent review passed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProvenDelivery {
    pub pr_number: u64,
    pub reviewed_sha: String,
}

/// One PR head that an independent review passed, with the criteria it judged
/// as they read then.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PassedReview {
    pub pr_number: u64,
    pub reviewed_sha: String,
    pub criteria: Vec<(String, String)>,
}

/// Reviews kept per Issue. The oldest go first.
const PASSED_REVIEWS_KEPT: usize = 20;

fn passed_reviews_path(project_root: &Path, issue_number: u64) -> PathBuf {
    certification_path(project_root, issue_number)
        .with_file_name(format!("{issue_number}.reviews.json"))
}

/// The independent reviews this Issue's deliveries passed, newest last. The
/// Monitor forgets its own verdict once the work merges, which is when the
/// certification needs it.
pub fn passed_reviews(project_root: &Path, issue_number: u64) -> io::Result<Vec<PassedReview>> {
    match std::fs::read(passed_reviews_path(project_root, issue_number)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Keep the verdict the Monitor just accepted.
pub(crate) fn record_passed_review(
    project_root: &Path,
    issue_number: u64,
    review: PassedReview,
) -> io::Result<()> {
    let mut reviews = passed_reviews(project_root, issue_number)?;
    if reviews.contains(&review) {
        return Ok(());
    }
    reviews.push(review);
    let first = reviews.len().saturating_sub(PASSED_REVIEWS_KEPT);
    let path = passed_reviews_path(project_root, issue_number);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    gwt_core::atomic_file::write_atomic(&path, &serde_json::to_vec(&reviews[first..])?)
}

/// The message in which the owner approved a criterion: a human turn of the
/// Project Manager's conversation, read from that Session's own record. The
/// words stay on this machine; the Issue only says that they exist.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OwnerApproval {
    pub session_id: String,
    pub message_id: String,
    pub words: String,
}

/// Issue #8528: the durable certification of one Issue, the only input that
/// lets a settlement complete an Issue with acceptance criteria.
///
/// It has its own file per Issue rather than a field in the Monitor prefs,
/// which older running binaries rewrite.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IssueCertification {
    pub issue_number: u64,
    pub certified_by: String,
    pub certified_at: String,
    pub criteria: Vec<CertifiedCriterion>,
    /// A settlement already used this certification, so it cannot complete
    /// the Issue again after a reopen.
    #[serde(default)]
    pub settled: bool,
    /// Whether that settlement closed the Issue as completed. An abandoned
    /// Issue also uses its certification up. `None` on a file written before
    /// this was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<bool>,
}

impl IssueCertification {
    /// Whether the Issue was closed as completed by this certification.
    fn completed_its_issue(&self) -> bool {
        self.settled
            && self.completed.unwrap_or_else(|| {
                !self.criteria.is_empty() && self.criteria.iter().all(|judged| judged.met)
            })
    }
}

fn certification_path(project_root: &Path, issue_number: u64) -> PathBuf {
    certification_file(
        &crate::scheduler_prefs_path_for_repo_path(project_root).with_file_name(""),
        issue_number,
    )
}

fn certification_file(project_state: &Path, issue_number: u64) -> PathBuf {
    project_state
        .join("issue-certifications")
        .join(format!("{issue_number}.json"))
}

pub fn load_certification(
    project_root: &Path,
    issue_number: u64,
) -> io::Result<Option<IssueCertification>> {
    read_certification(&certification_path(project_root, issue_number))
}

fn read_certification(path: &Path) -> io::Result<Option<IssueCertification>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether the Issue was closed as completed because the Project Manager
/// accepted every criterion of it. `project_state` is the folder of the
/// project's records.
pub fn completed_by_acceptance(project_state: &Path, issue_number: u64) -> bool {
    read_certification(&certification_file(project_state, issue_number))
        .ok()
        .flatten()
        .is_some_and(|saved| saved.completed_its_issue())
}

pub fn save_certification(
    project_root: &Path,
    certification: &IssueCertification,
) -> io::Result<()> {
    update_certification(project_root, certification.issue_number, |_| {
        Some(certification.clone())
    })
    .map(|_| ())
}

/// Save the judgments of one request (`judged`) with the earlier ones that
/// `certification` keeps. What another request recorded meanwhile stays: a
/// criterion that this one did not judge is taken as it is saved now, unless
/// its wording changed or it was `dropped` on purpose.
pub fn save_judgments(
    project_root: &Path,
    certification: &IssueCertification,
    judged: usize,
    dropped: &BTreeMap<String, String>,
    acceptance: &AcceptanceCriteria,
    still_closed: bool,
) -> io::Result<()> {
    update_certification(project_root, certification.issue_number, |saved| {
        let mut updated = certification.clone();
        let own = updated.criteria[..judged]
            .iter()
            .map(|criterion| criterion.id.clone())
            .collect::<Vec<_>>();
        let saved = saved
            .ok()
            .flatten()
            .filter(|saved| !saved.settled || (still_closed && saved.completed != Some(false)));
        for now in saved.into_iter().flat_map(|saved| saved.criteria) {
            if own.contains(&now.id)
                || dropped.contains_key(&now.id)
                || !acceptance
                    .criterion_texts
                    .iter()
                    .any(|(id, text)| *id == now.id && *text == now.text)
            {
                continue;
            }
            match updated
                .criteria
                .iter_mut()
                .find(|criterion| criterion.id == now.id)
            {
                // This request may just have found its delivery.
                Some(kept)
                    if now.delivery.is_none()
                        && *kept
                            == (CertifiedCriterion {
                                delivery: kept.delivery.clone(),
                                ..now.clone()
                            }) => {}
                Some(kept) => *kept = now,
                None => updated.criteria.push(now),
            }
        }
        Some(updated)
    })
    .map(|_| ())
}

/// Replace one certification by what `update` makes of the saved one, while no
/// other process can write it. `None` keeps it. Returns whether it was written.
fn update_certification(
    project_root: &Path,
    issue_number: u64,
    update: impl FnOnce(io::Result<Option<IssueCertification>>) -> Option<IssueCertification>,
) -> io::Result<bool> {
    let path = certification_path(project_root, issue_number);
    let _lock = lock(&path)?;
    let Some(updated) = update(load_certification(project_root, issue_number)) else {
        return Ok(false);
    };
    gwt_core::atomic_file::write_atomic(&path, &serde_json::to_vec_pretty(&updated)?)?;
    Ok(true)
}

/// Keep other processes from writing `path` while the file is held.
fn lock(path: &Path) -> io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Beside the record, which an atomic write replaces.
    let lock = std::fs::File::create(path.with_extension("lock"))?;
    fs2::FileExt::lock_exclusive(&lock)?;
    Ok(lock)
}

/// Mark the certification used once its Issue changed state, and whether that
/// completed the Issue. The state change already happened, so a failure is
/// reported and never undoes it.
pub fn retire_certification(project_root: &Path, issue_number: u64, completed: bool) {
    let mut unread = None;
    let retired = update_certification(project_root, issue_number, |saved| match saved {
        Ok(saved) => saved
            .filter(|saved| !saved.settled || saved.completed != Some(completed))
            .map(|saved| IssueCertification {
                settled: true,
                completed: Some(completed),
                ..saved
            }),
        Err(error) => {
            unread = Some(error);
            None
        }
    });
    if let Some(error) = unread.or(retired.err()) {
        tracing::warn!(issue_number, %error, "Issue certification could not be marked settled");
    }
}

/// The text a settlement reads acceptance criteria from: the body, or the
/// parsed sections of a SPEC Issue.
pub fn acceptance_source(snapshot: &IssueSnapshot) -> Result<String, ApiError> {
    if !gwt_github::body::is_spec_body(&snapshot.body) {
        return Ok(snapshot.body.clone());
    }
    let comments = snapshot
        .comments
        .iter()
        .map(|comment| gwt_github::body::Comment {
            id: comment.id.0,
            body: comment.body.clone(),
        })
        .collect::<Vec<_>>();
    gwt_github::SpecBody::parse(&snapshot.body, &comments)
        .map(|spec| crate::scheduler_worker::acceptance_source_text(&snapshot.body, &spec))
        .map_err(|error| {
            ApiError::Unexpected(format!("cannot read Issue acceptance criteria: {error}"))
        })
}

/// The saved certification a settlement may still use. An unreadable one
/// certifies nothing.
fn unsettled_certification(project_root: &Path, issue_number: u64) -> Option<IssueCertification> {
    saved_certification(project_root, issue_number).filter(|certification| !certification.settled)
}

fn saved_certification(project_root: &Path, issue_number: u64) -> Option<IssueCertification> {
    load_certification(project_root, issue_number).unwrap_or_else(|error| {
        tracing::warn!(issue_number, %error, "Issue certification is unreadable");
        None
    })
}

/// Whether the certification that completed the Issue already holds each of
/// these judgments, so a repeated request changes nothing.
pub fn already_judged(
    project_root: &Path,
    issue_number: u64,
    judged: &[CertifiedCriterion],
) -> bool {
    load_certification(project_root, issue_number)
        .ok()
        .flatten()
        .filter(IssueCertification::completed_its_issue)
        .is_some_and(|saved| {
            judged.iter().all(|new| {
                saved.criteria.iter().any(|old| {
                    old.id == new.id
                        && old.text == new.text
                        && old.met == new.met
                        && old.evidence == new.evidence
                        && (old.measured_by == new.measured_by || old.measured_by.is_none())
                        && old.handed_to == new.handed_to
                })
            })
        })
}

/// Add the earlier judgments that `judged` does not replace, so criteria can
/// be certified one at a time. A judgment of an older wording is dropped.
/// While the Issue stays closed, the ones that closed it still stand.
pub fn keep_earlier_judgments(
    project_root: &Path,
    issue_number: u64,
    criteria: &AcceptanceCriteria,
    still_closed: bool,
    judged: &mut Vec<CertifiedCriterion>,
) {
    let earlier = saved_certification(project_root, issue_number)
        .filter(|saved| !saved.settled || (still_closed && saved.completed != Some(false)))
        .into_iter()
        .flat_map(|certification| certification.criteria)
        .filter(|earlier| {
            !judged.iter().any(|new| new.id == earlier.id)
                && criteria
                    .criterion_texts
                    .iter()
                    .any(|(id, text)| *id == earlier.id && *text == earlier.text)
        })
        .collect::<Vec<_>>();
    judged.extend(earlier);
}

/// The criteria that still keep an Issue from completing: every one that is
/// unchecked, or that the Project Manager has not certified as met with its
/// current text. A specification Issue (`is_spec`) needs no checkbox: whoever
/// carries a criterion on ticks it there.
pub fn outstanding_criteria(
    project_root: &Path,
    issue_number: u64,
    criteria: &AcceptanceCriteria,
    is_spec: bool,
) -> Vec<String> {
    let certification = unsettled_certification(project_root, issue_number);
    let certified = |id: &str| {
        criteria
            .criterion_texts
            .iter()
            .filter(|(known, _)| known == id)
            .all(|(_, text)| {
                certification.as_ref().is_some_and(|certification| {
                    certification
                        .criteria
                        .iter()
                        .any(|judged| judged.completes() && judged.id == id && judged.text == *text)
                })
            })
    };
    let has_text = |id: &str| {
        criteria
            .criterion_texts
            .iter()
            .any(|(known, _)| known == id)
    };
    let mut outstanding = criteria
        .unchecked
        .iter()
        .filter(|id| !(is_spec && has_text(id) && certified(id)))
        .cloned()
        .collect::<Vec<_>>();
    for (id, _) in &criteria.criterion_texts {
        if !certified(id) && !outstanding.contains(id) {
            outstanding.push(id.clone());
        }
    }
    outstanding
}

/// Why Issue `target` cannot carry criterion `id` of specification `number`
/// on: it names both, and is open or was itself completed (FR-027). `Err` when
/// it could not be read.
pub fn hand_over_refusal<C: IssueClient + ?Sized>(
    client: &C,
    project_root: &Path,
    number: u64,
    id: &str,
    target: u64,
) -> Result<Option<String>, ApiError> {
    let issue = match client.fetch(IssueNumber(target), None)? {
        FetchResult::Updated(issue) => issue,
        FetchResult::NotModified => {
            return Err(ApiError::Unexpected(format!(
                "Issue #{target} could not be read"
            )))
        }
    };
    if !names_token(&issue.body, &format!("#{number}")) || !names_token(&issue.body, id) {
        return Ok(Some(format!(
            "Issue #{target} must name #{number} and {id} in its body as what it carries"
        )));
    }
    let completed = || {
        load_certification(project_root, target)
            .ok()
            .flatten()
            .is_some_and(|certification| certification.completed_its_issue())
    };
    if issue.state == IssueState::Closed && !completed() {
        return Ok(Some(format!(
            "Issue #{target} is closed without a certified completion, so nothing carries the criterion"
        )));
    }
    Ok(None)
}

/// The criteria among `judged` whose earlier hand-over no longer stands.
pub fn lapsed_hand_overs<C: IssueClient + ?Sized>(
    client: &C,
    project_root: &Path,
    number: u64,
    judged: &[CertifiedCriterion],
) -> Result<BTreeMap<String, String>, ApiError> {
    let mut lapsed = BTreeMap::new();
    for criterion in judged {
        if let Some(target) = criterion.handed_to {
            if let Some(refusal) =
                hand_over_refusal(client, project_root, number, &criterion.id, target)?
            {
                lapsed.insert(criterion.id.clone(), refusal);
            }
        }
    }
    Ok(lapsed)
}

/// Whether `text` holds `token` on its own: `#12` is not in `#123`.
fn names_token(text: &str, token: &str) -> bool {
    text.match_indices(token).any(|(start, _)| {
        let joins = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        !text[..start].chars().next_back().is_some_and(joins)
            && !text[start + token.len()..]
                .chars()
                .next()
                .is_some_and(joins)
    })
}

/// issue-completion-settlement FR-011: give each certified ordinary criterion
/// the delivery that proves it: an independent review that passed the criterion
/// as it reads now, on a PR head that merged with every required check passed.
/// Returns what is still missing, and the criteria proven by this call.
pub fn prove_deliveries(
    project_root: &Path,
    number: u64,
    criteria: &mut [CertifiedCriterion],
    mut merged_ci_passed: impl FnMut(u64, &str) -> Result<(), String>,
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut missing = BTreeMap::new();
    let mut proven = Vec::new();
    if criteria
        .iter()
        .all(|criterion| !criterion.met || criterion.completes())
    {
        return (missing, proven);
    }
    let (reviews, unread) = match passed_reviews(project_root, number) {
        Ok(reviews) => (reviews, None),
        Err(error) => (
            Vec::new(),
            Some(format!("the independent reviews are unreadable: {error}")),
        ),
    };
    let mut checked: BTreeMap<(u64, String), Result<(), String>> = BTreeMap::new();
    for criterion in criteria
        .iter_mut()
        .filter(|criterion| criterion.met && !criterion.completes())
    {
        let mut reason = unread
            .clone()
            .unwrap_or_else(|| "no independent review passed this criterion".to_string());
        for review in reviews.iter().rev().filter(|review| {
            review
                .criteria
                .iter()
                .any(|(id, text)| *id == criterion.id && *text == criterion.text)
        }) {
            let ci = checked
                .entry((review.pr_number, review.reviewed_sha.clone()))
                .or_insert_with(|| merged_ci_passed(review.pr_number, &review.reviewed_sha));
            match ci {
                Ok(()) => {
                    criterion.delivery = Some(ProvenDelivery {
                        pr_number: review.pr_number,
                        reviewed_sha: review.reviewed_sha.clone(),
                    });
                    break;
                }
                Err(error) => reason.clone_from(error),
            }
        }
        if criterion.delivery.is_some() {
            proven.push(criterion.id.clone());
        } else {
            missing.insert(criterion.id.clone(), reason);
        }
    }
    (missing, proven)
}

/// FR-017: a criterion certified before its PR merged gets its proof now that
/// it did, so the settlement of that merge can close the Issue.
pub(crate) fn prove_certified_at_merge<C: IssueClient + ?Sized>(
    client: &C,
    project_root: &Path,
    issue_number: u64,
    merged_ci_passed: impl FnMut(u64, &str) -> Result<(), String>,
) -> OwnerMutationResult<()> {
    let Some(certification) = unsettled_certification(project_root, issue_number) else {
        return Ok(());
    };
    let mut checked = certification.criteria.clone();
    let (_, proven) = prove_deliveries(project_root, issue_number, &mut checked, merged_ci_passed);
    // Reading the CI takes time, and the Project Manager may have judged a
    // criterion again meanwhile. Only the judgment that was checked is proven.
    let proofs = certification
        .criteria
        .into_iter()
        .zip(checked)
        .filter(|(_, checked)| proven.contains(&checked.id))
        .collect::<Vec<_>>();
    let proven_now = |saved: IssueCertification| {
        let mut recorded = Vec::new();
        let mut saved = saved;
        for criterion in &mut saved.criteria {
            if let Some((_, checked)) = proofs.iter().find(|(judged, _)| judged == criterion) {
                criterion.clone_from(checked);
                recorded.push(checked.clone());
            }
        }
        (saved, recorded)
    };
    let Some((saved, _)) = unsettled_certification(project_root, issue_number)
        .map(proven_now)
        .filter(|(_, recorded)| !recorded.is_empty())
    else {
        return Ok(());
    };
    let snapshot = match client.fetch(IssueNumber(issue_number), None) {
        Ok(FetchResult::Updated(snapshot)) => snapshot,
        Ok(FetchResult::NotModified) => {
            return Err(OwnerMutationError::PreSubmit(ApiError::Unexpected(
                "unconditional issue fetch reported not modified".to_string(),
            )))
        }
        Err(error) => return Err(OwnerMutationError::PreSubmit(error)),
    };
    tell_certified(client, project_root, &snapshot, &saved.criteria, None)?;
    update_certification(project_root, issue_number, |saved| {
        saved
            .ok()
            .flatten()
            .filter(|saved| !saved.settled)
            .map(|saved| proven_now(saved).0)
    })
    .map(|_| ())
    .map_err(|error| {
        OwnerMutationError::PreSubmit(ApiError::Unexpected(format!(
            "the proven certification was not saved: {error}"
        )))
    })
}

/// Show every judgment that stands on the Issue, signed by who made it. The
/// check of a merge has no signature of its own. Returns the written comment.
pub(crate) fn tell_certified<C: IssueClient + ?Sized>(
    client: &C,
    project_root: &Path,
    snapshot: &IssueSnapshot,
    criteria: &[CertifiedCriterion],
    writer: Option<&crate::session_launch::GithubWriter>,
) -> OwnerMutationResult<Option<gwt_github::CommentId>> {
    let text = render_certification_comment(criteria).map_err(settlement_stamp_error)?;
    // An attempt whose save failed, or an older gwt, already showed it.
    if snapshot
        .comments
        .iter()
        .any(|existing| existing.body.contains(&text))
    {
        return Ok(None);
    }
    finish_comment::tell(
        client,
        project_root,
        snapshot,
        FinishStep::Certified {
            text,
            signature: writer
                .map(|writer| crate::session_launch::stamp_github_body("", Some(writer)))
                .transpose()
                .map_err(settlement_stamp_error)?,
            withdrawn: criteria.iter().any(|criterion| !criterion.met),
        },
    )
}

/// The certification closed the Issue: say so where its merge was told.
pub(crate) fn tell_completed<C: IssueClient + ?Sized>(
    client: &C,
    project_root: &Path,
    snapshot: &IssueSnapshot,
) -> OwnerMutationResult<()> {
    finish_comment::tell(client, project_root, snapshot, FinishStep::Completed).map(|_| ())
}

/// Whether all that keeps the Issue open is the proof of criteria the Project
/// Manager certified as met within the last day: a review passed each one, and
/// only its PR's required CI could not be confirmed. Reading it again may
/// close the Issue (FR-017).
pub(crate) fn awaits_merged_ci(
    project_root: &Path,
    issue_number: u64,
    criteria: &AcceptanceCriteria,
    is_spec: bool,
    now: gwt_core::timestamp::UtcTimestamp,
) -> bool {
    let Some(mut certification) = unsettled_certification(project_root, issue_number) else {
        return false;
    };
    let recent = gwt_core::timestamp::UtcTimestamp::parse_from_rfc3339(&certification.certified_at)
        .is_ok_and(|certified| now.whole_seconds_since(certified) < 24 * 60 * 60);
    if !recent {
        return false;
    }
    prove_deliveries(
        project_root,
        issue_number,
        &mut certification.criteria,
        |_, _| Ok(()),
    );
    let outstanding = outstanding_criteria(project_root, issue_number, criteria, is_spec);
    !outstanding.is_empty()
        && outstanding.iter().all(|id| {
            criteria.criterion_texts.iter().any(|(known, text)| {
                known == id
                    && certification.criteria.iter().any(|judged| {
                        judged.id == *id && judged.text == *text && judged.completes()
                    })
            })
        })
}

/// `japanese` or `english`, whichever gwt writes.
fn said<T>(japanese: T, english: T) -> T {
    if crate::narrative::in_japanese() {
        japanese
    } else {
        english
    }
}

/// The public record of a certification: which criteria, judged how, by what
/// evidence. The saved file, not this comment, is what a settlement trusts.
pub fn render_certification_comment(criteria: &[CertifiedCriterion]) -> io::Result<String> {
    let mut body = format!(
        "<!-- gwt-issue-certification v1 -->\n\n## {}\n",
        said("PM の認定", "What the Project Manager certified")
    );
    for criterion in criteria {
        body.push_str(&format!(
            "\n- {} ({}): {}\n  - {}: {}",
            criterion.id,
            if criterion.met {
                said("達成", "met")
            } else {
                said("未達", "not met")
            },
            criterion.text,
            said("証拠", "Evidence"),
            criterion.evidence.replace('\n', "\n    "),
        ));
        // The Issue can be public, so the owner's words are not copied there.
        if criterion.owner_approval.is_some() {
            body.push_str(said(
                "\n  - 認定者: オーナー",
                "\n  - Certified by: the owner",
            ));
        }
        if let Some(who) = &criterion.measured_by {
            body.push_str(&format!("\n  - {}: {who}", said("測定者", "Measured by")));
        }
        if let Some(delivery) = &criterion.delivery {
            let (pr, sha) = (delivery.pr_number, &delivery.reviewed_sha);
            body.push_str(&said(
                format!("\n  - 必須CIと独立レビュー: PR #{pr}（`{sha}`）で合格"),
                format!(
                    "\n  - Required checks and independent review: passed on PR #{pr} (`{sha}`)"
                ),
            ));
        }
        if let Some(target) = criterion.handed_to {
            body.push_str(&format!("\n  - {}: #{target}", said("主担当", "Handed to")));
        }
    }
    crate::process::public_text(&body)
}

/// Proof that a settlement may complete an Issue. Only
/// [`certify_completion`] creates it.
#[derive(Debug)]
pub struct CertifiedCompletion(());

/// Check that `snapshot` may be completed. The refusal names the criteria
/// that are not certified. An Issue without criteria has nothing to certify.
pub fn certify_completion<C: IssueClient + ?Sized>(
    client: &C,
    project_root: &Path,
    snapshot: &IssueSnapshot,
) -> Result<CertifiedCompletion, String> {
    let source = acceptance_source(snapshot).map_err(|error| error.to_string())?;
    let criteria = crate::scheduler_gate::classify_acceptance_criteria(&source);
    let number = snapshot.number.0;
    let outstanding = outstanding_with_lapsed(client, project_root, snapshot, &criteria)
        .map_err(|error| error.to_string())?;
    if criteria.machine_checkable && !outstanding.is_empty() {
        return Err(format!(
            "Issue #{number} cannot be completed: {} not checked and certified. The Project Manager certifies each criterion with issue.settle.",
            outstanding.join(", ")
        ));
    }
    Ok(CertifiedCompletion(()))
}

/// Check that a theme may be completed (SPEC gui/theme-management FR-023): no
/// issue under it is open, and each of its conditions was found met. A theme
/// is no unit of work, so it has no delivery to certify.
pub fn certify_theme(
    theme: &gwt_github::client::ThemeIssue,
    conditions: &[String],
    met: &[crate::themes::MetCondition],
) -> Result<CertifiedCompletion, String> {
    let number = theme.number.0;
    let open = theme
        .sub_issues_total
        .saturating_sub(theme.sub_issues_completed);
    if open > 0 {
        return Err(format!(
            "Theme #{number} still has {open} open issue(s). Finish them, or move them out of the theme, first."
        ));
    }
    if conditions.is_empty() && theme.sub_issues_total == 0 {
        return Err(format!(
            "Theme #{number} has no condition and no issue under it, so nothing shows that it is finished."
        ));
    }
    let missing: Vec<&str> = conditions
        .iter()
        .filter(|condition| !met.iter().any(|met| met.condition == **condition))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "Theme #{number} is not finished: no evidence was given for {}. Repeat each condition word for word.",
            missing.join(" / ")
        ));
    }
    if let Some(unknown) = met.iter().find(|met| !conditions.contains(&met.condition)) {
        return Err(format!(
            "\"{}\" is not a condition of theme #{number}. Read them from pm.theme.list.",
            unknown.condition
        ));
    }
    Ok(CertifiedCompletion(()))
}

/// Issue #5043: a completed close while `work/issue-<N>` still holds source
/// that origin/develop lacks would strand that source. The check is advisory:
/// an equivalent change may have landed through another PR, so a confirmed
/// difference is posted on the Issue once and an unknown one is only returned.
pub fn post_delivery_warning<C: IssueClient + ?Sized>(
    client: &C,
    repo_path: &Path,
    snapshot: &IssueSnapshot,
) -> Result<Option<String>, ApiError> {
    let delivery = fetched_issue_owner_delivery(repo_path, snapshot.number.0);
    let confirmed = delivery.as_ref().is_ok_and(|changes| !changes.is_empty());
    let warning = render_issue_delivery_warning(
        snapshot.number.0,
        DeliveryCheck::BeforeDirectClose,
        &gwt_git::integration_base_branch(repo_path),
        delivery,
    ).map_err(|error| ApiError::Unexpected(error.to_string()))?;
    if let Some(warning) = warning.as_deref().filter(|_| confirmed) {
        if !snapshot
            .comments
            .iter()
            .any(|comment| comment.body == warning)
        {
            client.create_comment(snapshot.number, warning)?;
        }
    }
    Ok(warning)
}

/// [`outstanding_criteria`], and the ones whose hand-over no longer stands.
fn outstanding_with_lapsed<C: IssueClient + ?Sized>(
    client: &C,
    project_root: &Path,
    snapshot: &IssueSnapshot,
    criteria: &AcceptanceCriteria,
) -> Result<Vec<String>, ApiError> {
    let number = snapshot.number.0;
    let is_spec = gwt_github::body::is_spec_body(&snapshot.body);
    let mut outstanding = outstanding_criteria(project_root, number, criteria, is_spec);
    if let Some(certification) = unsettled_certification(project_root, number).filter(|_| is_spec) {
        let lapsed = lapsed_hand_overs(client, project_root, number, &certification.criteria)?;
        for id in lapsed.into_keys() {
            if !outstanding.contains(&id) {
                outstanding.push(id);
            }
        }
    }
    Ok(outstanding)
}

/// The state one Issue is settled to.
#[derive(Debug)]
pub enum IssueSettlement {
    Completed(CertifiedCompletion),
    /// The work is given up, which is not a completion.
    NotPlanned,
    Duplicate(IssueNumber),
    Reopened,
}

/// Issue #8528: the one writer of an Issue's open or closed state, together
/// with the merge settlement below. Every other path asks it.
pub fn settle_issue<C: IssueClient + ?Sized>(
    client: &C,
    number: IssueNumber,
    settlement: IssueSettlement,
) -> Result<IssueSnapshot, ApiError> {
    let (state, reason) = match settlement {
        IssueSettlement::Completed(_) => (IssueState::Closed, Some(IssueCloseReason::Completed)),
        IssueSettlement::NotPlanned => (IssueState::Closed, Some(IssueCloseReason::NotPlanned)),
        IssueSettlement::Duplicate(target) => (
            IssueState::Closed,
            Some(IssueCloseReason::Duplicate(target)),
        ),
        IssueSettlement::Reopened => (IssueState::Open, None),
    };
    client.set_state(number, state, reason)
}

/// Connect timeout cap for the settlement mutation.
const SETTLEMENT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Total budget for the close + readback of one settlement.
const SETTLEMENT_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);

/// What the executor actually did on GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedIssueSettlementOutcome {
    /// The settlement comment was posted by this attempt.
    pub commented: bool,
    /// The Issue was closed by this attempt.
    pub closed: bool,
    /// The Issue was already closed when the attempt read it back.
    pub already_closed: bool,
    /// The effective action and the normalized live checklist that produced it.
    pub rechecked_acceptance: Option<(MergedIssueSettlementAction, String)>,
}

/// The idempotency marker for one delivery.
pub fn settlement_marker(pr_number: u64, merge_sha: Option<&str>) -> String {
    format!(
        "{SETTLEMENT_MARKER_PREFIX} pr={pr_number} sha={} -->",
        merge_sha.unwrap_or("unknown")
    )
}

/// Whether one of `comment_bodies` already carries `marker`.
pub fn settlement_already_commented<'a>(
    comment_bodies: impl IntoIterator<Item = &'a str>,
    marker: &str,
) -> bool {
    comment_bodies.into_iter().any(|body| body.contains(marker))
}

fn settlement_stamp_error(error: io::Error) -> OwnerMutationError {
    OwnerMutationError::PreSubmit(ApiError::Unexpected(error.to_string()))
}

/// Render the settlement comment in the language gwt writes; the marker keeps
/// it machine-recognizable.
///
/// `base` is the branch the project delivers to.
pub fn render_settlement_comment(
    base: &str,
    issue_number: u64,
    pr_number: u64,
    merge_sha: Option<&str>,
    action: &MergedIssueSettlementAction,
) -> io::Result<String> {
    let sha = merge_sha.unwrap_or("unknown");
    let mut body = format!("{}\n\n", settlement_marker(pr_number, merge_sha));
    let open = |unmet: &[String]| {
        let ids = unmet.join(", ");
        said(
            format!("\n未達 AC: {ids}\n"),
            format!("\nNot met yet: {ids}\n"),
        )
    };
    match action {
        MergedIssueSettlementAction::Close { .. } => {
            body.push_str(&said(
                format!("PR #{pr_number}（merge commit `{sha}`）が {base} に merge されたため、gwt Issues が Issue #{issue_number} を close します。\n\n受け入れ基準はすべて `[x]` で、PM が認定済みです。\n"),
                format!("PR #{pr_number} (merge commit `{sha}`) is merged into {base}, so gwt closes Issue #{issue_number}.\n\nEvery acceptance criterion is checked, and the Project Manager certified them.\n"),
            ));
        }
        MergedIssueSettlementAction::AwaitClose { unmet } => {
            body.push_str(&said(
                format!("merge 済み・close 待ち: PR #{pr_number}（merge commit `{sha}`）が merge されました。auto-close が off のため Issue は open のままです。\n"),
                format!("Merged, not closed yet: PR #{pr_number} (merge commit `{sha}`) is merged. Closing by itself is off, so the Issue stays open.\n"),
            ));
            if !unmet.is_empty() {
                body.push_str(&open(unmet));
            }
        }
        MergedIssueSettlementAction::UnmetAcceptance { unmet } => {
            body.push_str(&said(
                format!("merge 済み・未達 AC あり: PR #{pr_number}（merge commit `{sha}`）は merge されましたが、受け入れ基準が未達のため close しません。Autonomous が on なら残件を継続し、off なら needs_human として判断を待ちます。\n"),
                format!("Merged, with criteria not met yet: PR #{pr_number} (merge commit `{sha}`) is merged, but the Issue stays open because not every acceptance criterion is met. gwt goes on with the rest when tasks start by themselves, and waits for a decision otherwise.\n"),
            ));
            if unmet.is_empty() {
                body.push_str(said(
                    "\n受け入れ基準ブロック（`- [ ] AC-N:`）が見つかりません。\n",
                    "\nNo acceptance criteria (`- [ ] AC-N:`) were found.\n",
                ));
            } else {
                body.push_str(&open(unmet));
            }
            body.push_str(said(
                "\n証跡を確認して Issue の受け入れ基準を更新するか、残りの作業の扱いを人間または PM が判断してください。委譲の記述だけでは close しません。\n",
                "\nCheck the evidence and update the acceptance criteria, or decide what happens to the rest. A note that the work was handed over does not close the Issue.\n",
            ));
        }
        MergedIssueSettlementAction::ContinueWork { unmet } => {
            body.push_str(&said(
                format!("PR #{pr_number}（merge commit `{sha}`）の slice を配信しました。Issue #{issue_number} は open のまま、残 AC を fresh launch の queue に戻します。\n"),
                format!("PR #{pr_number} (merge commit `{sha}`) delivered a part. Issue #{issue_number} stays open and is back in the queue for the rest.\n"),
            ));
            body.push_str(&open(unmet));
        }
        MergedIssueSettlementAction::AwaitMeasurement { unmet } => {
            body.push_str(&said(
                format!("PR #{pr_number}（merge commit `{sha}`）の実装を配信しました。Issue #{issue_number} の未達 AC は実測専用です。Autonomous が on なら実測待ち（awaiting_measurement）、off なら needs_human として判断を待ちます。測定後に AC を更新するか、明示的に requeue してください。\n"),
                format!("PR #{pr_number} (merge commit `{sha}`) is merged. What is left of Issue #{issue_number} can only be measured. Measure it and update the criteria, or put the task back in the queue.\n"),
            ));
            body.push_str(&open(unmet));
        }
        MergedIssueSettlementAction::AwaitVerification { unmet } => {
            body.push_str(&said(
                format!("PR #{pr_number}（merge commit `{sha}`）の実装を配信しました。Issue #{issue_number} の残条件は、リリース・main・別ホストでの確認か、オーナーの確認です。Autonomous が on なら確認待ち（awaiting_verification）、off なら needs_human として判断を待ちます。残条件と確認主体は Issue の各 AC に記録します。確認可能になったら明示的に requeue してください。\n"),
                format!("PR #{pr_number} (merge commit `{sha}`) is merged. What is left of Issue #{issue_number} is a check on a release, on the main branch, on another computer, or by the owner. Each criterion says who checks it. Put the task back in the queue once it can be checked.\n"),
            ));
            body.push_str(&open(unmet));
        }
    }
    body.push_str("\nManaged by gwt Issues.\n");
    crate::session_launch::stamp_github_body(
        &body,
        Some(&crate::session_launch::issues_github_writer()),
    )
}

/// The settlement comment of a merge whose criteria are all checked but not
/// certified yet.
fn render_awaiting_certification_comment(
    issue_number: u64,
    pr_number: u64,
    merge_sha: Option<&str>,
    action: &MergedIssueSettlementAction,
) -> io::Result<String> {
    let unmet = match action {
        MergedIssueSettlementAction::AwaitClose { unmet } => unmet.join(", "),
        _ => String::new(),
    };
    let sha = merge_sha.unwrap_or("unknown");
    let narrative = said(
        format!("merge 済み・PM の認定待ち: PR #{pr_number}（merge commit `{sha}`）が merge されました。merge だけでは完了にしないため、Issue #{issue_number} は open のままです。PM が証拠を確認し、`issue.settle` で基準ごとに認定すると close します。\n\n未認定の AC: {unmet}"),
        format!("Merged, waiting for the Project Manager: PR #{pr_number} (merge commit `{sha}`) is merged. A merge alone does not finish the task, so Issue #{issue_number} stays open. It closes once the Project Manager has looked at the evidence and certified each criterion with `issue.settle`.\n\nNot certified yet: {unmet}"),
    );
    crate::session_launch::stamp_github_body(
        &format!(
            "{}\n\n{narrative}\n\nManaged by gwt Issues.\n",
            settlement_marker(pr_number, merge_sha),
        ),
        Some(&crate::session_launch::issues_github_writer()),
    )
}

/// When the delivery of an Issue is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryCheck {
    BeforeClose,
    BeforeDirectClose,
    BeforeSettlement,
    AfterMerge,
}

impl DeliveryCheck {
    fn name(self) -> &'static str {
        match self {
            Self::BeforeClose => said("close 前検査", "before the close"),
            Self::BeforeDirectClose => said("直接 close 前検査", "before a direct close"),
            Self::BeforeSettlement => said("精算前検査", "before the settlement"),
            Self::AfterMerge => said("merge 後検査", "after the merge"),
        }
    }
}

/// Shared delivery check for merge settlements. A conflict is advisory:
/// an equivalent change may have landed in a
/// different PR. Unknown delivery must remain visible as a warning, too.
pub fn issue_delivery_warning(
    repo_path: &Path,
    issue_number: u64,
    stage: DeliveryCheck,
) -> io::Result<Option<String>> {
    render_issue_delivery_warning(
        issue_number,
        stage,
        &gwt_git::integration_base_branch(repo_path),
        fetched_issue_owner_delivery(repo_path, issue_number),
    )
}

/// [`undelivered_owner_refs`] for `work/issue-<N>` against `origin/develop`,
/// after refreshing every `origin` ref. `Err` means delivery is unknown.
pub fn fetched_issue_owner_delivery(
    repo_path: &Path,
    issue_number: u64,
) -> Result<Vec<String>, String> {
    let repo_path = gwt_git::worktree::main_worktree_root(repo_path)
        .unwrap_or_else(|_| repo_path.to_path_buf());
    let check = || -> Result<Vec<String>, String> {
        // A successful limited fetch cannot prove an absent owner ref was
        // pruned. Do not rewrite the caller's remote configuration here.
        let fetchspec = gwt_core::process::run_git_logged(
            &["config", "--get-all", "remote.origin.fetch"],
            Some(&repo_path),
        )
        .map_err(|error| error.to_string())?;
        let fetchspec = String::from_utf8_lossy(&fetchspec.stdout);
        if !matches!(
            fetchspec.trim(),
            "+refs/heads/*:refs/remotes/origin/*" | "refs/heads/*:refs/remotes/origin/*"
        ) {
            return Err(said(
                "origin の fetch 設定では全 owner branch の確認を保証できません",
                "the fetch settings of origin do not cover every branch of the task",
            )
            .to_string());
        }
        let _deadline = gwt_core::operation_deadline::ScopedOperationDeadline::enter(
            Instant::now() + SETTLEMENT_TOTAL_TIMEOUT,
        );
        gwt_git::worktree::WorktreeManager::new(&repo_path)
            .fetch_origin()
            .map_err(|error| error.to_string())?;
        undelivered_owner_refs(
            &repo_path,
            &gwt_git::integration_base_branch(&repo_path),
            &format!("work/issue-{issue_number}"),
        )
    };
    check()
}

/// The owner refs of `branch` — local and `origin` tracking — whose merge
/// into `origin/<base>` would still change something outside `.gwt/`, one
/// Markdown line each. Reads the refs as they are; it does not fetch.
///
/// Issue #5043: a commit that exists only on the owner branch is not
/// delivered, so both the merge settlement and an agent's direct close must
/// see it before an Issue closes, and a relaunch must be told to deliver it.
pub fn undelivered_owner_refs(
    repo_path: &Path,
    base: &str,
    branch: &str,
) -> Result<Vec<String>, String> {
    let base_ref = format!("refs/remotes/origin/{base}");
    let local_ref = format!("refs/heads/{branch}");
    let remote_ref = format!("refs/remotes/origin/{branch}");
    let output = gwt_core::process::run_git_logged(
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            &base_ref,
            &local_ref,
            &remote_ref,
        ],
        Some(repo_path),
    )
    .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let refs: BTreeMap<_, _> = stdout
        .lines()
        .filter_map(|line| line.split_once(' '))
        .collect();
    let base_oid = refs.get(base_ref.as_str()).ok_or_else(|| {
        said(
            format!("origin/{base} の commit を確認できません"),
            format!("the commit of origin/{base} could not be read"),
        )
    })?;
    let mut changes = Vec::new();
    for owner_ref in [&local_ref, &remote_ref] {
        let Some(head) = refs.get(owner_ref.as_str()) else {
            continue;
        };
        // Pin both OIDs so the warning describes the exact projection,
        // even if another worktree fetches while this check runs.
        if gwt_git::pr_status::branch_has_non_gwt_changes(repo_path, base_oid, head)? {
            changes.push(format!(
                "- `{owner_ref}`: head `{head}`, {base} `{base_oid}`"
            ));
        }
    }
    Ok(changes)
}

/// The delivery warning comment for one check result; `None` when the check
/// found every owner ref delivered.
pub fn render_issue_delivery_warning(
    issue_number: u64,
    stage: DeliveryCheck,
    base: &str,
    check: Result<Vec<String>, String>,
) -> io::Result<Option<String>> {
    let detail = match check {
        Ok(changes) if changes.is_empty() => return Ok(None),
        Ok(changes) => {
            let changes = changes.join("\n");
            said(
                format!("merge projection に `.gwt/` 以外の差分が残っています。\n\n{changes}\n\n競合や別 PR の等価実装でも差分が出るため、配信漏れとは断定していません。必要な変更の配信・移管・破棄の判断を確認してください。"),
                format!("the branch of the task still has changes that a merge would bring in.\n\n{changes}\n\nA conflict, or the same change in another PR, looks the same, so nothing is certain to be missing. Check that every needed change is delivered, moved or dropped on purpose."),
            )
        }
        Err(error) => said(
            format!("配信状態を確認できませんでした: {error}\n\n必要な変更が {base} に配信済みか確認してください。"),
            format!("gwt could not see what is delivered: {error}\n\nCheck that every needed change is in {base}."),
        ),
    };
    let when = stage.name();
    let warning = said(
        format!("警告: Issue #{issue_number} の{when}で、{detail}"),
        format!("Warning: at the check {when} of Issue #{issue_number}, {detail}"),
    );
    // What git says about a failure names folders.
    Ok(Some(crate::process::public_text(&format!(
        "<!-- gwt-issue-close-delivery-warning v1 -->\n\n{warning}"
    ))?))
}

/// Run one settlement against GitHub. Idempotent per delivery: a retry that
/// finds its marker comment skips the comment, and a close that finds the
/// Issue already closed reports `already_closed` instead of mutating.
#[allow(clippy::too_many_arguments)] // Keep the delivery identity and final close guard explicit.
pub fn settle_merged_issue<C: IssueClient + OwnerRepositoryClient>(
    client: &C,
    repository: &RepositoryIdentity,
    repo_path: &Path,
    issue_number: u64,
    pr_number: u64,
    merge_sha: Option<&str>,
    action: &MergedIssueSettlementAction,
    mut close_guard: impl FnMut() -> OwnerMutationResult<()>,
) -> OwnerMutationResult<MergedIssueSettlementOutcome> {
    let number = IssueNumber(issue_number);
    let snapshot = match client.fetch(number, None) {
        Ok(FetchResult::Updated(snapshot)) => snapshot,
        Ok(FetchResult::NotModified) => {
            return Err(OwnerMutationError::PreSubmit(
                gwt_github::ApiError::Unexpected(
                    "unconditional issue fetch reported not modified".to_string(),
                ),
            ))
        }
        Err(error) => return Err(OwnerMutationError::PreSubmit(error)),
    };
    let base = gwt_git::integration_base_branch(repo_path);
    let wants_close = matches!(action, MergedIssueSettlementAction::Close { .. });
    if wants_close && snapshot.state == IssueState::Closed {
        // An earlier attempt of this close announced it, then stopped before
        // it marked the certification used.
        let announced =
            render_settlement_comment(&base, issue_number, pr_number, merge_sha, action)
                .map_err(settlement_stamp_error)?;
        if snapshot
            .comments
            .iter()
            .any(|comment| comment.body.contains(announced.trim()))
            && unsettled_certification(repo_path, issue_number).is_some()
        {
            retire_certification(repo_path, issue_number, true);
        }
        return Ok(MergedIssueSettlementOutcome {
            commented: false,
            closed: false,
            already_closed: true,
            rechecked_acceptance: None,
        });
    }
    // Issue #5126: journaled Close effects may predate an Issue edit or an
    // upgrade. Recheck the live checklist even if a prior marker already landed.
    let source = acceptance_source(&snapshot).map_err(OwnerMutationError::PreSubmit)?;
    let criteria = crate::scheduler_gate::classify_acceptance_criteria(&source);
    let effective_action = match action {
        MergedIssueSettlementAction::UnmetAcceptance { .. }
        | MergedIssueSettlementAction::AwaitClose { .. }
        | MergedIssueSettlementAction::Close { .. }
        | MergedIssueSettlementAction::ContinueWork { .. }
        | MergedIssueSettlementAction::AwaitMeasurement { .. }
        | MergedIssueSettlementAction::AwaitVerification { .. }
            if criteria.only_external_verification_remaining() =>
        {
            Some(MergedIssueSettlementAction::AwaitVerification {
                unmet: criteria.unchecked.clone(),
            })
        }
        MergedIssueSettlementAction::UnmetAcceptance { .. }
            if criteria.only_measurement_remaining() =>
        {
            Some(MergedIssueSettlementAction::AwaitMeasurement {
                unmet: criteria.unchecked.clone(),
            })
        }
        MergedIssueSettlementAction::Close { .. } if !criteria.all_checked() => {
            Some(if criteria.only_measurement_remaining() {
                MergedIssueSettlementAction::AwaitMeasurement {
                    unmet: criteria.unchecked.clone(),
                }
            } else {
                MergedIssueSettlementAction::UnmetAcceptance {
                    unmet: criteria.unchecked.clone(),
                }
            })
        }
        MergedIssueSettlementAction::Close { .. } => {
            let unmet = outstanding_with_lapsed(client, repo_path, &snapshot, &criteria)
                .map_err(OwnerMutationError::PreSubmit)?;
            (!unmet.is_empty()).then_some(MergedIssueSettlementAction::AwaitClose { unmet })
        }
        MergedIssueSettlementAction::ContinueWork { .. }
        | MergedIssueSettlementAction::AwaitMeasurement { .. }
        | MergedIssueSettlementAction::AwaitVerification { .. } => {
            Some(if criteria.only_measurement_remaining() {
                MergedIssueSettlementAction::AwaitMeasurement {
                    unmet: criteria.unchecked.clone(),
                }
            } else {
                MergedIssueSettlementAction::ContinueWork {
                    unmet: criteria.unchecked.clone(),
                }
            })
        }
        _ => None,
    };
    let awaiting_certification = matches!(action, MergedIssueSettlementAction::Close { .. })
        && matches!(
            effective_action,
            Some(MergedIssueSettlementAction::AwaitClose { .. })
        );
    let rechecked_acceptance = effective_action.map(|action| (action, source));
    let action = rechecked_acceptance
        .as_ref()
        .map(|(action, _)| action)
        .unwrap_or(action);
    let wants_close = matches!(action, MergedIssueSettlementAction::Close { .. });
    let marker = settlement_marker(pr_number, merge_sha);
    let already_commented = settlement_already_commented(
        snapshot
            .comments
            .iter()
            .map(|comment| comment.body.as_str()),
        &marker,
    );
    if wants_close {
        close_guard()?;
    }
    // A close re-checks on every attempt; other settlements check once per
    // merge so an unpushed owner commit is surfaced before it is stranded
    // (Issue #4615).
    if wants_close || !already_commented {
        let stage = if wants_close {
            DeliveryCheck::BeforeClose
        } else {
            DeliveryCheck::AfterMerge
        };
        if let Some(warning) = issue_delivery_warning(repo_path, issue_number, stage).map_err(settlement_stamp_error)? {
            if !snapshot
                .comments
                .iter()
                .any(|comment| comment.body == warning)
            {
                // A previous settlement marker does not certify today's head.
                // If the warning cannot be saved, do not submit the close.
                client.create_comment_mutation(number, &warning)?;
            }
        }
    }
    let comment = if awaiting_certification {
        render_awaiting_certification_comment(issue_number, pr_number, merge_sha, action)
    } else {
        render_settlement_comment(&base, issue_number, pr_number, merge_sha, action)
    }.map_err(settlement_stamp_error)?;
    let delivery = FinishDelivery {
        base,
        pr_number,
        merge_sha: merge_sha.map(str::to_string),
    };
    // The comment that says the merge waits for the Project Manager is brought
    // up to date. One of an older gwt stays as it is.
    let commented = if already_commented
        && !finish_comment::tells_of(repo_path, issue_number, &delivery)
        && (rechecked_acceptance.is_none()
            || snapshot
                .comments
                .iter()
                .any(|existing| existing.body.contains(comment.trim())))
    {
        false
    } else {
        let next = match action {
            MergedIssueSettlementAction::Close { .. } => AfterMerge::Closes,
            MergedIssueSettlementAction::ContinueWork { .. } => AfterMerge::GoesOn,
            _ => AfterMerge::Waits,
        };
        finish_comment::tell(
            client,
            repo_path,
            &snapshot,
            FinishStep::Merged {
                delivery,
                text: comment,
                next,
            },
        )?
        .is_some()
    };
    let closed = if wants_close {
        let deadline =
            ResolutionDeadline::new(SETTLEMENT_CONNECT_TIMEOUT, SETTLEMENT_TOTAL_TIMEOUT);
        // Network readback and comments may outlive the dispatch-time verdict.
        // Recheck authority at the last boundary before submitting the close.
        close_guard()?;
        client.close_issue_verified(repository, number, &deadline)?;
        retire_certification(repo_path, issue_number, true);
        true
    } else {
        false
    };
    Ok(MergedIssueSettlementOutcome {
        commented,
        closed,
        already_closed: false,
        rechecked_acceptance,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gwt_github::client::fake::FakeIssueClient;
    use gwt_github::client::{
        CommentSnapshot, IssueSnapshot, RepositoryIssue, RepositoryIssueKind, UpdatedAt,
    };
    use gwt_github::CommentId;

    fn repository() -> RepositoryIdentity {
        RepositoryIdentity::new("example", "repo")
    }

    /// Two requests that judge one criterion each keep both judgments, however
    /// they overlap.
    #[test]
    fn judgments_recorded_meanwhile_stay() {
        let repo = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        let criterion = |id: &str, evidence: &str| CertifiedCriterion {
            id: id.into(),
            text: format!("{id} (measurement)"),
            met: true,
            evidence: evidence.into(),
            owner_approval: None,
            measured_by: Some("someone".into()),
            delivery: None,
            handed_to: None,
        };
        let certification = |criteria: Vec<CertifiedCriterion>| IssueCertification {
            issue_number: 42,
            certified_by: "pm".into(),
            certified_at: "2026-12-26T00:00:00Z".into(),
            criteria,
            settled: false,
            completed: None,
        };
        let mut acceptance = crate::scheduler_gate::classify_acceptance_criteria("");
        acceptance.criterion_texts = ["AC-001", "AC-002", "AC-003"]
            .map(|id| (id.to_string(), format!("{id} (measurement)")))
            .to_vec();
        let earlier = criterion("AC-003", "earlier");
        save_certification(repo.path(), &certification(vec![earlier.clone()])).unwrap();
        // Both requests read the certification before either one saved.
        let save = |own: CertifiedCriterion, dropped: &BTreeMap<String, String>| {
            save_judgments(
                repo.path(),
                &certification(vec![own, earlier.clone()]),
                1,
                dropped,
                &acceptance,
                false,
            )
            .unwrap()
        };
        save(criterion("AC-001", "first"), &BTreeMap::new());
        save(criterion("AC-002", "second"), &BTreeMap::new());
        let evidence = || {
            let mut saved = load_certification(repo.path(), 42)
                .unwrap()
                .unwrap()
                .criteria
                .into_iter()
                .map(|criterion| (criterion.id, criterion.evidence))
                .collect::<Vec<_>>();
            saved.sort();
            saved
        };
        let pair = |id: &str, evidence: &str| (id.to_string(), evidence.to_string());
        assert_eq!(
            evidence(),
            [
                pair("AC-001", "first"),
                pair("AC-002", "second"),
                pair("AC-003", "earlier")
            ]
        );
        // Its own judgment replaces the saved one, and one it dropped goes.
        save(
            criterion("AC-001", "again"),
            &BTreeMap::from([pair("AC-002", "lapsed")]),
        );
        assert_eq!(
            evidence(),
            [pair("AC-001", "again"), pair("AC-003", "earlier")]
        );
    }

    #[test]
    fn queue_label_cleanup_is_closed_only_and_replay_safe() {
        let client = FakeIssueClient::new();
        seed_open_issue(&client, 42, vec![]);
        let FetchResult::Updated(mut snapshot) = client.fetch(IssueNumber(42), None).unwrap()
        else {
            panic!("snapshot")
        };
        snapshot.labels = vec!["bug".to_string(), "GWT-QUEUED".to_string()];
        client.seed(snapshot.clone());
        assert!(!remove_closed_queue_label(&client, &snapshot).unwrap());
        snapshot.state = IssueState::Closed;
        client.seed(snapshot.clone());
        assert!(remove_closed_queue_label(&client, &snapshot).unwrap());
        let FetchResult::Updated(cleaned) = client.fetch(IssueNumber(42), None).unwrap() else {
            panic!("snapshot")
        };
        assert_eq!(cleaned.labels, vec!["bug"]);
        assert!(!remove_closed_queue_label(&client, &cleaned).unwrap());
        assert_eq!(
            client
                .call_log()
                .iter()
                .filter(|call| call.starts_with("remove_label"))
                .count(),
            1
        );
    }

    fn certify(project_root: &Path, issue_number: u64) {
        save_certification(
            project_root,
            &IssueCertification {
                issue_number,
                certified_by: "pm".into(),
                certified_at: "2026-09-01T00:00:00Z".into(),
                criteria: vec![CertifiedCriterion {
                    id: "AC-1".into(),
                    text: "done".into(),
                    met: true,
                    evidence: "PR #7".into(),
                    owner_approval: None,
                    measured_by: None,
                    delivery: Some(ProvenDelivery {
                        pr_number: 7,
                        reviewed_sha: "aaa".into(),
                    }),
                    handed_to: None,
                }],
                settled: false,
                completed: None,
            },
        )
        .unwrap();
    }

    /// FR-013: a saved certification without the owner's approval, such as one
    /// an earlier version wrote, leaves the criterion outstanding.
    #[test]
    fn a_visual_criterion_stays_outstanding_without_the_owners_approval() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let repo = tempfile::tempdir().unwrap();
        let criteria = crate::scheduler_gate::classify_acceptance_criteria(
            "## Acceptance Criteria\n- [x] AC-1: saves\n- [x] AC-2: blue (visual)\n- [x] AC-3: simple enough (owner)\n",
        );
        let certify = |owner_approval: Option<OwnerApproval>| {
            save_certification(
                repo.path(),
                &IssueCertification {
                    issue_number: 7,
                    certified_by: "pm".into(),
                    certified_at: "2026-12-24T00:00:00Z".into(),
                    criteria: criteria
                        .criterion_texts
                        .iter()
                        .map(|(id, text)| CertifiedCriterion {
                            id: id.clone(),
                            text: text.clone(),
                            met: true,
                            evidence: "PR #7".into(),
                            owner_approval: owner_approval.clone(),
                            measured_by: None,
                            delivery: Some(ProvenDelivery {
                                pr_number: 7,
                                reviewed_sha: "aaa".into(),
                            }),
                            handed_to: None,
                        })
                        .collect(),
                    settled: false,
                    completed: None,
                },
            )
            .unwrap();
            outstanding_criteria(repo.path(), 7, &criteria, false)
        };
        assert_eq!(certify(None), ["AC-2", "AC-3"]);
        assert!(certify(Some(OwnerApproval {
            session_id: "pm".into(),
            message_id: "turn".into(),
            words: "ok".into(),
        }))
        .is_empty());
    }

    /// Issue 42, certified as met and reviewed, but without its proof.
    fn certify_unproven(project_root: &Path) -> IssueCertification {
        certify(project_root, 42);
        let mut unproven = load_certification(project_root, 42).unwrap().unwrap();
        unproven.criteria[0].delivery = None;
        save_certification(project_root, &unproven).unwrap();
        record_passed_review(
            project_root,
            42,
            PassedReview {
                pr_number: 7,
                reviewed_sha: "aaa".into(),
                criteria: vec![("AC-1".into(), "done".into())],
            },
        )
        .unwrap();
        unproven
    }

    /// The Project Manager may judge a criterion again while its CI is read.
    #[test]
    fn a_judgment_made_while_the_ci_is_read_stays() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        seed_open_issue(&client, 42, vec![]);
        for change in [
            |saved: &mut IssueCertification| saved.criteria[0].met = false,
            |saved: &mut IssueCertification| saved.settled = true,
        ] {
            let mut newer = certify_unproven(repo.path());
            change(&mut newer);
            prove_certified_at_merge(&client, repo.path(), 42, |_, _| {
                save_certification(repo.path(), &newer).unwrap();
                Ok(())
            })
            .unwrap();
            assert_eq!(load_certification(repo.path(), 42).unwrap(), Some(newer));
        }
        assert!(
            !client
                .call_log()
                .iter()
                .any(|call| call.starts_with("create_comment")),
            "nothing was proven"
        );
    }

    /// An attempt that stopped after its comment shows the proof once.
    #[test]
    fn a_proof_already_shown_is_not_posted_again() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        let unproven = certify_unproven(repo.path());
        seed_open_issue(&client, 42, vec![]);
        for _ in 0..2 {
            save_certification(repo.path(), &unproven).unwrap();
            prove_certified_at_merge(&client, repo.path(), 42, |_, _| Ok(())).unwrap();
            let saved = load_certification(repo.path(), 42).unwrap().unwrap();
            assert!(saved.criteria[0].delivery.is_some());
        }
        let FetchResult::Updated(issue) = client.fetch(IssueNumber(42), None).unwrap() else {
            panic!("snapshot")
        };
        assert_eq!(issue.comments.len(), 1);
    }

    /// A project in English got every one of these in Japanese.
    #[test]
    fn what_gwt_writes_on_an_issue_is_in_the_chosen_language() {
        use MergedIssueSettlementAction as Action;
        let unmet = vec!["AC-2".to_string()];
        let written = || {
            let criterion = |met: bool| -> CertifiedCriterion {
                serde_json::from_value(serde_json::json!({
                    "id": "AC-1", "text": "works", "met": met, "evidence": "seen",
                    "measured_by": "host", "handed_to": 9,
                }))
                .unwrap()
            };
            let mut all: Vec<_> = [
                Action::Close { delegated: false },
                Action::AwaitClose {
                    unmet: unmet.clone(),
                },
                Action::UnmetAcceptance {
                    unmet: unmet.clone(),
                },
                Action::UnmetAcceptance { unmet: vec![] },
                Action::ContinueWork {
                    unmet: unmet.clone(),
                },
                Action::AwaitMeasurement {
                    unmet: unmet.clone(),
                },
                Action::AwaitVerification {
                    unmet: unmet.clone(),
                },
            ]
            .iter()
            .map(|action| render_settlement_comment("main", 42, 7, Some("abc"), action).unwrap())
            .collect();
            let waits = Action::AwaitClose {
                unmet: unmet.clone(),
            };
            all.push(render_awaiting_certification_comment(
                42,
                7,
                Some("abc"),
                &waits,
            ).unwrap());
            all.push(render_certification_comment(&[
                criterion(true),
                criterion(false),
            ]).unwrap());
            for check in [Ok(vec!["M a.rs".to_string()]), Err("x".to_string())] {
                let stage = DeliveryCheck::AfterMerge;
                all.extend(render_issue_delivery_warning(42, stage, "main", check).unwrap());
            }
            all
        };
        let japanese = |text: &String| text.chars().any(|c| matches!(c, '\u{3000}'..='\u{9fff}'));
        let english = crate::narrative::tests::with_japanese(Some(false), written);
        assert_eq!(english.iter().find(|text| japanese(text)), None);
        assert!(
            english[0].contains("so gwt closes Issue #42"),
            "{}",
            english[0]
        );
        assert!(written().iter().all(japanese));
    }

    /// A close that stopped before it marked the certification used marks it
    /// when the settlement runs again; a close by anyone else does not.
    #[test]
    fn a_repeated_close_marks_the_certification_completed() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        let close = MergedIssueSettlementAction::Close { delegated: false };
        let announced = render_settlement_comment("develop", 42, 7, Some("abc"), &close).unwrap();
        for (comments, completed) in [(vec![], None), (vec![announced.as_str()], Some(true))] {
            certify(repo.path(), 42);
            seed_open_issue(&client, 42, comments);
            let FetchResult::Updated(mut issue) = client.fetch(IssueNumber(42), None).unwrap()
            else {
                panic!("snapshot")
            };
            issue.state = IssueState::Closed;
            client.seed(issue);
            let outcome = settle_merged_issue(
                &client,
                &repository(),
                repo.path(),
                42,
                7,
                Some("abc"),
                &close,
                || Ok(()),
            )
            .unwrap();
            assert!(outcome.already_closed);
            let saved = load_certification(repo.path(), 42).unwrap().unwrap();
            assert_eq!(saved.completed, completed);
        }
    }

    /// FR-017: certified before the merge, proven by it.
    #[test]
    fn a_criterion_certified_before_the_merge_closes_with_it() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        certify_unproven(repo.path());
        seed_open_issue(&client, 42, vec![]);
        let settle = |ci: Result<(), String>| {
            prove_certified_at_merge(&client, repo.path(), 42, |_, _| ci.clone()).unwrap();
            settle_merged_issue(
                &client,
                &repository(),
                repo.path(),
                42,
                7,
                Some("abc"),
                &MergedIssueSettlementAction::Close { delegated: false },
                || Ok(()),
            )
            .unwrap()
            .closed
        };
        assert!(!settle(Err("required CI did not pass".into())));
        assert!(settle(Ok(())));
        let FetchResult::Updated(issue) = client.fetch(IssueNumber(42), None).unwrap() else {
            panic!("snapshot")
        };
        assert!(issue
            .comments
            .iter()
            .any(|comment| comment.body.contains("PR #7（`aaa`）で合格")));
        let used = load_certification(repo.path(), 42).unwrap().unwrap();
        assert_eq!((used.settled, used.completed), (true, Some(true)));
    }

    /// FR-037: who finished the work, the merge and the certification used to
    /// be three comments, and the first two said less than the last.
    #[test]
    fn one_comment_tells_how_a_task_finished() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        let earlier = "a person's own words";
        seed_open_issue(&client, 42, vec![earlier]);
        let read = || match client.fetch(IssueNumber(42), None).unwrap() {
            FetchResult::Updated(issue) => issue,
            FetchResult::NotModified => panic!("snapshot"),
        };
        let mut session =
            gwt_agent::Session::new(repo.path(), "work/issue-42", gwt_agent::AgentId::Codex);
        session.linked_issue_number = Some(42);
        session.id = "one-session".into();
        let finished = |session: &gwt_agent::Session| {
            crate::session_launch::record_named_issue_activity(
                &client,
                session,
                crate::session_launch::NamedIssueActivity::Completed,
            )
            .unwrap()
        };
        let settle = |pr_number: u64| {
            settle_merged_issue(
                &client,
                &repository(),
                repo.path(),
                42,
                pr_number,
                Some("abc"),
                &MergedIssueSettlementAction::Close { delegated: false },
                || Ok(()),
            )
            .unwrap()
        };

        assert!(finished(&session));
        assert!(settle(7).commented);
        // A retried settlement finds that all of it is told.
        assert!(!settle(7).commented);
        assert!(!finished(&session));
        let issue = read();
        assert_eq!(issue.comments.len(), 2, "{:?}", issue.comments);
        let waiting = &issue.comments[1].body;
        // The release scripts know a delivery by the first line.
        assert_eq!(
            waiting.lines().next(),
            Some(settlement_marker(7, Some("abc")).as_str())
        );
        assert!(waiting.contains("PM の認定待ち"), "{waiting}");
        assert!(waiting.contains("Codexが対応を完了"));
        assert!(!waiting.contains("one-sess"));

        let certified = certify_unproven(repo.path());
        prove_certified_at_merge(&client, repo.path(), 42, |_, _| Ok(())).unwrap();
        let settled = settle(7);
        assert!(settled.commented && settled.closed);
        let issue = read();
        assert_eq!(issue.comments.len(), 2, "{:?}", issue.comments);
        assert_eq!(issue.comments[0].body, earlier);
        let told = &issue.comments[1].body;
        for part in [
            "PR #7（merge commit `abc`）が develop に merge されたため",
            &certified.criteria[0].evidence,
            "PR #7（`aaa`）で合格",
            "Codexが対応を完了",
        ] {
            assert!(told.contains(part), "{part} is missing in {told}");
        }
        assert!(!told.contains("PM の認定待ち"), "{told}");

        // Reopened, the next work gets a comment of its own.
        client
            .set_state(IssueNumber(42), IssueState::Open, None)
            .unwrap();
        session.id = "two-session".into();
        assert!(finished(&session));
        let issue = read();
        assert_eq!(issue.comments.len(), 3);
        assert_eq!(&issue.comments[1].body, told);
    }

    #[test]
    fn completing_a_saved_legacy_certification_cleans_the_republished_signature() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        seed_open_issue(&client, 42, vec![]);
        let read = || match client.fetch(IssueNumber(42), None).unwrap() {
            FetchResult::Updated(issue) => issue,
            FetchResult::NotModified => panic!("snapshot"),
        };
        let signature = r#"<!-- gwt-agent-work {"provider":"fixture-pm-host","session_id":"89abcdef-private-session","phase":"write","role":"pm"} -->
— PM (fixture-pm-host) · session 89abcdef"#;
        let saved: serde_json::Value = serde_json::json!({
            "comment_id": client.create_comment(
                IssueNumber(42), &format!("Certified criteria.\n\n{signature}\n"),
            ).unwrap().id.0,
            "certified": "Certified criteria.",
            "signature": signature,
        });
        let path = certification_path(repo.path(), 42).with_file_name("42.comment.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
        tell_completed(&client, repo.path(), &read()).unwrap();

        let issue = read();
        assert_eq!(issue.comments.len(), 1);
        let body = &issue.comments[0].body;
        assert!(body.contains("Certified criteria."));
        assert!(body.contains("— PM"));
        assert!(!body.contains("89abcdef"));
        assert!(!body.contains("fixture-pm-host"));
    }

    /// A comment that somebody edited is theirs: gwt writes a new one.
    #[test]
    fn an_edited_finish_comment_is_left_alone() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        seed_open_issue(&client, 42, vec![]);
        let read = || match client.fetch(IssueNumber(42), None).unwrap() {
            FetchResult::Updated(issue) => issue,
            FetchResult::NotModified => panic!("snapshot"),
        };
        let worked = |text: &str| FinishStep::Worked(text.to_string());
        finish_comment::tell(&client, repo.path(), &read(), worked("done")).unwrap();
        let edited = read().comments[0].clone();
        client.patch_comment(edited.id, "my note").unwrap();
        let criteria = certify_unproven(repo.path()).criteria;
        tell_certified(&client, repo.path(), &read(), &criteria, None).unwrap();
        let comments = read().comments;
        assert_eq!(comments.len(), 2);
        assert_eq!(comments[0].body, "my note");
        // The same judgments again say nothing new.
        tell_certified(&client, repo.path(), &read(), &criteria, None).unwrap();
        assert_eq!(read().comments.len(), 2);
    }

    /// A part of the work is told by itself, and so is the next part.
    #[test]
    fn each_delivery_of_a_task_that_goes_on_has_its_own_comment() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        seed_open_issue(&client, 42, vec![]);
        for (pr_number, next) in [(7, AfterMerge::GoesOn), (8, AfterMerge::Waits)] {
            let FetchResult::Updated(issue) = client.fetch(IssueNumber(42), None).unwrap() else {
                panic!("snapshot")
            };
            let step = FinishStep::Merged {
                delivery: FinishDelivery {
                    base: "develop".into(),
                    pr_number,
                    merge_sha: None,
                },
                text: format!("PR #{pr_number}"),
                next,
            };
            finish_comment::tell(&client, repo.path(), &issue, step).unwrap();
        }
        assert_eq!(client.comments(IssueNumber(42)).len(), 2);
    }

    fn seed_open_issue(client: &FakeIssueClient, number: u64, comments: Vec<&str>) {
        client.seed(IssueSnapshot {
            author_login: None,
            number: IssueNumber(number),
            title: format!("Issue {number}"),
            body: "## Acceptance Criteria\n- [x] AC-1: done\n".to_string(),
            labels: vec![],
            state: IssueState::Open,
            updated_at: UpdatedAt::new("2026-09-01T00:00:00Z"),
            comments: comments
                .into_iter()
                .enumerate()
                .map(|(index, body)| CommentSnapshot {
                    id: CommentId(index as u64 + 1),
                    body: body.to_string(),
                    updated_at: UpdatedAt::new("2026-09-01T00:00:00Z"),
                    origin: None,
                })
                .collect(),
        });
        client.seed_repository_issue(RepositoryIssue {
            repository: repository(),
            number: IssueNumber(number),
            title: format!("Issue {number}"),
            body: String::new(),
            labels: vec![],
            state: IssueState::Open,
            kind: RepositoryIssueKind::Plain,
            updated_at: UpdatedAt::new("2026-09-01T00:00:00Z"),
        });
    }

    #[test]
    fn settlement_comment_names_gwt_issues_once() {
        let body = render_settlement_comment(
            "trunk",
            42,
            7,
            Some("abc"),
            &MergedIssueSettlementAction::Close { delegated: false },
        ).unwrap();
        assert!(body.contains("trunk に merge されたため"), "{body}");
        let unknown = render_issue_delivery_warning(
            42,
            DeliveryCheck::BeforeSettlement,
            "trunk",
            Err("x".into()),
        ).unwrap();
        assert!(unknown.unwrap().contains("変更が trunk に配信済みか"));
        assert!(body.contains("gwt Issues が Issue #42 を close します"));
        assert_eq!(
            body.lines()
                .filter(|line| line.trim() == "— gwt Issues")
                .count(),
            1,
            "{body}"
        );
        assert!(body.contains("\"role\":\"issues\""));
        assert_eq!(
            crate::session_launch::stamp_github_body(
                &body,
                Some(&crate::session_launch::issues_github_writer())
            ).unwrap(),
            body
        );
    }

    #[test]
    fn close_settlement_comments_then_closes_with_readback() {
        // Issue #3917 AC-1: close + comment carrying merge SHA and PR number.
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        certify(repo.path(), 42);
        seed_open_issue(&client, 42, vec![]);
        // The same acceptance source as the scan, including comment-resident SPECs.
        let FetchResult::Updated(mut snapshot) = client.fetch(IssueNumber(42), None).unwrap()
        else {
            panic!("snapshot")
        };
        snapshot.body =
            "<!-- gwt-spec id=42 version=1 -->\n<!-- sections:\nspec=comment:1\n-->".to_string();
        snapshot.comments.push(CommentSnapshot {
            id: CommentId(1),
            body: "<!-- artifact:spec BEGIN -->\n## Acceptance Criteria\n- [x] AC-1: done\n<!-- artifact:spec END -->".to_string(),
            updated_at: UpdatedAt::new("2026-09-01T00:00:00Z"), origin: None,
        });
        client.seed(snapshot);
        let outcome = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::Close { delegated: false },
            || Ok(()),
        )
        .expect("settled");
        assert_eq!(
            outcome,
            MergedIssueSettlementOutcome {
                commented: true,
                closed: true,
                already_closed: false,
                rechecked_acceptance: None,
            }
        );
        let comments = client.comments(IssueNumber(42));
        assert_eq!(comments.len(), 2);
        let body = &comments[1].body;
        assert!(
            body.contains(&settlement_marker(7, Some("abc123"))),
            "{body}"
        );
        assert!(body.contains("PR #7") && body.contains("abc123"), "{body}");
        assert!(
            client
                .owner_mutation_call_log()
                .iter()
                .any(|call| format!("{call:?}").contains("CloseIssue")),
            "the close went through the verified owner mutation"
        );
    }

    /// Issue #8528: one merge delivered two bundled Issues. The merge alone
    /// completes neither; only the one the PM certified closes.
    #[test]
    fn a_bundled_merge_closes_only_the_certified_issue() {
        let home = tempfile::tempdir().unwrap();
        let _home = gwt_core::test_support::ScopedGwtHome::set(home.path());
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        seed_open_issue(&client, 42, vec![]);
        seed_open_issue(&client, 43, vec![]);
        let settle = |number| {
            settle_merged_issue(
                &client,
                &repository(),
                repo.path(),
                number,
                7,
                Some("abc123"),
                &MergedIssueSettlementAction::Close { delegated: false },
                || Ok(()),
            )
            .expect("settled")
        };

        assert!(
            !settle(42).closed,
            "a merge is an observation, not a completion"
        );
        assert_eq!(client.owner_mutation_count(), 0);

        certify(repo.path(), 42);
        assert!(settle(42).closed);
        let bundled = settle(43);
        assert!(!bundled.closed);
        assert_eq!(
            bundled.rechecked_acceptance.map(|(action, _)| action),
            Some(MergedIssueSettlementAction::AwaitClose {
                unmet: vec!["AC-1".into()]
            })
        );
        assert_eq!(client.owner_mutation_count(), 1, "only #42 was closed");
        assert!(client
            .comments(IssueNumber(43))
            .iter()
            .any(|comment| comment.body.contains("issue.settle")));

        // A used certification does not complete the Issue again.
        seed_open_issue(&client, 42, vec![]);
        assert!(!settle(42).closed);
        // A criterion edited after its certification needs a new judgment.
        certify(repo.path(), 43);
        let FetchResult::Updated(mut snapshot) = client.fetch(IssueNumber(43), None).unwrap()
        else {
            panic!("snapshot")
        };
        snapshot.body = snapshot.body.replace("done", "done and measured");
        client.seed(snapshot);
        assert!(!settle(43).closed);
    }

    #[test]
    fn retry_skips_the_comment_when_its_marker_already_landed() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        certify(repo.path(), 42);
        let marker = settlement_marker(7, Some("abc123"));
        seed_open_issue(&client, 42, vec![&format!("{marker}\n\nearlier attempt")]);
        let outcome = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::Close { delegated: true },
            || Ok(()),
        )
        .expect("settled");
        assert!(!outcome.commented, "marker present: no duplicate comment");
        assert!(outcome.closed);
        assert_eq!(client.comments(IssueNumber(42)).len(), 1);
    }

    #[test]
    fn issue_6994_measurement_wait_rechecks_the_live_criterion_text() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        seed_open_issue(&client, 42, vec![]);
        let FetchResult::Updated(mut snapshot) = client.fetch(IssueNumber(42), None).unwrap()
        else {
            panic!("snapshot")
        };
        snapshot.body = "## Acceptance Criteria\n- [ ] AC-1: implementation remains\n".into();
        client.seed(snapshot);
        let outcome = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::AwaitMeasurement {
                unmet: vec!["AC-1".into()],
            },
            || Ok(()),
        )
        .unwrap();
        assert_eq!(
            outcome
                .rechecked_acceptance
                .as_ref()
                .map(|(action, _)| action),
            Some(&MergedIssueSettlementAction::ContinueWork {
                unmet: vec!["AC-1".into()]
            })
        );
        assert!(!outcome.closed);
        assert!(client
            .comments(IssueNumber(42))
            .iter()
            .any(|comment| comment.body.contains("fresh launch")));
    }

    #[test]
    fn issue_7536_live_external_verification_reclassifies_a_pending_continuation() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        seed_open_issue(&client, 42, vec![]);
        let FetchResult::Updated(mut snapshot) = client.fetch(IssueNumber(42), None).unwrap()
        else {
            panic!("snapshot")
        };
        snapshot.body =
            "## Acceptance Criteria\n- [ ] AC-1: PM checks released main [main-verification]\n"
                .into();
        client.seed(snapshot);
        let outcome = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::ContinueWork {
                unmet: vec!["AC-1".into()],
            },
            || Ok(()),
        )
        .unwrap();
        assert!(!outcome.closed);
        assert_eq!(
            serde_json::to_value(outcome.rechecked_acceptance.unwrap().0).unwrap()["kind"],
            "await_verification"
        );
        assert!(client
            .comments(IssueNumber(42))
            .iter()
            .any(|comment| comment.body.contains("awaiting_verification")));
    }

    #[test]
    fn issue_6994_live_measurement_reclassifies_pending_continuation_and_close() {
        for action in [
            MergedIssueSettlementAction::UnmetAcceptance {
                unmet: vec!["AC-1".into()],
            },
            MergedIssueSettlementAction::ContinueWork {
                unmet: vec!["AC-1".into()],
            },
            MergedIssueSettlementAction::Close { delegated: false },
        ] {
            let client = FakeIssueClient::new();
            let repo = delivery_repo();
            seed_open_issue(&client, 42, vec![]);
            let FetchResult::Updated(mut snapshot) = client.fetch(IssueNumber(42), None).unwrap()
            else {
                panic!("snapshot")
            };
            snapshot.body =
                "## Acceptance Criteria\n- [ ] AC-1: observe results (measurement)\n".into();
            client.seed(snapshot);
            let outcome = settle_merged_issue(
                &client,
                &repository(),
                repo.path(),
                42,
                7,
                Some("abc123"),
                &action,
                || Ok(()),
            )
            .unwrap();
            assert!(!outcome.closed);
            let (effective, source) = outcome.rechecked_acceptance.expect("live classification");
            assert_eq!(
                effective,
                MergedIssueSettlementAction::AwaitMeasurement {
                    unmet: vec!["AC-1".into()]
                }
            );
            assert!(source.contains("observe results (measurement)"));
            assert!(
                client
                    .comments(IssueNumber(42))
                    .iter()
                    .any(|comment| { comment.body.contains("awaiting_measurement") }),
                "{action:?}"
            );
        }
    }

    #[test]
    fn close_rechecks_unchecked_acceptance_even_with_a_previous_marker() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        certify(repo.path(), 42);
        let marker = settlement_marker(7, Some("abc123"));
        seed_open_issue(&client, 42, vec![&marker]);
        let FetchResult::Updated(mut snapshot) = client.fetch(IssueNumber(42), None).unwrap()
        else {
            panic!("snapshot")
        };
        snapshot.body = "## Acceptance Criteria\n- [ ] AC-1: remaining\n".to_string();
        client.seed(snapshot);
        let outcome = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::Close { delegated: true },
            || Ok(()),
        )
        .expect("unchecked acceptance is handed off");
        assert!(!outcome.closed);
        assert_eq!(
            outcome
                .rechecked_acceptance
                .as_ref()
                .map(|(action, _)| action),
            Some(&MergedIssueSettlementAction::UnmetAcceptance {
                unmet: vec!["AC-1".into()]
            })
        );
        assert_eq!(client.owner_mutation_count(), 0);
        assert!(client.comments(IssueNumber(42)).iter().any(|comment| {
            comment.body.contains("needs_human") && comment.body.contains("AC-1")
        }));
        // A stale close cannot trust checked summary ACs when the routed SPEC
        // no longer parses (the candidate scanner also fails this closed).
        let client = FakeIssueClient::new();
        seed_open_issue(&client, 42, vec![]);
        let FetchResult::Updated(mut snapshot) = client.fetch(IssueNumber(42), None).unwrap()
        else {
            panic!("snapshot")
        };
        snapshot.body = format!(
            "<!-- gwt-spec id=42 version=1 -->\n<!-- sections:\nspec=comment:99\n-->\n{}",
            snapshot.body
        );
        client.seed(snapshot);
        let unreadable = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::Close { delegated: false },
            || Ok(()),
        );
        let unreadable_mutations = client.owner_mutation_count();

        seed_open_issue(&client, 42, vec![]);
        let already_revoked = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::Close { delegated: false },
            || {
                Err(OwnerMutationError::PreSubmit(
                    gwt_github::ApiError::Unexpected("close authority revoked".to_string()),
                ))
            },
        );
        assert!(matches!(
            already_revoked,
            Err(OwnerMutationError::PreSubmit(_))
        ));
        assert!(client.comments(IssueNumber(42)).is_empty());

        // A review may fail after the executor read the checked checklist.
        // The guard must run after all readback/comments and before the close.
        let client = FakeIssueClient::new();
        seed_open_issue(&client, 42, vec![]);
        let mut guard_calls = 0;
        let revoked = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::Close { delegated: false },
            || {
                guard_calls += 1;
                if guard_calls == 1 {
                    return Ok(());
                }
                assert!(!client.comments(IssueNumber(42)).is_empty());
                Err(OwnerMutationError::PreSubmit(
                    gwt_github::ApiError::Unexpected(
                        "failed independent acceptance review".to_string(),
                    ),
                ))
            },
        );
        assert_eq!(guard_calls, 2);
        assert_eq!(
            (
                matches!(unreadable, Err(OwnerMutationError::PreSubmit(_))),
                matches!(revoked, Err(OwnerMutationError::PreSubmit(_))),
            ),
            (true, true),
            "unreadable SPEC and revoked review must both refuse the close"
        );
        assert_eq!(unreadable_mutations, 0);
        assert_eq!(client.owner_mutation_count(), 0);
        assert!(matches!(
            client.fetch(IssueNumber(42), None).unwrap(),
            FetchResult::Updated(snapshot) if snapshot.state == IssueState::Open
        ));
    }

    #[test]
    fn unmet_and_await_settlements_only_comment() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        seed_open_issue(&client, 42, vec![]);
        seed_open_issue(&client, 43, vec![]);
        let unmet = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            None,
            &MergedIssueSettlementAction::UnmetAcceptance {
                unmet: vec!["AC-2".to_string()],
            },
            || Ok(()),
        )
        .expect("commented");
        assert_eq!(
            unmet,
            MergedIssueSettlementOutcome {
                commented: true,
                closed: false,
                already_closed: false,
                rechecked_acceptance: None,
            }
        );
        let body = &client.comments(IssueNumber(42))[0].body;
        assert!(
            body.contains("merge 済み・未達 AC あり") && body.contains("AC-2"),
            "{body}"
        );
        assert!(body.contains("sha=unknown"), "{body}");

        let awaiting = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            43,
            8,
            Some("def456"),
            &MergedIssueSettlementAction::AwaitClose { unmet: vec![] },
            || Ok(()),
        )
        .expect("commented");
        assert!(awaiting.commented && !awaiting.closed);
        let body = &client.comments(IssueNumber(43))[0].body;
        assert!(body.contains("merge 済み・close 待ち"), "{body}");
        assert!(
            client.owner_mutation_count() == 0,
            "no close mutation for comment-only settlements"
        );
    }

    #[test]
    fn already_closed_issue_is_reported_without_mutation() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        client.seed(IssueSnapshot {
            author_login: None,
            number: IssueNumber(42),
            title: "closed".to_string(),
            body: String::new(),
            labels: vec![],
            state: IssueState::Closed,
            updated_at: UpdatedAt::new("2026-09-01T00:00:00Z"),
            comments: vec![],
        });
        let outcome = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::Close { delegated: false },
            || Ok(()),
        )
        .expect("no-op");
        assert_eq!(
            outcome,
            MergedIssueSettlementOutcome {
                commented: false,
                closed: false,
                already_closed: true,
                rechecked_acceptance: None,
            }
        );
        assert!(client.comments(IssueNumber(42)).is_empty());
        assert_eq!(client.owner_mutation_count(), 0);
    }

    #[test]
    fn fetch_failure_is_pre_submit() {
        let client = FakeIssueClient::new();
        let repo = delivery_repo();
        let error = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            404,
            7,
            None,
            &MergedIssueSettlementAction::Close { delegated: false },
            || Ok(()),
        )
        .expect_err("missing issue");
        assert!(
            matches!(error, OwnerMutationError::PreSubmit(_)),
            "{error:?}"
        );
    }
    fn git(repo: &std::path::Path, args: &[&str]) -> String {
        let output = gwt_core::process::run_git_logged(args, Some(repo)).expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("utf8")
            .trim()
            .to_string()
    }

    fn delivery_repo() -> tempfile::TempDir {
        let repo = tempfile::tempdir().expect("repo");
        let path = repo.path();
        git(path, &["init", "-b", "develop"]);
        git(path, &["config", "user.name", "Test"]);
        git(path, &["config", "user.email", "test@example.com"]);
        git(path, &["commit", "--allow-empty", "-m", "base"]);
        git(path, &["clone", "--bare", ".", "origin.git"]);
        git(path, &["remote", "add", "origin", "origin.git"]);
        repo
    }

    fn push_unlanded_commit(repo: &std::path::Path, file: &str) -> String {
        let base = git(repo, &["rev-parse", "HEAD"]);
        let path = repo.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "unlanded").unwrap();
        git(repo, &["add", file]);
        git(repo, &["commit", "-m", "unlanded"]);
        let head = git(repo, &["rev-parse", "HEAD"]);
        git(repo, &["push", "origin", "HEAD:refs/heads/work/issue-42"]);
        git(repo, &["update-ref", "refs/heads/develop", &base]);
        // A close must refresh tracking refs, not treat their absence as delivery.
        git(
            repo,
            &["update-ref", "-d", "refs/remotes/origin/work/issue-42"],
        );
        head
    }

    #[test]
    fn close_rechecks_source_delivery_even_after_its_settlement_comment() {
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        certify(repo.path(), 42);
        let head = push_unlanded_commit(repo.path(), "source.rs");
        let client = FakeIssueClient::new();
        let marker = settlement_marker(7, Some("abc123"));
        seed_open_issue(&client, 42, vec![&marker]);
        let outcome = settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::Close { delegated: false },
            || Ok(()),
        )
        .expect("warned then closed");
        assert!(outcome.closed);
        let comments = client.comments(IssueNumber(42));
        assert_eq!(
            comments.len(),
            2,
            "existing settlement must not suppress the warning"
        );
        assert!(comments[1]
            .body
            .contains("gwt-issue-close-delivery-warning"));
        assert!(comments[1].body.contains("work/issue-42"));
        assert!(comments[1].body.contains(&head));

        // The same source also needs a warning when only an unpushed local
        // owner ref remains; a remote-only check would lose this work.
        git(
            repo.path(),
            &[
                "--git-dir=origin.git",
                "update-ref",
                "-d",
                "refs/heads/work/issue-42",
            ],
        );
        git(
            repo.path(),
            &["update-ref", "refs/heads/work/issue-42", &head],
        );
        let warning = issue_delivery_warning(repo.path(), 42, DeliveryCheck::BeforeClose)
            .unwrap()
            .expect("local source warning");
        assert!(warning.contains("`refs/heads/work/issue-42`"));
        assert!(!warning.contains("refs/remotes/origin/work/issue-42"));
    }

    #[test]
    fn unmet_settlement_warns_once_about_an_unlanded_local_commit() {
        // Issue #4615 AC-4: #4614 merged with unmet AC while its fix commit
        // existed only on the local owner branch. Every merge settlement, not
        // only a close, must surface that the commit can be stranded.
        let repo = delivery_repo();
        let head = push_unlanded_commit(repo.path(), "source.rs");
        git(
            repo.path(),
            &[
                "--git-dir=origin.git",
                "update-ref",
                "-d",
                "refs/heads/work/issue-42",
            ],
        );
        git(
            repo.path(),
            &["update-ref", "refs/heads/work/issue-42", &head],
        );
        let client = FakeIssueClient::new();
        seed_open_issue(&client, 42, vec![]);
        let action = MergedIssueSettlementAction::UnmetAcceptance {
            unmet: vec!["AC-1".to_string()],
        };
        let settle = || {
            settle_merged_issue(
                &client,
                &repository(),
                repo.path(),
                42,
                7,
                Some("abc123"),
                &action,
                || Ok(()),
            )
            .expect("settled")
        };
        settle();
        let comments = client.comments(IssueNumber(42));
        assert_eq!(comments.len(), 2, "warning + settlement comment");
        assert!(
            comments[0].body.contains("merge 後検査"),
            "{}",
            comments[0].body
        );
        assert!(comments[0].body.contains("`refs/heads/work/issue-42`"));
        assert!(comments[0].body.contains(&head));

        // A retry after the settlement landed must not repeat the warning.
        settle();
        assert_eq!(client.comments(IssueNumber(42)).len(), 2);
    }

    #[test]
    fn close_ignores_bookkeeping_but_warns_when_remote_coverage_is_unknown() {
        let repo = delivery_repo();
        push_unlanded_commit(repo.path(), ".gwt/state");
        assert!(issue_delivery_warning(repo.path(), 42, DeliveryCheck::BeforeClose).unwrap().is_none());
        git(
            repo.path(),
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/develop:refs/remotes/origin/develop",
            ],
        );
        assert!(issue_delivery_warning(repo.path(), 42, DeliveryCheck::BeforeClose).unwrap().is_some());
    }

    #[test]
    fn close_is_not_submitted_when_delivery_warning_cannot_be_saved() {
        let repo = delivery_repo();
        let _home = gwt_core::test_support::ScopedGwtHome::set(repo.path().join("home"));
        certify(repo.path(), 42);
        push_unlanded_commit(repo.path(), "source.rs");
        let client = FakeIssueClient::new();
        let marker = settlement_marker(7, Some("abc123"));
        seed_open_issue(&client, 42, vec![&marker]);
        client.fail_create_comment_after(0);
        assert!(settle_merged_issue(
            &client,
            &repository(),
            repo.path(),
            42,
            7,
            Some("abc123"),
            &MergedIssueSettlementAction::Close { delegated: false },
            || Ok(()),
        )
        .is_err());
        assert_eq!(client.owner_mutation_count(), 0);
    }
}
