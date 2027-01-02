//! Machine-readable GitHub Issue comment claims for the auto-improve monitor.

use gwt_core::public_identity::{
    computer_part, marker_of, same_computer as same_queue_owner, without_former_name,
};
use serde::{Deserialize, Serialize};

use crate::{
    client::{OwnerMutationError, OwnerMutationResult},
    ApiError, CommentId, CommentSnapshot, FetchResult, IssueClient, IssueNumber, IssueSnapshot,
    IssueState,
};

const CLAIM_BEGIN: &str = "<!-- gwt-auto-improve-claim v1 -->";
const CLAIM_END: &str = "<!-- /gwt-auto-improve-claim -->";
const AUTO_CLAIM_ID_PREFIX: &str = "gwt-auto-improve:";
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

/// Whether the comment is only the record of a claim, with no words of a person.
pub fn is_claim_record(body: &str) -> bool {
    body.trim()
        .strip_prefix(CLAIM_BEGIN)
        .and_then(|rest| rest.split_once(CLAIM_END))
        .is_some_and(|(_, after)| matches!(after.trim(), "" | "Managed by gwt Issues."))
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

fn work_in(body: &str) -> Option<ClaimWork> {
    parse_claim_payload(body)
        .ok()
        .and_then(|payload| payload.work)
        .and_then(|work| serde_json::from_value::<ClaimWork>(work).ok())
        .and_then(ClaimWork::plain)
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
        work: work_in(&comment.body),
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
    let claims = fetch_rivals(client, issue_number, &claim, now)?;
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
    let claims =
        fetch_rivals(client, issue_number, &claim, now).map_err(OwnerMutationError::PreSubmit)?;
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
        let claims = fetch_claims(client, IssueNumber(issue), |_| false)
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
    let claims = fetch_rivals(client, issue_number, requested, now)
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

/// The start of the claim id of an offer. The person follows the Issue number,
/// so every version of gwt reads the offer as a reservation by its owner.
const HAND_OVER: &str = "gwt-hand-over";

/// Work on an Issue offered to one person. It is a Queued claim: until it runs
/// out nobody else starts the Issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandOverOffer {
    pub claim: ClaimComment,
    /// The GitHub account the work is offered to.
    pub to: String,
    /// The account that offered it.
    pub from: Option<String>,
    pub branch: Option<String>,
    pub declined: bool,
}

fn hand_over_target(claim: &ClaimComment) -> Option<&str> {
    let rest = claim.claim_id.strip_prefix(HAND_OVER)?.strip_prefix(':')?;
    let (issue, rest) = rest.split_once(':')?;
    let (to, _) = rest.split_once(':')?;
    (issue.parse() == Ok(claim.issue_number) && is_account(to)).then_some(to)
}

/// The spelling GitHub allows for an account, with the suffix of an App.
pub fn is_account(login: &str) -> bool {
    let name = login.strip_suffix("[bot]").unwrap_or(login);
    !name.is_empty()
        && name.len() <= 100
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn is_declined(offer: &ClaimComment, claims: &[ClaimComment]) -> bool {
    claims.iter().any(|answer| {
        answer.claim_id == offer.claim_id
            && answer.owner != offer.owner
            && answer.status == ClaimStatus::Released
    })
}

/// The offer that stands on an Issue, the newest first.
pub fn hand_over_offer(comments: &[CommentSnapshot], now: &str) -> Option<HandOverOffer> {
    let claims = extract_claim_comments(comments);
    let claim = claims
        .iter()
        .filter(|claim| claim_is_queued(claim, now) && hand_over_target(claim).is_some())
        .max_by(|left, right| left.heartbeat_at.cmp(&right.heartbeat_at))?;
    let comment = comments
        .iter()
        .find(|comment| Some(comment.id) == claim.comment_id)?;
    Some(HandOverOffer {
        to: hand_over_target(claim)?.to_string(),
        from: comment
            .origin
            .as_ref()
            .and_then(|origin| origin.author_login.clone()),
        branch: work_in(&comment.body).and_then(|work| work.branch),
        declined: is_declined(claim, &claims),
        claim: claim.clone(),
    })
}

/// What a person offers.
#[derive(Debug, Clone, Copy)]
pub struct NewHandOver<'a> {
    /// Different for every offer.
    pub id: &'a str,
    pub owner: &'a str,
    pub to: &'a str,
    pub branch: Option<&'a str>,
    pub expires_at: &'a str,
}

/// Offer the work on an Issue to `to`. The caller has stopped it: an Active
/// claim, whoever holds it, refuses the offer.
pub fn offer_hand_over<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    offer: &NewHandOver<'_>,
    now: &str,
) -> Result<HandOverOutcome, ApiError> {
    let NewHandOver {
        id,
        owner,
        to,
        branch,
        expires_at,
    } = *offer;
    if !is_account(to) {
        return Ok(HandOverOutcome::Refused(
            "the person must be a GitHub account name".into(),
        ));
    }
    let claims = fetch_claims(client, issue_number, |_| false)?;
    if let Some(running) = select_winning_claim(&claims, now) {
        return Ok(HandOverOutcome::Refused(format!(
            "{} works on the Issue until {}",
            running.owner, running.expires_at
        )));
    }
    // The place in the queue of this machine becomes the offer.
    let (own_places, claims): (Vec<_>, Vec<_>) = claims
        .into_iter()
        .partition(|claim| is_queue_place_of(claim, owner));
    if let Some(other) = claims
        .iter()
        .find(|claim| claim_is_queued(claim, now) && !is_declined(claim, &claims))
    {
        return Ok(HandOverOutcome::Refused(match hand_over_target(other) {
            Some(to) => format!("the Issue is already offered to {to}; withdraw that first"),
            None => format!("{} has queued the Issue", other.owner),
        }));
    }
    terminalize_claims(client, own_places, ClaimStatus::Released)?;
    let claim = ClaimComment {
        comment_id: None,
        claim_id: format!("{HAND_OVER}:{}:{to}:{id}", issue_number.0),
        owner: owner.to_string(),
        issue_number: issue_number.0,
        status: ClaimStatus::Queued,
        heartbeat_at: now.to_string(),
        expires_at: expires_at.to_string(),
        launched_work_id: None,
    };
    let work = ClaimWork {
        state: "offered".into(),
        branch: branch.map(str::to_string),
        ..ClaimWork::default()
    };
    client.create_comment(
        issue_number,
        &render_claim_work_comment(&claim, Some(&work)),
    )?;
    Ok(HandOverOutcome::Done)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandOverOutcome {
    Done,
    Refused(String),
}

/// Take back every offer `owner` made on the Issue.
pub fn withdraw_hand_over<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    owner: &str,
    now: &str,
) -> Result<HandOverOutcome, ApiError> {
    let offers: Vec<_> = fetch_claims(client, issue_number, |_| false)?
        .into_iter()
        .filter(|claim| {
            claim_is_queued(claim, now)
                && hand_over_target(claim).is_some()
                && same_queue_owner(&claim.owner, owner)
        })
        .collect();
    Ok(
        if terminalize_claims(client, offers, ClaimStatus::Released)?.is_some() {
            HandOverOutcome::Done
        } else {
            HandOverOutcome::Refused("nothing is offered from here".into())
        },
    )
}

/// Say no to the offer made to the account this client writes as.
pub fn decline_hand_over<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    owner: &str,
    now: &str,
) -> Result<HandOverOutcome, ApiError> {
    let claims = fetch_claims(client, issue_number, |_| false)?;
    let me = client.authenticated_login()?;
    let Some(offer) = claims.iter().find(|claim| {
        claim_is_queued(claim, now)
            && is_offered_to(claim, me.as_deref())
            && !is_declined(claim, &claims)
    }) else {
        return Ok(HandOverOutcome::Refused("nothing is offered to you".into()));
    };
    if same_queue_owner(&offer.owner, owner) {
        return Ok(HandOverOutcome::Refused(
            "the offer is from here; withdraw it".into(),
        ));
    }
    let mut answer = offer.clone();
    answer.owner = owner.to_string();
    answer.status = ClaimStatus::Released;
    client.create_comment(issue_number, &render_claim_comment(&answer))?;
    Ok(HandOverOutcome::Done)
}

fn is_offered_to(claim: &ClaimComment, login: Option<&str>) -> bool {
    matches!((hand_over_target(claim), login), (Some(to), Some(me)) if to.eq_ignore_ascii_case(me))
}

/// How long a place in the queue of one machine keeps an Issue from the
/// others. The machine renews it while it still means to start the Issue, so
/// one that is switched off lets go of its queue within this time.
pub const QUEUE_PLACE_SECS: i64 = 6 * 60 * 60;

/// The start of the id of a place in a queue.
const QUEUE_PLACE: &str = "gwt-queue";

pub fn new_queue_place_id(issue_number: IssueNumber, id: &str) -> String {
    format!("{QUEUE_PLACE}:{}:{id}", issue_number.0)
}

/// Whether `claim` is a place this machine took in its own queue, and nothing
/// was started or offered from it.
fn is_queue_place_of(claim: &ClaimComment, owner: &str) -> bool {
    claim.status == ClaimStatus::Queued
        && claim.launched_work_id.is_none()
        && hand_over_target(claim).is_none()
        && same_queue_owner(&claim.owner, owner)
}

/// What another machine or person holds on the Issue: running work first, then
/// a place in a queue or an offer to somebody else.
pub fn held_by_others<C: IssueClient + ?Sized>(
    client: &C,
    comments: &[CommentSnapshot],
    owner: &str,
    now: &str,
) -> Option<ClaimComment> {
    let claims = without_answered_offers(client, extract_claim_comments(comments), now);
    let foreign = |claim: &&ClaimComment| !same_queue_owner(&claim.owner, owner);
    select_winning_claim(&claims, now)
        .filter(foreign)
        .or_else(|| {
            claims
                .iter()
                .filter(|claim| claim_is_queued(claim, now))
                .filter(foreign)
                .min_by_key(|claim| claim.comment_id)
        })
        .cloned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueuePlaceOutcome {
    /// The Issue is kept for this machine until the claim runs out.
    Kept(ClaimComment),
    /// Another machine or person has it. Nothing of this machine stays.
    HeldByOther(ClaimComment),
    /// The Issue is closed, or this machine offered it to somebody.
    NotNeeded,
}

/// Tell the other machines that the Issue waits in the queue of `owner`, or
/// that it still does. The Issue carries [`QUEUED_LABEL`] afterwards, which is
/// what the others look at before they read any claim.
///
/// Of two machines that took a place at once, the later comment gives way.
pub fn keep_queue_place<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    owner: &str,
    new_id: &str,
    now: &str,
    expires_at: &str,
) -> Result<QueuePlaceOutcome, ApiError> {
    let snapshot = fetch_issue(client, issue_number)?;
    if snapshot.state != IssueState::Open {
        return Ok(QueuePlaceOutcome::NotNeeded);
    }
    let claims = extract_claim_comments(&snapshot.comments);
    let offered = claims.iter().any(|claim| {
        claim_is_queued(claim, now)
            && hand_over_target(claim).is_some()
            && same_queue_owner(&claim.owner, owner)
            && !is_declined(claim, &claims)
    });
    if offered {
        return Ok(QueuePlaceOutcome::NotNeeded);
    }
    if let Some(other) = give_way(client, &snapshot, owner, now)? {
        return Ok(QueuePlaceOutcome::HeldByOther(other));
    }
    let own = claims
        .into_iter()
        .filter(|claim| is_queue_place_of(claim, owner))
        .max_by_key(|claim| claim.comment_id);
    let known = own.as_ref().and_then(|claim| claim.comment_id);
    let mut place = ClaimComment {
        comment_id: known,
        claim_id: own.map_or_else(
            || new_queue_place_id(issue_number, new_id),
            |claim| claim.claim_id,
        ),
        owner: owner.to_string(),
        issue_number: issue_number.0,
        status: ClaimStatus::Queued,
        heartbeat_at: now.to_string(),
        expires_at: expires_at.to_string(),
        launched_work_id: None,
    };
    // The label goes first. An account that may only comment is refused here,
    // and its comments, which count for nobody, would add up on the Issue.
    let labeled = has_queued_label(&snapshot);
    if !labeled {
        client
            .add_labels_mutation(issue_number, &[QUEUED_LABEL.to_string()])
            .map_err(unsent_or_unknown)?;
    }
    let body = render_claim_comment(&place);
    if let Some(comment_id) = known {
        client.patch_comment(comment_id, &body)?;
    } else {
        place.comment_id = Some(client.create_comment(issue_number, &body)?.id);
        // Somebody may have written between the read and the comment.
        if let Some(other) = give_way(client, &fetch_issue(client, issue_number)?, owner, now)? {
            // Another queue needs the label. Work that started without one
            // would never take it off again.
            if !labeled && other.status != ClaimStatus::Queued {
                client
                    .remove_label_mutation(issue_number, QUEUED_LABEL)
                    .map_err(unsent_or_unknown)?;
            }
            return Ok(QueuePlaceOutcome::HeldByOther(other));
        }
    }
    Ok(QueuePlaceOutcome::Kept(place))
}

/// The holder this machine gives way to, after giving up its own place. A
/// machine that has an earlier place keeps it, and the other one gives way.
fn give_way<C: IssueClient + ?Sized>(
    client: &C,
    snapshot: &IssueSnapshot,
    owner: &str,
    now: &str,
) -> Result<Option<ClaimComment>, ApiError> {
    let Some(other) = held_by_others(client, &snapshot.comments, owner, now) else {
        return Ok(None);
    };
    let own: Vec<_> = extract_claim_comments(&snapshot.comments)
        .into_iter()
        .filter(|claim| claim_is_queued(claim, now) && is_queue_place_of(claim, owner))
        .collect();
    let earlier = own.iter().filter_map(|claim| claim.comment_id).min();
    if other.status == ClaimStatus::Queued
        && earlier.is_some_and(|own| other.comment_id.is_some_and(|other| own < other))
    {
        return Ok(None);
    }
    terminalize_claims(client, own, ClaimStatus::Released)?;
    Ok(Some(other))
}

/// Give up every place `owner` has in its queue for the Issue. The label goes
/// with it unless another machine still holds the Issue.
pub fn leave_queue_place<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    owner: &str,
    now: &str,
) -> Result<(), ApiError> {
    let snapshot = fetch_issue(client, issue_number)?;
    let own = extract_claim_comments(&snapshot.comments)
        .into_iter()
        .filter(|claim| claim_is_queued(claim, now) && is_queue_place_of(claim, owner))
        .collect();
    terminalize_claims(client, own, ClaimStatus::Released)?;
    if has_queued_label(&snapshot)
        && held_by_others(client, &snapshot.comments, owner, now).is_none()
    {
        client
            .remove_label_mutation(issue_number, QUEUED_LABEL)
            .map_err(unsent_or_unknown)?;
    }
    Ok(())
}

/// Take the Issue from the queues of the other machines, because a person here
/// said so. Work that runs elsewhere is not touched and still refuses a start.
pub fn take_queue_places<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    owner: &str,
    now: &str,
) -> Result<(), ApiError> {
    let places = extract_claim_comments(&fetch_issue(client, issue_number)?.comments)
        .into_iter()
        .filter(|claim| claim_is_queued(claim, now) && !same_queue_owner(&claim.owner, owner))
        .collect();
    terminalize_claims(client, places, ClaimStatus::Released).map(|_| ())
}

pub fn has_queued_label(snapshot: &IssueSnapshot) -> bool {
    snapshot
        .labels
        .iter()
        .any(|label| label.eq_ignore_ascii_case(QUEUED_LABEL))
}

/// A place in a queue is written again until it is seen, so it does not
/// matter whether the last write reached GitHub.
fn unsent_or_unknown(error: OwnerMutationError) -> ApiError {
    match error {
        OwnerMutationError::PreSubmit(source)
        | OwnerMutationError::RemoteOutcomeUnknown(source) => source,
    }
}

fn fetch_issue<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
) -> Result<IssueSnapshot, ApiError> {
    match client.fetch(issue_number, None)? {
        FetchResult::Updated(snapshot) => Ok(snapshot),
        FetchResult::NotModified => Err(ApiError::Unexpected(
            "a read without a condition answered that nothing changed".into(),
        )),
    }
}

/// The claims that count when `claim` wants the Issue.
fn fetch_rivals<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    claim: &ClaimComment,
    now: &str,
) -> Result<Vec<ClaimComment>, ApiError> {
    let claims = fetch_claims(client, issue_number, |candidate| {
        claim_identity_matches(candidate, claim, issue_number)
    })?;
    Ok(without_answered_offers(client, claims, now))
}

/// Without the offers that do not stand in the way of the account this client
/// writes as. GitHub is asked who that is only when there is an offer.
fn without_answered_offers<C: IssueClient + ?Sized>(
    client: &C,
    claims: Vec<ClaimComment>,
    now: &str,
) -> Vec<ClaimComment> {
    let is_offer =
        |claim: &ClaimComment| claim_is_queued(claim, now) && hand_over_target(claim).is_some();
    if !claims.iter().any(is_offer) {
        return claims;
    }
    // Not knowing keeps the offer in the way, which only delays a start.
    let me = client.authenticated_login().ok().flatten();
    claims
        .iter()
        .filter(|claim| {
            !(is_offer(claim)
                && (is_declined(claim, &claims) || is_offered_to(claim, me.as_deref())))
        })
        .cloned()
        .collect()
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
    let public_owner = without_former_name(owner);
    let migrating = public_owner != owner;
    // A legacy identifier can contain the former owner. Only migrate the
    // automatic launch's opaque proposal ID, which must remain unchanged.
    if !is_public_claim_owner(&public_owner)
        || (migrating && !is_public_auto_claim_id(claim_id))
    {
        return Ok(ClaimRenewOutcome::NotRenewed {
            reason: "the claim does not have a recognized public renewal identity".to_string(),
            conflicting_claims: Vec::new(),
        });
    }
    let matches_identity = |claim: &ClaimComment| {
        claim_mutation_matches(claim, issue_number, claim_id, owner, &public_owner)
    };
    let conflicts = |claims: &[ClaimComment]| {
        claims
            .iter()
            .filter(|claim| claim_is_active(claim, now) && !matches_identity(claim))
            .cloned()
            .collect::<Vec<_>>()
    };
    let claims = fetch_claims(client, issue_number, matches_identity)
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
    // The scheduler retains the original owner even after the remote comment
    // is public. Its normal Live holder rules apply once migration is done.
    let rewriting_legacy_owner = migrating && existing.owner == owner;
    if rewriting_legacy_owner && (existing.expires_at.as_str() <= now || expires_at <= now) {
        return Ok(ClaimRenewOutcome::NotRenewed {
            reason: "an expired legacy claim cannot be renewed".to_string(),
            conflicting_claims,
        });
    }
    if !rewriting_legacy_owner
        && existing.heartbeat_at.as_str() >= now
        && existing.expires_at.as_str() >= expires_at
    {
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
    if rewriting_legacy_owner {
        renewed.owner = public_owner.clone();
    }
    if renewed.heartbeat_at.as_str() < now {
        renewed.heartbeat_at = now.to_string();
    }
    if renewed.expires_at.as_str() < expires_at {
        renewed.expires_at = expires_at.to_string();
    }
    client.patch_comment_mutation(comment_id, &render_claim_work_comment(&renewed, work))?;
    let readback = fetch_claims(client, issue_number, matches_identity)
        .map_err(OwnerMutationError::RemoteOutcomeUnknown)?;
    let observed = readback
        .iter()
        .find(|claim| {
            claim.comment_id == Some(comment_id)
                && matches_identity(claim)
                && claim.owner == renewed.owner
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
    let claims = fetch_rivals(client, issue_number, &own_claim, now)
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
    let claims = fetch_rivals(client, issue_number, &own_claim, now)?;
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

fn classify_claim_resolution(
    claims: &[ClaimComment],
    requested: &ClaimComment,
    issue_number: IssueNumber,
    now: &str,
) -> ClaimResolution {
    // Two machines can queue one Issue at the same moment. The later comment
    // gives way, so it does not hold the start of the earlier one either.
    let own_place = claims
        .iter()
        .filter(|claim| claim_is_queued(claim, now) && is_queue_place_of(claim, &requested.owner))
        .filter_map(|claim| claim.comment_id)
        .min();
    if let Some(queued) = claims.iter().find(|existing| {
        claim_is_queued(existing, now)
            && existing.issue_number == issue_number.0
            && !own_place.is_some_and(|own| existing.comment_id.is_some_and(|other| own < other))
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

fn is_public_auto_claim_id(claim_id: &str) -> bool {
    claim_id
        .strip_prefix(AUTO_CLAIM_ID_PREFIX)
        .is_some_and(|proposal| uuid::Uuid::parse_str(proposal).is_ok())
}

fn is_public_claim_owner(owner: &str) -> bool {
    marker_of(owner).is_some_and(|marker| {
        computer_part(owner).and_then(|computer| computer.strip_suffix(":gwt")) == Some(marker)
    })
}

/// The terminal record is public. The old synchronous scheduler put the
/// owner inside the claim ID as well. Use the existing comment ID for that
/// terminal record while keeping the original identity in the local result.
fn render_ended_claim(claim: &ClaimComment, comment_id: CommentId) -> String {
    let mut ended = claim.clone();
    ended.owner = without_former_name(&claim.owner);
    if claim.claim_id.starts_with(AUTO_CLAIM_ID_PREFIX) {
        if !is_public_auto_claim_id(&claim.claim_id) {
            ended.claim_id = format!("gwt-terminal:{}", comment_id.0);
        }
        if !is_public_claim_owner(&ended.owner) {
            ended.owner = "gwt:terminal:0".to_string();
        }
    }
    render_claim_comment(&ended)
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
        client.patch_comment(comment_id, &render_ended_claim(&claim, comment_id))?;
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
        if let Err(error) = client.patch_comment_mutation(comment_id, &render_ended_claim(&claim, comment_id)) {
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
    let public_owner = without_former_name(owner);
    let matches_identity = |claim: &ClaimComment| {
        claim_mutation_matches(claim, issue_number, claim_id, owner, &public_owner)
    };
    let claims = fetch_claims(client, issue_number, matches_identity)?
        .into_iter()
        .filter(matches_identity)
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
    let public_owner = without_former_name(owner);
    let matches_identity = |claim: &ClaimComment| {
        claim_mutation_matches(claim, issue_number, claim_id, owner, &public_owner)
    };
    let claims = fetch_claims(client, issue_number, matches_identity)
        .map_err(OwnerMutationError::PreSubmit)?
        .into_iter()
        .filter(matches_identity)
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

// A pending operation still carries the original owner after a migration.
// Its alternate spelling must be one of this computer's public markers with
// the original PID. A new-format caller does not gain access to an old claim.
fn claim_mutation_matches(
    claim: &ClaimComment,
    issue: IssueNumber,
    claim_id: &str,
    owner: &str,
    public_owner: &str,
) -> bool {
    claim.issue_number == issue.0
        && claim.claim_id == claim_id
        && (claim.owner == owner
            || (public_owner != owner
                && marker_of(&claim.owner).is_some()
                && same_queue_owner(&claim.owner, public_owner)
                && claim.owner.rsplit_once(':').map(|(_, pid)| pid)
                    == public_owner.rsplit_once(':').map(|(_, pid)| pid)))
}

/// A person without write access who works on their own has a claim nobody
/// else counts. Still include that claim for its exact owner when applicable.
fn fetch_claims<C: IssueClient + ?Sized>(
    client: &C,
    issue_number: IssueNumber,
    is_own: impl Fn(&ClaimComment) -> bool,
) -> Result<Vec<ClaimComment>, ApiError> {
    match client.fetch(issue_number, None)? {
        FetchResult::Updated(snapshot) => {
            let mut claims = extract_claim_comments(&snapshot.comments);
            if !claims.iter().any(&is_own) {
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
