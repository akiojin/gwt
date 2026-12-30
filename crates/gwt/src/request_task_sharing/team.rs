//! Who works on which Issue of the repository, and how far they are.
//!
//! A team needs nothing but GitHub for this: the claim that decides who may
//! work is a comment on the Issue, and its holder renews it while the work
//! runs. With `[team] share_progress` the renewal also carries the state, so
//! sharing adds no request.
//!
//! The person is the author GitHub names for the comment. The name written in
//! the claim itself is only good for telling two machines of one person apart.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, PoisonError},
};

use gwt_core::timestamp::UtcTimestamp;
use gwt_github::{
    issue_auto_claim::{
        claimed_work, decline_hand_over, hand_over_offer, offer_hand_over, withdraw_hand_over,
        ClaimStatus, ClaimWork, HandOverOffer, HandOverOutcome, NewHandOver,
    },
    Cache, CommentSnapshot, FetchResult, IssueClient, IssueNumber, IssueState,
};
use serde::{Deserialize, Serialize};

use super::{
    issue_work,
    overlap::{self, Overlap},
    questions,
    record::{self, Act, Entry},
};
use crate::SchedulerState;

/// How many Issues one read asks GitHub about.
const MAX_FRESH: usize = 30;
/// How long an offer keeps an Issue for the person it is made to.
const OFFER_SECONDS: i64 = 24 * 60 * 60;

type ByClaim = BTreeMap<String, ClaimWork>;

/// The last scan's work by claim id. The renewal runs in the same process and
/// has no scheduler state of its own.
static RUNNING: LazyLock<Mutex<HashMap<PathBuf, ByClaim>>> = LazyLock::new(Mutex::default);

/// Called by every Issues scan.
pub(crate) fn observe(
    project_root: &Path,
    config: &gwt_config::TeamConfig,
    monitor: &SchedulerState,
) {
    let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    if config.share_progress {
        running.insert(project_root.to_path_buf(), issue_work::by_claim(monitor));
    } else {
        running.remove(project_root);
    }
}

/// What the renewal of `claim_id` says of the work, when this person shares it.
pub(crate) fn progress(project_root: &Path, claim_id: &str) -> Option<ClaimWork> {
    let mut work = RUNNING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(project_root)?
        .get(claim_id)
        .cloned()?;
    work.tool = work
        .branch
        .as_deref()
        .and_then(|branch| issue_work::tool_on(project_root, branch));
    Some(work)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TeamView {
    pub schema_version: u32,
    pub work: Vec<TeamWork>,
    pub hand_overs: Vec<TeamHandOver>,
    /// Where the work of others meets that of this computer.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overlaps: Vec<Overlap>,
    /// Issues whose last state came from this machine's copy because GitHub
    /// was not asked or did not answer.
    pub not_fresh: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TeamWork {
    pub issue: u64,
    pub title: String,
    /// The GitHub account that wrote the claim. Absent when GitHub no longer
    /// names one.
    pub person: Option<String>,
    pub machine: String,
    pub this_machine: bool,
    /// Absent when the person does not share how far they are.
    pub work: Option<ClaimWork>,
    pub renewed_at: String,
    /// Anyone may start the Issue after this, unless the claim is renewed.
    pub claimed_until: String,
}

/// Stopped work one person offers to another. Nobody else starts the Issue
/// until `reserved_until`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TeamHandOver {
    pub issue: u64,
    pub title: String,
    pub from: Option<String>,
    pub from_this_machine: bool,
    pub to: String,
    /// Absent when GitHub did not say who this person is.
    pub to_this_person: Option<bool>,
    pub branch: Option<String>,
    pub offered_at: String,
    pub reserved_until: String,
    /// The person said no. The Issue is open to everyone again.
    pub declined: bool,
}

impl TeamHandOver {
    fn new(issue: u64, title: &str, offer: HandOverOffer) -> Self {
        Self {
            issue,
            title: title.to_string(),
            from: offer.from,
            from_this_machine: is_here(&offer.claim.owner),
            to: offer.to,
            to_this_person: None,
            branch: offer.branch,
            offered_at: offer.claim.heartbeat_at,
            reserved_until: offer.claim.expires_at,
            declined: offer.declined,
        }
    }
}

fn is_here(owner: &str) -> bool {
    crate::process::same_host_and_user(owner, &crate::process::current_claim_owner())
}

/// Every open Issue somebody works on or offers. The local copy says where a claim is;
/// GitHub says how it stands now, since editing a comment need not mark the
/// Issue as changed.
pub(crate) fn read<C: IssueClient + ?Sized>(
    cache: &Cache,
    client: &C,
    now: UtcTimestamp,
) -> Result<TeamView, String> {
    let summaries = cache.list_summaries().map_err(|error| error.to_string())?;
    let mut view = TeamView {
        schema_version: 1,
        work: Vec::new(),
        hand_overs: Vec::new(),
        overlaps: Vec::new(),
        not_fresh: Vec::new(),
    };
    let mut asked = 0;
    for summary in summaries
        .iter()
        .filter(|summary| summary.state == IssueState::Open)
    {
        let number = IssueNumber(summary.number);
        let Some(entry) = cache.load_entry(number) else {
            continue;
        };
        if !entry
            .snapshot
            .comments
            .iter()
            .any(|comment| may_run(comment, now))
        {
            continue;
        }
        let fresh = (asked < MAX_FRESH)
            .then(|| {
                asked += 1;
                client.fetch(number, None)
            })
            .and_then(|answer| match answer {
                Ok(FetchResult::Updated(snapshot)) => Some(snapshot),
                Ok(FetchResult::NotModified) => None,
                Err(error) => {
                    tracing::warn!(%error, issue = summary.number, "team work: GitHub did not answer");
                    None
                }
            });
        let snapshot = fresh.unwrap_or_else(|| {
            view.not_fresh.push(summary.number);
            entry.snapshot
        });
        if snapshot.state != IssueState::Open {
            continue;
        }
        let at = now.to_rfc3339_seconds();
        let Some(found) = claimed_work(&snapshot.comments, &at) else {
            // An offer is over once somebody works on the Issue.
            if let Some(offer) = hand_over_offer(&snapshot.comments, &at) {
                view.hand_overs
                    .push(TeamHandOver::new(summary.number, &snapshot.title, offer));
            }
            continue;
        };
        view.work.push(TeamWork {
            issue: summary.number,
            title: snapshot.title,
            person: found.login,
            machine: machine_of(&found.claim.owner),
            this_machine: is_here(&found.claim.owner),
            work: found.work,
            renewed_at: found.claim.heartbeat_at,
            claimed_until: found.claim.expires_at,
        });
    }
    view.work.sort_by(|left, right| {
        (&left.person, &left.machine, left.issue).cmp(&(&right.person, &right.machine, right.issue))
    });
    view.hand_overs.sort_by_key(|offer| offer.issue);
    // Who this person is matters to offers alone, so nothing else asks for it.
    if !view.hand_overs.is_empty() {
        if let Some(me) = questions::person(client) {
            for offer in &mut view.hand_overs {
                offer.to_this_person = Some(offer.to.eq_ignore_ascii_case(&me));
            }
        }
    }
    Ok(view)
}

/// As [`read`], with where that work meets the work here.
pub(crate) fn read_with_overlaps<C: IssueClient + ?Sized>(
    project_root: &Path,
    cache: &Cache,
    client: &C,
    now: UtcTimestamp,
) -> Result<TeamView, String> {
    let mut view = read(cache, client, now)?;
    view.overlaps = overlap::find(project_root, &view.work);
    Ok(view)
}

/// What a person can do with work on an Issue of the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TeamAction {
    /// Offer stopped work to a GitHub account. It takes the work by starting
    /// the Issue.
    HandOver {
        to: String,
        /// The branch to go on from, already on `origin`.
        #[serde(default)]
        branch: Option<String>,
    },
    /// Take the offer back.
    Withdraw {},
    /// Say no to an offer made to this person.
    Decline {},
}

/// Write one [`TeamAction`] to the Issue. It starts and stops nothing.
pub(crate) fn act<C: IssueClient + ?Sized>(
    project_root: &Path,
    client: &C,
    issue: u64,
    action: &TeamAction,
    role: record::Role,
    now: UtcTimestamp,
) -> Result<(), String> {
    let number = IssueNumber(issue);
    let owner = crate::process::current_claim_owner();
    let at = now.to_rfc3339_seconds();
    let outcome = match action {
        TeamAction::HandOver { to, branch } => {
            issue_work::refuse_running(project_root, issue).map_err(|error| error.to_string())?;
            if let Some(branch) = branch {
                issue_work::refuse_unsent(project_root, branch)
                    .map_err(|error| error.to_string())?;
            }
            let expires_at = gwt_core::timestamp::shift_rfc3339_seconds(
                &at,
                time::Duration::seconds(OFFER_SECONDS),
            )
            .ok_or("the end of the offer cannot be written")?;
            offer_hand_over(
                client,
                number,
                &NewHandOver {
                    id: &uuid::Uuid::new_v4().to_string(),
                    owner: &owner,
                    to,
                    branch: branch.as_deref(),
                    expires_at: &expires_at,
                },
                &at,
            )
        }
        TeamAction::Withdraw {} => withdraw_hand_over(client, number, &owner, &at),
        TeamAction::Decline {} => decline_hand_over(client, number, &owner, &at),
    };
    match outcome.map_err(|error| error.to_string())? {
        HandOverOutcome::Done => {}
        HandOverOutcome::Refused(reason) => return Err(reason),
    }
    let (act, with) = match action {
        TeamAction::HandOver { to, .. } => (Act::Offered, Some(to.clone())),
        TeamAction::Withdraw {} => (Act::Withdrawn, None),
        TeamAction::Decline {} => (Act::Declined, None),
    };
    record::add(
        project_root,
        &Entry {
            at: now,
            issue: Some(issue),
            with,
            ..Entry::here(act, role)
        },
    );
    Ok(())
}

/// Whether a copy of a claim may still run or offer the Issue. The copy can be
/// older than the renewals, so a claim counts for a day after it was due.
fn may_run(comment: &CommentSnapshot, now: UtcTimestamp) -> bool {
    let Ok(claim) =
        gwt_github::issue_auto_claim::parse_claim_comment(Some(comment.id), &comment.body)
    else {
        return false;
    };
    matches!(claim.status, ClaimStatus::Active | ClaimStatus::Queued)
        && claim
            .expires_at
            .parse::<UtcTimestamp>()
            .is_ok_and(|due| now.whole_seconds_since(due) < 24 * 60 * 60)
}

/// The machine's name out of `host:user:pid`.
pub(crate) fn machine_of(owner: &str) -> String {
    owner
        .split(':')
        .next()
        .unwrap_or(owner)
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect()
}

#[cfg(test)]
#[path = "team_tests.rs"]
mod tests;
