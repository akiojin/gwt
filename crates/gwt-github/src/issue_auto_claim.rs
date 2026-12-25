//! Machine-readable GitHub Issue comment claims for the auto-improve monitor.

use serde::{Deserialize, Serialize};

use crate::{
    client::{OwnerMutationError, OwnerMutationResult},
    ApiError, CommentId, CommentSnapshot, FetchResult, IssueClient, IssueNumber,
};

const CLAIM_BEGIN: &str = "<!-- gwt-auto-improve-claim v1 -->";
const CLAIM_END: &str = "<!-- /gwt-auto-improve-claim -->";
pub const QUEUED_LABEL: &str = "gwt-queued";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimStatus {
    Queued,
    Active,
    Released,
    Completed,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimComment {
    pub comment_id: Option<CommentId>,
    pub claim_id: String,
    pub owner: String,
    pub issue_number: u64,
    pub status: ClaimStatus,
    pub heartbeat_at: String,
    pub expires_at: String,
    pub launched_work_id: Option<String>,
}

/// How far the holder of a claim is, for the other people on the project. It
/// says nothing about who may work: the claim alone decides that.
///
/// The Issue is as public as its repository, so this holds no words an agent
/// wrote, no path and no error text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClaimWork {
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<u64>,
}

const MAX_WORK_NAME_CHARS: usize = 200;

impl ClaimWork {
    /// Only plain names come through, so a comment cannot carry a sentence to
    /// the agent that reads the result.
    fn plain(self) -> Option<Self> {
        let name = |text: String| {
            let plain = !text.is_empty()
                && text.chars().count() <= MAX_WORK_NAME_CHARS
                && text
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '#' | '+'));
            plain.then_some(text)
        };
        Some(Self {
            state: name(self.state)?,
            tool: self.tool.and_then(name),
            branch: self.branch.and_then(name),
            pull_request: self.pull_request,
        })
    }
}

/// A live claim with what its comment says of the person and the work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedWork {
    pub claim: ClaimComment,
    /// The account GitHub names as the author of the comment.
    pub login: Option<String>,
    pub work: Option<ClaimWork>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ClaimParseError {
    #[error("claim marker not found")]
    MissingMarker,
    #[error("claim payload is invalid: {0}")]
    InvalidPayload(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ClaimPayload {
    claim_id: String,
    owner: String,
    issue_number: u64,
    status: ClaimStatus,
    heartbeat_at: String,
    expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launched_work_id: Option<String>,
    /// Kept apart from the claim: a shape this version cannot read must never
    /// hide the claim itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    work: Option<serde_json::Value>,
}

impl From<&ClaimComment> for ClaimPayload {
    fn from(value: &ClaimComment) -> Self {
        Self {
            claim_id: value.claim_id.clone(),
            owner: value.owner.clone(),
            issue_number: value.issue_number,
            status: value.status.clone(),
            heartbeat_at: value.heartbeat_at.clone(),
            expires_at: value.expires_at.clone(),
            launched_work_id: value.launched_work_id.clone(),
            work: None,
        }
    }
}

impl ClaimPayload {
    fn into_claim(self, comment_id: Option<CommentId>) -> ClaimComment {
        ClaimComment {
            comment_id,
            claim_id: self.claim_id,
            owner: self.owner,
            issue_number: self.issue_number,
            status: self.status,
            heartbeat_at: self.heartbeat_at,
            expires_at: self.expires_at,
            launched_work_id: self.launched_work_id,
        }
    }
}

pub fn render_claim_comment(claim: &ClaimComment) -> String {
    render_claim_work_comment(claim, None)
}

fn render_claim_work_comment(claim: &ClaimComment, work: Option<&ClaimWork>) -> String {
    let mut payload = ClaimPayload::from(claim);
    payload.work = work
        .cloned()
        .and_then(ClaimWork::plain)
        .and_then(|work| serde_json::to_value(work).ok());
    let payload = serde_json::to_string_pretty(&payload).expect("claim payload serializes");
    format!("{CLAIM_BEGIN}\n```json\n{payload}\n```\n{CLAIM_END}\n\nManaged by gwt Issues.")
}

pub fn parse_claim_comment(
    comment_id: Option<CommentId>,
    body: &str,
) -> Result<ClaimComment, ClaimParseError> {
    parse_claim_payload(body).map(|payload| payload.into_claim(comment_id))
}

fn parse_claim_payload(body: &str) -> Result<ClaimPayload, ClaimParseError> {
    let Some(start) = body.find(CLAIM_BEGIN) else {
        return Err(ClaimParseError::MissingMarker);
    };
    let after_begin = &body[start + CLAIM_BEGIN.len()..];
    let Some(end) = after_begin.find(CLAIM_END) else {
        return Err(ClaimParseError::MissingMarker);
    };
    let mut payload = after_begin[..end].trim();
    if let Some(stripped) = payload.strip_prefix("```json") {
        payload = stripped.trim();
    }
    if let Some(stripped) = payload.strip_suffix("```") {
        payload = stripped.trim();
    }
    serde_json::from_str::<ClaimPayload>(payload)
        .map_err(|err| ClaimParseError::InvalidPayload(err.to_string()))
}

pub fn claim_is_active(claim: &ClaimComment, now: &str) -> bool {
    claim.status == ClaimStatus::Active && claim.expires_at.as_str() > now
}

pub fn claim_is_queued(claim: &ClaimComment, now: &str) -> bool {
    claim.status == ClaimStatus::Queued && claim.expires_at.as_str() > now
}

pub fn select_winning_claim<'a>(claims: &'a [ClaimComment], now: &str) -> Option<&'a ClaimComment> {
    claims
        .iter()
        .filter(|claim| claim_is_active(claim, now))
        .min_by(|left, right| {
            left.heartbeat_at
                .cmp(&right.heartbeat_at)
                .then_with(|| left.claim_id.cmp(&right.claim_id))
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimAcquireOutcome {
    Acquired(ClaimComment),
    Blocked(ClaimComment),
    Lost {
        own_claim: ClaimComment,
        winning_claim: ClaimComment,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimReleaseOutcome {
    Released(ClaimComment),
    AlreadyReleased(Option<ClaimComment>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimRenewOutcome {
    Renewed {
        claim: ClaimComment,
        conflicting_claims: Vec<ClaimComment>,
    },
    NotRenewed {
        reason: String,
        conflicting_claims: Vec<ClaimComment>,
    },
}

/// The claims among `comments` written by an account that may decide what gwt
/// does here. A comment read before gwt kept its author still counts.
pub fn extract_claim_comments(comments: &[CommentSnapshot]) -> Vec<ClaimComment> {
    comments
        .iter()
        .filter(|comment| author_may_claim(comment))
        .filter_map(|comment| parse_claim_comment(Some(comment.id), &comment.body).ok())
        .collect()
}

fn author_may_claim(comment: &CommentSnapshot) -> bool {
    comment
        .origin
        .as_ref()
        .is_none_or(crate::client::CommentOrigin::may_claim)
}

/// The live claim that wins on an Issue, with the person and their progress.
pub fn claimed_work(comments: &[CommentSnapshot], now: &str) -> Option<ClaimedWork> {
    let claim = select_winning_claim(&extract_claim_comments(comments), now)?.clone();
    let comment = comments
        .iter()
        .find(|comment| Some(comment.id) == claim.comment_id)?;
    Some(ClaimedWork {
        login: comment
            .origin
            .as_ref()
            .and_then(|origin| origin.author_login.clone()),
        work: parse_claim_payload(&comment.body)
            .ok()
            .and_then(|payload| payload.work)
            .and_then(|work| serde_json::from_value::<ClaimWork>(work).ok())
            .and_then(ClaimWork::plain),
        claim,
    })
}

pub fn acquire_claim<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    claim: ClaimComment,
    now: &str,
) -> Result<ClaimAcquireOutcome, ApiError> {
    if claim.issue_number != issue_number.0 {
        return Err(ApiError::Unexpected(format!(
            "claim targets issue #{} but was submitted for {issue_number}",
            claim.issue_number
        )));
    }
    let claims = fetch_claims(client, issue_number, Some((&claim.claim_id, &claim.owner)))?;
    if !matches!(
        classify_claim_resolution(&claims, &claim, issue_number, now),
        ClaimResolution::NoWinner
    ) {
        return resolve_claim_snapshot(client, issue_number, &claims, &claim, now);
    }
    if let Some(existing) = claims
        .iter()
        .find(|existing| claim_identity_matches(existing, &claim, issue_number))
    {
        let mut refreshed = claim;
        refreshed.comment_id = existing.comment_id;
        refreshed.status = ClaimStatus::Active;
        if let Some(comment_id) = existing.comment_id {
            client.patch_comment(comment_id, &render_claim_comment(&refreshed))?;
        }
        return resolve_claim_after_submission(client, issue_number, refreshed, now);
    }

    let created = client.create_comment(issue_number, &render_claim_comment(&claim))?;
    let mut own_claim = claim;
    own_claim.comment_id = Some(created.id);

    resolve_claim_after_submission(client, issue_number, own_claim, now)
}

/// Acquire a stable logical claim while preserving whether a mutation was
/// definitely not submitted or may have reached GitHub. An unknown outcome is
/// intentionally left to the durable executor for authoritative replay.
pub fn acquire_claim_mutation<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    claim: ClaimComment,
    now: &str,
) -> OwnerMutationResult<ClaimAcquireOutcome> {
    if claim.issue_number != issue_number.0 {
        return Err(OwnerMutationError::PreSubmit(ApiError::Unexpected(
            format!(
                "claim targets issue #{} but was submitted for {issue_number}",
                claim.issue_number
            ),
        )));
    }
    let claims = fetch_claims(client, issue_number, Some((&claim.claim_id, &claim.owner)))
        .map_err(OwnerMutationError::PreSubmit)?;
    if !matches!(
        classify_claim_resolution(&claims, &claim, issue_number, now),
        ClaimResolution::NoWinner
    ) {
        return resolve_claim_snapshot_mutation(client, issue_number, &claims, &claim, now, false);
    }
    if let Some(existing) = claims
        .iter()
        .find(|existing| claim_identity_matches(existing, &claim, issue_number))
    {
        let mut refreshed = claim;
        refreshed.comment_id = existing.comment_id;
        refreshed.status = ClaimStatus::Active;
        if let Some(comment_id) = existing.comment_id {
            client.patch_comment_mutation(comment_id, &render_claim_comment(&refreshed))?;
        }
        return resolve_claim_after_mutation(client, issue_number, refreshed, now);
    }

    let created = client.create_comment_mutation(issue_number, &render_claim_comment(&claim))?;
    let mut own_claim = claim;
    own_claim.comment_id = Some(created.id);
    resolve_claim_after_mutation(client, issue_number, own_claim, now)
}

/// The live claim another owner holds on any of `issues`, read without
/// writing. A bundle starts only when none of its members has one.
pub fn foreign_claim_on<C: IssueClient + ?Sized>(
    client: &C,
    issues: &[u64],
    owner: &str,
    now: &str,
) -> OwnerMutationResult<Option<ClaimComment>> {
    for &issue in issues {
        let claims = fetch_claims(client, IssueNumber(issue), None)
            .map_err(OwnerMutationError::PreSubmit)?;
        if let Some(claim) = select_winning_claim(&claims, now)
            .filter(|claim| !same_queue_owner(&claim.owner, owner))
        {
            return Ok(Some(claim.clone()));
        }
    }
    Ok(None)
}

/// [`acquire_claim_mutation`] for an Issue that starts together with `bundle`:
/// a foreign claim on any member blocks the claim before it is written.
pub fn acquire_bundle_claim_mutation<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    claim: ClaimComment,
    bundle: &[u64],
    now: &str,
) -> OwnerMutationResult<ClaimAcquireOutcome> {
    match foreign_claim_on(client, bundle, &claim.owner, now)? {
        Some(foreign) => Ok(ClaimAcquireOutcome::Blocked(foreign)),
        None => acquire_claim_mutation(client, issue_number, claim, now),
    }
}

/// Reconcile an earlier acquisition using only readback. A missing or losing
/// exact claim remains unknown; observing it never refreshes or terminalizes it.
pub fn observe_claim_acquisition<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    requested: &ClaimComment,
    now: &str,
) -> OwnerMutationResult<ClaimAcquireOutcome> {
    let claims = fetch_claims(
        client,
        issue_number,
        Some((&requested.claim_id, &requested.owner)),
    )
    .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
    match classify_claim_resolution(&claims, requested, issue_number, now) {
        ClaimResolution::Acquired(claim) => Ok(ClaimAcquireOutcome::Acquired(claim)),
        ClaimResolution::Blocked(claim) => Ok(ClaimAcquireOutcome::Blocked(claim)),
        ClaimResolution::Lost(_) | ClaimResolution::NoWinner => {
            Err(OwnerMutationError::RemoteOutcomeUnknown(
                ApiError::Unexpected("claim acquisition is not confirmed by readback".into()),
            ))
        }
    }
}

/// Renew an existing Active claim after the caller proves its execution is live.
/// Expired Active claims remain eligible, but terminal claims are never revived
/// and a foreign active claim prevents renewal without choosing a winner.
pub fn renew_claim_mutation<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    claim_id: &str,
    owner: &str,
    now: &str,
    expires_at: &str,
) -> OwnerMutationResult<ClaimRenewOutcome> {
    renew_claim_with_work_mutation(client, issue_number, claim_id, owner, now, expires_at, None)
}

/// [`renew_claim_mutation`] that also says how far the work is, in the write
/// the renewal makes anyway.
pub fn renew_claim_with_work_mutation<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    claim_id: &str,
    owner: &str,
    now: &str,
    expires_at: &str,
    work: Option<&ClaimWork>,
) -> OwnerMutationResult<ClaimRenewOutcome> {
    if owner.trim().is_empty() {
        return Err(OwnerMutationError::PreSubmit(ApiError::Unexpected(
            "renew claim owner identity is missing".to_string(),
        )));
    }
    let matches_identity = |claim: &ClaimComment| {
        claim.issue_number == issue_number.0 && claim.claim_id == claim_id && claim.owner == owner
    };
    let conflicts = |claims: &[ClaimComment]| {
        claims
            .iter()
            .filter(|claim| claim_is_active(claim, now) && !matches_identity(claim))
            .cloned()
            .collect::<Vec<_>>()
    };
    let claims = fetch_claims(client, issue_number, Some((claim_id, owner)))
        .map_err(OwnerMutationError::PreSubmit)?;
    let conflicting_claims = conflicts(&claims);
    let Some(existing) = claims
        .iter()
        .find(|claim| matches_identity(claim) && claim.status == ClaimStatus::Active)
    else {
        return Ok(ClaimRenewOutcome::NotRenewed {
            reason: "the exact claim is missing or no longer Active".to_string(),
            conflicting_claims,
        });
    };
    if !conflicting_claims.is_empty() {
        return Ok(ClaimRenewOutcome::NotRenewed {
            reason: "another active claim exists; renewal requires collision resolution"
                .to_string(),
            conflicting_claims,
        });
    }
    if existing.heartbeat_at.as_str() >= now && existing.expires_at.as_str() >= expires_at {
        return Ok(ClaimRenewOutcome::Renewed {
            claim: existing.clone(),
            conflicting_claims,
        });
    }
    let comment_id = existing.comment_id.ok_or_else(|| {
        OwnerMutationError::PreSubmit(ApiError::Unexpected(
            "the exact renewal claim has no comment id".to_string(),
        ))
    })?;
    let mut renewed = existing.clone();
    if renewed.heartbeat_at.as_str() < now {
        renewed.heartbeat_at = now.to_string();
    }
    if renewed.expires_at.as_str() < expires_at {
        renewed.expires_at = expires_at.to_string();
    }
    client.patch_comment_mutation(comment_id, &render_claim_work_comment(&renewed, work))?;
    let readback = fetch_claims(client, issue_number, Some((claim_id, owner)))
        .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
    let observed = readback
        .iter()
        .find(|claim| {
            claim.comment_id == Some(comment_id)
                && matches_identity(claim)
                && claim.status == ClaimStatus::Active
                && claim.heartbeat_at >= renewed.heartbeat_at
                && claim.expires_at >= renewed.expires_at
        })
        .ok_or_else(|| {
            OwnerMutationError::RemoteOutcomeUnknown(ApiError::Unexpected(
                "renewal readback does not contain the updated exact Active claim".to_string(),
            ))
        })?;
    Ok(ClaimRenewOutcome::Renewed {
        claim: observed.clone(),
        conflicting_claims: conflicts(&readback),
    })
}

fn resolve_claim_after_mutation<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    own_claim: ClaimComment,
    now: &str,
) -> OwnerMutationResult<ClaimAcquireOutcome> {
    let claims = fetch_claims(
        client,
        issue_number,
        Some((&own_claim.claim_id, &own_claim.owner)),
    )
    .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
    ensure_submitted_claim_read_back(&claims, &own_claim, issue_number)
        .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
    resolve_claim_snapshot_mutation(client, issue_number, &claims, &own_claim, now, true)
}

fn resolve_claim_after_submission<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    own_claim: ClaimComment,
    now: &str,
) -> Result<ClaimAcquireOutcome, ApiError> {
    let claims = fetch_claims(
        client,
        issue_number,
        Some((&own_claim.claim_id, &own_claim.owner)),
    )?;
    ensure_submitted_claim_read_back(&claims, &own_claim, issue_number)?;
    resolve_claim_snapshot(client, issue_number, &claims, &own_claim, now)
}

fn ensure_submitted_claim_read_back(
    claims: &[ClaimComment],
    submitted: &ClaimComment,
    issue_number: IssueNumber,
) -> Result<(), ApiError> {
    let submitted_comment_id = submitted.comment_id.ok_or_else(|| {
        ApiError::Unexpected("submitted exact claim has no known comment id".to_string())
    })?;
    if claims.iter().any(|candidate| {
        candidate.comment_id == Some(submitted_comment_id)
            && claim_identity_matches(candidate, submitted, issue_number)
    }) {
        return Ok(());
    }
    Err(ApiError::Unexpected(
        "claim readback does not contain submitted exact claim comment".to_string(),
    ))
}

enum ClaimResolution {
    Acquired(ClaimComment),
    Blocked(ClaimComment),
    Lost(ClaimComment),
    NoWinner,
}

fn same_queue_owner(left: &str, right: &str) -> bool {
    fn host_user(owner: &str) -> Option<&str> {
        let (prefix, pid) = owner.rsplit_once(':')?;
        (prefix.contains(':') && !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
            .then_some(prefix)
    }
    left == right || matches!((host_user(left), host_user(right)), (Some(a), Some(b)) if a == b)
}

fn classify_claim_resolution(
    claims: &[ClaimComment],
    requested: &ClaimComment,
    issue_number: IssueNumber,
    now: &str,
) -> ClaimResolution {
    if let Some(queued) = claims.iter().find(|existing| {
        claim_is_queued(existing, now)
            && existing.issue_number == issue_number.0
            // queue.push and the Monitor use different PIDs on the same host.
            // Active claims below still require their exact logical identity.
            && !same_queue_owner(&existing.owner, &requested.owner)
    }) {
        return ClaimResolution::Blocked(queued.clone());
    }
    let active_own_exists = claims.iter().any(|existing| {
        claim_identity_matches(existing, requested, issue_number) && claim_is_active(existing, now)
    });
    if let Some(collision) = claims.iter().find(|existing| {
        existing.claim_id == requested.claim_id
            && !claim_identity_matches(existing, requested, issue_number)
    }) {
        return if active_own_exists {
            ClaimResolution::Lost(collision.clone())
        } else {
            ClaimResolution::Blocked(collision.clone())
        };
    }

    match select_winning_claim(claims, now) {
        Some(winner) if claim_identity_matches(winner, requested, issue_number) => {
            ClaimResolution::Acquired(winner.clone())
        }
        Some(winner) if active_own_exists => ClaimResolution::Lost(winner.clone()),
        Some(winner) => ClaimResolution::Blocked(winner.clone()),
        None => ClaimResolution::NoWinner,
    }
}

fn active_own_claims_except(
    claims: &[ClaimComment],
    requested: &ClaimComment,
    issue_number: IssueNumber,
    now: &str,
    keep_comment_id: Option<CommentId>,
) -> Vec<ClaimComment> {
    claims
        .iter()
        .filter(|existing| {
            claim_identity_matches(existing, requested, issue_number)
                && claim_is_active(existing, now)
                && existing.comment_id != keep_comment_id
        })
        .cloned()
        .collect()
}

fn terminalize_claims<C: IssueClient + ?Sized>(
    client: &C,
    claims: Vec<ClaimComment>,
    status: ClaimStatus,
) -> Result<Option<ClaimComment>, ApiError> {
    let mut terminalized = None;
    for mut claim in claims {
        let Some(comment_id) = claim.comment_id else {
            continue;
        };
        claim.status = status.clone();
        client.patch_comment(comment_id, &render_claim_comment(&claim))?;
        if terminalized.is_none() {
            terminalized = Some(claim);
        }
    }
    Ok(terminalized)
}

fn promote_mutation_error_after_submission(
    error: OwnerMutationError,
    submitted: bool,
) -> OwnerMutationError {
    if !submitted {
        return error;
    }
    match error {
        OwnerMutationError::PreSubmit(source) => OwnerMutationError::RemoteOutcomeUnknown(source),
        error => error,
    }
}

fn terminalize_claims_mutation<C: IssueClient + ?Sized>(
    client: &C,
    claims: Vec<ClaimComment>,
    status: ClaimStatus,
    prior_submission: bool,
) -> OwnerMutationResult<Option<ClaimComment>> {
    let mut submitted = prior_submission;
    let mut terminalized = None;
    for mut claim in claims {
        let Some(comment_id) = claim.comment_id else {
            continue;
        };
        claim.status = status.clone();
        if let Err(error) = client.patch_comment_mutation(comment_id, &render_claim_comment(&claim))
        {
            return Err(promote_mutation_error_after_submission(error, submitted));
        }
        submitted = true;
        if terminalized.is_none() {
            terminalized = Some(claim);
        }
    }
    Ok(terminalized)
}

fn resolve_claim_snapshot<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    claims: &[ClaimComment],
    requested: &ClaimComment,
    now: &str,
) -> Result<ClaimAcquireOutcome, ApiError> {
    match classify_claim_resolution(claims, requested, issue_number, now) {
        ClaimResolution::Acquired(winner) => {
            terminalize_claims(
                client,
                active_own_claims_except(claims, requested, issue_number, now, winner.comment_id),
                ClaimStatus::Lost,
            )?;
            Ok(ClaimAcquireOutcome::Acquired(winner))
        }
        ClaimResolution::Blocked(winner) => Ok(ClaimAcquireOutcome::Blocked(winner)),
        ClaimResolution::Lost(winning_claim) => {
            let own_claim = terminalize_claims(
                client,
                active_own_claims_except(claims, requested, issue_number, now, None),
                ClaimStatus::Lost,
            )?
            .ok_or_else(|| {
                ApiError::Unexpected("claim loss has no active own claim".to_string())
            })?;
            Ok(ClaimAcquireOutcome::Lost {
                own_claim,
                winning_claim,
            })
        }
        ClaimResolution::NoWinner => Err(ApiError::Unexpected(
            "claim readback has no active winner".to_string(),
        )),
    }
}

fn resolve_claim_snapshot_mutation<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    claims: &[ClaimComment],
    requested: &ClaimComment,
    now: &str,
    prior_submission: bool,
) -> OwnerMutationResult<ClaimAcquireOutcome> {
    match classify_claim_resolution(claims, requested, issue_number, now) {
        ClaimResolution::Acquired(winner) => {
            terminalize_claims_mutation(
                client,
                active_own_claims_except(claims, requested, issue_number, now, winner.comment_id),
                ClaimStatus::Lost,
                prior_submission,
            )?;
            Ok(ClaimAcquireOutcome::Acquired(winner))
        }
        ClaimResolution::Blocked(winner) => Ok(ClaimAcquireOutcome::Blocked(winner)),
        ClaimResolution::Lost(winning_claim) => {
            let own_claim = terminalize_claims_mutation(
                client,
                active_own_claims_except(claims, requested, issue_number, now, None),
                ClaimStatus::Lost,
                prior_submission,
            )?
            .ok_or_else(|| {
                let error = OwnerMutationError::PreSubmit(ApiError::Unexpected(
                    "claim loss has no active own claim".to_string(),
                ));
                promote_mutation_error_after_submission(error, prior_submission)
            })?;
            Ok(ClaimAcquireOutcome::Lost {
                own_claim,
                winning_claim,
            })
        }
        ClaimResolution::NoWinner => {
            let error = OwnerMutationError::PreSubmit(ApiError::Unexpected(
                "claim mutation readback has no active winner".to_string(),
            ));
            Err(promote_mutation_error_after_submission(
                error,
                prior_submission,
            ))
        }
    }
}

/// Release the claim identified by its exact Issue, logical id, and owner.
///
/// Replaying a release after a daemon restart is idempotent: an absent claim,
/// or a claim already in a terminal state, is treated as the target state and
/// does not issue another patch.
pub fn release_claim<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    claim_id: &str,
    owner: &str,
) -> Result<ClaimReleaseOutcome, ApiError> {
    if owner.trim().is_empty() {
        return Err(ApiError::Unexpected(
            "release claim owner identity is missing".to_string(),
        ));
    }
    let claims = fetch_claims(client, issue_number, Some((claim_id, owner)))?
        .into_iter()
        .filter(|claim| {
            claim.claim_id == claim_id
                && claim.owner == owner
                && claim.issue_number == issue_number.0
        })
        .collect::<Vec<_>>();
    let observed = claims.first().cloned();
    let released = terminalize_claims(
        client,
        claims
            .into_iter()
            .filter(|claim| claim.status == ClaimStatus::Active)
            .collect(),
        ClaimStatus::Released,
    )?;
    let Some(released) = released else {
        return Ok(ClaimReleaseOutcome::AlreadyReleased(observed));
    };
    Ok(ClaimReleaseOutcome::Released(released))
}

/// Mutation-aware release used by the durable side-effect executor.
pub fn release_claim_mutation<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    claim_id: &str,
    owner: &str,
) -> OwnerMutationResult<ClaimReleaseOutcome> {
    if owner.trim().is_empty() {
        return Err(OwnerMutationError::PreSubmit(ApiError::Unexpected(
            "release claim owner identity is missing".to_string(),
        )));
    }
    let claims = fetch_claims(client, issue_number, Some((claim_id, owner)))
        .map_err(OwnerMutationError::PreSubmit)?
        .into_iter()
        .filter(|claim| {
            claim.claim_id == claim_id
                && claim.owner == owner
                && claim.issue_number == issue_number.0
        })
        .collect::<Vec<_>>();
    let observed = claims.first().cloned();
    let released = terminalize_claims_mutation(
        client,
        claims
            .into_iter()
            .filter(|claim| claim.status == ClaimStatus::Active)
            .collect(),
        ClaimStatus::Released,
        false,
    )?;
    let Some(released) = released else {
        return Ok(ClaimReleaseOutcome::AlreadyReleased(observed));
    };
    Ok(ClaimReleaseOutcome::Released(released))
}

fn claim_identity_matches(
    candidate: &ClaimComment,
    requested: &ClaimComment,
    issue_number: IssueNumber,
) -> bool {
    candidate.claim_id == requested.claim_id
        && candidate.owner == requested.owner
        && candidate.issue_number == issue_number.0
        && requested.issue_number == issue_number.0
}

/// `own` is the claim id and owner the caller acts for. A person without write
/// access who works on their own has a claim nobody else counts, and it is
/// still theirs to read back, renew and release.
fn fetch_claims<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    own: Option<(&str, &str)>,
) -> Result<Vec<ClaimComment>, ApiError> {
    match client.fetch(issue_number, None)? {
        FetchResult::Updated(snapshot) => {
            let is_own = |claim: &ClaimComment| {
                own.is_some_and(|(id, owner)| claim.claim_id == id && claim.owner == owner)
            };
            let mut claims = extract_claim_comments(&snapshot.comments);
            if !claims.iter().any(is_own) {
                claims.extend(
                    snapshot
                        .comments
                        .iter()
                        .filter(|comment| !author_may_claim(comment))
                        .filter_map(|comment| {
                            parse_claim_comment(Some(comment.id), &comment.body).ok()
                        })
                        .filter(is_own),
                );
            }
            Ok(claims)
        }
        FetchResult::NotModified => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(owner: &str) -> ClaimComment {
        ClaimComment {
            comment_id: None,
            claim_id: "same-claim".to_string(),
            owner: owner.to_string(),
            issue_number: 42,
            status: ClaimStatus::Active,
            heartbeat_at: "2026-09-10T00:00:00Z".to_string(),
            expires_at: "2026-09-10T01:00:00Z".to_string(),
            launched_work_id: None,
        }
    }

    #[test]
    fn same_username_and_pid_on_different_hosts_are_distinct_owners() {
        let requested = claim("macbook:akiojin:40272");
        let other_host = claim("studio:akiojin:40272");
        assert!(!claim_identity_matches(
            &other_host,
            &requested,
            IssueNumber(42)
        ));
        assert!(matches!(
            classify_claim_resolution(
                &[other_host],
                &requested,
                IssueNumber(42),
                "2026-09-10T00:00:01Z"
            ),
            ClaimResolution::Blocked(_)
        ));
    }

    #[test]
    fn live_foreign_queued_claim_blocks_acquisition_but_expired_one_does_not() {
        let requested = claim("studio:akiojin:40272");
        let mut queued = claim("macbook:akiojin:40272");
        queued.claim_id = "queued-claim".to_string();
        queued.status = ClaimStatus::Queued;
        queued.expires_at = "2026-09-10T01:00:00Z".to_string();
        for owner in ["macbook:akiojin:40272", "studio:other-user:1", "studio"] {
            queued.owner = owner.to_string();
            assert!(matches!(
                classify_claim_resolution(
                    &[queued.clone()],
                    &requested,
                    IssueNumber(42),
                    "2026-09-10T00:30:00Z"
                ),
                ClaimResolution::Blocked(_)
            ));
        }
        queued.expires_at = "2026-09-10T00:01:00Z".to_string();
        assert!(matches!(
            classify_claim_resolution(
                &[queued],
                &requested,
                IssueNumber(42),
                "2026-09-10T00:30:00Z"
            ),
            ClaimResolution::NoWinner
        ));
    }
}
