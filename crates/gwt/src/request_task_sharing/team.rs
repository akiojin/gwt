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
    issue_auto_claim::{claimed_work, ClaimWork},
    Cache, CommentSnapshot, FetchResult, IssueClient, IssueNumber, IssueState,
};
use serde::Serialize;

use super::issue_work;
use crate::IssueMonitorState;

/// How many Issues one read asks GitHub about.
const MAX_FRESH: usize = 30;

type ByClaim = BTreeMap<String, ClaimWork>;

/// The last scan's work by claim id. The renewal runs in the same process and
/// has no scheduler state of its own.
static RUNNING: LazyLock<Mutex<HashMap<PathBuf, ByClaim>>> = LazyLock::new(Mutex::default);

/// Called by every Issues scan.
pub(crate) fn observe(
    project_root: &Path,
    config: &gwt_config::TeamConfig,
    monitor: &IssueMonitorState,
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

/// Every open Issue somebody works on. The local copy says where a claim is;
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
        let Some(found) = claimed_work(&snapshot.comments, &now.to_rfc3339_seconds()) else {
            continue;
        };
        view.work.push(TeamWork {
            issue: summary.number,
            title: snapshot.title,
            person: found.login,
            machine: machine_of(&found.claim.owner),
            this_machine: crate::process::same_host_and_user(
                &found.claim.owner,
                &crate::process::current_claim_owner(),
            ),
            work: found.work,
            renewed_at: found.claim.heartbeat_at,
            claimed_until: found.claim.expires_at,
        });
    }
    view.work.sort_by(|left, right| {
        (&left.person, &left.machine, left.issue).cmp(&(&right.person, &right.machine, right.issue))
    });
    Ok(view)
}

/// Whether a copy of a claim may still run. The copy can be older than the
/// renewals, so an Active claim counts for a day after it was due.
fn may_run(comment: &CommentSnapshot, now: UtcTimestamp) -> bool {
    let Ok(claim) =
        gwt_github::issue_auto_claim::parse_claim_comment(Some(comment.id), &comment.body)
    else {
        return false;
    };
    claim.status == gwt_github::issue_auto_claim::ClaimStatus::Active
        && claim
            .expires_at
            .parse::<UtcTimestamp>()
            .is_ok_and(|due| now.whole_seconds_since(due) < 24 * 60 * 60)
}

/// The machine's name out of `host:user:pid`.
fn machine_of(owner: &str) -> String {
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
